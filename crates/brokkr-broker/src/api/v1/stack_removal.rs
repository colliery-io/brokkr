/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Removal reports of a deleted stack (BROKKR-T-0425).
//!
//! A stack is deleted softly. Each agent that served it finds the stack gone
//! from its stacks on its next poll and removes the resources. Before this
//! module the agent only logged that, so nothing told the caller when the
//! clusters were clean.
//!
//! - `POST /agents/{id}/stacks/{stack_id}/removal`: the agent reports that it
//!   removed (or failed to remove) the resources of a deleted stack. The report
//!   is an agent event of type [`REMOVAL_EVENT_TYPE`] on the stack's deletion
//!   marker. Agent events on a soft-deleted stack stay, so the report outlives
//!   the delete.
//! - `GET /stacks/{id}/removal`: the agents that serve the stack now (before
//!   the delete) and the newest report of each agent (after it). `brokkr stack
//!   delete --wait` reads it before and after the delete.

use crate::api::v1::error::{ApiError, ErrorResponse};
use crate::api::v1::middleware::AuthPayload;
use crate::dal::DAL;
use axum::http::StatusCode;
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::{get, post},
};
use brokkr_models::models::agent_events::{AgentEvent, NewAgentEvent};
use brokkr_models::models::stacks::Stack;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use tracing::{error, info, warn};
use utoipa::ToSchema;
use uuid::Uuid;

/// The `event_type` of a removal report.
pub const REMOVAL_EVENT_TYPE: &str = "REMOVE";

pub fn routes() -> Router<DAL> {
    info!("Setting up stack removal routes");
    Router::new()
        .route(
            "/agents/:id/stacks/:stack_id/removal",
            post(report_stack_removal),
        )
        .route("/stacks/:id/removal", get(get_stack_removal))
}

/// The report of an agent: it removed the resources of a deleted stack, or it
/// failed to.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StackRemovalRequest {
    /// `SUCCESS` or `FAILURE`.
    #[schema(example = "SUCCESS")]
    pub status: String,
    /// Optional detail, for example the error of a failed removal.
    pub message: Option<String>,
}

/// The newest removal report of one agent.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub struct StackRemovalReport {
    /// The agent that reported.
    pub agent_id: Uuid,
    /// `SUCCESS` or `FAILURE`.
    pub status: String,
    /// Optional detail from the agent.
    pub message: Option<String>,
    /// When the broker recorded the report.
    pub reported_at: DateTime<Utc>,
}

/// Where the removal of a stack is.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StackRemovalResponse {
    /// The stack.
    pub stack_id: Uuid,
    /// When the stack was deleted; null while it is not deleted.
    pub deleted_at: Option<DateTime<Utc>>,
    /// The agents that serve the stack now, sorted by id. Empty after the
    /// delete: read it before the delete to know which agents must report.
    pub agents: Vec<Uuid>,
    /// The newest removal report of each agent, sorted by agent id.
    pub reports: Vec<StackRemovalReport>,
}

/// The newest removal report of each agent, sorted by agent id. `events` is
/// newest first, as [`crate::dal::agent_events::AgentEventsDAL::get_events`]
/// gives it; events of other types are ignored.
pub fn newest_reports(events: &[AgentEvent]) -> Vec<StackRemovalReport> {
    let mut seen = HashSet::new();
    let mut reports: Vec<StackRemovalReport> = events
        .iter()
        .filter(|e| e.event_type == REMOVAL_EVENT_TYPE)
        .filter(|e| seen.insert(e.agent_id))
        .map(|e| StackRemovalReport {
            agent_id: e.agent_id,
            status: e.status.clone(),
            message: e.message.clone(),
            reported_at: e.created_at,
        })
        .collect();
    reports.sort_by_key(|r| r.agent_id);
    reports
}

/// The stack, deleted or not, if the caller may read it: an admin, or the
/// generator that owns it.
fn fetch_owned_stack_including_deleted(
    dal: &DAL,
    auth: &AuthPayload,
    stack_id: Uuid,
) -> Result<Stack, ApiError> {
    let stack = dal
        .stacks()
        .get_including_deleted(stack_id)
        .map_err(|e| {
            error!("Failed to fetch stack {}: {:?}", stack_id, e);
            ApiError::internal("failed to fetch stack")
        })?
        .ok_or_else(|| ApiError::not_found("stack_not_found", "stack not found"))?;
    if !auth.admin && auth.generator != Some(stack.generator_id) {
        warn!("Unauthorized access to the removal of stack {}", stack_id);
        return Err(ApiError::forbidden(
            "stack_not_owned",
            "not authorized to access this stack",
        ));
    }
    Ok(stack)
}

#[utoipa::path(
    post, path = "/agents/{id}/stacks/{stack_id}/removal", tag = "agent-events",
    params(
        ("id" = Uuid, Path, description = "ID of the agent that reports"),
        ("stack_id" = Uuid, Path, description = "ID of the deleted stack"),
    ),
    request_body = StackRemovalRequest,
    responses(
        (status = 201, description = "Report recorded", body = AgentEvent),
        (status = 400, description = "Bad status", body = ErrorResponse),
        (status = 403, description = "Forbidden: not this agent and not an admin", body = ErrorResponse),
        (status = 404, description = "Stack not found", body = ErrorResponse),
        (status = 409, description = "The stack is not deleted", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("agent_pak" = []))
)]
pub(crate) async fn report_stack_removal(
    State(dal): State<DAL>,
    Extension(auth): Extension<AuthPayload>,
    Path((agent_id, stack_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<StackRemovalRequest>,
) -> Result<(StatusCode, Json<AgentEvent>), ApiError> {
    if !(auth.admin || auth.agent == Some(agent_id)) {
        return Err(ApiError::forbidden(
            "agent_pak_mismatch",
            "not authorized for this agent",
        ));
    }
    let stack = dal
        .stacks()
        .get_including_deleted(stack_id)
        .map_err(|e| {
            error!("Failed to fetch stack {}: {:?}", stack_id, e);
            ApiError::internal("failed to fetch stack")
        })?
        .ok_or_else(|| ApiError::not_found("stack_not_found", "stack not found"))?;
    // A stack that is not deleted: the agent lost it by a target or label
    // change. That is not the removal of a deleted stack.
    if stack.deleted_at.is_none() {
        return Err(ApiError::conflict(
            "stack_not_deleted",
            "the stack is not deleted",
        ));
    }
    let marker = dal
        .deployment_objects()
        .get_deletion_marker(stack_id)
        .map_err(|e| {
            error!(
                "Failed to fetch the deletion marker of stack {}: {:?}",
                stack_id, e
            );
            ApiError::internal("failed to fetch the deletion marker")
        })?
        .ok_or_else(|| {
            ApiError::conflict("stack_not_deleted", "the stack has no deletion marker")
        })?;
    let event = NewAgentEvent::new(
        agent_id,
        marker.id,
        REMOVAL_EVENT_TYPE.to_string(),
        body.status.to_uppercase(),
        body.message,
    )
    .map_err(|e| ApiError::bad_request("invalid_removal_report", e))?;
    let event = dal.agent_events().create(&event).map_err(|e| {
        ApiError::from_diesel(
            e,
            format!("failed to record the removal by agent {agent_id}"),
        )
    })?;
    info!(
        %agent_id, %stack_id, status = %event.status,
        "recorded the removal report of a deleted stack"
    );
    Ok((StatusCode::CREATED, Json(event)))
}

#[utoipa::path(
    get, path = "/stacks/{id}/removal", tag = "stacks",
    params(("id" = Uuid, Path, description = "ID of the stack, deleted or not")),
    responses(
        (status = 200, description = "The agents of the stack and their removal reports", body = StackRemovalResponse),
        (status = 403, description = "Forbidden: not an admin, and not the generator that owns the stack", body = ErrorResponse),
        (status = 404, description = "Stack not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    ),
    security(("admin_pak" = []), ("generator_pak" = []))
)]
pub(crate) async fn get_stack_removal(
    State(dal): State<DAL>,
    Extension(auth): Extension<AuthPayload>,
    Path(stack_id): Path<Uuid>,
) -> Result<Json<StackRemovalResponse>, ApiError> {
    let stack = fetch_owned_stack_including_deleted(&dal, &auth, stack_id)?;
    let agents = if stack.deleted_at.is_none() {
        dal.stacks().agents_serving(stack_id).map_err(|e| {
            error!("Failed to fetch the agents of stack {}: {:?}", stack_id, e);
            ApiError::internal("failed to fetch the agents of the stack")
        })?
    } else {
        Vec::new()
    };
    let events = dal
        .agent_events()
        .get_events(Some(stack_id), None)
        .map_err(|e| {
            error!("Failed to fetch the events of stack {}: {:?}", stack_id, e);
            ApiError::internal("failed to fetch the removal reports")
        })?;
    Ok(Json(StackRemovalResponse {
        stack_id,
        deleted_at: stack.deleted_at,
        agents,
        reports: newest_reports(&events),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn event(agent: u128, event_type: &str, status: &str, secs: i64) -> AgentEvent {
        let at = Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap();
        AgentEvent {
            id: Uuid::new_v4(),
            created_at: at,
            updated_at: at,
            deleted_at: None,
            agent_id: Uuid::from_u128(agent),
            deployment_object_id: Uuid::from_u128(99),
            event_type: event_type.to_string(),
            status: status.to_string(),
            message: None,
        }
    }

    #[test]
    fn newest_report_per_agent_wins_and_other_events_are_ignored() {
        // Newest first, as the DAL gives them.
        let events = vec![
            event(2, "DEPLOY", "SUCCESS", 30),
            event(1, REMOVAL_EVENT_TYPE, "SUCCESS", 20),
            event(1, REMOVAL_EVENT_TYPE, "FAILURE", 10),
            event(3, "DEPLOY", "FAILURE", 5),
        ];
        let reports = newest_reports(&events);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].agent_id, Uuid::from_u128(1));
        assert_eq!(reports[0].status, "SUCCESS");
    }

    #[test]
    fn reports_are_sorted_by_agent() {
        let events = vec![
            event(5, REMOVAL_EVENT_TYPE, "SUCCESS", 2),
            event(4, REMOVAL_EVENT_TYPE, "FAILURE", 1),
        ];
        let ids: Vec<Uuid> = newest_reports(&events)
            .into_iter()
            .map(|r| r.agent_id)
            .collect();
        assert_eq!(ids, vec![Uuid::from_u128(4), Uuid::from_u128(5)]);
    }
}
