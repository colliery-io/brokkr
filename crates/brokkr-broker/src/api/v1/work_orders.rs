/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Handles API routes and logic for work orders.

use crate::api::v1::error::{ApiError, ErrorResponse};
use crate::api::v1::label_filter::labels_from_query;
use crate::api::v1::middleware::AuthPayload;
use crate::api::v1::stacks::{
    K8sEventHistoryResponse, PodLogHistoryResponse, TelemetryHistoryQuery, clamp_limit,
    clamp_since, retention_info,
};
use crate::dal::DAL;
use crate::dal::work_orders::RenewError;
use crate::utils::audit;
use crate::ws::{ConnectionRegistry, push_work_order};
use axum::{
    Json, Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use brokkr_models::models::audit_logs::{
    ACTION_WORKORDER_CLAIMED, ACTION_WORKORDER_COMPLETED, ACTION_WORKORDER_CREATED,
    ACTION_WORKORDER_DELETED, ACTION_WORKORDER_FAILED, ACTION_WORKORDER_RETRY, ACTOR_TYPE_ADMIN,
    ACTOR_TYPE_AGENT, ACTOR_TYPE_GENERATOR, RESOURCE_TYPE_WORKORDER,
};
use brokkr_models::models::work_orders::{NewWorkOrder, WorkOrder, WorkOrderLog};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{debug, error, info, warn};
use utoipa::ToSchema;
use uuid::Uuid;

pub fn routes() -> Router<DAL> {
    info!("Setting up work order routes");
    Router::new()
        .route(
            "/work-orders",
            get(list_work_orders).post(create_work_order),
        )
        .route(
            "/work-orders/:id",
            get(get_work_order).delete(delete_work_order),
        )
        .route("/work-orders/:id/claim", post(claim_work_order))
        .route("/work-orders/:id/renew", post(renew_work_order_claim))
        .route("/work-orders/:id/events", get(list_work_order_events))
        .route("/work-orders/:id/logs", get(list_work_order_logs))
        .route("/work-orders/:id/complete", post(complete_work_order))
        .route("/work-order-log", get(list_work_order_log))
        .route("/work-order-log/:id", get(get_work_order_log))
}

/// Lets the caller read a work order's telemetry, or says why not.
///
/// An admin reads each work order. A generator reads the work orders it
/// owns: the owner on the row or, once the work order ended, on its log
/// entry. A work order that an admin owns is for admins only
/// (BROKKR-A-0013).
fn authorize_work_order_read(
    dal: &DAL,
    auth_payload: &AuthPayload,
    work_order_id: Uuid,
) -> Result<(), ApiError> {
    let owner = dal
        .work_orders()
        .owner_of(work_order_id)
        .map_err(|e| {
            error!(
                "Failed to read the owner of work order {}: {:?}",
                work_order_id, e
            );
            ApiError::internal("failed to fetch work order")
        })?
        .ok_or_else(|| ApiError::not_found("work_order_not_found", "work order not found"))?;

    // One owner rule for each work order route (BROKKR-T-0404).
    require_owner(auth_payload, owner, work_order_id)
}

/// The Kubernetes events of the job of a work order, newest first.
///
/// The agent that claimed the work order sends them. They stay readable
/// after the work order ends, until the retention ceiling.
#[utoipa::path(
    get,
    path = "/work-orders/{id}/events",
    tag = "work-orders",
    params(
        ("id" = Uuid, Path, description = "Work order ID"),
        TelemetryHistoryQuery,
    ),
    responses(
        (status = 200, description = "Retained kube events for this work order", body = K8sEventHistoryResponse),
        (status = 403, description = "Forbidden - the caller is not an admin and does not own the work order", body = ErrorResponse),
        (status = 404, description = "Work order not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn list_work_order_events(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
    Query(q): Query<TelemetryHistoryQuery>,
) -> Result<Json<K8sEventHistoryResponse>, ApiError> {
    authorize_work_order_read(&dal, &auth_payload, id)?;
    let since = clamp_since(q.since);
    let limit = clamp_limit(q.limit);
    let events = dal
        .agent_k8s_events()
        .list_for_work_order(id, since, limit)
        .map_err(|e| {
            error!("Failed to list k8s events for work order {}: {:?}", id, e);
            ApiError::internal("failed to list telemetry events")
        })?;
    let oldest = events.last().map(|e| e.created_at);
    Ok(Json(K8sEventHistoryResponse {
        retention: retention_info(oldest),
        events,
    }))
}

/// The pod log lines of the job of a work order, newest first.
///
/// The agent that claimed the work order sends them. They stay readable
/// after the work order ends, until the retention ceiling.
#[utoipa::path(
    get,
    path = "/work-orders/{id}/logs",
    tag = "work-orders",
    params(
        ("id" = Uuid, Path, description = "Work order ID"),
        TelemetryHistoryQuery,
    ),
    responses(
        (status = 200, description = "Retained pod log lines for this work order", body = PodLogHistoryResponse),
        (status = 403, description = "Forbidden - the caller is not an admin and does not own the work order", body = ErrorResponse),
        (status = 404, description = "Work order not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn list_work_order_logs(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
    Query(q): Query<TelemetryHistoryQuery>,
) -> Result<Json<PodLogHistoryResponse>, ApiError> {
    authorize_work_order_read(&dal, &auth_payload, id)?;
    let since = clamp_since(q.since);
    let limit = clamp_limit(q.limit);
    let lines = dal
        .agent_pod_logs()
        .list_for_work_order(id, since, limit)
        .map_err(|e| {
            error!("Failed to list pod logs for work order {}: {:?}", id, e);
            ApiError::internal("failed to list telemetry logs")
        })?;
    let oldest = lines.last().map(|l| l.created_at);
    Ok(Json(PodLogHistoryResponse {
        retention: retention_info(oldest),
        lines,
    }))
}

pub fn agent_routes() -> Router<DAL> {
    Router::new().route(
        "/agents/:agent_id/work-orders/pending",
        get(list_pending_for_agent),
    )
}

// =============================================================================
// REQUEST/RESPONSE TYPES
// =============================================================================

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateWorkOrderRequest {
    pub work_type: String,
    pub yaml_content: String,
    #[serde(default)]
    pub max_retries: Option<i32>,
    #[serde(default)]
    pub backoff_seconds: Option<i32>,
    #[serde(default)]
    pub claim_timeout_seconds: Option<i32>,
    /// Maximum run time in seconds. The agent stops watching at this time
    /// and reports a failure. No value: no limit while the agent renews its
    /// claim.
    #[serde(default)]
    pub max_run_seconds: Option<i32>,
    #[serde(default)]
    pub targeting: Option<WorkOrderTargeting>,
    #[serde(default)]
    pub target_agent_ids: Option<Vec<Uuid>>,
}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct WorkOrderTargeting {
    #[serde(default)]
    pub agent_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub annotations: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ClaimWorkOrderRequest {
    pub agent_id: Uuid,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct RenewWorkOrderClaimRequest {
    /// The agent that holds the claim.
    pub agent_id: Uuid,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct CompleteWorkOrderRequest {
    pub success: bool,
    pub message: Option<String>,
    #[serde(default = "default_retryable")]
    pub retryable: bool,
}

fn default_retryable() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct ListWorkOrdersQuery {
    pub status: Option<String>,
    pub work_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListPendingQuery {
    pub work_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListLogQuery {
    pub work_type: Option<String>,
    pub success: Option<bool>,
    pub agent_id: Option<Uuid>,
    pub limit: Option<i64>,
}

// =============================================================================
// WHO MAY CALL (BROKKR-A-0013)
// =============================================================================

/// The routes for people take an admin PAK or a generator PAK. An agent PAK
/// has its own routes (pending, claim, complete) and gets nothing here.
fn require_admin_or_generator(auth: &AuthPayload) -> Result<(), ApiError> {
    if auth.admin || auth.generator.is_some() {
        Ok(())
    } else {
        warn!("A caller that is no admin and no generator asked for a work order route");
        Err(ApiError::forbidden(
            "work_order_access_denied",
            "admin or generator access required",
        ))
    }
}

/// A work order, or its log entry, is for its owner and for an admin. `owner`
/// is the generator that owns it; `None` is an admin's, which no generator
/// reads, also when it targets the generator's agents.
fn require_owner(auth: &AuthPayload, owner: Option<Uuid>, id: Uuid) -> Result<(), ApiError> {
    require_admin_or_generator(auth)?;
    if auth.admin || (owner.is_some() && auth.generator == owner) {
        Ok(())
    } else {
        warn!(
            "A generator asked for the work order {} of another owner",
            id
        );
        Err(ApiError::forbidden(
            "work_order_not_owned",
            "not authorized to access this work order",
        ))
    }
}

/// Who acts, for the audit log: an admin, or the generator of the PAK.
fn actor(auth: &AuthPayload) -> (&'static str, Option<Uuid>) {
    if auth.admin {
        (ACTOR_TYPE_ADMIN, None)
    } else {
        (ACTOR_TYPE_GENERATOR, auth.generator)
    }
}

// =============================================================================
// WORK ORDER MANAGEMENT
// =============================================================================

#[utoipa::path(
    get,
    path = "/work-orders",
    tag = "work-orders",
    params(
        ("status" = Option<String>, Query, description = "Filter by status"),
        ("work_type" = Option<String>, Query, description = "Filter by work type"),
        ("label" = Option<Vec<String>>, Query, description = "List only the work orders that target this label. Repeat the parameter to give more labels: a work order must have each one", explode = true)
    ),
    responses(
        (status = 200, description = "The work orders the caller may read: each one for an admin, its own for a generator", body = Vec<WorkOrder>),
        (status = 400, description = "A label filter is empty", body = ErrorResponse),
        (status = 403, description = "Forbidden - requires an admin PAK or a generator PAK", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn list_work_orders(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Query(params): Query<ListWorkOrdersQuery>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Vec<WorkOrder>>, ApiError> {
    info!("Handling request to list work orders");
    require_admin_or_generator(&auth_payload)?;
    let labels = labels_from_query(&pairs)?;

    // A generator gets its own; the owner is part of the query.
    let listed = match auth_payload.generator {
        Some(owner) if !auth_payload.admin => dal.work_orders().list_owned(
            owner,
            params.status.as_deref(),
            params.work_type.as_deref(),
            &labels,
        ),
        _ => dal.work_orders().list_filtered(
            params.status.as_deref(),
            params.work_type.as_deref(),
            &labels,
        ),
    };
    let work_orders = listed.map_err(|e| {
        error!("Failed to fetch work orders: {:?}", e);
        ApiError::internal("failed to fetch work orders")
    })?;
    info!("Successfully retrieved {} work orders", work_orders.len());
    Ok(Json(work_orders))
}

/// Refuses the target agents of a generator's work order that are not
/// registered with the generator. The code is the one the stack target gives
/// for the same reason.
pub fn refuse_unregistered_targets(
    dal: &DAL,
    owner: Uuid,
    agent_ids: &[Uuid],
) -> Result<(), ApiError> {
    let outside = dal
        .work_orders()
        .unregistered_targets(owner, agent_ids)
        .map_err(|e| {
            error!("Failed to check the target agents of a work order: {:?}", e);
            ApiError::internal("failed to check target agents")
        })?;
    match outside.first() {
        None => Ok(()),
        Some(agent_id) => Err(ApiError::forbidden(
            "agent_not_registered",
            format!(
                "target agent {agent_id} is not registered with the generator that owns the work order"
            ),
        )),
    }
}

#[utoipa::path(
    post,
    path = "/work-orders",
    tag = "work-orders",
    request_body = CreateWorkOrderRequest,
    responses(
        (status = 201, description = "Work order created; the caller owns it", body = WorkOrder),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 403, description = "Forbidden - requires an admin PAK or a generator PAK; or a generator named a target agent that is not registered with it", body = ErrorResponse),
        (status = 404, description = "A target agent was not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn create_work_order(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Extension(ws_registry): Extension<Arc<ConnectionRegistry>>,
    Json(request): Json<CreateWorkOrderRequest>,
) -> Result<(StatusCode, Json<WorkOrder>), ApiError> {
    info!("Handling request to create a new work order");
    require_admin_or_generator(&auth_payload)?;

    let targeting = request.targeting.unwrap_or_default();
    let legacy_agent_ids = request.target_agent_ids.unwrap_or_default();
    let agent_ids: Vec<Uuid> = targeting
        .agent_ids
        .unwrap_or_default()
        .into_iter()
        .chain(legacy_agent_ids)
        .collect();
    let labels = targeting.labels.unwrap_or_default();
    let annotations = targeting.annotations.unwrap_or_default();

    if agent_ids.is_empty() && labels.is_empty() && annotations.is_empty() {
        return Err(ApiError::bad_request(
            "no_targeting_specified",
            "at least one targeting method must be specified (agent_ids, labels, or annotations)",
        ));
    }

    // An admin PAK owns as an admin.
    let owner = if auth_payload.admin {
        None
    } else {
        auth_payload.generator
    };

    let new_work_order = NewWorkOrder::new(
        request.work_type,
        request.yaml_content,
        request.max_retries,
        request.backoff_seconds,
        request.claim_timeout_seconds,
    )
    .and_then(|w| w.with_max_run_seconds(request.max_run_seconds))
    .map_err(|e| ApiError::bad_request("invalid_work_order", e))?
    // The owner is the caller: a generator, or an admin (no generator id).
    .owned_by(owner);

    // A deleted agent still has its row, so the foreign key does not refuse
    // it; it could never claim the work order (BROKKR-T-0394).
    for agent_id in &agent_ids {
        dal.agents()
            .get(*agent_id)
            .map_err(|e| {
                error!("Failed to fetch target agent {}: {:?}", agent_id, e);
                ApiError::internal("failed to fetch target agent")
            })?
            .ok_or_else(|| {
                ApiError::not_found(
                    "agent_not_found",
                    format!("target agent {agent_id} not found"),
                )
            })?;
    }

    // A generator reaches only the agents registered with it (BROKKR-A-0013).
    // The check is before the insert, so a refusal leaves no work order row.
    // A label or an annotation needs no check here: the match gate
    // (`WorkOrdersDAL::matches`) lets only registered agents have the work
    // order.
    if let Some(owner) = owner {
        refuse_unregistered_targets(&dal, owner, &agent_ids)?;
    }

    let work_order = dal.work_orders().create(&new_work_order).map_err(|e| {
        error!("Failed to create work order: {:?}", e);
        ApiError::internal("failed to create work order")
    })?;

    let mut targeting_failed: Option<ApiError> = None;
    if !agent_ids.is_empty()
        && let Err(e) = dal.work_orders().add_targets(work_order.id, &agent_ids)
    {
        targeting_failed = Some(ApiError::from_diesel(e, "failed to add work order targets"));
    }
    if targeting_failed.is_none()
        && !labels.is_empty()
        && let Err(e) = dal.work_orders().add_labels(work_order.id, &labels)
    {
        targeting_failed = Some(ApiError::from_diesel(e, "failed to add work order labels"));
    }
    if targeting_failed.is_none()
        && !annotations.is_empty()
        && let Err(e) = dal
            .work_orders()
            .add_annotations(work_order.id, &annotations)
    {
        targeting_failed = Some(ApiError::from_diesel(
            e,
            "failed to add work order annotations",
        ));
    }

    if let Some(err) = targeting_failed {
        let _ = dal.work_orders().delete(work_order.id);
        return Err(err);
    }

    // Post-commit: push to each agent that the work order reaches, by a
    // target, a label or an annotation (BROKKR-T-0412). The REST poll stays
    // the source of truth.
    push_work_order(&ws_registry, &dal, &work_order);

    info!("Successfully created work order with ID: {}", work_order.id);
    let (actor_type, actor_id) = actor(&auth_payload);
    audit::log_action(
        actor_type,
        actor_id,
        ACTION_WORKORDER_CREATED,
        RESOURCE_TYPE_WORKORDER,
        Some(work_order.id),
        Some(serde_json::json!({ "work_type": work_order.work_type })),
        None,
        None,
    );
    Ok((StatusCode::CREATED, Json(work_order)))
}

#[utoipa::path(
    get,
    path = "/work-orders/{id}",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order ID")),
    responses(
        (status = 200, description = "Work order found", body = WorkOrder),
        (status = 403, description = "Forbidden - requires an admin PAK, or the PAK of the generator that owns the work order", body = ErrorResponse),
        (status = 404, description = "Work order not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn get_work_order(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
) -> Result<Json<WorkOrder>, ApiError> {
    info!("Handling request to get work order with ID: {}", id);
    require_admin_or_generator(&auth_payload)?;

    if let Some(work_order) = dal.work_orders().get(id).map_err(|e| {
        error!("Failed to fetch work order with ID {}: {:?}", id, e);
        ApiError::internal("failed to fetch work order")
    })? {
        require_owner(&auth_payload, work_order.owner_generator_id, id)?;
        info!("Successfully retrieved work order with ID: {}", id);
        return Ok(Json(work_order));
    }

    debug!("Work order {} not in active table, checking log", id);
    let log_entry = dal
        .work_orders()
        .get_log(id)
        .map_err(|e| {
            error!("Failed to fetch work order log with ID {}: {:?}", id, e);
            ApiError::internal("failed to fetch work order")
        })?
        .ok_or_else(|| {
            warn!("Work order not found with ID: {}", id);
            ApiError::not_found("work_order_not_found", "work order not found")
        })?;
    // The log entry keeps the owner of the work order.
    require_owner(&auth_payload, log_entry.owner_generator_id, id)?;

    info!(
        "Successfully retrieved completed work order with ID: {} from log",
        id
    );
    let status = if log_entry.success {
        "COMPLETED".to_string()
    } else {
        "FAILED".to_string()
    };
    let (last_error, last_error_at) = if !log_entry.success {
        (
            log_entry.result_message.clone(),
            Some(log_entry.completed_at),
        )
    } else {
        (None, None)
    };
    Ok(Json(WorkOrder {
        id: log_entry.id,
        created_at: log_entry.created_at,
        updated_at: log_entry.completed_at,
        work_type: log_entry.work_type,
        yaml_content: log_entry.yaml_content,
        status,
        claimed_by: log_entry.claimed_by,
        claimed_at: log_entry.claimed_at,
        retry_count: log_entry.retries_attempted,
        max_retries: 0,
        next_retry_after: None,
        backoff_seconds: 0,
        claim_timeout_seconds: 0,
        last_error,
        last_error_at,
        owner_generator_id: log_entry.owner_generator_id,
        renewed_at: None,
        max_run_seconds: None,
    }))
}

#[utoipa::path(
    delete,
    path = "/work-orders/{id}",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order ID")),
    responses(
        (status = 204, description = "Work order deleted"),
        (status = 403, description = "Forbidden - requires an admin PAK, or the PAK of the generator that owns the work order", body = ErrorResponse),
        (status = 404, description = "Work order not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn delete_work_order(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    info!("Handling request to delete work order with ID: {}", id);
    require_admin_or_generator(&auth_payload)?;

    // Read first: the owner decides who may delete.
    let work_order = dal
        .work_orders()
        .get(id)
        .map_err(|e| {
            error!("Failed to fetch work order with ID {}: {:?}", id, e);
            ApiError::internal("failed to fetch work order")
        })?
        .ok_or_else(|| {
            warn!("Work order not found with ID: {}", id);
            ApiError::not_found("work_order_not_found", "work order not found")
        })?;
    require_owner(&auth_payload, work_order.owner_generator_id, id)?;

    let deleted = dal.work_orders().delete(id).map_err(|e| {
        error!("Failed to delete work order with ID {}: {:?}", id, e);
        ApiError::internal("failed to delete work order")
    })?;

    if deleted == 0 {
        warn!("Work order not found with ID: {}", id);
        return Err(ApiError::not_found(
            "work_order_not_found",
            "work order not found",
        ));
    }
    info!("Successfully deleted work order with ID: {}", id);
    let (actor_type, actor_id) = actor(&auth_payload);
    audit::log_action(
        actor_type,
        actor_id,
        ACTION_WORKORDER_DELETED,
        RESOURCE_TYPE_WORKORDER,
        Some(id),
        Some(serde_json::json!({ "work_type": work_order.work_type })),
        None,
        None,
    );
    Ok(StatusCode::NO_CONTENT)
}

// =============================================================================
// AGENT OPERATIONS
// =============================================================================

#[utoipa::path(
    get,
    path = "/agents/{agent_id}/work-orders/pending",
    tag = "work-orders",
    params(
        ("agent_id" = Uuid, Path, description = "Agent ID"),
        ("work_type" = Option<String>, Query, description = "Filter by work type")
    ),
    responses(
        (status = 200, description = "List of pending work orders", body = Vec<WorkOrder>),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("agent_pak" = []))
)]
async fn list_pending_for_agent(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(agent_id): Path<Uuid>,
    Query(params): Query<ListPendingQuery>,
) -> Result<Json<Vec<WorkOrder>>, ApiError> {
    info!(
        "Handling request to list pending work orders for agent: {}",
        agent_id
    );

    if !auth_payload.admin && auth_payload.agent != Some(agent_id) {
        warn!("Unauthorized attempt to list pending work orders for agent");
        return Err(ApiError::forbidden(
            "agent_pak_mismatch",
            "agent PAK does not match the agent ID",
        ));
    }

    let work_orders = dal
        .work_orders()
        .list_pending_for_agent(agent_id, params.work_type.as_deref())
        .map_err(|e| {
            error!(
                "Failed to fetch pending work orders for agent {}: {:?}",
                agent_id, e
            );
            ApiError::internal("failed to fetch pending work orders")
        })?;

    info!(
        "Successfully retrieved {} pending work orders for agent {}",
        work_orders.len(),
        agent_id
    );
    Ok(Json(work_orders))
}

#[utoipa::path(
    post,
    path = "/work-orders/{id}/claim",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order ID")),
    request_body = ClaimWorkOrderRequest,
    responses(
        (status = 200, description = "Work order claimed", body = WorkOrder),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Work order not found or not claimable", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("agent_pak" = []))
)]
async fn claim_work_order(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
    Json(request): Json<ClaimWorkOrderRequest>,
) -> Result<Json<WorkOrder>, ApiError> {
    info!(
        "Handling request to claim work order {} by agent {}",
        id, request.agent_id
    );

    if !auth_payload.admin && auth_payload.agent != Some(request.agent_id) {
        warn!("Unauthorized attempt to claim work order");
        return Err(ApiError::forbidden(
            "agent_pak_mismatch",
            "agent PAK does not match the claiming agent",
        ));
    }

    match dal.work_orders().claim(id, request.agent_id) {
        Ok(work_order) => {
            info!(
                "Successfully claimed work order {} by agent {}",
                id, request.agent_id
            );
            audit::log_action(
                ACTOR_TYPE_AGENT,
                Some(request.agent_id),
                ACTION_WORKORDER_CLAIMED,
                RESOURCE_TYPE_WORKORDER,
                Some(id),
                None,
                None,
                None,
            );
            Ok(Json(work_order))
        }
        Err(diesel::result::Error::NotFound) => {
            warn!(
                "Work order {} not found or not claimable by agent {}",
                id, request.agent_id
            );
            Err(ApiError::not_found(
                "work_order_not_claimable",
                "work order not found or not claimable",
            ))
        }
        Err(e) => {
            error!("Failed to claim work order {}: {:?}", id, e);
            Err(ApiError::internal("failed to claim work order"))
        }
    }
}

#[utoipa::path(
    post,
    path = "/work-orders/{id}/renew",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order ID")),
    request_body = RenewWorkOrderClaimRequest,
    responses(
        (status = 200, description = "Claim renewed: the claim timeout starts again from now", body = WorkOrder),
        (status = 403, description = "Forbidden - the agent PAK does not match the agent ID", body = ErrorResponse),
        (status = 404, description = "Work order not found: it ended or was deleted", body = ErrorResponse),
        (status = 409, description = "The agent does not hold the claim: the work order went back to PENDING or another agent claimed it. The agent must stop and must not report a result.", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("agent_pak" = []))
)]
async fn renew_work_order_claim(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
    Json(request): Json<RenewWorkOrderClaimRequest>,
) -> Result<Json<WorkOrder>, ApiError> {
    debug!(
        "Handling request to renew the claim on work order {} by agent {}",
        id, request.agent_id
    );

    if !auth_payload.admin && auth_payload.agent != Some(request.agent_id) {
        warn!("Unauthorized attempt to renew a work order claim");
        return Err(ApiError::forbidden(
            "agent_pak_mismatch",
            "agent PAK does not match the agent ID",
        ));
    }

    match dal.work_orders().renew(id, request.agent_id) {
        Ok(work_order) => Ok(Json(work_order)),
        Err(RenewError::NotFound) => Err(ApiError::not_found(
            "work_order_not_found",
            "work order not found",
        )),
        Err(RenewError::ClaimLost) => {
            warn!(
                "Agent {} tried to renew work order {} but does not hold its claim",
                request.agent_id, id
            );
            Err(ApiError::conflict(
                "work_order_claim_lost",
                "the agent does not hold the claim on this work order",
            ))
        }
        Err(RenewError::Database(e)) => {
            error!("Failed to renew claim on work order {}: {:?}", id, e);
            Err(ApiError::internal("failed to renew work order claim"))
        }
    }
}

#[utoipa::path(
    post,
    path = "/work-orders/{id}/complete",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order ID")),
    request_body = CompleteWorkOrderRequest,
    responses(
        // Note: at runtime this endpoint may also return 202 with a
        // `{"status":"retry_scheduled"}` payload when the work order failed
        // but has retries remaining. Progenitor (and most SDK generators)
        // require a single distinct success response type per operation, so
        // the 202 case is intentionally omitted here. SDK consumers that need
        // to react to retry scheduling should match on the raw status code.
        (status = 200, description = "Work order completed", body = WorkOrderLog),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "Work order not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("agent_pak" = []))
)]
async fn complete_work_order(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
    Json(request): Json<CompleteWorkOrderRequest>,
) -> Result<axum::response::Response, ApiError> {
    info!(
        "Handling request to complete work order {} (success: {})",
        id, request.success
    );

    let work_order = dal
        .work_orders()
        .get(id)
        .map_err(|e| {
            error!("Failed to fetch work order {}: {:?}", id, e);
            ApiError::internal("failed to fetch work order")
        })?
        .ok_or_else(|| ApiError::not_found("work_order_not_found", "work order not found"))?;

    if !auth_payload.admin && auth_payload.agent != work_order.claimed_by {
        warn!("Unauthorized attempt to complete work order");
        return Err(ApiError::forbidden(
            "work_order_not_claimed_by_agent",
            "work order is not claimed by this agent",
        ));
    }

    if request.success {
        let log_entry = dal
            .work_orders()
            .complete_success(id, request.message)
            .map_err(|e| {
                error!("Failed to complete work order {}: {:?}", id, e);
                ApiError::internal("failed to complete work order")
            })?;
        info!("Successfully completed work order {} with success", id);
        audit::log_action(
            ACTOR_TYPE_AGENT,
            auth_payload.agent,
            ACTION_WORKORDER_COMPLETED,
            RESOURCE_TYPE_WORKORDER,
            Some(id),
            None,
            None,
            None,
        );
        Ok((StatusCode::OK, Json(log_entry)).into_response())
    } else {
        let error_message = request
            .message
            .unwrap_or_else(|| "Unknown error".to_string());
        match dal
            .work_orders()
            .complete_failure(id, error_message, request.retryable)
            .map_err(|e| {
                error!("Failed to complete work order {} with failure: {:?}", id, e);
                ApiError::internal("failed to complete work order")
            })? {
            Some(log_entry) => {
                if request.retryable {
                    info!(
                        "Work order {} failed and exceeded max retries, moved to log",
                        id
                    );
                } else {
                    info!(
                        "Work order {} failed with non-retryable error, moved to log",
                        id
                    );
                }
                audit::log_action(
                    ACTOR_TYPE_AGENT,
                    auth_payload.agent,
                    ACTION_WORKORDER_FAILED,
                    RESOURCE_TYPE_WORKORDER,
                    Some(id),
                    Some(serde_json::json!({ "retryable": request.retryable })),
                    None,
                    None,
                );
                Ok((StatusCode::OK, Json(log_entry)).into_response())
            }
            None => {
                info!("Work order {} failed and scheduled for retry", id);
                audit::log_action(
                    ACTOR_TYPE_AGENT,
                    auth_payload.agent,
                    ACTION_WORKORDER_RETRY,
                    RESOURCE_TYPE_WORKORDER,
                    Some(id),
                    None,
                    None,
                    None,
                );
                Ok((
                    StatusCode::ACCEPTED,
                    Json(serde_json::json!({"status": "retry_scheduled"})),
                )
                    .into_response())
            }
        }
    }
}

// =============================================================================
// WORK ORDER LOG
// =============================================================================

#[utoipa::path(
    get,
    path = "/work-order-log",
    tag = "work-orders",
    params(
        ("work_type" = Option<String>, Query, description = "Filter by work type"),
        ("success" = Option<bool>, Query, description = "Filter by success status"),
        ("agent_id" = Option<Uuid>, Query, description = "Filter by agent ID"),
        ("limit" = Option<i64>, Query, description = "Limit number of results")
    ),
    responses(
        (status = 200, description = "The log entries the caller may read: each one for an admin, those of its own work orders for a generator", body = Vec<WorkOrderLog>),
        (status = 403, description = "Forbidden - requires an admin PAK or a generator PAK", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn list_work_order_log(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Query(params): Query<ListLogQuery>,
) -> Result<Json<Vec<WorkOrderLog>>, ApiError> {
    info!("Handling request to list work order log");
    require_admin_or_generator(&auth_payload)?;

    // A generator gets the entries of its own work orders; the owner is part
    // of the query.
    let listed = match auth_payload.generator {
        Some(owner) if !auth_payload.admin => dal.work_orders().list_log_owned(
            owner,
            params.work_type.as_deref(),
            params.success,
            params.agent_id,
            params.limit,
        ),
        _ => dal.work_orders().list_log(
            params.work_type.as_deref(),
            params.success,
            params.agent_id,
            params.limit,
        ),
    };
    let log_entries = listed.map_err(|e| {
        error!("Failed to fetch work order log: {:?}", e);
        ApiError::internal("failed to fetch work order log")
    })?;
    info!(
        "Successfully retrieved {} work order log entries",
        log_entries.len()
    );
    Ok(Json(log_entries))
}

#[utoipa::path(
    get,
    path = "/work-order-log/{id}",
    tag = "work-orders",
    params(("id" = Uuid, Path, description = "Work order log ID")),
    responses(
        (status = 200, description = "Work order log entry found", body = WorkOrderLog),
        (status = 403, description = "Forbidden - requires an admin PAK, or the PAK of the generator that owned the work order", body = ErrorResponse),
        (status = 404, description = "Work order log entry not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
async fn get_work_order_log(
    State(dal): State<DAL>,
    Extension(auth_payload): Extension<AuthPayload>,
    Path(id): Path<Uuid>,
) -> Result<Json<WorkOrderLog>, ApiError> {
    info!(
        "Handling request to get work order log entry with ID: {}",
        id
    );
    require_admin_or_generator(&auth_payload)?;

    let log_entry = dal
        .work_orders()
        .get_log(id)
        .map_err(|e| {
            error!(
                "Failed to fetch work order log entry with ID {}: {:?}",
                id, e
            );
            ApiError::internal("failed to fetch work order log entry")
        })?
        .ok_or_else(|| {
            warn!("Work order log entry not found with ID: {}", id);
            ApiError::not_found(
                "work_order_log_entry_not_found",
                "work order log entry not found",
            )
        })?;
    require_owner(&auth_payload, log_entry.owner_generator_id, id)?;
    info!(
        "Successfully retrieved work order log entry with ID: {}",
        id
    );
    Ok(Json(log_entry))
}
