/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! `brokkr stack delete [--wait]` (BROKKR-T-0425).
//!
//! Without `--wait` the command deletes the stack and returns. With `--wait`
//! it reads the agents that serve the stack before the delete (the broker
//! forgets them at the delete), deletes the stack by id (a new stack can take
//! the name at once), then polls the removal reports of the agents.
//!
//! An agent that is INACTIVE or offline does not prune, so the wait names it
//! and does not wait on it. An agent older than the removal report never
//! reports: the wait names it at the start, and `--timeout` ends the wait.
//!
//! Exit status: 0 each waited agent removed the resources; 1 an agent failed
//! to remove them, or an error; 124 the wait timed out.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use brokkr_client::BrokkrClient;
use brokkr_client::types::{Agent, StackRemovalReport};
use chrono::{DateTime, Utc};
use clap::Args;
use uuid::Uuid;

/// The exit status of a wait that timed out, as `timeout(1)` gives it.
pub const EXIT_TIMED_OUT: i32 = 124;

/// An agent with no heartbeat for this long is offline: it does not prune.
/// The agent sends a heartbeat each poll, 10 s by default.
const OFFLINE_AFTER_SECS: i64 = 60;

#[derive(Debug, Args)]
pub struct StackDeleteArgs {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,

    /// Wait until each agent that has the stack reports that it removed the
    /// resources of the stack.
    #[arg(long)]
    wait: bool,

    /// Stop the wait after this number of seconds, with exit status 124.
    /// Without this option, the wait has no limit.
    #[arg(long, value_name = "SECONDS", requires = "wait", value_parser = clap::value_parser!(u64).range(1..))]
    timeout: Option<u64>,

    /// The number of seconds between two reads of the reports.
    #[arg(long, value_name = "SECONDS", default_value_t = 5, requires = "wait", value_parser = clap::value_parser!(u64).range(1..))]
    interval: u64,
}

pub async fn delete(client: &BrokkrClient, args: StackDeleteArgs) -> Result<(), String> {
    // Hold the id: after the delete, a new stack can take the same name.
    let stack = client
        .find_stack(&args.stack)
        .await
        .map_err(|e| e.to_string())?;
    if !args.wait {
        client
            .delete_stack(&stack.id.to_string())
            .await
            .map_err(|e| e.to_string())?;
        println!(
            "deleted stack \"{}\" ({}). Each agent that has it removes its resources on its next poll.",
            stack.name, stack.id
        );
        return Ok(());
    }

    // The broker forgets the agents of the stack at the delete: read them now.
    let before = client.stack_removal(stack.id).await.map_err(|e| {
        if e.status().map(|s| s.as_u16()) == Some(404) && e.code() != Some("stack_not_found") {
            "the broker does not support --wait: it has no removal reports. Upgrade the \
             broker, or delete the stack without --wait."
                .to_string()
        } else {
            e.to_string()
        }
    })?;
    let agents = client.list_agents().await.map_err(|e| e.to_string())?;

    client
        .delete_stack(&stack.id.to_string())
        .await
        .map_err(|e| e.to_string())?;
    println!("deleted stack \"{}\" ({})", stack.name, stack.id);

    let mut wait = RemovalWait::new(&before.agents);
    if wait.is_empty() {
        println!("no agent has the stack: nothing to remove");
        return Ok(());
    }
    for line in wait.update(&[], &agents, Utc::now()) {
        println!("{line}");
    }
    println!("waiting for: {}", wait.waiting().join(", "));

    let deadline = args
        .timeout
        .map(|secs| Instant::now() + Duration::from_secs(secs));
    let interval = Duration::from_secs(args.interval);
    loop {
        let removal = client
            .stack_removal(stack.id)
            .await
            .map_err(|e| e.to_string())?;
        let agents = client.list_agents().await.map_err(|e| e.to_string())?;
        for line in wait.update(&removal.reports, &agents, Utc::now()) {
            println!("{line}");
        }
        if wait.waiting().is_empty() {
            return wait.outcome(&stack.name);
        }
        let pause = match deadline {
            None => interval,
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    eprintln!(
                        "error: timed out after {} s. No removal report from: {}",
                        args.timeout.unwrap_or_default(),
                        wait.waiting().join(", ")
                    );
                    std::process::exit(EXIT_TIMED_OUT);
                }
                interval.min(left)
            }
        };
        tokio::time::sleep(pause).await;
    }
}

/// Where one agent is in the wait.
#[derive(Debug, Clone, PartialEq)]
enum AgentState {
    /// No report yet: the wait waits on it.
    Waiting,
    /// INACTIVE, offline or not listed: the wait does not wait on it.
    NotWaited(String),
    Removed,
    Failed(String),
}

/// The removal of a stack on its agents: one state per agent, and one line of
/// output per change of state.
#[derive(Debug)]
struct RemovalWait {
    agents: BTreeMap<Uuid, (String, AgentState)>,
}

impl RemovalWait {
    fn new(serving: &[Uuid]) -> Self {
        Self {
            agents: serving
                .iter()
                .map(|id| (*id, (id.to_string(), AgentState::Waiting)))
                .collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// The names of the agents the wait still waits on.
    fn waiting(&self) -> Vec<String> {
        self.agents
            .values()
            .filter(|(_, s)| *s == AgentState::Waiting)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Apply the reports and the agent list. Gives one line per change.
    fn update(
        &mut self,
        reports: &[StackRemovalReport],
        agents: &[Agent],
        now: DateTime<Utc>,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        for (id, (name, state)) in self.agents.iter_mut() {
            let listed = agents.iter().find(|a| a.id == *id);
            if let Some(a) = listed {
                *name = a.name.clone();
            }
            let next = match reports.iter().find(|r| r.agent_id == *id) {
                Some(r) if r.status == "SUCCESS" => AgentState::Removed,
                Some(r) => {
                    AgentState::Failed(r.message.clone().unwrap_or_else(|| "no detail".to_string()))
                }
                None => match &*state {
                    AgentState::Waiting => match listed {
                        None => AgentState::NotWaited(
                            "is not in the agent list (deleted, or not visible to this PAK)"
                                .to_string(),
                        ),
                        Some(a) => match not_pruning(a, now) {
                            Some(reason) => AgentState::NotWaited(reason),
                            None => AgentState::Waiting,
                        },
                    },
                    other => other.clone(),
                },
            };
            if next != *state {
                lines.push(match &next {
                    AgentState::Removed => format!("agent {name}: removed the resources"),
                    AgentState::Failed(msg) => {
                        format!("agent {name}: failed to remove the resources: {msg}")
                    }
                    AgentState::NotWaited(reason) => {
                        format!("agent {name} {reason}: not waited on")
                    }
                    AgentState::Waiting => format!("agent {name}: waiting"),
                });
                *state = next;
            }
        }
        lines
    }

    /// The result when no agent is waited on any more.
    fn outcome(&self, stack: &str) -> Result<(), String> {
        let failed: Vec<String> = self
            .agents
            .values()
            .filter(|(_, s)| matches!(s, AgentState::Failed(_)))
            .map(|(name, _)| name.clone())
            .collect();
        if !failed.is_empty() {
            return Err(format!(
                "these agents failed to remove the resources of stack \"{stack}\": {}",
                failed.join(", ")
            ));
        }
        let not_waited: Vec<String> = self
            .agents
            .values()
            .filter(|(_, s)| matches!(s, AgentState::NotWaited(_)))
            .map(|(name, _)| name.clone())
            .collect();
        if not_waited.is_empty() {
            println!("removed: each agent removed the resources of stack \"{stack}\"");
        } else {
            println!(
                "removed on each agent that was waited on. Not confirmed on: {}",
                not_waited.join(", ")
            );
        }
        Ok(())
    }
}

/// Why an agent does not prune now, if it does not: INACTIVE, or offline.
fn not_pruning(agent: &Agent, now: DateTime<Utc>) -> Option<String> {
    if agent.status != brokkr_client::AGENT_ACTIVE {
        return Some(format!(
            "is {}: it removes nothing until an admin activates it",
            agent.status
        ));
    }
    match agent.last_heartbeat {
        None => Some("is offline: it has sent no heartbeat".to_string()),
        Some(at) if (now - at).num_seconds() > OFFLINE_AFTER_SECS => Some(format!(
            "is offline: no heartbeat for {} s",
            (now - at).num_seconds()
        )),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000, 0).unwrap()
    }

    fn agent(id: u128, name: &str, status: &str, heartbeat_age: Option<i64>) -> Agent {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(id),
            "created_at": now(),
            "updated_at": now(),
            "deleted_at": null,
            "name": name,
            "cluster_name": "c1",
            "last_heartbeat": heartbeat_age.map(|s| now() - chrono::Duration::seconds(s)),
            "status": status,
            "pak_hash": "x",
        }))
        .expect("agent json")
    }

    fn report(id: u128, status: &str, message: Option<&str>) -> StackRemovalReport {
        StackRemovalReport {
            agent_id: Uuid::from_u128(id),
            status: status.to_string(),
            message: message.map(str::to_string),
            reported_at: now(),
        }
    }

    #[test]
    fn waits_until_each_agent_reports_and_prints_each_change_once() {
        let mut wait = RemovalWait::new(&[Uuid::from_u128(1), Uuid::from_u128(2)]);
        let agents = vec![
            agent(1, "edge-1", "ACTIVE", Some(5)),
            agent(2, "edge-2", "ACTIVE", Some(5)),
        ];
        assert!(wait.update(&[], &agents, now()).is_empty());
        assert_eq!(wait.waiting(), vec!["edge-1", "edge-2"]);

        let first = vec![report(1, "SUCCESS", None)];
        assert_eq!(
            wait.update(&first, &agents, now()),
            vec!["agent edge-1: removed the resources"]
        );
        // The same reports again: no new line.
        assert!(wait.update(&first, &agents, now()).is_empty());
        assert_eq!(wait.waiting(), vec!["edge-2"]);

        let both = vec![report(1, "SUCCESS", None), report(2, "SUCCESS", None)];
        assert_eq!(wait.update(&both, &agents, now()).len(), 1);
        assert!(wait.waiting().is_empty());
        assert!(wait.outcome("s").is_ok());
    }

    #[test]
    fn inactive_and_offline_agents_are_named_and_not_waited_on() {
        let mut wait = RemovalWait::new(&[
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            Uuid::from_u128(3),
            Uuid::from_u128(4),
        ]);
        let agents = vec![
            agent(1, "paused", "INACTIVE", Some(5)),
            agent(2, "stale", "ACTIVE", Some(OFFLINE_AFTER_SECS + 1)),
            agent(3, "never", "ACTIVE", None),
            agent(4, "live", "ACTIVE", Some(1)),
        ];
        let lines = wait.update(&[], &agents, now());
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines[0].starts_with("agent paused is INACTIVE"),
            "{lines:?}"
        );
        assert!(lines[1].starts_with("agent stale is offline"), "{lines:?}");
        assert!(lines[2].starts_with("agent never is offline"), "{lines:?}");
        assert!(lines.iter().all(|l| l.ends_with("not waited on")));
        assert_eq!(wait.waiting(), vec!["live"]);
    }

    #[test]
    fn an_agent_that_goes_offline_during_the_wait_is_dropped() {
        let mut wait = RemovalWait::new(&[Uuid::from_u128(1)]);
        let live = vec![agent(1, "edge-1", "ACTIVE", Some(1))];
        assert!(wait.update(&[], &live, now()).is_empty());
        let gone = vec![agent(1, "edge-1", "ACTIVE", Some(600))];
        let lines = wait.update(&[], &gone, now());
        assert_eq!(lines.len(), 1);
        assert!(wait.waiting().is_empty());
        assert!(wait.outcome("s").is_ok());
    }

    #[test]
    fn a_report_from_an_agent_not_waited_on_still_counts() {
        let mut wait = RemovalWait::new(&[Uuid::from_u128(1)]);
        let paused = vec![agent(1, "edge-1", "INACTIVE", Some(1))];
        wait.update(&[], &paused, now());
        let lines = wait.update(&[report(1, "SUCCESS", None)], &paused, now());
        assert_eq!(lines, vec!["agent edge-1: removed the resources"]);
    }

    #[test]
    fn an_agent_that_is_not_listed_is_not_waited_on() {
        let mut wait = RemovalWait::new(&[Uuid::from_u128(7)]);
        let lines = wait.update(&[], &[], now());
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("is not in the agent list"), "{lines:?}");
        assert!(wait.waiting().is_empty());
    }

    #[test]
    fn a_failure_report_fails_the_wait() {
        let mut wait = RemovalWait::new(&[Uuid::from_u128(1)]);
        let agents = vec![agent(1, "edge-1", "ACTIVE", Some(1))];
        let lines = wait.update(&[report(1, "FAILURE", Some("forbidden"))], &agents, now());
        assert_eq!(
            lines,
            vec!["agent edge-1: failed to remove the resources: forbidden"]
        );
        let err = wait.outcome("s").unwrap_err();
        assert!(err.contains("edge-1"), "{err}");
    }

    #[test]
    fn delete_flags_parse_and_timeout_needs_wait() {
        use clap::Parser;
        #[derive(Debug, Parser)]
        struct Cli {
            #[command(flatten)]
            args: StackDeleteArgs,
        }
        let cli = Cli::try_parse_from(["x", "s1", "--wait", "--timeout", "30"]).unwrap();
        assert!(cli.args.wait);
        assert_eq!(cli.args.timeout, Some(30));
        assert_eq!(cli.args.interval, 5);
        assert!(Cli::try_parse_from(["x", "s1", "--timeout", "30"]).is_err());
        assert!(Cli::try_parse_from(["x", "s1", "--wait", "--interval", "0"]).is_err());
    }
}
