/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! # Managed stacks: what the agent must prune
//!
//! The agent prunes a stack when the broker stops sending it (gap detection):
//! the stack was in the agent's set and is not in the newest answer of
//! `GET /agents/{id}/stacks`. A set held only in memory is empty after a
//! restart, so a stack deleted while the agent was down was never pruned
//! (BROKKR-T-0431). The cluster, not memory, is the source of the stacks this
//! agent manages: on its first active cycle the agent adds to the set each
//! stack that has an object with its own marker, then diffs as before.
//!
//! The marker is two annotations that the agent writes on each object it
//! applies: `k8s.brokkr.io/stack` (the stack id) and `brokkr.io/owner-id`
//! (the agent id). An object without both, or with another agent's id, never
//! puts a stack in the set. The prune itself
//! ([`crate::k8s::api::delete_stack_resources`]) deletes only objects with
//! this agent's owner id.

use crate::k8s::objects::{STACK_LABEL, verify_object_ownership};
use kube::api::DynamicObject;
use std::collections::HashSet;
use uuid::Uuid;

/// The stack ids of the objects that this agent applied: objects whose
/// `brokkr.io/owner-id` is `agent_id` and whose `k8s.brokkr.io/stack` is a
/// UUID. Other objects are ignored.
pub fn owned_stack_ids(objects: &[DynamicObject], agent_id: &Uuid) -> HashSet<Uuid> {
    objects
        .iter()
        .filter(|o| verify_object_ownership(o, agent_id))
        .filter_map(|o| o.metadata.annotations.as_ref()?.get(STACK_LABEL))
        .filter_map(|v| Uuid::parse_str(v).ok())
        .collect()
}

/// The set of stacks this agent manages, for gap detection.
#[derive(Debug, Default)]
pub struct StackGapTracker {
    known: HashSet<Uuid>,
    seeded: bool,
}

impl StackGapTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when the set holds the stacks found on the cluster.
    pub fn is_seeded(&self) -> bool {
        self.seeded
    }

    /// Adds the stacks found on the cluster to the set. Call it once, before
    /// the first diff of an active agent; until then the set holds only what
    /// the agent saw from the broker since it started.
    pub fn seed(&mut self, from_cluster: HashSet<Uuid>) {
        self.known.extend(from_cluster);
        self.seeded = true;
    }

    /// Gives the stacks in the set that are not in `current` (the stacks the
    /// broker sends now), and makes `current` the set.
    pub fn removed(&mut self, current: HashSet<Uuid>) -> Vec<Uuid> {
        let mut removed: Vec<Uuid> = self.known.difference(&current).copied().collect();
        removed.sort();
        self.known = current;
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::k8s::objects::BROKKR_AGENT_OWNER_ANNOTATION;

    fn object(name: &str, annotations: &[(&str, String)]) -> DynamicObject {
        let annotations: serde_json::Map<String, serde_json::Value> = annotations
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::Value::String(v.clone())))
            .collect();
        serde_json::from_value(serde_json::json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": { "name": name, "namespace": "default", "annotations": annotations },
        }))
        .unwrap()
    }

    fn applied_by(name: &str, stack: Uuid, agent: Uuid) -> DynamicObject {
        object(
            name,
            &[
                (STACK_LABEL, stack.to_string()),
                (BROKKR_AGENT_OWNER_ANNOTATION, agent.to_string()),
            ],
        )
    }

    // The steps of BROKKR-T-0431: the agent applied stack S, stopped, S was
    // deleted, the agent started. The broker no longer sends S; the cluster
    // still has S's objects with this agent's marker.
    #[test]
    fn an_agent_that_restarts_after_a_delete_prunes_the_stack() {
        let agent = Uuid::new_v4();
        let deleted = Uuid::new_v4();
        let kept = Uuid::new_v4();
        let cluster = vec![
            applied_by("deleted-a", deleted, agent),
            applied_by("deleted-b", deleted, agent),
            applied_by("kept", kept, agent),
        ];

        // A new process: nothing in memory.
        let mut tracker = StackGapTracker::new();
        tracker.seed(owned_stack_ids(&cluster, &agent));
        let removed = tracker.removed(HashSet::from([kept]));

        assert_eq!(removed, vec![deleted]);
    }

    #[test]
    fn objects_without_the_marker_of_this_agent_give_no_stack() {
        let agent = Uuid::new_v4();
        let other_agent = Uuid::new_v4();
        let mine = Uuid::new_v4();
        let cluster = vec![
            applied_by("mine", mine, agent),
            // Another agent applied this stack.
            applied_by("theirs", Uuid::new_v4(), other_agent),
            // A user copied the stack annotation by hand, with no owner id.
            object("by-hand", &[(STACK_LABEL, Uuid::new_v4().to_string())]),
            // A user object with no brokkr annotation.
            object("plain", &[]),
            // Owner id of this agent, but no stack annotation.
            object(
                "no-stack",
                &[(BROKKR_AGENT_OWNER_ANNOTATION, agent.to_string())],
            ),
            // A stack value that is not a stack id.
            object(
                "bad-stack",
                &[
                    (STACK_LABEL, "not-a-uuid".to_string()),
                    (BROKKR_AGENT_OWNER_ANNOTATION, agent.to_string()),
                ],
            ),
        ];

        assert_eq!(owned_stack_ids(&cluster, &agent), HashSet::from([mine]));
    }

    #[test]
    fn a_stack_the_broker_still_sends_is_not_removed_after_a_restart() {
        let agent = Uuid::new_v4();
        let stack = Uuid::new_v4();
        let mut tracker = StackGapTracker::new();
        tracker.seed(owned_stack_ids(&[applied_by("a", stack, agent)], &agent));

        assert!(tracker.removed(HashSet::from([stack])).is_empty());
    }

    #[test]
    fn a_stack_is_removed_once() {
        let agent = Uuid::new_v4();
        let stack = Uuid::new_v4();
        let mut tracker = StackGapTracker::new();
        tracker.seed(owned_stack_ids(&[applied_by("a", stack, agent)], &agent));

        assert_eq!(tracker.removed(HashSet::new()), vec![stack]);
        assert!(tracker.removed(HashSet::new()).is_empty());
    }

    // Without a seed (the cluster could not be read yet) gap detection works
    // from memory, as before.
    #[test]
    fn without_a_seed_gap_detection_works_from_memory() {
        let stack = Uuid::new_v4();
        let mut tracker = StackGapTracker::new();
        assert!(!tracker.is_seeded());
        assert!(tracker.removed(HashSet::from([stack])).is_empty());
        assert_eq!(tracker.removed(HashSet::new()), vec![stack]);
    }

    // A seed that comes after some cycles adds to the set; it does not drop
    // what the agent saw from the broker.
    #[test]
    fn a_late_seed_adds_to_the_set() {
        let agent = Uuid::new_v4();
        let seen = Uuid::new_v4();
        let on_cluster = Uuid::new_v4();
        let mut tracker = StackGapTracker::new();
        tracker.removed(HashSet::from([seen]));
        tracker.seed(owned_stack_ids(
            &[applied_by("a", on_cluster, agent)],
            &agent,
        ));

        let mut removed = tracker.removed(HashSet::new());
        removed.sort();
        let mut expected = vec![seen, on_cluster];
        expected.sort();
        assert_eq!(removed, expected);
    }
}
