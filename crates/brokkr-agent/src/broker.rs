/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Broker communication module for agent-broker interaction.
//!
//! All v1 API calls go through [`brokkr_client::BrokkrClient`] (T-D1
//! migration). The only remaining `reqwest::Client` usage is in
//! [`wait_for_broker_ready`] for the `/readyz` health probe, which lives
//! outside the v1 surface and is therefore not part of the generated SDK.
//!
//! Public function signatures continue to exchange `brokkr-models` types
//! (`Agent`, `DeploymentObject`, …) so callers (`cli/commands.rs`) didn't
//! have to change. Inside each function we JSON-round-trip between the
//! SDK's generated types and the workspace's `brokkr-models` types — the
//! wire form is byte-identical and the conversion is cheap on the
//! frequencies we operate at (seconds-scale).

use std::time::{Duration, Instant};

use brokkr_client::{BrokkrClient, BrokkrError};
use brokkr_models::models::agent_events::{AgentEvent, NewAgentEvent};
use brokkr_models::models::agents::Agent;
use brokkr_models::models::deployment_health::DeploymentHealth;
use brokkr_models::models::deployment_objects::DeploymentObject;
use brokkr_utils::Settings;
use brokkr_wire::{Heartbeat, WsMessage};
use chrono::Utc;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::time::sleep;
use tracing::{debug, error, info, instrument, trace, warn};
use uuid::Uuid;

use crate::broker_ws::WsUplink;
use crate::deployment_health::{DeploymentObjectHealthUpdate, HealthStatusUpdate};
use crate::diagnostics::{DiagnosticRequest, SubmitDiagnosticResult};
use crate::metrics;

/// Try to send an event over the WS uplink. Returns true when the WS path
/// was used (and thus the REST call should be skipped). Returns false when
/// the caller should fall through to REST — either because no uplink was
/// passed, WS is not up, or the outbound lane is full.
fn try_ws_send(uplink: Option<&WsUplink>, build: impl FnOnce() -> WsMessage) -> bool {
    let Some(u) = uplink else { return false };
    if !u.is_up() {
        return false;
    }
    u.try_send(build()).is_ok()
}

/// Build the wire-side `AgentEvent` body from the to-be-inserted shape.
/// `id` / `created_at` / `updated_at` / `deleted_at` are set by the
/// broker on insert; we send placeholders.
fn synth_agent_event(new_event: &NewAgentEvent) -> WsMessage {
    let now = Utc::now();
    WsMessage::AgentEvent(AgentEvent {
        id: Uuid::nil(),
        created_at: now,
        updated_at: now,
        deleted_at: None,
        agent_id: new_event.agent_id,
        deployment_object_id: new_event.deployment_object_id,
        event_type: new_event.event_type.clone(),
        status: new_event.status.clone(),
        message: new_event.message.clone(),
    })
}

/// HTTP status helper. The agent and `brokkr-client` link different reqwest
/// majors (0.11 vs 0.13), so we never compare `StatusCode` values directly —
/// always go through `as_u16()`.
fn status_u16(err: &BrokkrError) -> Option<u16> {
    err.status().map(|s| s.as_u16())
}

/// JSON-round-trip between two `serde`-compatible types. Used to bridge the
/// SDK's `brokkr_client::types::*` and the workspace's `brokkr_models` types,
/// which have identical wire formats but distinct Rust identities.
fn convert<From: Serialize, To: DeserializeOwned>(value: From) -> Result<To, serde_json::Error> {
    let v = serde_json::to_value(value)?;
    serde_json::from_value(v)
}

/// Map a `BrokkrError` into the agent's historical `Box<dyn Error>` shape with
/// a stable prefix. Status-aware mapping happens at the call site.
fn boxed(prefix: &str, err: BrokkrError) -> Box<dyn std::error::Error> {
    let msg = match status_u16(&err) {
        Some(s) => format!("{prefix}. Status: {s}, Error: {err}"),
        None => format!("{prefix}: {err}"),
    };
    msg.into()
}

/// Waits for the broker service to become ready.
///
/// Not migrated to the SDK: `/readyz` is outside the v1 spec surface.
pub async fn wait_for_broker_ready(config: &Settings) {
    let client = reqwest::Client::new();
    let readyz_url = format!("{}/readyz", config.agent.broker_url);

    for attempt in 1..=config.agent.max_retries {
        match client.get(&readyz_url).send().await {
            Ok(response) => {
                if response.status().is_success() {
                    info!("Successfully connected to broker at {}", readyz_url);
                    return;
                }
                warn!(
                    "Broker at {} returned non-success status: {}",
                    readyz_url,
                    response.status()
                );
            }
            Err(e) => {
                warn!(
                    "Failed to connect to broker at {} (attempt {}/{}): {:?}",
                    readyz_url, attempt, config.agent.max_retries, e
                );
            }
        }
        if attempt < config.agent.max_retries {
            info!(
                "Waiting for broker to be ready at {} (attempt {}/{})",
                readyz_url, attempt, config.agent.max_retries
            );
            sleep(Duration::from_secs(1)).await;
        }
    }
    error!(
        "Failed to connect to broker at {} after {} attempts. Exiting.",
        readyz_url, config.agent.max_retries
    );
    std::process::exit(1);
}

/// Verifies the agent's Prefixed API Key (PAK) with the broker.
#[instrument(skip(config), fields(broker_url = %config.agent.broker_url))]
pub async fn verify_agent_pak(config: &Settings) -> Result<(), Box<dyn std::error::Error>> {
    debug!("Verifying agent PAK at {}", config.agent.broker_url);
    let sdk = crate::broker_sdk::build_client(config)
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

    match sdk.api().verify_pak().send().await {
        Ok(_) => {
            info!("Successfully verified agent PAK");
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            if status_u16(&wrapped) == Some(401) {
                error!("Agent PAK verification failed: unauthorized");
                Err("Invalid agent PAK".into())
            } else {
                error!("PAK verification failed: {}", wrapped);
                Err(boxed("PAK verification failed", wrapped))
            }
        }
    }
}

/// The id of the agent that this PAK belongs to (BROKKR-T-0374). The PAK is
/// the agent's identity: `POST /auth/pak` names the agent. An admin or a
/// tenant PAK is an error, because the agent cannot run as one.
pub async fn pak_agent_id(config: &Settings) -> Result<Uuid, Box<dyn std::error::Error>> {
    let sdk = crate::broker_sdk::build_client(config)
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;
    let auth = sdk
        .api()
        .verify_pak()
        .send()
        .await
        .map_err(|raw| boxed("PAK verification failed", BrokkrError::from(raw)))?
        .into_inner();
    let Some(id) = auth.agent else {
        return Err(
            "The PAK is not an agent PAK. Give the agent the PAK of its agent record.".into(),
        );
    };
    Uuid::parse_str(&id)
        .map_err(|e| format!("The broker returned an agent id that is not a UUID: {e}").into())
}

/// Fetches the details of the agent from the broker: the record of the
/// agent that the PAK belongs to, checked against the configured name and
/// cluster. See [`fetch_agent_by_id`].
pub async fn fetch_agent_details(
    config: &Settings,
    client: &BrokkrClient,
) -> Result<Agent, Box<dyn std::error::Error>> {
    let id = pak_agent_id(config).await?;
    fetch_agent_by_id(config, client, id).await
}

/// Fetches the agent record `id` and checks it against the configured name
/// and cluster (BROKKR-T-0374).
///
/// The PAK already says which agent this is, so the record is read by id.
/// `agent.agent_name` and `agent.cluster_name` are a check: when set, each
/// must equal the record, and a difference stops the agent with an error
/// that names the field, both values and the Helm value to fix. Empty, or
/// the shipped placeholder `DEFAULT`, means "use the record's value".
pub async fn fetch_agent_by_id(
    config: &Settings,
    client: &BrokkrClient,
    id: Uuid,
) -> Result<Agent, Box<dyn std::error::Error>> {
    debug!("Fetching agent details for id={id}");
    let result = client.api().get_agent().id(id).send().await;
    match result {
        Ok(rv) => {
            let agent: Agent = convert(rv.into_inner()).map_err(|e| {
                error!("Failed to convert agent details: {}", e);
                Box::new(e) as Box<dyn std::error::Error>
            })?;
            check_identity(
                &config.agent.agent_name,
                &config.agent.cluster_name,
                &agent.name,
                &agent.cluster_name,
            )?;
            info!(
                "Successfully fetched details for agent {} in cluster {}",
                agent.name, agent.cluster_name
            );
            Ok(agent)
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            if status_u16(&wrapped) == Some(404) {
                error!("Agent not found: id={id}. The agent record of this PAK was deleted.");
                Err("Agent not found".into())
            } else {
                error!("Failed to fetch agent details: {}", wrapped);
                Err(boxed("Failed to fetch agent details", wrapped))
            }
        }
    }
}

/// Whether a configured name or cluster is unset: empty, or the placeholder
/// that `default.toml` ships.
fn identity_unset(value: &str) -> bool {
    let v = value.trim();
    v.is_empty() || v == "DEFAULT"
}

/// The configured name and cluster against the agent record (BROKKR-T-0374).
/// An unset value passes. A set value must equal the record; the error names
/// the field, both values and the fix.
fn check_identity(
    configured_name: &str,
    configured_cluster: &str,
    record_name: &str,
    record_cluster: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let checks = [
        (
            "name",
            "agentName",
            "BROKKR__AGENT__AGENT_NAME",
            configured_name,
            record_name,
        ),
        (
            "cluster",
            "clusterName",
            "BROKKR__AGENT__CLUSTER_NAME",
            configured_cluster,
            record_cluster,
        ),
    ];
    for (field, helm, env, configured, record) in checks {
        if identity_unset(configured) || configured.trim() == record {
            continue;
        }
        let message = format!(
            "The agent record of this PAK has the {field} \"{record}\", but the configuration \
             says \"{}\". Set broker.{helm} ({env}) to \"{record}\", or leave it empty.",
            configured.trim()
        );
        error!("{message}");
        return Err(message.into());
    }
    Ok(())
}

/// Fetches the ids of the stacks the broker associates with this agent: its
/// targets, and the stacks its labels and annotations match, under the
/// generators it is registered with. This is the set gap detection compares
/// between polls (BROKKR-T-0342). The target-state list cannot serve: it is
/// incremental, and an object leaves it once this agent reported it deployed,
/// so a stack with nothing new to apply looks like a stack that was removed.
pub async fn fetch_associated_stack_ids(
    client: &BrokkrClient,
    agent: &Agent,
) -> Result<std::collections::HashSet<Uuid>, Box<dyn std::error::Error>> {
    let rv = client
        .api()
        .get_associated_stacks()
        .id(agent.id)
        .send()
        .await
        .map_err(|e| boxed("Failed to fetch the agent's stacks", BrokkrError::from(e)))?;
    let stacks: Vec<brokkr_models::models::stacks::Stack> = convert(rv.into_inner())?;
    Ok(stacks.into_iter().map(|s| s.id).collect())
}

/// Tells the broker that this agent removed the resources of a stack that
/// left its stacks, or failed to (BROKKR-T-0425). `brokkr stack delete --wait`
/// waits for this report. The broker records it only for a deleted stack: a
/// stack that left by a target or label change gets 409, and a broker older
/// than this report gets 404. Both are normal, so they log at debug level
/// only. Any other error logs a warning. The agent never stops on it.
pub async fn report_stack_removal(
    client: &BrokkrClient,
    agent: &Agent,
    stack_id: Uuid,
    outcome: Result<(), String>,
) {
    let (succeeded, message) = match outcome {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e)),
    };
    match client
        .report_stack_removal(agent.id, stack_id, succeeded, message)
        .await
    {
        Ok(()) => info!(%stack_id, succeeded, "reported the removal of the stack to the broker"),
        Err(e) if is_expected_removal_refusal(e.status().map(|s| s.as_u16())) => debug!(
            %stack_id,
            "the broker recorded no removal report (the stack is not deleted, or the broker is older): {}",
            e
        ),
        Err(e) => warn!(%stack_id, "could not report the removal of the stack: {}", e),
    }
}

/// 404 (a broker without the removal report) and 409 (the stack is not
/// deleted) are expected answers to a removal report.
fn is_expected_removal_refusal(status: Option<u16>) -> bool {
    matches!(status, Some(404) | Some(409))
}

/// The ids of the deployment objects this agent serves now: the latest
/// object of each stack the broker associates with it, deployed or not
/// (`GET /agents/{id}/target-state?mode=full`). This is the set the health
/// tick checks (BROKKR-T-0386). The incremental list cannot serve: an object
/// leaves it once this agent reported it deployed, so a set built from it was
/// empty again before the health tick.
pub async fn fetch_served_deployment_object_ids(
    client: &BrokkrClient,
    agent: &Agent,
) -> Result<Vec<Uuid>, Box<dyn std::error::Error>> {
    let rv = client
        .api()
        .get_target_state()
        .id(agent.id)
        .mode("full")
        .send()
        .await
        .map_err(|e| {
            boxed(
                "Failed to fetch the agent's served objects",
                BrokkrError::from(e),
            )
        })?;
    let objects: Vec<DeploymentObject> = convert(rv.into_inner())?;
    Ok(objects.into_iter().map(|o| o.id).collect())
}

/// Fetches deployment objects to apply from the broker's target-state view.
pub async fn fetch_and_process_deployment_objects(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
) -> Result<Vec<DeploymentObject>, Box<dyn std::error::Error>> {
    debug!(
        "Fetching target-state deployment objects for agent {}",
        agent.name
    );

    let start = Instant::now();
    let result = client.api().get_target_state().id(agent.id).send().await;
    let duration = start.elapsed().as_secs_f64();

    match result {
        Ok(rv) => {
            let objects: Vec<DeploymentObject> = convert(rv.into_inner()).map_err(|e| {
                error!("Failed to convert deployment objects: {}", e);
                metrics::poll_requests_total()
                    .with_label_values(&["error"])
                    .inc();
                metrics::poll_duration_seconds()
                    .with_label_values(&[])
                    .observe(duration);
                Box::new(e) as Box<dyn std::error::Error>
            })?;
            info!(
                "Successfully fetched {} deployment objects for agent {}",
                objects.len(),
                agent.name
            );
            metrics::poll_requests_total()
                .with_label_values(&["success"])
                .inc();
            metrics::poll_duration_seconds()
                .with_label_values(&[])
                .observe(duration);
            Ok(objects)
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!("Failed to fetch deployment objects: {}", wrapped);
            metrics::poll_requests_total()
                .with_label_values(&["error"])
                .inc();
            metrics::poll_duration_seconds()
                .with_label_values(&[])
                .observe(duration);
            Err(boxed("Failed to fetch deployment objects", wrapped))
        }
    }
}

/// Sends a success event to the broker for the given deployment object.
pub async fn send_success_event(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
    deployment_object_id: Uuid,
    message: Option<String>,
    ws_uplink: Option<&WsUplink>,
) -> Result<(), Box<dyn std::error::Error>> {
    debug!(
        "Sending success event for deployment {} for agent {}",
        deployment_object_id, agent.name
    );

    let event = NewAgentEvent {
        agent_id: agent.id,
        deployment_object_id,
        event_type: "DEPLOY".to_string(),
        status: "SUCCESS".to_string(),
        message,
    };

    // Prefer WS when the channel is up. Broker's reader_task dispatches
    // the same DAL write the REST handler would do (see WS-05 in
    // BROKKR-A-0008).
    if try_ws_send(ws_uplink, || synth_agent_event(&event)) {
        debug!(
            "Sent success event for deployment {} via WS",
            deployment_object_id
        );
        return Ok(());
    }

    let sdk_event: brokkr_client::types::NewAgentEvent = convert(event).map_err(|e| {
        error!("Failed to convert NewAgentEvent: {}", e);
        Box::new(e) as Box<dyn std::error::Error>
    })?;

    match client
        .api()
        .create_event()
        .id(agent.id)
        .body(sdk_event)
        .send()
        .await
    {
        Ok(_) => {
            info!(
                "Successfully reported deployment success for object {}",
                deployment_object_id
            );
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!("Failed to send success event: {}", wrapped);
            Err(boxed("Failed to send success event", wrapped))
        }
    }
}

/// Sends a failure event to the broker for the given deployment object.
pub async fn send_failure_event(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
    deployment_object_id: Uuid,
    error_message: String,
    ws_uplink: Option<&WsUplink>,
) -> Result<(), Box<dyn std::error::Error>> {
    debug!(
        "Sending failure event for deployment {} for agent {}",
        deployment_object_id, agent.name
    );

    let event = NewAgentEvent {
        agent_id: agent.id,
        deployment_object_id,
        event_type: "DEPLOY".to_string(),
        status: "FAILURE".to_string(),
        message: Some(error_message),
    };

    if try_ws_send(ws_uplink, || synth_agent_event(&event)) {
        debug!(
            "Sent failure event for deployment {} via WS",
            deployment_object_id
        );
        return Ok(());
    }

    let sdk_event: brokkr_client::types::NewAgentEvent = convert(event).map_err(|e| {
        error!("Failed to convert NewAgentEvent: {}", e);
        Box::new(e) as Box<dyn std::error::Error>
    })?;

    match client
        .api()
        .create_event()
        .id(agent.id)
        .body(sdk_event)
        .send()
        .await
    {
        Ok(_) => {
            info!(
                "Successfully reported deployment failure for object {}",
                deployment_object_id
            );
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!(
                "Failed to send failure event for deployment {}: {}",
                deployment_object_id, wrapped
            );
            Err(boxed("Failed to send failure event", wrapped))
        }
    }
}

/// Sends a heartbeat to the broker for the given agent.
///
/// `k8s_reachable` / `k8s_api_latency_ms` carry the agent's self-reported
/// Kubernetes API connectivity (BROKKR-T-0227). They are optional: when the
/// agent could not probe its cluster, pass `None` and the fields are omitted
/// from the report (the broker leaves the columns untouched / NULL).
pub async fn send_heartbeat(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
    ws_uplink: Option<&WsUplink>,
    k8s_reachable: Option<bool>,
    k8s_api_latency_ms: Option<i32>,
) -> Result<(), Box<dyn std::error::Error>> {
    if try_ws_send(ws_uplink, || {
        WsMessage::Heartbeat(Heartbeat {
            agent_id: agent.id,
            sent_at: Utc::now(),
            k8s_reachable,
            k8s_api_latency_ms,
        })
    }) {
        trace!("Heartbeat sent via WS for agent {}", agent.name);
        metrics::heartbeat_sent_total().inc();
        metrics::last_successful_poll_timestamp().set(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        );
        return Ok(());
    }

    let report = brokkr_client::types::HeartbeatReport {
        k8s_reachable,
        k8s_api_latency_ms,
    };
    match client
        .api()
        .record_heartbeat()
        .id(agent.id)
        .body(report)
        .send()
        .await
    {
        Ok(_) => {
            trace!("Heartbeat sent successfully for agent {}", agent.name);
            metrics::heartbeat_sent_total().inc();
            metrics::last_successful_poll_timestamp().set(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64(),
            );
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            metrics::heartbeat_sent_total().inc();
            if status_u16(&wrapped) == Some(401) {
                error!("Heartbeat unauthorized for agent {}", agent.name);
                Err("Unauthorized: Invalid agent PAK".into())
            } else {
                error!("Heartbeat failed for agent {}: {}", agent.name, wrapped);
                Err(boxed("Heartbeat failed", wrapped))
            }
        }
    }
}

/// Sends health status updates for deployment objects to the broker.
pub async fn send_health_status(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
    health_updates: Vec<DeploymentObjectHealthUpdate>,
    ws_uplink: Option<&WsUplink>,
) -> Result<(), Box<dyn std::error::Error>> {
    if health_updates.is_empty() {
        return Ok(());
    }

    debug!(
        "Sending health status update for {} deployment objects for agent {}",
        health_updates.len(),
        agent.name
    );

    // Try WS first — one frame per deployment-object update. If the lane
    // can absorb the whole batch we're done; otherwise fall through to
    // the REST batch endpoint with the full set.
    if let Some(uplink) = ws_uplink
        && uplink.is_up()
    {
        let now = Utc::now();
        let all_ok = health_updates.iter().all(|u| {
            let summary_json = u
                .summary
                .as_ref()
                .and_then(|s| serde_json::to_string(s).ok());
            let msg = WsMessage::AgentHealth(DeploymentHealth {
                id: Uuid::nil(), // server assigns
                agent_id: agent.id,
                deployment_object_id: u.id,
                status: u.status.to_string(),
                summary: summary_json,
                checked_at: u.checked_at,
                created_at: now,
                updated_at: now,
            });
            uplink.try_send(msg).is_ok()
        });
        if all_ok {
            debug!(
                "Sent {} health updates via WS for agent {}",
                health_updates.len(),
                agent.name
            );
            return Ok(());
        }
        warn!("WS health-update lane back-pressured; falling back to REST batch");
    }

    let update = HealthStatusUpdate {
        deployment_objects: health_updates,
    };
    let count = update.deployment_objects.len();
    let sdk_update: brokkr_client::types::HealthStatusUpdate = convert(update).map_err(|e| {
        error!("Failed to convert HealthStatusUpdate: {}", e);
        Box::new(e) as Box<dyn std::error::Error>
    })?;

    match client
        .api()
        .update_health_status()
        .id(agent.id)
        .body(sdk_update)
        .send()
        .await
    {
        Ok(_) => {
            debug!(
                "Successfully sent health status for {} deployment objects",
                count
            );
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            if status_u16(&wrapped) == Some(401) {
                error!("Health status update unauthorized for agent {}", agent.name);
                Err("Unauthorized: Invalid agent PAK".into())
            } else {
                error!(
                    "Health status update failed for agent {}: {}",
                    agent.name, wrapped
                );
                Err(boxed("Health status update failed", wrapped))
            }
        }
    }
}

/// Fetches pending diagnostic requests for the agent.
pub async fn fetch_pending_diagnostics(
    _config: &Settings,
    client: &BrokkrClient,
    agent: &Agent,
) -> Result<Vec<DiagnosticRequest>, Box<dyn std::error::Error>> {
    debug!("Fetching pending diagnostics for agent {}", agent.name);

    match client
        .api()
        .get_pending_diagnostics()
        .id(agent.id)
        .send()
        .await
    {
        Ok(rv) => {
            let requests: Vec<DiagnosticRequest> = convert(rv.into_inner()).map_err(|e| {
                error!("Failed to convert diagnostic requests: {}", e);
                Box::new(e) as Box<dyn std::error::Error>
            })?;
            if !requests.is_empty() {
                debug!(
                    "Found {} pending diagnostic requests for agent {}",
                    requests.len(),
                    agent.name
                );
            }
            Ok(requests)
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!("Failed to fetch pending diagnostics: {}", wrapped);
            Err(boxed("Failed to fetch pending diagnostics", wrapped))
        }
    }
}

/// Claims a diagnostic request for processing.
/// Fetches a single deployment object by id. Used by the diagnostics loop to
/// derive the namespaces to search from the object's manifests
/// (BROKKR-T-0190).
pub async fn fetch_deployment_object(
    client: &BrokkrClient,
    deployment_object_id: Uuid,
) -> Result<DeploymentObject, Box<dyn std::error::Error>> {
    debug!("Fetching deployment object {}", deployment_object_id);

    match client
        .api()
        .get_deployment_object()
        .id(deployment_object_id)
        .send()
        .await
    {
        Ok(rv) => {
            let object: DeploymentObject = convert(rv.into_inner()).map_err(|e| {
                error!("Failed to convert deployment object: {}", e);
                Box::new(e) as Box<dyn std::error::Error>
            })?;
            Ok(object)
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!(
                "Failed to fetch deployment object {}: {}",
                deployment_object_id, wrapped
            );
            Err(Box::new(wrapped))
        }
    }
}

pub async fn claim_diagnostic_request(
    _config: &Settings,
    client: &BrokkrClient,
    request_id: Uuid,
) -> Result<DiagnosticRequest, Box<dyn std::error::Error>> {
    debug!("Claiming diagnostic request {}", request_id);

    match client.api().claim_diagnostic().id(request_id).send().await {
        Ok(rv) => {
            let request: DiagnosticRequest = convert(rv.into_inner()).map_err(|e| {
                error!("Failed to convert claimed diagnostic request: {}", e);
                Box::new(e) as Box<dyn std::error::Error>
            })?;
            info!("Successfully claimed diagnostic request {}", request_id);
            Ok(request)
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            if status_u16(&wrapped) == Some(409) {
                warn!(
                    "Diagnostic request {} already claimed or completed",
                    request_id
                );
                Err(format!("Diagnostic request {request_id} already claimed or completed").into())
            } else {
                error!(
                    "Failed to claim diagnostic request {}: {}",
                    request_id, wrapped
                );
                Err(boxed("Failed to claim diagnostic request", wrapped))
            }
        }
    }
}

/// Submits diagnostic results for a request.
pub async fn submit_diagnostic_result(
    _config: &Settings,
    client: &BrokkrClient,
    request_id: Uuid,
    result: SubmitDiagnosticResult,
) -> Result<(), Box<dyn std::error::Error>> {
    debug!("Submitting diagnostic result for request {}", request_id);

    let sdk_result: brokkr_client::types::SubmitDiagnosticResult =
        convert(result).map_err(|e| {
            error!("Failed to convert SubmitDiagnosticResult: {}", e);
            Box::new(e) as Box<dyn std::error::Error>
        })?;

    match client
        .api()
        .submit_diagnostic_result()
        .id(request_id)
        .body(sdk_result)
        .send()
        .await
    {
        Ok(_) => {
            info!(
                "Successfully submitted diagnostic result for request {}",
                request_id
            );
            Ok(())
        }
        Err(raw) => {
            let wrapped = BrokkrError::from(raw);
            error!(
                "Failed to submit diagnostic result for request {}: {}",
                request_id, wrapped
            );
            Err(boxed("Failed to submit diagnostic result", wrapped))
        }
    }
}

#[cfg(test)]
mod identity_tests {
    use super::check_identity;

    #[test]
    fn unset_values_use_the_record() {
        assert!(check_identity("", "", "edge-1", "us-east-1").is_ok());
        assert!(check_identity("DEFAULT", "DEFAULT", "edge-1", "us-east-1").is_ok());
        assert!(check_identity("  ", "DEFAULT", "edge-1", "us-east-1").is_ok());
    }

    #[test]
    fn equal_values_pass() {
        assert!(check_identity("edge-1", "us-east-1", "edge-1", "us-east-1").is_ok());
        assert!(check_identity("edge-1", "", "edge-1", "us-east-1").is_ok());
    }

    #[test]
    fn a_different_name_names_the_field_both_values_and_the_fix() {
        let err = check_identity("edge-2", "us-east-1", "edge-1", "us-east-1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("name \"edge-1\""), "{err}");
        assert!(err.contains("says \"edge-2\""), "{err}");
        assert!(err.contains("broker.agentName"), "{err}");
        assert!(err.contains("BROKKR__AGENT__AGENT_NAME"), "{err}");
    }

    #[test]
    fn a_different_cluster_names_the_cluster() {
        let err = check_identity("edge-1", "eu-west-1", "edge-1", "us-east-1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("cluster \"us-east-1\""), "{err}");
        assert!(err.contains("broker.clusterName"), "{err}");
    }
}

#[cfg(test)]
mod removal_report_tests {
    use super::is_expected_removal_refusal;

    #[test]
    fn an_old_broker_or_a_stack_that_is_not_deleted_is_expected() {
        assert!(is_expected_removal_refusal(Some(404)));
        assert!(is_expected_removal_refusal(Some(409)));
    }

    #[test]
    fn other_answers_are_not_expected() {
        assert!(!is_expected_removal_refusal(Some(403)));
        assert!(!is_expected_removal_refusal(Some(500)));
        assert!(!is_expected_removal_refusal(None));
    }
}
