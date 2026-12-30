/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Tests of the broker's background workers against a real database.
//!
//! The integration suite runs next to the compose stack, and its broker runs
//! the same workers on the same database. So each test here has a schema of its
//! own: the workers of that broker cannot take its rows, and the workers that
//! the test starts cannot take the rows of a different test.

mod audit;
mod background_tasks;

use crate::fixtures::MIGRATIONS;
use brokkr_broker::dal::DAL;
use brokkr_broker::db::create_shared_connection_pool;
use brokkr_broker::utils;
use brokkr_models::models::{
    agents::{Agent, NewAgent},
    deployment_objects::{DeploymentObject, NewDeploymentObject},
    stacks::{NewStack, Stack},
};
use brokkr_utils::Settings;
use diesel::prelude::*;
use diesel::sql_query;
use diesel_migrations::MigrationHarness;
use std::time::Duration;
use uuid::Uuid;

/// A DAL on a schema that only one test uses. Drop removes the schema.
pub struct IsolatedDb {
    pub dal: DAL,
    schema: String,
    admin_generator_id: Uuid,
}

impl IsolatedDb {
    pub fn new() -> Self {
        let settings = Settings::new(None).expect("Failed to load settings");
        let schema = format!("worker_{}", Uuid::new_v4().simple());
        let pool =
            create_shared_connection_pool(&settings.database.url, Some("brokkr"), 2, Some(&schema));
        pool.setup_schema(&schema).expect("Failed to set up schema");

        let mut conn = pool.get().expect("Failed to get DB connection");
        conn.run_pending_migrations(MIGRATIONS)
            .expect("Failed to run migrations");
        utils::pak::create_pak_controller(Some(&settings))
            .expect("Failed to create PAK controller");
        utils::first_startup(&mut conn, &settings).expect("Failed to run first startup");
        drop(conn);
        // An error means that a different test made the key.
        let _ = utils::encryption::init_encryption_key(None);

        let dal = DAL::new(pool);
        let admin_generator_id = dal
            .generators()
            .get_by_name("admin-generator")
            .expect("Failed to get admin generator")
            .expect("Admin generator not found")
            .id;
        Self {
            dal,
            schema,
            admin_generator_id,
        }
    }

    /// Runs one SQL statement, for a state that the DAL cannot write (a row
    /// that is some days old).
    pub fn sql(&self, statement: &str) {
        sql_query(statement)
            .execute(&mut self.dal.conn().unwrap())
            .unwrap_or_else(|e| panic!("{statement}: {e}"));
    }

    pub fn agent(&self) -> Agent {
        let agent = self
            .dal
            .agents()
            .create(&NewAgent::new("agent".to_string(), "cluster".to_string()).unwrap())
            .expect("Failed to create agent");
        self.dal
            .agent_generator_registrations()
            .create(agent.id, self.admin_generator_id)
            .expect("Failed to register agent");
        agent
    }

    pub fn stack(&self) -> Stack {
        self.dal
            .stacks()
            .create(&NewStack::new("stack".to_string(), None, self.admin_generator_id).unwrap())
            .expect("Failed to create stack")
    }

    pub fn deployment_object(&self, stack: &Stack) -> DeploymentObject {
        self.dal
            .deployment_objects()
            .create(
                &NewDeploymentObject::new(stack.id, "kind: ConfigMap".to_string(), false).unwrap(),
            )
            .expect("Failed to create deployment object")
    }
}

impl Drop for IsolatedDb {
    fn drop(&mut self) {
        // No unwrap: a panic here during a test failure stops the process.
        if let Ok(mut conn) = self.dal.conn() {
            let _ = sql_query(format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema))
                .execute(&mut conn);
        }
    }
}

/// Waits until `check` is true. The limit is long because it only ends a test
/// that fails.
pub async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not true after 10 s: {what}");
}
