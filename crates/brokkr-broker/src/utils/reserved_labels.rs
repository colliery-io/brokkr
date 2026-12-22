/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! The start-up warning about agents that have a label with the reserved key
//! `run` (BROKKR-A-0014).
//!
//! The broker refuses each new such label. Labels written before the key was
//! reserved stay: the broker reports them and does not change them.

use crate::dal::DAL;
use brokkr_models::models::agent_labels::RESERVED_AGENT_LABEL_KEY;
use tracing::warn;
use uuid::Uuid;

/// One warning line for each agent label with the reserved key.
/// Each row is (agent id, agent name, label).
pub fn reserved_agent_label_warnings(rows: &[(Uuid, String, String)]) -> Vec<String> {
    rows.iter()
        .map(|(agent_id, agent_name, label)| {
            format!(
                "agent {agent_name} ({agent_id}) has the label `{label}` with the reserved key \
                 `{RESERVED_AGENT_LABEL_KEY}`: stacks and work orders tagged `{label}` target this \
                 agent. The broker does not change it. To remove it: \
                 DELETE /api/v1/agents/{agent_id}/labels/{label}"
            )
        })
        .collect()
}

/// Reads the agent labels with the reserved key and logs one warning for each.
/// A read error is logged as a warning; start-up continues.
pub fn report_reserved_agent_labels(dal: &DAL) {
    match dal.agent_labels().list_reserved() {
        Ok(rows) => {
            for line in reserved_agent_label_warnings(&rows) {
                warn!("{}", line);
            }
        }
        Err(e) => warn!(
            "Could not read the agent labels with the reserved key `{}` (start-up continues): {}",
            RESERVED_AGENT_LABEL_KEY, e
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_warning_per_reserved_label_naming_agent_and_label() {
        let id = Uuid::new_v4();
        let rows = vec![
            (id, "edge-1".to_string(), "run:abc".to_string()),
            (id, "edge-1".to_string(), "run".to_string()),
        ];
        let lines = reserved_agent_label_warnings(&rows);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("edge-1"));
        assert!(lines[0].contains(&id.to_string()));
        assert!(lines[0].contains("`run:abc`"));
        assert!(lines[0].contains("reserved key `run`"));
        assert!(lines[0].contains("does not change it"));
    }

    #[test]
    fn no_rows_no_warnings() {
        assert!(reserved_agent_label_warnings(&[]).is_empty());
    }
}
