/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Removal reports of a deleted stack (BROKKR-T-0425).

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use crate::fixtures::TestFixture;

async fn call(
    app: Router,
    method: &str,
    uri: String,
    pak: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {pak}"));
    let body = match body {
        Some(b) => {
            req = req.header("Content-Type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let response = app.oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn test_removal_lists_agents_before_and_reports_after_the_delete() {
    let fixture = TestFixture::new();
    let app = fixture.create_test_router().with_state(fixture.dal.clone());
    let (generator, generator_pak) =
        fixture.create_test_generator_with_pak("removal-gen".to_string(), None);
    let stack = fixture.create_test_stack("removal-stack".to_string(), None, generator.id);
    let (agent, agent_pak) =
        fixture.create_test_agent_with_pak("removal-agent".to_string(), "c1".to_string());
    fixture.create_test_agent_target(agent.id, stack.id);

    // Before the delete: the agent serves the stack, no report.
    let (status, before) = call(
        app.clone(),
        "GET",
        format!("/api/v1/stacks/{}/removal", stack.id),
        &generator_pak,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["agents"], json!([agent.id]));
    assert_eq!(before["deleted_at"], Value::Null);
    assert_eq!(before["reports"], json!([]));

    // A report for a stack that is not deleted: 409.
    let (status, _) = call(
        app.clone(),
        "POST",
        format!("/api/v1/agents/{}/stacks/{}/removal", agent.id, stack.id),
        &agent_pak,
        Some(json!({"status": "SUCCESS"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    fixture.dal.stacks().soft_delete(stack.id).unwrap();

    // Another agent's PAK cannot report for this agent.
    let (_other, other_pak) =
        fixture.create_test_agent_with_pak("removal-other".to_string(), "c2".to_string());
    let (status, _) = call(
        app.clone(),
        "POST",
        format!("/api/v1/agents/{}/stacks/{}/removal", agent.id, stack.id),
        &other_pak,
        Some(json!({"status": "SUCCESS"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(
        app.clone(),
        "POST",
        format!("/api/v1/agents/{}/stacks/{}/removal", agent.id, stack.id),
        &agent_pak,
        Some(json!({"status": "SUCCESS"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // After the delete: the stack is still readable here, with the report.
    let (status, after) = call(
        app.clone(),
        "GET",
        format!("/api/v1/stacks/{}/removal", stack.id),
        &generator_pak,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_ne!(after["deleted_at"], Value::Null);
    assert_eq!(after["agents"], json!([]));
    assert_eq!(after["reports"][0]["agent_id"], json!(agent.id));
    assert_eq!(after["reports"][0]["status"], json!("SUCCESS"));
}

#[tokio::test]
async fn test_removal_is_refused_to_another_generator_and_unknown_stacks() {
    let fixture = TestFixture::new();
    let app = fixture.create_test_router().with_state(fixture.dal.clone());
    let (owner, _) = fixture.create_test_generator_with_pak("owner-gen".to_string(), None);
    let (_other, other_pak) = fixture.create_test_generator_with_pak("other-gen".to_string(), None);
    let stack = fixture.create_test_stack("owned-stack".to_string(), None, owner.id);

    let (status, _) = call(
        app.clone(),
        "GET",
        format!("/api/v1/stacks/{}/removal", stack.id),
        &other_pak,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = call(
        app.clone(),
        "GET",
        format!("/api/v1/stacks/{}/removal", Uuid::new_v4()),
        &fixture.admin_pak,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], json!("stack_not_found"));
}

#[tokio::test]
async fn test_removal_report_rejects_a_bad_status() {
    let fixture = TestFixture::new();
    let app = fixture.create_test_router().with_state(fixture.dal.clone());
    let (generator, _) = fixture.create_test_generator_with_pak("bad-gen".to_string(), None);
    let stack = fixture.create_test_stack("bad-stack".to_string(), None, generator.id);
    let (agent, agent_pak) =
        fixture.create_test_agent_with_pak("bad-agent".to_string(), "c1".to_string());
    fixture.dal.stacks().soft_delete(stack.id).unwrap();

    let (status, _) = call(
        app,
        "POST",
        format!("/api/v1/agents/{}/stacks/{}/removal", agent.id, stack.id),
        &agent_pak,
        Some(json!({"status": "DONE"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
