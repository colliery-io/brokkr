/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Ergonomic wrapper around the progenitor-generated [`crate::Client`].
//!
//! The generated [`Client`] is a faithful 1:1 of the OpenAPI spec — every
//! operation is a per-call builder, auth is supplied via the underlying
//! `reqwest::Client`, and errors come back as `progenitor_client::Error<E>`.
//! That surface is correct but verbose. This module adds:
//!
//! - A single-credential constructor that injects the `Authorization` header
//!   on every request. Hides the fact that the spec declares three security
//!   schemes (`admin_pak`, `agent_pak`, `generator_pak`) — they all map to
//!   the same header and the broker disambiguates at runtime.
//! - A typed [`BrokkrError`] that wraps the generated error enum and exposes
//!   the `code` string from [`crate::types::ErrorResponse`] for pattern
//!   matching.
//! - A [`BrokkrClient::retry`] helper that re-invokes a fallible operation
//!   with exponential backoff on transient failures. Retry is opt-in —
//!   callers wrap individual ops they consider safe to retry.
//!
//! Pagination iterators are intentionally not provided: the v1 broker API
//! returns full collections without cursor tokens (per the audit). If
//! pagination is introduced later, add `Stream` adapters here.
//!
//! The module is intentionally small. If it grows past a few hundred lines,
//! that is a signal to push complexity back into the spec rather than the
//! wrapper.

use std::time::Duration;

use progenitor_client::Error as RawError;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};

use crate::Client;
use crate::types::{
    Agent, AgentGeneratorRegistration, AgentRegistrationBody, AuthResponse, CreateAgentRequest,
    CreateAgentResponse, CreateDeploymentObjectRequest, CreateGeneratorResponse,
    CreateWorkOrderRequest, DeploymentObject, ErrorResponse, Generator, K8sEventHistoryResponse,
    NewAgentLabel, NewAgentTarget, NewGenerator, NewStack, PodLogHistoryResponse, Stack,
    StackHealthResponse, StackRemovalRequest, StackRemovalResponse, WorkOrder, WorkOrderLog,
    WorkOrderTargeting, WsConnectionsResponse,
};
use chrono::{DateTime, Utc};
use std::path::Path;
use uuid::Uuid;

/// Top-level error returned by every wrapper method. Mirrors
/// [`progenitor_client::Error`] but specialises `E` to [`ErrorResponse`] so
/// callers can match on [`ErrorResponse::code`] directly.
#[derive(Debug)]
pub enum BrokkrError {
    /// A documented 4xx/5xx response body. Match on `.code` for stable
    /// machine-readable error categorisation (e.g. `agent_not_found`).
    Api(ErrorResponse, reqwest::StatusCode),
    /// Local or transport error (DNS, TLS, timeout, connection reset, etc).
    Transport(reqwest::Error),
    /// Server returned a response shape that did not match the spec. Usually
    /// a sign of spec drift; investigate with the raw bytes attached.
    UnexpectedResponse {
        status: Option<reqwest::StatusCode>,
        detail: String,
    },
    /// Request rejected before transmission (bad input).
    InvalidRequest(String),
}

impl BrokkrError {
    /// HTTP status, when known.
    pub fn status(&self) -> Option<reqwest::StatusCode> {
        match self {
            Self::Api(_, status) => Some(*status),
            Self::Transport(e) => e.status(),
            Self::UnexpectedResponse { status, .. } => *status,
            Self::InvalidRequest(_) => None,
        }
    }

    /// Stable, machine-readable error code from the wire response, if any.
    /// Pattern-match on this rather than the human-readable message.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Api(body, _) => Some(&body.code),
            _ => None,
        }
    }

    /// Whether this error is appropriate to retry. Mirrors
    /// [`progenitor_client::Error::is_retryable`]: transport errors and
    /// 408/429/502/503/504 responses qualify.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Api(_, status) => is_retryable_status(*status),
            Self::UnexpectedResponse {
                status: Some(status),
                ..
            } => is_retryable_status(*status),
            _ => false,
        }
    }
}

impl std::fmt::Display for BrokkrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(body, status) => {
                write!(f, "{} {}: {}", status.as_u16(), body.code, body.message)
            }
            Self::Transport(e) => write!(f, "transport error: {e}"),
            Self::UnexpectedResponse { status, detail } => match status {
                Some(s) => write!(f, "unexpected response ({}): {}", s.as_u16(), detail),
                None => write!(f, "unexpected response: {detail}"),
            },
            Self::InvalidRequest(msg) => write!(f, "invalid request: {msg}"),
        }
    }
}

impl std::error::Error for BrokkrError {}

impl From<RawError<ErrorResponse>> for BrokkrError {
    fn from(err: RawError<ErrorResponse>) -> Self {
        match err {
            RawError::ErrorResponse(rv) => {
                let status = rv.status();
                Self::Api(rv.into_inner(), status)
            }
            RawError::CommunicationError(e)
            | RawError::InvalidUpgrade(e)
            | RawError::ResponseBodyError(e) => Self::Transport(e),
            RawError::InvalidRequest(msg) => Self::InvalidRequest(msg),
            RawError::InvalidResponsePayload(bytes, e) => Self::UnexpectedResponse {
                status: None,
                detail: format!(
                    "payload deserialization failed: {e} ({} bytes)",
                    bytes.len()
                ),
            },
            RawError::UnexpectedResponse(resp) => Self::UnexpectedResponse {
                status: Some(resp.status()),
                detail: "response not described in OpenAPI spec".to_string(),
            },
            RawError::Custom(s) => Self::InvalidRequest(s),
        }
    }
}

fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 502 | 503 | 504)
}

/// The version prefix of the broker API.
const API_PREFIX: &str = "/api/v1";

/// Return the broker URL with the `/api/v1` prefix that the API needs.
///
/// Give the broker root (`https://broker.example.com`) or a URL that already
/// ends in `/api/v1`. A trailing slash is optional. The function adds the
/// prefix when it is absent and never adds it twice. The CLI and the Python
/// and TypeScript SDKs use the same rule.
pub fn normalize_base_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.ends_with(API_PREFIX) {
        trimmed.to_string()
    } else {
        format!("{trimmed}{API_PREFIX}")
    }
}

/// Builder for [`BrokkrClient`]. Use [`BrokkrClient::builder`] to start.
#[derive(Debug)]
pub struct BrokkrClientBuilder {
    base_url: String,
    token: Option<String>,
    request_timeout: Duration,
    connect_timeout: Duration,
    max_retries: u32,
    initial_backoff: Duration,
}

impl BrokkrClientBuilder {
    fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            token: None,
            request_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_retries: 3,
            initial_backoff: Duration::from_millis(200),
        }
    }

    /// PAK credential (admin, agent, or generator). The wrapper sends this as
    /// the `Authorization` header on every request; the broker inspects the
    /// PAK prefix to determine which security scheme applies.
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// Total per-request timeout. Default: 30 seconds.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// TCP connect timeout. Default: 10 seconds.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Maximum retry attempts for [`BrokkrClient::retry`]. Default: 3.
    /// A value of 0 disables retry; the first attempt always runs.
    pub fn max_retries(mut self, max: u32) -> Self {
        self.max_retries = max;
        self
    }

    /// Initial backoff between retry attempts. Doubles on each subsequent
    /// failure (capped at 10s). Default: 200ms.
    pub fn initial_backoff(mut self, initial: Duration) -> Self {
        self.initial_backoff = initial;
        self
    }

    pub fn build(self) -> Result<BrokkrClient, BrokkrError> {
        let mut headers = HeaderMap::new();
        if let Some(token) = &self.token {
            let value = HeaderValue::from_str(token).map_err(|e| {
                BrokkrError::InvalidRequest(format!("invalid token header value: {e}"))
            })?;
            headers.insert(AUTHORIZATION, value);
        }

        let reqwest_client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(self.connect_timeout)
            .timeout(self.request_timeout)
            .build()
            .map_err(BrokkrError::Transport)?;

        let base_url = normalize_base_url(&self.base_url);
        let inner = Client::new_with_client(&base_url, reqwest_client);
        Ok(BrokkrClient {
            inner,
            max_retries: self.max_retries,
            initial_backoff: self.initial_backoff,
        })
    }
}

/// Ergonomic client for the Brokkr broker API.
///
/// Construct via [`BrokkrClient::builder`]. The wrapper holds a configured
/// [`Client`] (the generated low-level client) and a retry policy. Access the
/// generated builders through [`BrokkrClient::api`].
#[derive(Debug, Clone)]
pub struct BrokkrClient {
    inner: Client,
    max_retries: u32,
    initial_backoff: Duration,
}

impl BrokkrClient {
    /// Start building a client. `base_url` is the broker root
    /// (`https://broker.example.com`) or a URL that ends in `/api/v1`. The
    /// builder adds `/api/v1` when it is absent (see [`normalize_base_url`]).
    pub fn builder(base_url: impl Into<String>) -> BrokkrClientBuilder {
        BrokkrClientBuilder::new(base_url)
    }

    /// Access the underlying generated client. Every spec operation is
    /// available as a builder method on it: e.g.
    /// `client.api().list_agents().send().await`.
    pub fn api(&self) -> &Client {
        &self.inner
    }

    // -------------------------------------------------------------------
    // Ergonomic methods for the internal-WS-channel surface
    // (BROKKR-I-0019). These wrap the generated builders so callers can
    // skip the `.api().<op>().<param>().<param>().send().await` chain
    // for the most common cases. The retention metadata is part of the
    // typed response — callers should surface it (or at least not hide
    // it) per ADR-0008 / project_log_retention_stance.
    // -------------------------------------------------------------------

    /// Paginated kube-event history for a stack, scoped to the 6h
    /// retention window. The response carries the `retention` block —
    /// surface it in any UI built on this SDK so users aren't surprised
    /// by missing rows.
    pub async fn list_telemetry_events(
        &self,
        stack_id: Uuid,
        since: Option<DateTime<Utc>>,
        limit: Option<i64>,
    ) -> Result<K8sEventHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_telemetry_events().id(stack_id);
        if let Some(since) = since {
            req = req.since(since);
        }
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        let resp = req.send().await?;
        Ok(resp.into_inner())
    }

    /// Paginated pod-log history for a stack within the 6h retention
    /// window. See [`Self::list_telemetry_events`] for retention
    /// semantics — same response shape modulo the row type.
    pub async fn list_telemetry_logs(
        &self,
        stack_id: Uuid,
        since: Option<DateTime<Utc>>,
        limit: Option<i64>,
    ) -> Result<PodLogHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_telemetry_logs().id(stack_id);
        if let Some(since) = since {
            req = req.since(since);
        }
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        let resp = req.send().await?;
        Ok(resp.into_inner())
    }

    /// Snapshot of currently-connected agents on the internal WS
    /// channel (admin-only). Useful for fleet diagnostics — for
    /// continuous monitoring prefer scraping the
    /// `brokkr_ws_connected_agents` Prometheus gauge.
    pub async fn list_ws_connections(&self) -> Result<WsConnectionsResponse, BrokkrError> {
        let resp = self.inner.list_ws_connections().send().await?;
        Ok(resp.into_inner())
    }

    // -------------------------------------------------------------------
    // Manifest submission helpers (BROKKR-I-0021). The control-plane
    // friction is taking a folder of Kubernetes manifests and getting it
    // submitted as a stack's desired state. These read the folder,
    // concatenate it into one multi-document YAML stream, validate it, and
    // submit — so callers hand over a directory, not a hand-built blob.
    // "1 stack = 1 rendered bundle"; the latest deployment object is the
    // stack's desired state, and the agent reconciles + prunes.
    // -------------------------------------------------------------------

    /// Read a folder (or file/list of files) of `*.yaml`/`*.yml` manifests,
    /// concatenate them into one multi-document stream, validate that each
    /// document parses and carries `apiVersion`+`kind`, and submit it as a
    /// new deployment object on an existing stack.
    ///
    /// Files in a directory are concatenated in sorted-name order. Ordering
    /// is forgiving: the agent front-loads `Namespace`/`CustomResourceDefinition`
    /// objects during apply.
    pub async fn submit_manifests(
        &self,
        stack_id: Uuid,
        path: impl AsRef<Path>,
    ) -> Result<DeploymentObject, BrokkrError> {
        let yaml_content = read_manifests(path.as_ref())?;
        let resp = self
            .inner
            .create_deployment_object()
            .id(stack_id)
            .body(CreateDeploymentObjectRequest {
                yaml_content,
                is_deletion_marker: Some(false),
            })
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// Idempotently make a folder of manifests the desired state of the stack
    /// named `stack_name`, creating the stack if it does not exist and
    /// applying any `targeting` labels (for fan-out). A new revision is
    /// submitted only when the bundle differs from the stack's current latest
    /// deployment object, so this drops straight into a reconcile loop.
    ///
    /// Requires a generator PAK: the new stack is owned by that generator. An
    /// admin PAK has no generator of its own, so it must name the owner with
    /// [`Self::apply_for_generator`].
    pub async fn apply(
        &self,
        stack_name: &str,
        path: impl AsRef<Path>,
        targeting: &[String],
    ) -> Result<ApplyOutcome, BrokkrError> {
        self.apply_inner(None, stack_name, path.as_ref(), targeting)
            .await
    }

    /// [`Self::apply`] on behalf of a generator. `generator` is the name or
    /// the id of the generator that owns the stack.
    ///
    /// This is the admin form: an admin PAK can apply for any generator. With
    /// a generator PAK, `generator` must be that PAK's own generator; a generator
    /// cannot apply for another generator.
    pub async fn apply_for_generator(
        &self,
        generator: &str,
        stack_name: &str,
        path: impl AsRef<Path>,
        targeting: &[String],
    ) -> Result<ApplyOutcome, BrokkrError> {
        self.apply_inner(Some(generator), stack_name, path.as_ref(), targeting)
            .await
    }

    /// The generator that owns the stack an apply is about to touch.
    ///
    /// A generator PAK owns its own generator; `wanted`, if given, must be
    /// that generator's name or id. An admin PAK owns nothing, so `wanted` is
    /// required and is looked up by id first, then by name.
    async fn resolve_apply_generator(&self, wanted: Option<&str>) -> Result<Uuid, BrokkrError> {
        let auth = self.inner.verify_pak().send().await?.into_inner();
        if let Some(own) = auth.generator {
            let own = Uuid::parse_str(&own).map_err(|e| BrokkrError::UnexpectedResponse {
                status: None,
                detail: format!("auth response generator id is not a UUID: {e}"),
            })?;
            return match wanted {
                None => Ok(own),
                Some(w) if w.eq_ignore_ascii_case(&own.to_string()) => Ok(own),
                Some(w) => {
                    let me = self
                        .inner
                        .get_generator()
                        .id(own)
                        .send()
                        .await?
                        .into_inner();
                    if me.name == w {
                        Ok(own)
                    } else {
                        Err(BrokkrError::InvalidRequest(format!(
                            "this PAK belongs to generator \"{}\"; it cannot apply for \"{w}\"",
                            me.name
                        )))
                    }
                }
            };
        }
        if !auth.admin {
            return Err(BrokkrError::InvalidRequest(
                "apply requires a generator PAK or an admin PAK".to_string(),
            ));
        }
        let wanted = wanted.ok_or_else(|| {
            BrokkrError::InvalidRequest(
                "apply with an admin PAK needs the generator that owns the stack: give its \
                 name or id as `generator` (`--generator` in the brokkr CLI)"
                    .to_string(),
            )
        })?;
        self.find_generator(wanted).await
    }

    /// Look a generator up by id, then by name. Admin only (listing is).
    async fn find_generator(&self, wanted: &str) -> Result<Uuid, BrokkrError> {
        if let Ok(id) = Uuid::parse_str(wanted) {
            return match self.inner.get_generator().id(id).send().await {
                Ok(g) => Ok(g.into_inner().id),
                Err(e) => {
                    let err = BrokkrError::from(e);
                    if err.status() == Some(reqwest::StatusCode::NOT_FOUND) {
                        Err(BrokkrError::InvalidRequest(format!(
                            "no generator with id {id}"
                        )))
                    } else {
                        Err(err)
                    }
                }
            };
        }
        let generators = self.inner.list_generators().send().await?.into_inner();
        let ids: Vec<Uuid> = generators
            .iter()
            .filter(|g| g.name == wanted)
            .map(|g| g.id)
            .collect();
        match ids.as_slice() {
            [] => Err(BrokkrError::InvalidRequest(format!(
                "no generator named \"{wanted}\""
            ))),
            [id] => Ok(*id),
            _ => Err(ambiguous_name("generator", wanted, &ids)),
        }
    }

    async fn apply_inner(
        &self,
        generator: Option<&str>,
        stack_name: &str,
        path: &Path,
        targeting: &[String],
    ) -> Result<ApplyOutcome, BrokkrError> {
        let yaml_content = read_manifests(path)?;
        let checksum = sha256_hex(&yaml_content);

        let generator_id = self.resolve_apply_generator(generator).await?;

        // Find-or-create the stack by name.
        let stacks: Vec<Stack> = self.inner.list_stacks().send().await?.into_inner();
        // Stack names are unique broker-wide. A generator PAK only sees its
        // own stacks; an admin sees every stack, so check the owner.
        let stack = match stacks.into_iter().find(|s| s.name == stack_name) {
            Some(s) if s.generator_id != generator_id => {
                return Err(BrokkrError::InvalidRequest(format!(
                    "stack \"{stack_name}\" belongs to another generator"
                )));
            }
            Some(s) => s,
            None => self
                .inner
                .create_stack()
                .body(NewStack {
                    name: stack_name.to_string(),
                    generator_id,
                    description: None,
                })
                .send()
                .await?
                .into_inner(),
        };

        // Apply targeting labels; a label that already exists is not an error.
        for label in targeting {
            if let Err(e) = self
                .inner
                .stacks_add_label()
                .id(stack.id)
                .body(label.clone())
                .send()
                .await
            {
                let err = BrokkrError::from(e);
                if err.status() != Some(reqwest::StatusCode::CONFLICT) {
                    return Err(err);
                }
            }
        }

        // Idempotency: skip submission when the latest bundle already matches.
        let objects: Vec<DeploymentObject> = self
            .inner
            .list_deployment_objects()
            .id(stack.id)
            .send()
            .await?
            .into_inner();
        let had_prior = !objects.is_empty();
        let already_current = objects
            .iter()
            .max_by_key(|o| o.sequence_id)
            .map(|latest| latest.yaml_checksum == checksum)
            .unwrap_or(false);
        if already_current {
            return Ok(ApplyOutcome::Unchanged);
        }

        let object = self
            .inner
            .create_deployment_object()
            .id(stack.id)
            .body(CreateDeploymentObjectRequest {
                yaml_content,
                is_deletion_marker: Some(false),
            })
            .send()
            .await?
            .into_inner();

        Ok(if had_prior {
            ApplyOutcome::Updated(object)
        } else {
            ApplyOutcome::Created(object)
        })
    }

    // -------------------------------------------------------------------
    // Generator registration helpers (BROKKR-I-0030). An agent must be
    // registered with a generator before that generator's stacks can be
    // targeted at it. The agent self-registers on startup; these methods are
    // the admin-side path for bootstrapping and inspection.
    // -------------------------------------------------------------------

    /// Register an agent with a generator scope. Pass `agent_id = None` to
    /// register the calling agent (implied by its PAK); an admin supplies the
    /// target agent's id. Returns the new registration record.
    ///
    /// This call is not idempotent. If the agent is already registered with
    /// the generator, the broker returns 409 `already_registered`, and this
    /// method returns [`BrokkrError::Api`] with that status and code. To make
    /// a repeat safe, treat that error as success, as the agent's own startup
    /// self-registration does (`brokkr-agent`, `cli/commands.rs`).
    pub async fn register_agent(
        &self,
        generator_id: Uuid,
        agent_id: Option<Uuid>,
    ) -> Result<AgentGeneratorRegistration, BrokkrError> {
        let resp = self
            .inner
            .register_agent()
            .id(generator_id)
            .body(AgentRegistrationBody { agent_id })
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// Remove an agent's registration from a generator scope. Pass
    /// `agent_id = None` for the calling agent, or an admin supplies the target.
    ///
    /// Destructive: the broker cascades the agent's `agent_targets` for that
    /// generator and pushes a `TargetChanged` frame to the departing agent so it
    /// prunes the corresponding Kubernetes resources on its next reconcile.
    pub async fn deregister_agent(
        &self,
        generator_id: Uuid,
        agent_id: Option<Uuid>,
    ) -> Result<(), BrokkrError> {
        self.inner
            .deregister_agent()
            .id(generator_id)
            .body(AgentRegistrationBody { agent_id })
            .send()
            .await?;
        Ok(())
    }

    /// The id of an agent, given by name or id. A UUID is used as it is,
    /// with no lookup, so this works for each PAK that the registration
    /// endpoints accept. A name is looked up with [`Self::find_agent`].
    pub async fn resolve_agent_id(&self, agent: &str) -> Result<Uuid, BrokkrError> {
        match Uuid::parse_str(agent) {
            Ok(id) => Ok(id),
            Err(_) => Ok(self.find_agent(agent).await?.id),
        }
    }

    /// The id of a generator, given by name or id. A UUID is used
    /// as it is, with no lookup. A name is looked up in the generator list,
    /// which only an admin PAK can read.
    pub async fn resolve_generator_id(&self, generator: &str) -> Result<Uuid, BrokkrError> {
        match Uuid::parse_str(generator) {
            Ok(id) => Ok(id),
            Err(_) => self.find_generator(generator).await,
        }
    }

    /// List the generator scopes an agent is registered with.
    pub async fn list_agent_registrations(
        &self,
        agent_id: Uuid,
    ) -> Result<Vec<AgentGeneratorRegistration>, BrokkrError> {
        let resp = self
            .inner
            .list_agent_registrations()
            .id(agent_id)
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// List the agents registered with a generator scope.
    pub async fn list_generator_registered_agents(
        &self,
        generator_id: Uuid,
    ) -> Result<Vec<AgentGeneratorRegistration>, BrokkrError> {
        let resp = self
            .inner
            .list_generator_registered_agents()
            .id(generator_id)
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// What this PAK is: admin, a generator, or an agent (BROKKR-T-0381).
    /// `POST /auth/pak`.
    pub async fn whoami(&self) -> Result<AuthResponse, BrokkrError> {
        Ok(self.inner.verify_pak().send().await?.into_inner())
    }

    /// One generator by id. An admin, or the generator itself.
    pub async fn get_generator(&self, id: Uuid) -> Result<Generator, BrokkrError> {
        Ok(self.inner.get_generator().id(id).send().await?.into_inner())
    }

    /// One agent by id. An admin, or the agent itself.
    pub async fn get_agent(&self, id: Uuid) -> Result<Agent, BrokkrError> {
        Ok(self.inner.get_agent().id(id).send().await?.into_inner())
    }

    /// Rotate a generator's PAK (BROKKR-T-0381): an admin, or the generator itself.
    /// The response carries the new PAK once; the old one stops at once.
    pub async fn rotate_generator_pak(
        &self,
        id: Uuid,
    ) -> Result<CreateGeneratorResponse, BrokkrError> {
        Ok(self
            .inner
            .rotate_generator_pak()
            .id(id)
            .send()
            .await?
            .into_inner())
    }

    /// Delete a stack, given by name or id (BROKKR-T-0381): an admin, or the
    /// generator that owns it. The broker records a deletion marker; each agent
    /// that has the stack removes its resources on its next poll. Returns the
    /// stack as it was.
    pub async fn delete_stack(&self, stack: &str) -> Result<Stack, BrokkrError> {
        let found = self.find_stack(stack).await?;
        self.inner.delete_stack().id(found.id).send().await?;
        Ok(found)
    }

    /// The health of a stack, with each agent's report per deployment object
    /// (BROKKR-T-0379): an admin, or the generator that owns the stack.
    pub async fn stack_health(&self, stack_id: Uuid) -> Result<StackHealthResponse, BrokkrError> {
        Ok(self
            .inner
            .get_stack_health()
            .id(stack_id)
            .send()
            .await?
            .into_inner())
    }

    /// The removal of a stack (BROKKR-T-0425): before the delete, the agents
    /// that serve it; after the delete, the newest removal report of each
    /// agent. Works for a deleted stack, so give the id. An admin, or the
    /// generator that owns the stack.
    pub async fn stack_removal(&self, stack_id: Uuid) -> Result<StackRemovalResponse, BrokkrError> {
        Ok(self
            .inner
            .get_stack_removal()
            .id(stack_id)
            .send()
            .await?
            .into_inner())
    }

    /// An agent reports that it removed the resources of a deleted stack, or
    /// that it failed to (BROKKR-T-0425). `succeeded` false records a
    /// FAILURE with `message`. The agent itself, or an admin.
    pub async fn report_stack_removal(
        &self,
        agent_id: Uuid,
        stack_id: Uuid,
        succeeded: bool,
        message: Option<String>,
    ) -> Result<(), BrokkrError> {
        let status = if succeeded { "SUCCESS" } else { "FAILURE" };
        self.inner
            .report_stack_removal()
            .id(agent_id)
            .stack_id(stack_id)
            .body(StackRemovalRequest {
                status: status.to_string(),
                message,
            })
            .send()
            .await?;
        Ok(())
    }

    /// The deployment objects of a stack, newest first: an admin, or the
    /// generator that owns the stack.
    pub async fn list_deployment_objects(
        &self,
        stack_id: Uuid,
    ) -> Result<Vec<DeploymentObject>, BrokkrError> {
        let mut objects = self
            .inner
            .list_deployment_objects()
            .id(stack_id)
            .send()
            .await?
            .into_inner();
        objects.sort_by_key(|o| std::cmp::Reverse(o.sequence_id));
        Ok(objects)
    }

    /// The retained Kubernetes events of a stack (BROKKR-T-0379): an admin,
    /// or the generator that owns it. `limit` defaults to the broker's 500.
    pub async fn stack_events(
        &self,
        stack_id: Uuid,
        limit: Option<i64>,
    ) -> Result<K8sEventHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_telemetry_events().id(stack_id);
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        Ok(req.send().await?.into_inner())
    }

    /// The retained pod log lines of a stack (BROKKR-T-0379): an admin, or
    /// the generator that owns it. `limit` defaults to the broker's 500.
    pub async fn stack_logs(
        &self,
        stack_id: Uuid,
        limit: Option<i64>,
    ) -> Result<PodLogHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_telemetry_logs().id(stack_id);
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        Ok(req.send().await?.into_inner())
    }

    /// The base URL this client talks to, with the `/api/v1` suffix.
    pub fn base_url(&self) -> &str {
        &self.inner.baseurl
    }

    /// Create an agent record with the admin PAK (BROKKR-T-0373). The agent
    /// is registered with the system generator and with `generator_ids`.
    /// The response carries the record and its PAK, which the broker returns
    /// once. A new agent is INACTIVE until an admin activates it.
    pub async fn create_agent(
        &self,
        name: &str,
        cluster_name: &str,
        generator_ids: Vec<Uuid>,
    ) -> Result<CreateAgentResponse, BrokkrError> {
        let resp = self
            .inner
            .create_agent()
            .body(CreateAgentRequest {
                name: name.to_string(),
                cluster_name: cluster_name.to_string(),
                generator_ids,
            })
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// Create a generator with the admin PAK
    /// (BROKKR-T-0370). The response carries the generator and its PAK, which
    /// the broker returns once: it keeps only a hash, so a lost PAK needs a
    /// rotation. A `409` means the name is taken.
    pub async fn create_generator(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<CreateGeneratorResponse, BrokkrError> {
        let resp = self
            .inner
            .create_generator()
            .body(NewGenerator {
                name: name.to_string(),
                description: description.map(str::to_string),
            })
            .send()
            .await?;
        Ok(resp.into_inner())
    }

    /// Every generator, the system generator included. Requires an admin
    /// PAK (BROKKR-T-0370).
    pub async fn list_generators(&self) -> Result<Vec<Generator>, BrokkrError> {
        Ok(self.inner.list_generators().send().await?.into_inner())
    }

    // -------------------------------------------------------------------
    // Day-zero helpers (BROKKR-T-0333). Each takes an agent or a stack by
    // name or by id, so a caller does not need to look the id up first.
    // Lookups use the list endpoints, which serve both an admin PAK (every
    // agent and stack) and a generator PAK (its registered agents and its
    // own stacks).
    // -------------------------------------------------------------------

    /// Every agent this PAK can see. An admin sees the fleet; a generator
    /// sees the agents registered with it.
    pub async fn list_agents(&self) -> Result<Vec<Agent>, BrokkrError> {
        Ok(self.inner.list_agents().send().await?.into_inner())
    }

    /// Every stack this PAK can see. An admin sees all stacks; a generator
    /// sees its own.
    pub async fn list_stacks(&self) -> Result<Vec<Stack>, BrokkrError> {
        Ok(self.inner.list_stacks().send().await?.into_inner())
    }

    /// The stacks this PAK can see that have each of `labels`. The broker
    /// filters, so a generator still sees only its own stacks. With no
    /// labels, the same as [`Self::list_stacks`] (BROKKR-T-0426).
    pub async fn list_stacks_labeled(&self, labels: &[String]) -> Result<Vec<Stack>, BrokkrError> {
        let mut request = self.inner.list_stacks();
        if !labels.is_empty() {
            request = request.label(labels.to_vec());
        }
        Ok(request.send().await?.into_inner())
    }

    /// Find one agent by id or by name. An id is matched first. A name that
    /// more than one agent has is an error that lists their ids.
    ///
    /// A generator PAK lists only the agents registered with it. So for a
    /// generator, an agent that is not in the list has one of two causes: no
    /// agent has the name, or the agent is not registered with the
    /// generator. The error then says both and names the command that
    /// registers an agent ([`unlisted_agent_message`], BROKKR-T-0418). For an
    /// admin PAK, which lists each agent, the error stays "no agent has the
    /// name or id".
    pub async fn find_agent(&self, wanted: &str) -> Result<Agent, BrokkrError> {
        let agents = self.list_agents().await?;
        let listed = agents
            .iter()
            .any(|a| a.name == wanted || a.id.to_string().eq_ignore_ascii_case(wanted));
        // One more request, on the error path only.
        if !listed
            && let Ok(me) = self.whoami().await
            && let Some(generator) = me.generator
        {
            return Err(BrokkrError::InvalidRequest(unlisted_agent_message(
                wanted, &generator,
            )));
        }
        pick_one(agents, wanted, "agent", |a| (a.id, a.name.as_str()))
    }

    /// Find one stack by id or by name. An id is matched first.
    pub async fn find_stack(&self, wanted: &str) -> Result<Stack, BrokkrError> {
        let stacks = self.list_stacks().await?;
        pick_one(stacks, wanted, "stack", |s| (s.id, s.name.as_str()))
    }

    /// The labels on an agent, by agent id.
    pub async fn agent_labels(&self, agent_id: Uuid) -> Result<Vec<String>, BrokkrError> {
        let labels = self
            .inner
            .agents_list_labels()
            .id(agent_id)
            .send()
            .await?
            .into_inner();
        Ok(labels.into_iter().map(|l| l.label).collect())
    }

    /// The labels on a stack, by stack id.
    pub async fn stack_labels(&self, stack_id: Uuid) -> Result<Vec<String>, BrokkrError> {
        let labels = self
            .inner
            .stacks_list_labels()
            .id(stack_id)
            .send()
            .await?
            .into_inner();
        Ok(labels.into_iter().map(|l| l.label).collect())
    }

    /// Set the status of an agent, given by name or id. An agent applies
    /// deployment objects only while its status is `ACTIVE`; a new agent
    /// starts `INACTIVE`. Use [`AGENT_ACTIVE`] and [`AGENT_INACTIVE`].
    /// Requires an admin PAK. Returns the updated agent.
    pub async fn set_agent_status(&self, agent: &str, status: &str) -> Result<Agent, BrokkrError> {
        let found = self.find_agent(agent).await?;
        let mut body = serde_json::Map::new();
        body.insert("status".to_string(), serde_json::Value::from(status));
        let updated = self
            .inner
            .update_agent()
            .id(found.id)
            .body(serde_json::Value::Object(body))
            .send()
            .await?
            .into_inner();
        Ok(updated)
    }

    /// Add a label to an agent, given by name or id. Requires an admin PAK.
    /// A label the agent already has is not added again. Returns the agent
    /// and `true` when the label was added, `false` when it was present.
    pub async fn add_agent_label(
        &self,
        agent: &str,
        label: &str,
    ) -> Result<(Agent, bool), BrokkrError> {
        let found = self.find_agent(agent).await?;
        let added = self
            .inner
            .agents_add_label()
            .id(found.id)
            // The broker wants the agent id in the body as well as the path.
            .body(NewAgentLabel {
                agent_id: found.id,
                label: label.to_string(),
            })
            .send()
            .await;
        match added {
            Ok(_) => Ok((found, true)),
            // The broker answers 409 when the agent has the label already.
            Err(e) => match BrokkrError::from(e) {
                err if err.status() == Some(reqwest::StatusCode::CONFLICT) => Ok((found, false)),
                err => Err(err),
            },
        }
    }

    /// Add a label to a stack, given by name or id. Requires an admin PAK or
    /// the PAK of the generator that owns the stack. A label the stack
    /// already has is not added again. Returns the stack and `true` when the
    /// label was added, `false` when it was present.
    pub async fn add_stack_label(
        &self,
        stack: &str,
        label: &str,
    ) -> Result<(Stack, bool), BrokkrError> {
        let found = self.find_stack(stack).await?;
        let added = self
            .inner
            .stacks_add_label()
            .id(found.id)
            .body(label.to_string())
            .send()
            .await;
        match added {
            Ok(_) => Ok((found, true)),
            // The broker answers 409 when the stack has the label already.
            Err(e) => match BrokkrError::from(e) {
                err if err.status() == Some(reqwest::StatusCode::CONFLICT) => Ok((found, false)),
                err => Err(err),
            },
        }
    }

    /// Target a stack at an agent, each given by name or id. The agent then
    /// receives the stack's deployment objects whatever its labels are.
    ///
    /// Requires an admin PAK or the PAK of the generator that owns the stack.
    /// The agent must be registered with the stack's generator; if it is not,
    /// the error names the `brokkr register` command to run. A target that
    /// already exists is not added again. Returns the stack, the agent, and
    /// `true` when the target was added, `false` when it was present.
    pub async fn target_stack(
        &self,
        stack: &str,
        agent: &str,
    ) -> Result<(Stack, Agent, bool), BrokkrError> {
        let stack = self.find_stack(stack).await?;
        let agent = self.find_agent(agent).await?;
        let added = self
            .inner
            .add_target()
            .id(agent.id)
            // The broker wants the agent id in the body as well as the path.
            .body(NewAgentTarget {
                agent_id: agent.id,
                stack_id: stack.id,
            })
            .send()
            .await;
        match added {
            Ok(_) => Ok((stack, agent, true)),
            // The broker answers 409 when the target exists already. A
            // generator PAK cannot list the targets of an agent, so the
            // conflict is the only check that works for both PAK kinds.
            Err(e) => match BrokkrError::from(e) {
                err if err.status() == Some(reqwest::StatusCode::CONFLICT) => {
                    Ok((stack, agent, false))
                }
                err if err.code() == Some("agent_not_registered") => {
                    Err(BrokkrError::InvalidRequest(format!(
                        "agent \"{}\" is not registered with the generator that owns stack \"{}\". \
                         Register it first: brokkr register --agent {} --generator {}",
                        agent.name, stack.name, agent.id, stack.generator_id
                    )))
                }
                err => Err(err),
            },
        }
    }

    // -------------------------------------------------------------------
    // Work orders (BROKKR-T-0407, BROKKR-A-0013).
    //
    // A work order runs once: an agent applies its YAML and watches it to
    // its end. An admin or a generator creates one, and the caller owns it.
    // The owner and an admin read and delete it. Each method returns the
    // broker's refusal with its status and its stable code:
    // `agent_not_registered`, `work_order_not_owned`, `work_order_not_found`,
    // `work_order_access_denied`.
    // -------------------------------------------------------------------

    /// Create a work order. The PAK owns it: a generator, or an admin. With
    /// a generator PAK, each agent in `agent_ids` must be registered with
    /// the generator, else the broker answers `agent_not_registered` and
    /// creates nothing. The broker needs one target at least: an agent, a
    /// label or an annotation.
    pub async fn create_work_order(
        &self,
        spec: NewWorkOrderSpec,
    ) -> Result<WorkOrder, BrokkrError> {
        fn some<T>(v: Vec<T>) -> Option<Vec<T>> {
            if v.is_empty() { None } else { Some(v) }
        }
        let annotations = if spec.annotations.is_empty() {
            None
        } else {
            Some(spec.annotations.into_iter().collect())
        };
        let body = CreateWorkOrderRequest {
            work_type: spec.work_type,
            yaml_content: spec.yaml_content,
            claim_timeout_seconds: spec.claim_timeout_seconds,
            max_run_seconds: spec.max_run_seconds,
            max_retries: spec.max_retries,
            backoff_seconds: spec.backoff_seconds,
            target_agent_ids: None,
            targeting: Some(WorkOrderTargeting {
                agent_ids: some(spec.agent_ids),
                labels: some(spec.labels),
                annotations,
            }),
        };
        Ok(self
            .inner
            .create_work_order()
            .body(body)
            .send()
            .await?
            .into_inner())
    }

    /// The work orders that wait or run and that this PAK can see. An admin
    /// sees all of them; a generator sees its own. An ended work order is
    /// not in this list: read it with [`Self::get_work_order`].
    pub async fn list_work_orders(&self) -> Result<Vec<WorkOrder>, BrokkrError> {
        Ok(self.inner.list_work_orders().send().await?.into_inner())
    }

    /// The work orders of [`Self::list_work_orders`] that target each of
    /// `labels`. The broker filters, so a generator still sees only its own.
    /// With no labels, the same as [`Self::list_work_orders`] (BROKKR-T-0426).
    pub async fn list_work_orders_labeled(
        &self,
        labels: &[String],
    ) -> Result<Vec<WorkOrder>, BrokkrError> {
        let mut request = self.inner.list_work_orders();
        if !labels.is_empty() {
            request = request.label(labels.to_vec());
        }
        Ok(request.send().await?.into_inner())
    }

    /// One work order: its owner, or an admin. For an ended work order the
    /// broker answers from the log, with the status `COMPLETED` or `FAILED`.
    pub async fn get_work_order(&self, id: Uuid) -> Result<WorkOrder, BrokkrError> {
        Ok(self
            .inner
            .get_work_order()
            .id(id)
            .send()
            .await?
            .into_inner())
    }

    /// The log entry of an ended work order: its owner, or an admin. It
    /// holds the result and its message. The id is the id of the work order.
    pub async fn get_work_order_log(&self, id: Uuid) -> Result<WorkOrderLog, BrokkrError> {
        Ok(self
            .inner
            .get_work_order_log()
            .id(id)
            .send()
            .await?
            .into_inner())
    }

    /// The work orders that ended, newest first, from the work order log.
    /// An admin sees all of them; a generator sees its own. Each field of
    /// `filter` that has a value narrows the list.
    pub async fn list_work_order_log(
        &self,
        filter: WorkOrderLogFilter,
    ) -> Result<Vec<WorkOrderLog>, BrokkrError> {
        let mut req = self.inner.list_work_order_log();
        if let Some(work_type) = filter.work_type {
            req = req.work_type(work_type);
        }
        if let Some(success) = filter.success {
            req = req.success(success);
        }
        if let Some(agent_id) = filter.agent_id {
            req = req.agent_id(agent_id);
        }
        if let Some(limit) = filter.limit {
            req = req.limit(limit);
        }
        Ok(req.send().await?.into_inner())
    }

    /// Delete a work order that has not ended: its owner, or an admin.
    pub async fn delete_work_order(&self, id: Uuid) -> Result<(), BrokkrError> {
        self.inner.delete_work_order().id(id).send().await?;
        Ok(())
    }

    /// The retained Kubernetes events of the job of a work order: its
    /// owner, or an admin, also after the work order ended. `limit` defaults
    /// to the broker's 500.
    pub async fn work_order_events(
        &self,
        id: Uuid,
        limit: Option<i64>,
    ) -> Result<K8sEventHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_work_order_events().id(id);
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        Ok(req.send().await?.into_inner())
    }

    /// The retained pod log lines of the job of a work order: its owner, or
    /// an admin, also after the work order ended. `limit` defaults to the
    /// broker's 500.
    pub async fn work_order_logs(
        &self,
        id: Uuid,
        limit: Option<i64>,
    ) -> Result<PodLogHistoryResponse, BrokkrError> {
        let mut req = self.inner.list_work_order_logs().id(id);
        if let Some(limit) = limit {
            req = req.limit(limit);
        }
        Ok(req.send().await?.into_inner())
    }

    /// Run `op` with exponential backoff on retryable errors.
    ///
    /// The closure is invoked at most `max_retries + 1` times (configured via
    /// [`BrokkrClientBuilder::max_retries`]). Between attempts, the wrapper
    /// sleeps for `initial_backoff * 2^(attempt - 1)`, capped at 10 seconds.
    /// Non-retryable errors return immediately on the first attempt.
    ///
    /// Callers are responsible for choosing safe operations to retry. POSTs
    /// that are not idempotent should generally not be wrapped.
    pub async fn retry<F, Fut, T>(&self, mut op: F) -> Result<T, BrokkrError>
    where
        F: FnMut(&Client) -> Fut,
        Fut: std::future::Future<Output = Result<T, BrokkrError>>,
    {
        let mut attempt: u32 = 0;
        loop {
            match op(&self.inner).await {
                Ok(value) => return Ok(value),
                Err(err) if !err.is_retryable() || attempt >= self.max_retries => {
                    return Err(err);
                }
                Err(_) => {
                    let backoff = self
                        .initial_backoff
                        .saturating_mul(1u32 << attempt)
                        .min(Duration::from_secs(10));
                    tokio::time::sleep(backoff).await;
                    attempt += 1;
                }
            }
        }
    }
}

/// What a new work order needs. See [`BrokkrClient::create_work_order`].
#[derive(Debug, Clone, Default)]
pub struct NewWorkOrderSpec {
    /// The kind of work, for example `custom` or `build`.
    pub work_type: String,
    /// The YAML that the agent applies.
    pub yaml_content: String,
    /// The agents that can have the work order, by id.
    pub agent_ids: Vec<Uuid>,
    /// An agent with one of these labels can have the work order.
    pub labels: Vec<String>,
    /// An agent with one of these `(key, value)` annotations can have it.
    pub annotations: Vec<(String, String)>,
    /// How long an agent can be silent before it loses the work order. An
    /// agent renews its claim while the work runs. The broker's default is
    /// 3600 seconds.
    pub claim_timeout_seconds: Option<i32>,
    /// The longest time the work can run. After this time the agent stops
    /// and reports a failure. `None`: no limit.
    pub max_run_seconds: Option<i32>,
    /// How many times the broker tries again after a failure that can be
    /// tried again. The broker's default is 3.
    pub max_retries: Option<i32>,
    /// The first wait before a new try; it doubles each time. The broker's
    /// default is 60 seconds.
    pub backoff_seconds: Option<i32>,
}

/// What narrows [`BrokkrClient::list_work_order_log`]. An empty filter gives
/// each ended work order that the PAK can see.
#[derive(Debug, Clone, Default)]
pub struct WorkOrderLogFilter {
    /// Only this type of work, for example `custom`.
    pub work_type: Option<String>,
    /// `true`: only the ones that ended with success. `false`: only failures.
    pub success: Option<bool>,
    /// Only the ones that this agent ran.
    pub agent_id: Option<Uuid>,
    /// At most this many, newest first.
    pub limit: Option<i64>,
}

/// The status of an agent that applies deployment objects.
pub const AGENT_ACTIVE: &str = "ACTIVE";
/// The status of an agent that applies nothing. A new agent starts with it.
pub const AGENT_INACTIVE: &str = "INACTIVE";

/// Pick the one item whose id or name is `wanted`. An id match wins. More
/// than one name match is an error that lists the ids, so the caller can
/// repeat the command with an id.
fn pick_one<T>(
    items: Vec<T>,
    wanted: &str,
    kind: &str,
    key: impl Fn(&T) -> (Uuid, &str),
) -> Result<T, BrokkrError> {
    if let Ok(id) = Uuid::parse_str(wanted)
        && let Some(pos) = items.iter().position(|i| key(i).0 == id)
    {
        return Ok(items.into_iter().nth(pos).expect("position is in range"));
    }
    let mut matches: Vec<T> = items.into_iter().filter(|i| key(i).1 == wanted).collect();
    match matches.len() {
        0 => Err(BrokkrError::InvalidRequest(format!(
            "no {kind} has the name or id \"{wanted}\" (or this PAK cannot see it)"
        ))),
        1 => Ok(matches.remove(0)),
        _ => {
            let ids: Vec<Uuid> = matches.iter().map(|i| key(i).0).collect();
            Err(ambiguous_name(kind, wanted, &ids))
        }
    }
}

/// The words that say an agent can be unknown to a generator for the lack of
/// a registration. A caller can look for them in an error of
/// [`BrokkrClient::find_agent`].
pub const UNLISTED_AGENT_MARK: &str = "or the agent is not registered with your generator";

/// The error for an agent that the list of a generator PAK does not have.
/// The list of a generator has only the agents registered with it, so the
/// client cannot tell an unknown name from an agent with no registration.
/// The text says both and gives the command that registers the agent.
/// `generator` is the id of the generator of the PAK.
pub fn unlisted_agent_message(wanted: &str, generator: &str) -> String {
    format!(
        "no agent that is registered with your generator has the name or id \"{wanted}\". \
         Either no agent has this name or id, {UNLISTED_AGENT_MARK}. \
         An admin registers an agent with a generator: \
         brokkr register --agent {wanted} --generator {generator}"
    )
}

/// The error for a name that more than one item has. It lists their ids.
fn ambiguous_name(kind: &str, wanted: &str, ids: &[Uuid]) -> BrokkrError {
    let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    BrokkrError::InvalidRequest(format!(
        "{} {kind}s have the name \"{wanted}\". Give the id instead: {}",
        ids.len(),
        ids.join(", ")
    ))
}

/// Outcome of [`BrokkrClient::apply`].
#[derive(Debug)]
pub enum ApplyOutcome {
    /// The stack had no prior deployment object; this bundle is its first.
    Created(DeploymentObject),
    /// A new revision was submitted (the bundle differed from the latest).
    Updated(DeploymentObject),
    /// The stack's latest bundle already matched; nothing was submitted.
    Unchanged,
}

/// Read a manifest path into one validated multi-document YAML stream.
///
/// `path` may be a single file or a directory; for a directory, top-level
/// `*.yaml`/`*.yml` files are concatenated in sorted-name order. Each
/// document must parse and carry `apiVersion` and `kind`.
fn read_manifests(path: &Path) -> Result<String, BrokkrError> {
    let files = collect_manifest_files(path)?;
    if files.is_empty() {
        return Err(BrokkrError::InvalidRequest(format!(
            "no .yaml/.yml manifests found in {}",
            path.display()
        )));
    }
    let mut parts: Vec<String> = Vec::with_capacity(files.len());
    for file in &files {
        let content = std::fs::read_to_string(file).map_err(|e| {
            BrokkrError::InvalidRequest(format!("cannot read {}: {e}", file.display()))
        })?;
        validate_manifest_documents(&content, file)?;
        parts.push(content.trim_end().to_string());
    }
    Ok(format!("{}\n", parts.join("\n---\n")))
}

/// Resolve a manifest path to the concrete list of files to read.
fn collect_manifest_files(path: &Path) -> Result<Vec<std::path::PathBuf>, BrokkrError> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        return Err(BrokkrError::InvalidRequest(format!(
            "path not found: {}",
            path.display()
        )));
    }
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(path)
        .map_err(|e| {
            BrokkrError::InvalidRequest(format!("cannot read directory {}: {e}", path.display()))
        })?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("yaml") | Some("yml")
                )
        })
        .collect();
    files.sort();
    Ok(files)
}

/// Validate that every non-empty document in `content` parses and carries
/// `apiVersion` and `kind`.
fn validate_manifest_documents(content: &str, file: &Path) -> Result<(), BrokkrError> {
    use serde::Deserialize;
    for doc in serde_yaml::Deserializer::from_str(content) {
        let value = serde_yaml::Value::deserialize(doc).map_err(|e| {
            BrokkrError::InvalidRequest(format!("{}: invalid YAML: {e}", file.display()))
        })?;
        if value.is_null() {
            continue;
        }
        let has = |key: &str| value.get(key).and_then(|v| v.as_str()).is_some();
        if !has("apiVersion") || !has("kind") {
            return Err(BrokkrError::InvalidRequest(format!(
                "{}: every manifest document must have apiVersion and kind",
                file.display()
            )));
        }
    }
    Ok(())
}

/// Lowercase hex SHA-256, matching the broker's deployment-object checksum so
/// [`BrokkrClient::apply`] can detect an unchanged bundle.
fn sha256_hex(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_constructs_without_token() {
        use progenitor_client::ClientInfo;
        let c = BrokkrClient::builder("http://localhost:3000/api/v1")
            .build()
            .expect("builder should succeed");
        assert_eq!(c.api().baseurl(), "http://localhost:3000/api/v1");
    }

    #[test]
    fn base_url_gets_api_prefix_once() {
        use progenitor_client::ClientInfo;
        for given in [
            "http://localhost:3000",
            "http://localhost:3000/",
            "http://localhost:3000/api/v1",
            "http://localhost:3000/api/v1/",
            "  http://localhost:3000  ",
        ] {
            assert_eq!(normalize_base_url(given), "http://localhost:3000/api/v1");
            let c = BrokkrClient::builder(given)
                .build()
                .expect("builder should succeed");
            assert_eq!(c.api().baseurl(), "http://localhost:3000/api/v1", "{given}");
        }
    }

    #[test]
    fn builder_accepts_token_and_timeouts() {
        let c = BrokkrClient::builder("http://localhost:3000/api/v1")
            .token("bk_admin_test_token")
            .request_timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(2))
            .max_retries(5)
            .initial_backoff(Duration::from_millis(50))
            .build()
            .expect("builder should succeed");
        assert_eq!(c.max_retries, 5);
        assert_eq!(c.initial_backoff, Duration::from_millis(50));
    }

    #[test]
    fn invalid_token_header_is_rejected() {
        let result = BrokkrClient::builder("http://localhost:3000/api/v1")
            .token("invalid\nheader\rvalue")
            .build();
        assert!(matches!(result, Err(BrokkrError::InvalidRequest(_))));
    }

    #[test]
    fn error_code_extracted_from_api_response() {
        let err = BrokkrError::Api(
            ErrorResponse {
                code: "agent_not_found".to_string(),
                message: "agent not found".to_string(),
                details: None,
            },
            reqwest::StatusCode::NOT_FOUND,
        );
        assert_eq!(err.code(), Some("agent_not_found"));
        assert_eq!(err.status(), Some(reqwest::StatusCode::NOT_FOUND));
        assert!(!err.is_retryable());
    }

    #[test]
    fn retryable_classification() {
        for status in [408u16, 429, 502, 503, 504] {
            let err = BrokkrError::Api(
                ErrorResponse {
                    code: "transient".to_string(),
                    message: "x".to_string(),
                    details: None,
                },
                reqwest::StatusCode::from_u16(status).unwrap(),
            );
            assert!(err.is_retryable(), "{status} should be retryable");
        }
        for status in [400u16, 401, 403, 404, 409, 422, 500, 501] {
            let err = BrokkrError::Api(
                ErrorResponse {
                    code: "non_transient".to_string(),
                    message: "x".to_string(),
                    details: None,
                },
                reqwest::StatusCode::from_u16(status).unwrap(),
            );
            assert!(!err.is_retryable(), "{status} should NOT be retryable");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retry_stops_after_max_attempts() {
        let client = BrokkrClient::builder("http://localhost:3000/api/v1")
            .max_retries(2)
            .initial_backoff(Duration::from_millis(1))
            .build()
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let calls_clone = calls.clone();
        let result: Result<(), BrokkrError> = client
            .retry(|_| {
                let calls = calls_clone.clone();
                async move {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // A retryable error per is_retryable_status (503).
                    Err(BrokkrError::Api(
                        ErrorResponse {
                            code: "transient".to_string(),
                            message: "service unavailable".to_string(),
                            details: None,
                        },
                        reqwest::StatusCode::SERVICE_UNAVAILABLE,
                    ))
                }
            })
            .await;
        assert!(result.is_err());
        // Initial attempt + 2 retries = 3 calls total.
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    // -----------------------------------------------------------------
    // WS-10 / WS-13 ergonomic-method surface (BROKKR-I-0019).
    //
    // We don't run a real broker here; the contract under test is that
    // the method exists with the right signature and returns the
    // declared response type. End-to-end coverage is in
    // `crates/brokkr-broker/tests/integration/api/ws.rs`.
    // -----------------------------------------------------------------
    #[test]
    fn ws_wrapper_methods_compile_with_expected_signatures() {
        fn _assert_signatures() {
            async fn _types_check() {
                let c = BrokkrClient::builder("http://localhost:3000/api/v1")
                    .build()
                    .unwrap();
                let id = uuid::Uuid::nil();
                let _ev: K8sEventHistoryResponse =
                    c.list_telemetry_events(id, None, None).await.unwrap();
                let _lo: PodLogHistoryResponse =
                    c.list_telemetry_logs(id, None, Some(100)).await.unwrap();
                let _co: WsConnectionsResponse = c.list_ws_connections().await.unwrap();
            }
            let _ = _types_check;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retry_returns_immediately_on_non_retryable() {
        let client = BrokkrClient::builder("http://localhost:3000/api/v1")
            .max_retries(5)
            .build()
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let calls_clone = calls.clone();
        let result: Result<(), BrokkrError> = client
            .retry(|_| {
                let calls = calls_clone.clone();
                async move {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Err(BrokkrError::Api(
                        ErrorResponse {
                            code: "agent_not_found".to_string(),
                            message: "x".to_string(),
                            details: None,
                        },
                        reqwest::StatusCode::NOT_FOUND,
                    ))
                }
            })
            .await;
        assert!(result.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    // --- BROKKR-T-0195: manifest folder helpers ---

    fn write(dir: &std::path::Path, name: &str, content: &str) {
        std::fs::write(dir.join(name), content).unwrap();
    }

    #[test]
    fn read_manifests_concatenates_folder_in_sorted_order() {
        let dir = tempfile::tempdir().unwrap();
        // intentionally out of order on disk; sorted by name on read
        write(
            dir.path(),
            "02-deploy.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: d\n",
        );
        write(
            dir.path(),
            "01-namespace.yaml",
            "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: ns\n",
        );
        write(dir.path(), "notes.txt", "ignored");
        let stream = read_manifests(dir.path()).unwrap();
        let ns_at = stream.find("kind: Namespace").unwrap();
        let dep_at = stream.find("kind: Deployment").unwrap();
        assert!(ns_at < dep_at, "01-namespace should come before 02-deploy");
        assert!(
            stream.contains("\n---\n"),
            "documents joined with a separator"
        );
        assert!(!stream.contains("ignored"), "non-yaml files are skipped");
    }

    #[test]
    fn read_manifests_accepts_single_file_and_multidoc() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "all.yaml",
            "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: a\n---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: b\n",
        );
        let stream = read_manifests(&dir.path().join("all.yaml")).unwrap();
        assert!(stream.contains("kind: Namespace") && stream.contains("kind: ConfigMap"));
    }

    #[test]
    fn read_manifests_rejects_missing_apiversion_or_kind() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "bad.yaml",
            "kind: ConfigMap\nmetadata:\n  name: x\n",
        );
        let err = read_manifests(dir.path()).unwrap_err();
        assert!(matches!(err, BrokkrError::InvalidRequest(_)), "got {err:?}");
    }

    #[test]
    fn read_manifests_rejects_malformed_yaml() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "bad.yaml", "kind: : : [unbalanced");
        assert!(read_manifests(dir.path()).is_err());
    }

    #[test]
    fn read_manifests_errors_on_empty_dir_and_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_manifests(dir.path()).is_err(), "empty dir");
        assert!(
            read_manifests(&dir.path().join("nope")).is_err(),
            "missing path"
        );
    }

    #[test]
    fn sha256_hex_is_stable_and_matches_known_vector() {
        // Matches the broker's `format!("{:x}", Sha256::digest(...))`.
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let a = "apiVersion: v1\nkind: ConfigMap\n";
        assert_eq!(sha256_hex(a), sha256_hex(a));
        assert_ne!(sha256_hex(a), sha256_hex("apiVersion: v1\nkind: Secret\n"));
    }

    // --- BROKKR-T-0333: name-or-id lookup ---

    fn key<'a>(i: &'a (Uuid, &'static str)) -> (Uuid, &'a str) {
        (i.0, i.1)
    }

    fn named(items: &[(u128, &'static str)]) -> Vec<(Uuid, &'static str)> {
        items
            .iter()
            .map(|(n, s)| (Uuid::from_u128(*n), *s))
            .collect()
    }

    #[test]
    fn pick_one_matches_id_then_name() {
        let items = named(&[(1, "alpha"), (2, "beta")]);
        let by_name = pick_one(items.clone(), "beta", "agent", key).unwrap();
        assert_eq!(by_name.0, Uuid::from_u128(2));
        let id = Uuid::from_u128(1).to_string();
        let by_id = pick_one(items, &id, "agent", key).unwrap();
        assert_eq!(by_id.1, "alpha");
    }

    #[test]
    fn pick_one_reports_missing_and_ambiguous_names() {
        let err = pick_one(named(&[(1, "alpha")]), "gamma", "stack", key).unwrap_err();
        assert!(
            err.to_string()
                .contains("no stack has the name or id \"gamma\""),
            "{err}"
        );
        let err = pick_one(named(&[(1, "twin"), (2, "twin")]), "twin", "agent", key).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("2 agents have the name \"twin\""), "{msg}");
        assert!(msg.contains(&Uuid::from_u128(2).to_string()), "{msg}");
    }

    #[test]
    fn an_unlisted_agent_names_both_causes_and_the_register_command() {
        let generator = Uuid::from_u128(7).to_string();
        let msg = unlisted_agent_message("prod-2", &generator);
        assert!(
            msg.starts_with(
                "no agent that is registered with your generator has the name or id \"prod-2\"."
            ),
            "{msg}"
        );
        assert!(msg.contains("Either no agent has this name or id"), "{msg}");
        assert!(msg.contains(UNLISTED_AGENT_MARK), "{msg}");
        assert!(
            msg.ends_with(&format!(
                "An admin registers an agent with a generator: \
                 brokkr register --agent prod-2 --generator {generator}"
            )),
            "{msg}"
        );
    }

    #[test]
    fn ambiguous_generator_name_says_generators() {
        let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let msg = ambiguous_name("generator", "acme", &ids).to_string();
        assert!(
            msg.contains(&format!(
                "2 generators have the name \"acme\". Give the id instead: {}, {}",
                ids[0], ids[1]
            )),
            "{msg}"
        );
    }
}
