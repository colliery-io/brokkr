/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

use super::{IsolatedDb, eventually};
use axum::http::{HeaderMap, StatusCode};
use axum::{Router, routing::post};
use brokkr_broker::utils::background_tasks::*;
use brokkr_broker::utils::encryption::{EncryptionKey, encrypt_string};
use brokkr_broker::ws::{ConnectionRegistry, FleetBroadcaster};
use brokkr_models::models::{
    agent_events::NewAgentEvent,
    agent_targets::NewAgentTarget,
    audit_logs::{ACTION_AGENT_CREATED, ACTOR_TYPE_ADMIN, NewAuditLog, RESOURCE_TYPE_AGENT},
    diagnostic_requests::NewDiagnosticRequest,
    webhooks::{BrokkrEvent, NewWebhookDelivery, NewWebhookSubscription, WebhookDelivery},
    work_orders::{NewWorkOrder, NewWorkOrderTarget},
};
use brokkr_wire::WsMessage;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// The first tick of each task is immediate. A test with this interval sees
/// one pass only.
const ONE_HOUR: u64 = 3600;

// ==================== Webhook delivery ====================

/// Starts an HTTP server that answers each POST with `status`. It gives the
/// URL and a channel with the Authorization header and the body of each request.
async fn receiver(status: StatusCode) -> (String, mpsc::UnboundedReceiver<(String, String)>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/hook",
        post(move |headers: HeaderMap, body: String| async move {
            let auth = headers
                .get("authorization")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            tx.send((auth, body)).unwrap();
            status
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, rx)
}

fn delivery(db: &IsolatedDb, url_encrypted: Vec<u8>, max_retries: i32) -> WebhookDelivery {
    let subscription = db
        .dal
        .webhook_subscriptions()
        .create(&NewWebhookSubscription {
            name: "subscription".to_string(),
            url_encrypted,
            auth_header_encrypted: Some(encrypt_string("Bearer test-token").unwrap()),
            event_types: vec![Some("deployment.applied".to_string())],
            filters: None,
            target_labels: None,
            enabled: true,
            max_retries,
            timeout_seconds: 5,
            created_by: None,
        })
        .unwrap();
    let event = BrokkrEvent::new(
        "deployment.applied",
        serde_json::json!({"status": "applied"}),
    );
    db.dal
        .webhook_deliveries()
        .create(&NewWebhookDelivery::new(subscription.id, &event, None).unwrap())
        .unwrap()
}

fn stored(db: &IsolatedDb, id: Uuid) -> WebhookDelivery {
    db.dal.webhook_deliveries().get(id).unwrap().unwrap()
}

/// Runs the delivery worker until `delivery` has the status `expected`.
async fn deliver(db: &IsolatedDb, id: Uuid, expected: &str) -> WebhookDelivery {
    start_webhook_delivery_task(
        db.dal.clone(),
        WebhookDeliveryConfig {
            interval_seconds: ONE_HOUR,
            batch_size: 10,
        },
        None,
    );
    eventually(&format!("the delivery is {expected}"), || {
        stored(db, id).status == expected
    })
    .await;
    stored(db, id)
}

#[tokio::test]
async fn test_webhook_worker_sends_the_payload_and_records_success() {
    let db = IsolatedDb::new();
    let (url, mut requests) = receiver(StatusCode::OK).await;
    let pending = delivery(&db, encrypt_string(&url).unwrap(), 5);

    let done = deliver(&db, pending.id, "success").await;

    let (auth, body) = requests.try_recv().expect("the receiver got a request");
    assert_eq!(auth, "Bearer test-token");
    assert_eq!(body, pending.payload);
    assert!(requests.try_recv().is_err(), "one delivery is one request");
    assert!(done.completed_at.is_some());
}

#[tokio::test]
async fn test_webhook_worker_schedules_a_retry_after_a_server_error() {
    let db = IsolatedDb::new();
    let (url, _requests) = receiver(StatusCode::SERVICE_UNAVAILABLE).await;
    let pending = delivery(&db, encrypt_string(&url).unwrap(), 5);

    let failed = deliver(&db, pending.id, "failed").await;

    assert_eq!(failed.attempts, 1);
    assert!(failed.next_retry_at.is_some());
    assert!(failed.last_error.unwrap().contains("503"));
}

#[tokio::test]
async fn test_webhook_worker_does_not_retry_a_client_error() {
    let db = IsolatedDb::new();
    let (url, _requests) = receiver(StatusCode::NOT_FOUND).await;
    let pending = delivery(&db, encrypt_string(&url).unwrap(), 5);

    let dead = deliver(&db, pending.id, "dead").await;

    assert_eq!(dead.attempts, 1);
    assert!(dead.next_retry_at.is_none());
    assert!(dead.last_error.unwrap().contains("404"));
}

#[tokio::test]
async fn test_webhook_worker_stops_a_delivery_with_a_url_it_cannot_decrypt() {
    let db = IsolatedDb::new();
    let other_key = EncryptionKey::generate();
    let url = other_key.encrypt(b"http://127.0.0.1:9/hook").unwrap();
    let pending = delivery(&db, url, 5);

    let dead = deliver(&db, pending.id, "dead").await;

    assert!(dead.last_error.unwrap().contains("Failed to decrypt URL"));
}

// ==================== Cleanup ====================

#[tokio::test]
async fn test_webhook_cleanup_removes_only_old_completed_deliveries() {
    let db = IsolatedDb::new();
    let url = encrypt_string("http://127.0.0.1:9/hook").unwrap();
    let [old_success, old_dead, old_pending, new_success] =
        [(); 4].map(|_| delivery(&db, url.clone(), 5).id);
    let deliveries = db.dal.webhook_deliveries();
    deliveries.mark_success(old_success).unwrap();
    deliveries.mark_dead(old_dead, "error").unwrap();
    deliveries.mark_success(new_success).unwrap();
    db.sql(&format!(
        "UPDATE webhook_deliveries SET created_at = NOW() - INTERVAL '8 days' \
         WHERE id <> '{new_success}'"
    ));

    start_webhook_cleanup_task(
        db.dal.clone(),
        WebhookCleanupConfig {
            interval_seconds: ONE_HOUR,
            retention_days: 7,
        },
        None,
    );

    eventually("the old deliveries are gone", || {
        deliveries.get(old_success).unwrap().is_none()
            && deliveries.get(old_dead).unwrap().is_none()
    })
    .await;
    assert!(deliveries.get(old_pending).unwrap().is_some());
    assert!(deliveries.get(new_success).unwrap().is_some());
}

#[tokio::test]
async fn test_audit_log_cleanup_removes_only_old_entries() {
    let db = IsolatedDb::new();
    let [old, new] = [(); 2].map(|_| {
        let entry = NewAuditLog::new(
            ACTOR_TYPE_ADMIN,
            None,
            ACTION_AGENT_CREATED,
            RESOURCE_TYPE_AGENT,
            None,
        );
        db.dal.audit_logs().create(&entry.unwrap()).unwrap().id
    });
    db.sql(&format!(
        "UPDATE audit_logs SET created_at = NOW() - INTERVAL '91 days' WHERE id = '{old}'"
    ));

    start_audit_log_cleanup_task(
        db.dal.clone(),
        AuditLogCleanupConfig {
            interval_seconds: ONE_HOUR,
            retention_days: 90,
        },
    );

    eventually("the old entry is gone", || {
        db.dal.audit_logs().get(old).unwrap().is_none()
    })
    .await;
    assert!(db.dal.audit_logs().get(new).unwrap().is_some());
}

#[tokio::test]
async fn test_agent_events_cleanup_removes_only_old_events() {
    let db = IsolatedDb::new();
    let agent = db.agent();
    let object = db.deployment_object(&db.stack());
    let [old, new] = [(); 2].map(|_| {
        let event = NewAgentEvent::new(
            agent.id,
            object.id,
            "DEPLOY".to_string(),
            "SUCCESS".to_string(),
            None,
        );
        db.dal.agent_events().create(&event.unwrap()).unwrap().id
    });
    db.sql(&format!(
        "UPDATE agent_events SET created_at = NOW() - INTERVAL '31 days' WHERE id = '{old}'"
    ));

    start_agent_events_cleanup_task(
        db.dal.clone(),
        AgentEventsCleanupConfig {
            interval_seconds: ONE_HOUR,
            retention_days: 30,
        },
    );

    let events = db.dal.agent_events();
    eventually("the old event is gone", || {
        events.get_including_deleted(old).unwrap().is_none()
    })
    .await;
    assert!(events.get(new).unwrap().is_some());
}

#[tokio::test]
async fn test_diagnostic_cleanup_expires_and_removes_requests() {
    let db = IsolatedDb::new();
    let agent = db.agent();
    let object = db.deployment_object(&db.stack());
    let requests = db.dal.diagnostic_requests();
    let [unclaimed, abandoned, finished, current] = [(); 4].map(|_| {
        requests
            .create(&NewDiagnosticRequest::new(agent.id, object.id, None, Some(60)).unwrap())
            .unwrap()
            .id
    });
    requests.claim(abandoned).unwrap();
    requests.claim(finished).unwrap();
    requests.complete(finished).unwrap();
    db.sql(&format!(
        "UPDATE diagnostic_requests SET expires_at = NOW() - INTERVAL '1 minute' \
         WHERE id IN ('{unclaimed}', '{abandoned}')"
    ));
    db.sql(&format!(
        "UPDATE diagnostic_requests SET created_at = NOW() - INTERVAL '2 hours' \
         WHERE id = '{finished}'"
    ));

    start_diagnostic_cleanup_task(
        db.dal.clone(),
        DiagnosticCleanupConfig {
            interval_seconds: ONE_HOUR,
            max_age_hours: 1,
        },
        None,
    );

    eventually("the old finished request is gone", || {
        requests.get(finished).unwrap().is_none()
    })
    .await;
    let status = |id| requests.get(id).unwrap().unwrap().status;
    assert_eq!(status(unclaimed), "expired");
    assert_eq!(status(abandoned), "failed");
    assert_eq!(status(current), "pending");
}

// ==================== Work orders ====================

#[tokio::test]
async fn test_work_order_maintenance_returns_work_orders_to_pending() {
    let db = IsolatedDb::new();
    let agent = db.agent();
    let orders = db.dal.work_orders();
    let [stale, active, retry] = [(); 3].map(|_| {
        let order = NewWorkOrder::new(
            "custom".to_string(),
            "yaml".to_string(),
            None,
            None,
            Some(60),
        );
        let id = orders.create(&order.unwrap()).unwrap().id;
        orders
            .add_target(&NewWorkOrderTarget::new(id, agent.id).unwrap())
            .unwrap();
        orders.claim(id, agent.id).unwrap();
        id
    });
    db.sql(&format!(
        "UPDATE work_orders SET claimed_at = NOW() - INTERVAL '61 seconds' WHERE id = '{stale}'"
    ));
    orders
        .complete_failure(retry, "error".to_string(), true)
        .unwrap();
    db.sql(&format!(
        "UPDATE work_orders SET next_retry_after = NOW() - INTERVAL '1 second' \
         WHERE id = '{retry}'"
    ));

    start_work_order_maintenance_task(
        db.dal.clone(),
        WorkOrderMaintenanceConfig {
            interval_seconds: ONE_HOUR,
        },
    );

    let status = |id| orders.get(id).unwrap().unwrap().status;
    eventually("the two work orders are pending", || {
        status(stale) == "PENDING" && status(retry) == "PENDING"
    })
    .await;
    assert_eq!(status(active), "CLAIMED");
}

// ==================== Metrics and fleet ====================

#[tokio::test]
async fn test_agent_metrics_refresh_exports_the_heartbeat_age() {
    let db = IsolatedDb::new();
    let agent = db.agent();
    db.sql("UPDATE agents SET last_heartbeat = NOW() - INTERVAL '100 seconds'");

    start_agent_metrics_refresh_task(
        db.dal.clone(),
        AgentMetricsRefreshConfig {
            interval_seconds: ONE_HOUR,
        },
    );

    // The agent id is in the label, so no other test writes this sample.
    let id = agent.id.to_string();
    let age = || -> Option<f64> {
        brokkr_broker::metrics::encode_metrics()
            .lines()
            .find(|l| l.starts_with("brokkr_agent_heartbeat_age_seconds{") && l.contains(&id))
            .and_then(|l| l.rsplit(' ').next()?.parse().ok())
    };
    eventually("the sample of the agent is there", || age().is_some()).await;
    let age = age().unwrap();
    assert!((100.0..160.0).contains(&age), "age was {age}");
}

#[tokio::test]
async fn test_fleet_sweep_sends_only_changes_after_the_first_pass() {
    let db = IsolatedDb::new();
    let agent = db.agent();
    let stack = db.stack();
    db.dal
        .agent_targets()
        .create(&NewAgentTarget::new(agent.id, stack.id).unwrap())
        .unwrap();
    let fleet = FleetBroadcaster::new();
    let mut updates = fleet.subscribe();

    start_fleet_sweep_task(db.dal.clone(), ConnectionRegistry::new(), fleet, 1);
    // Two passes with no change: the first one only sets the baseline.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(updates.try_recv().is_err(), "nothing changed");

    db.deployment_object(&stack);
    let update = tokio::time::timeout(Duration::from_secs(10), updates.recv())
        .await
        .expect("the sweep sends an update")
        .unwrap();
    let WsMessage::FleetUpdate(record) = update else {
        panic!("expected a fleet update, got {update:?}");
    };
    assert_eq!(record.agent_id, agent.id);
    assert_eq!(record.pending_object_count, 1);
}
