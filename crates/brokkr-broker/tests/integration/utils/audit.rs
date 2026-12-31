/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

use super::{IsolatedDb, eventually};
use brokkr_broker::utils::audit::{AuditLogger, AuditLoggerConfig};
use brokkr_models::models::audit_logs::{
    ACTION_AGENT_CREATED, ACTOR_TYPE_ADMIN, NewAuditLog, RESOURCE_TYPE_AGENT,
};
use std::time::Duration;
use uuid::Uuid;

const ONE_HOUR_MS: u64 = 3_600_000;

fn entry() -> NewAuditLog {
    NewAuditLog::new(
        ACTOR_TYPE_ADMIN,
        None,
        ACTION_AGENT_CREATED,
        RESOURCE_TYPE_AGENT,
        Some(Uuid::new_v4()),
    )
    .unwrap()
}

fn count(db: &IsolatedDb) -> i64 {
    db.dal.audit_logs().count(None).unwrap()
}

#[tokio::test]
async fn test_audit_writer_writes_when_the_batch_is_full() {
    let db = IsolatedDb::new();
    let logger = AuditLogger::with_config(
        db.dal.clone(),
        AuditLoggerConfig {
            channel_size: 10,
            batch_size: 3,
            flush_interval_ms: ONE_HOUR_MS,
        },
    );
    // The first tick of the flush timer is immediate. Let it pass, so that only
    // a full batch can cause a write.
    tokio::time::sleep(Duration::from_millis(100)).await;

    logger.log_async(entry()).await.unwrap();
    logger.log_async(entry()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(count(&db), 0, "two entries do not fill a batch of three");

    logger.log_async(entry()).await.unwrap();
    eventually("the full batch is written", || count(&db) == 3).await;
}

#[tokio::test]
async fn test_audit_writer_writes_a_part_batch_at_the_flush_interval() {
    let db = IsolatedDb::new();
    let logger = AuditLogger::with_config(
        db.dal.clone(),
        AuditLoggerConfig {
            channel_size: 10,
            batch_size: 100,
            flush_interval_ms: 50,
        },
    );
    let sent = entry().with_details(serde_json::json!({"name": "robin"}));

    // `log` returns before the entry is in the channel.
    logger.log(sent.clone());

    eventually("the entry is written", || count(&db) == 1).await;
    let stored = &db.dal.audit_logs().list(None, None, None).unwrap()[0];
    assert_eq!(stored.action, sent.action);
    assert_eq!(stored.resource_id, sent.resource_id);
    assert_eq!(stored.details, sent.details);
}

#[tokio::test]
async fn test_try_log_refuses_an_entry_when_the_channel_is_full() {
    let db = IsolatedDb::new();
    let logger = AuditLogger::with_config(
        db.dal.clone(),
        AuditLoggerConfig {
            channel_size: 1,
            batch_size: 1,
            flush_interval_ms: ONE_HOUR_MS,
        },
    );

    // No await between the two calls, so the writer cannot empty the channel.
    assert!(logger.try_log(entry()));
    assert!(!logger.try_log(entry()));

    eventually("the accepted entry is written", || count(&db) == 1).await;
    assert!(logger.try_log(entry()), "the channel has space again");
    eventually("the next entry is written", || count(&db) == 2).await;
}
