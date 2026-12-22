/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Data Access Layer for AgentLabel operations.
//!
//! This module provides functionality to interact with the agent_labels table in the database.
//! It includes methods for creating, retrieving, listing, and deleting agent labels, as well as
//! checking for label existence.

use crate::dal::DAL;
use brokkr_models::models::agent_labels::{
    AgentLabel, NewAgentLabel, RESERVED_AGENT_LABEL_KEY, is_reserved_agent_label,
    reserved_agent_label_message,
};
use brokkr_models::schema::{agent_labels, agents};
use diesel::prelude::*;
use uuid::Uuid;

/// Data Access Layer for AgentLabel operations.
pub struct AgentLabelsDAL<'a> {
    /// Reference to the main DAL instance.
    pub dal: &'a DAL,
}

impl AgentLabelsDAL<'_> {
    /// Creates a new agent label in the database.
    ///
    /// # Arguments
    ///
    /// * `new_label` - A reference to the NewAgentLabel struct containing the label details.
    ///
    /// # Returns
    ///
    /// Returns a Result containing the created AgentLabel on success, or a diesel::result::Error on failure.
    /// A label with the reserved key `run` is refused with a `QueryBuilderError`
    /// and is not written (BROKKR-A-0014). The REST handler checks the key first
    /// and returns 400 `reserved_label_key`; this check is the guard for each other caller.
    pub fn create(&self, new_label: &NewAgentLabel) -> Result<AgentLabel, diesel::result::Error> {
        if is_reserved_agent_label(&new_label.label) {
            return Err(diesel::result::Error::QueryBuilderError(
                reserved_agent_label_message(&new_label.label).into(),
            ));
        }
        let conn = &mut self.dal.conn()?;
        diesel::insert_into(agent_labels::table)
            .values(new_label)
            .get_result(conn)
    }

    /// Retrieves an agent label by its ID.
    ///
    /// # Arguments
    ///
    /// * `label_id` - The UUID of the agent label to retrieve.
    ///
    /// # Returns
    ///
    /// Returns a Result containing an Option<AgentLabel> if found, or a diesel::result::Error on failure.
    pub fn get(&self, label_id: Uuid) -> Result<Option<AgentLabel>, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        agent_labels::table
            .filter(agent_labels::id.eq(label_id))
            .first(conn)
            .optional()
    }

    /// Lists all labels for a specific agent.
    ///
    /// # Arguments
    ///
    /// * `agent_id` - The UUID of the agent whose labels to retrieve.
    ///
    /// # Returns
    ///
    /// Returns a Result containing a Vec of AgentLabels on success, or a diesel::result::Error on failure.
    pub fn list_for_agent(&self, agent_id: Uuid) -> Result<Vec<AgentLabel>, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        agent_labels::table
            .filter(agent_labels::agent_id.eq(agent_id))
            .load::<AgentLabel>(conn)
    }

    /// Deletes an agent label from the database.
    ///
    /// # Arguments
    ///
    /// * `label_id` - The UUID of the agent label to delete.
    ///
    /// # Returns
    ///
    /// Returns a Result containing the number of affected rows (0 or 1) on success, or a diesel::result::Error on failure.
    pub fn delete(&self, label_id: Uuid) -> Result<usize, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        diesel::delete(agent_labels::table.filter(agent_labels::id.eq(label_id))).execute(conn)
    }

    /// Deletes all labels for a specific agent.
    ///
    /// # Arguments
    ///
    /// * `agent_id` - The UUID of the agent whose labels to delete.
    ///
    /// # Returns
    ///
    /// Returns a Result containing the number of affected rows on success, or a diesel::result::Error on failure.
    pub fn delete_all_for_agent(&self, agent_id: Uuid) -> Result<usize, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        diesel::delete(agent_labels::table.filter(agent_labels::agent_id.eq(agent_id)))
            .execute(conn)
    }

    /// Checks if a label exists for a specific agent.
    ///
    /// # Arguments
    ///
    /// * `agent_id` - The UUID of the agent.
    /// * `label` - The label to check for.
    ///
    /// # Returns
    ///
    /// Returns a Result containing a boolean (true if the label exists, false otherwise) on success,
    /// or a diesel::result::Error on failure.
    pub fn label_exists(&self, agent_id: Uuid, label: &str) -> Result<bool, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        agent_labels::table
            .filter(agent_labels::agent_id.eq(agent_id))
            .filter(agent_labels::label.eq(label))
            .count()
            .get_result::<i64>(conn)
            .map(|count| count > 0)
    }

    /// Deletes a specific label for an agent using a single indexed query.
    ///
    /// This is more efficient than fetching all labels and filtering client-side.
    ///
    /// # Arguments
    ///
    /// * `agent_id` - The UUID of the agent.
    /// * `label` - The label string to delete.
    ///
    /// # Returns
    ///
    /// Returns a Result containing the number of affected rows (0 or 1) on success,
    /// or a diesel::result::Error on failure.
    pub fn delete_by_agent_and_label(
        &self,
        agent_id: Uuid,
        label: &str,
    ) -> Result<usize, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        diesel::delete(
            agent_labels::table
                .filter(agent_labels::agent_id.eq(agent_id))
                .filter(agent_labels::label.eq(label)),
        )
        .execute(conn)
    }

    /// Lists the labels with the reserved key `run` on agents that are not
    /// deleted, with the name of each agent, ordered by agent name and label.
    ///
    /// The broker reads this at start and warns about each row (BROKKR-A-0014).
    /// Rows from before the key was reserved stay; nothing changes them.
    pub fn list_reserved(&self) -> Result<Vec<(Uuid, String, String)>, diesel::result::Error> {
        let conn = &mut self.dal.conn()?;
        let exact = RESERVED_AGENT_LABEL_KEY.to_string();
        let prefix = format!("{RESERVED_AGENT_LABEL_KEY}:%");
        agent_labels::table
            .inner_join(agents::table.on(agents::id.eq(agent_labels::agent_id)))
            .filter(agents::deleted_at.is_null())
            .filter(
                agent_labels::label
                    .eq(exact)
                    .or(agent_labels::label.like(prefix)),
            )
            .select((agents::id, agents::name, agent_labels::label))
            .order((agents::name.asc(), agent_labels::label.asc()))
            .load(conn)
    }
}
