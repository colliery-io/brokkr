/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Deployment health API endpoints.
//!
//! This module provides routes and handlers for managing deployment health status,
//! including endpoints for agents to report health and for operators to query health.

use crate::api::v1::error::{ApiError, ErrorResponse};
use crate::api::v1::middleware::AuthPayload;
use crate::dal::DAL;
use axum::http::StatusCode;
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::{get, patch},
};
use brokkr_models::models::deployment_health::{
    DeploymentHealth, HealthSummary, NewDeploymentHealth,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};
use uuid::Uuid;

/// Creates and returns the router for health-related endpoints.
pub fn routes() -> Router<DAL> {
    info!("Setting up health routes");
    Router::new()
        .route("/agents/:id/health-status", patch(update_health_status))
        .route("/deployment-objects/:id/health", get(get_deployment_health))
        .route("/stacks/:id/health", get(get_stack_health))
}

/// Request body for updating health status from an agent.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct HealthStatusUpdate {
    /// List of deployment object health updates.
    pub deployment_objects: Vec<DeploymentObjectHealthUpdate>,
}

/// Health update for a single deployment object.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeploymentObjectHealthUpdate {
    /// The deployment object ID.
    pub id: Uuid,
    /// Health status: healthy, degraded, failing, or unknown.
    pub status: String,
    /// Structured health summary.
    pub summary: Option<HealthSummary>,
    /// When the health was checked.
    pub checked_at: DateTime<Utc>,
}

/// Response for deployment object health query.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeploymentHealthResponse {
    /// The deployment object ID.
    pub deployment_object_id: Uuid,
    /// List of health records from different agents.
    pub health_records: Vec<DeploymentHealth>,
    /// Overall status (worst status across all agents).
    pub overall_status: String,
}

/// Response for stack health query.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct StackHealthResponse {
    /// The stack ID.
    pub stack_id: Uuid,
    /// Overall status for the stack.
    pub overall_status: String,
    /// Health per deployment object.
    pub deployment_objects: Vec<DeploymentObjectHealthSummary>,
    /// The agents that have the stack (by target, label or annotation) and
    /// have no report on its latest revision yet (BROKKR-T-0422). A client
    /// that waits for the stack to be healthy waits for these too.
    #[serde(default)]
    pub pending_agents: Vec<PendingAgent>,
}

/// An agent that has a stack and has not reported on its latest revision.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PendingAgent {
    /// The agent.
    pub agent_id: Uuid,
    /// The name of the agent.
    pub name: String,
    /// The status of the agent: ACTIVE or INACTIVE. An INACTIVE agent
    /// applies nothing, so it does not report.
    pub status: String,
}

/// Summary of health for a deployment object within a stack.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeploymentObjectHealthSummary {
    /// The deployment object ID.
    pub id: Uuid,
    /// Overall status for this deployment object.
    pub status: String,
    /// Number of agents reporting healthy.
    pub healthy_agents: usize,
    /// Number of agents reporting degraded.
    pub degraded_agents: usize,
    /// Number of agents reporting failing.
    pub failing_agents: usize,
    /// The report of each agent, by agent id (BROKKR-T-0379). This is how a
    /// generator learns which clusters have its stack.
    #[serde(default)]
    pub agents: Vec<AgentHealthReport>,
}

/// One agent's latest report on a deployment object.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AgentHealthReport {
    /// The agent that reported.
    pub agent_id: Uuid,
    /// healthy, degraded, failing or unknown.
    pub status: String,
    /// When the agent checked.
    pub checked_at: DateTime<Utc>,
}

/// Updates health status for deployment objects from an agent.
///
/// # Authorization
/// Requires matching agent ID.
#[utoipa::path(
    patch,
    path = "/agents/{id}/health-status",
    tag = "health",
    params(
        ("id" = Uuid, Path, description = "ID of the agent reporting health"),
    ),
    request_body = HealthStatusUpdate,
    responses(
        (status = 200, description = "Successfully updated health status"),
        (status = 403, description = "Forbidden - PAK does not have required rights", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("agent_pak" = []))
)]
async fn update_health_status(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(agent_id): Path<Uuid>,
    Json(update): Json<HealthStatusUpdate>,
) -> Result<StatusCode, ApiError> {
    info!(
        "Handling health status update from agent {} for {} deployment objects",
        agent_id,
        update.deployment_objects.len()
    );

    if auth_payload.agent != Some(agent_id) && !auth_payload.admin {
        warn!(
            "Unauthorized attempt to update health status for agent {}",
            agent_id
        );
        return Err(ApiError::forbidden(
            "agent_pak_mismatch",
            "agent PAK does not match the agent ID",
        ));
    }

    // Reject an invalid record rather than silently dropping it (the agent
    // never learned its report was discarded under the old filter_map(.ok())).
    let health_records: Vec<NewDeploymentHealth> = update
        .deployment_objects
        .into_iter()
        .map(|update| {
            let summary_json = update.summary.and_then(|s| serde_json::to_string(&s).ok());

            NewDeploymentHealth::new(
                agent_id,
                update.id,
                update.status,
                summary_json,
                update.checked_at,
            )
            .map_err(|e| ApiError::unprocessable("invalid_health_record", e))
        })
        .collect::<Result<Vec<_>, _>>()?;

    // A report on an object the agent does not serve, or on a deleted object,
    // is dropped (BROKKR-T-0394).
    let sent = health_records.len();
    let health_records = dal
        .deployment_health()
        .retain_served(health_records)
        .map_err(|e| {
            ApiError::from_diesel(
                e,
                format!("failed to check health status for agent {agent_id}"),
            )
        })?;
    if health_records.len() < sent {
        info!(
            "Dropped {} health records of agent {} for objects it does not serve",
            sent - health_records.len(),
            agent_id
        );
    }

    if health_records.is_empty() {
        return Ok(StatusCode::OK);
    }

    let count = dal
        .deployment_health()
        .upsert_batch(&health_records)
        .map_err(|e| {
            ApiError::from_diesel(
                e,
                format!("failed to update health status for agent {agent_id}"),
            )
        })?;

    info!(
        "Successfully updated {} health records for agent {}",
        count, agent_id
    );
    Ok(StatusCode::OK)
}

/// Gets health status for a specific deployment object.
///
/// # Authorization
/// Requires admin privileges.
#[utoipa::path(
    get,
    path = "/deployment-objects/{id}/health",
    tag = "health",
    params(
        ("id" = Uuid, Path, description = "ID of the deployment object"),
    ),
    responses(
        (status = 200, description = "Successfully retrieved health", body = DeploymentHealthResponse),
        (status = 403, description = "Forbidden - PAK does not have required rights", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []))
)]
async fn get_deployment_health(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(deployment_object_id): Path<Uuid>,
) -> Result<Json<DeploymentHealthResponse>, ApiError> {
    info!(
        "Handling request to get health for deployment object {}",
        deployment_object_id
    );

    if !auth_payload.admin {
        warn!("Unauthorized attempt to get deployment health");
        return Err(ApiError::forbidden(
            "admin_required",
            "admin access required",
        ));
    }

    // A deleted object has no health to read: its records stay in the table
    // (BROKKR-T-0394).
    dal.deployment_objects()
        .get(deployment_object_id)
        .map_err(|e| {
            error!(
                "Failed to fetch deployment object {}: {:?}",
                deployment_object_id, e
            );
            ApiError::internal("failed to fetch deployment object")
        })?
        .ok_or_else(|| {
            ApiError::not_found("deployment_object_not_found", "deployment object not found")
        })?;

    let health_records = dal
        .deployment_health()
        .list_by_deployment_object(deployment_object_id)
        .map_err(|e| {
            error!(
                "Failed to get health for deployment object {}: {:?}",
                deployment_object_id, e
            );
            ApiError::internal("failed to get deployment health")
        })?;

    let overall_status = compute_overall_status(&health_records);

    Ok(Json(DeploymentHealthResponse {
        deployment_object_id,
        health_records,
        overall_status,
    }))
}

/// Gets health status for all deployment objects in a stack.
///
/// # Authorization
/// Requires admin privileges.
#[utoipa::path(
    get,
    path = "/stacks/{id}/health",
    tag = "health",
    params(
        ("id" = Uuid, Path, description = "ID of the stack"),
    ),
    responses(
        (status = 200, description = "Successfully retrieved stack health", body = StackHealthResponse),
        (status = 403, description = "Forbidden - not an admin, and not the generator that owns the stack", body = ErrorResponse),
        (status = 404, description = "Stack not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn get_stack_health(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(stack_id): Path<Uuid>,
) -> Result<Json<StackHealthResponse>, ApiError> {
    info!("Handling request to get health for stack {}", stack_id);

    // An admin, or the generator that owns the stack (BROKKR-T-0379): the same
    // rule as the stack's events and logs.
    let stack = crate::api::v1::stacks::fetch_owned_stack(&dal, &auth_payload, stack_id).await?;

    let health_records = dal
        .deployment_health()
        .list_by_stack(stack_id)
        .map_err(|e| {
            error!("Failed to get health for stack {}: {:?}", stack_id, e);
            ApiError::internal("failed to get stack health")
        })?;

    let mut deployment_health_map: std::collections::HashMap<Uuid, Vec<&DeploymentHealth>> =
        std::collections::HashMap::new();
    for record in &health_records {
        deployment_health_map
            .entry(record.deployment_object_id)
            .or_default()
            .push(record);
    }

    let deployment_objects: Vec<DeploymentObjectHealthSummary> = deployment_health_map
        .into_iter()
        .map(|(id, records)| {
            let healthy_agents = records.iter().filter(|r| r.status == "healthy").count();
            let degraded_agents = records.iter().filter(|r| r.status == "degraded").count();
            let failing_agents = records.iter().filter(|r| r.status == "failing").count();

            let status = if failing_agents > 0 {
                "failing".to_string()
            } else if degraded_agents > 0 {
                "degraded".to_string()
            } else if healthy_agents > 0 {
                "healthy".to_string()
            } else {
                "unknown".to_string()
            };

            let mut agents: Vec<AgentHealthReport> = records
                .iter()
                .map(|r| AgentHealthReport {
                    agent_id: r.agent_id,
                    status: r.status.clone(),
                    checked_at: r.checked_at,
                })
                .collect();
            agents.sort_by_key(|a| a.agent_id);

            DeploymentObjectHealthSummary {
                id,
                status,
                healthy_agents,
                degraded_agents,
                failing_agents,
                agents,
            }
        })
        .collect();

    let overall_status = if deployment_objects.iter().any(|d| d.status == "failing") {
        "failing".to_string()
    } else if deployment_objects.iter().any(|d| d.status == "degraded") {
        "degraded".to_string()
    } else if deployment_objects.iter().any(|d| d.status == "healthy") {
        "healthy".to_string()
    } else {
        "unknown".to_string()
    };

    let pending_agents = pending_agents(&dal, &stack, &health_records).map_err(|e| {
        error!(
            "Failed to get the pending agents of stack {}: {:?}",
            stack_id, e
        );
        ApiError::internal("failed to get stack health")
    })?;

    Ok(Json(StackHealthResponse {
        stack_id,
        overall_status,
        deployment_objects,
        pending_agents,
    }))
}

/// The agents that have the stack and no report on its latest revision
/// (BROKKR-T-0422). An agent has the stack by target, label or annotation
/// (`associations`), the same rule as the served pairs that filter the
/// records. Only agents registered with the stack's generator are named, so
/// a generator learns of no other agent.
fn pending_agents(
    dal: &DAL,
    stack: &brokkr_models::models::stacks::Stack,
    records: &[DeploymentHealth],
) -> Result<Vec<PendingAgent>, diesel::result::Error> {
    let Some(latest) = dal.deployment_objects().get_latest_for_stack(stack.id)? else {
        return Ok(Vec::new());
    };
    let reported: std::collections::HashSet<Uuid> = records
        .iter()
        .filter(|r| r.deployment_object_id == latest.id)
        .map(|r| r.agent_id)
        .collect();
    let has_stack: std::collections::HashSet<Uuid> = dal
        .stacks()
        .associations(None, Some(stack.id))?
        .into_iter()
        .map(|(agent_id, _)| agent_id)
        .collect();
    let mut pending: Vec<PendingAgent> = dal
        .agents()
        .list_for_generator(stack.generator_id)?
        .into_iter()
        .filter(|a| has_stack.contains(&a.id) && !reported.contains(&a.id))
        .map(|a| PendingAgent {
            agent_id: a.id,
            name: a.name,
            status: a.status,
        })
        .collect();
    pending.sort_by_key(|p| p.agent_id);
    Ok(pending)
}

/// Computes the overall status from a list of health records.
/// Returns the worst status: failing > degraded > healthy > unknown.
fn compute_overall_status(records: &[DeploymentHealth]) -> String {
    if records.iter().any(|r| r.status == "failing") {
        "failing".to_string()
    } else if records.iter().any(|r| r.status == "degraded") {
        "degraded".to_string()
    } else if records.iter().any(|r| r.status == "healthy") {
        "healthy".to_string()
    } else {
        "unknown".to_string()
    }
}
