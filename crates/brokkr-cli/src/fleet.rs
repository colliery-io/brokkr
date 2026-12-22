/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Day-zero commands for agents and stacks (BROKKR-T-0333).
//!
//! `brokkr agent activate|pause|label|list` and `brokkr stack label|target|list`.
//! Each command takes an agent or a stack by name or by id; the SDK looks the
//! id up, so a tutorial needs no `jq` step. Each command is a thin shell over
//! one [`BrokkrClient`] method.

use brokkr_client::{AGENT_ACTIVE, AGENT_INACTIVE, BrokkrClient};
use clap::{Args, Subcommand, ValueEnum};

mod stack_delete;

/// The longest label the broker accepts.
const LABEL_MAX: usize = 64;

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Create an agent record and print its PAK, once.
    ///
    /// Prints the id, the PAK, the Helm command that installs the agent with
    /// these values, and the next step. The broker keeps only a hash of the
    /// PAK, so it is shown once. A new agent is INACTIVE: after it checks in,
    /// run brokkr agent activate. Requires an admin PAK.
    Create(AgentCreateArgs),

    /// Let an agent apply its stacks.
    ///
    /// A new agent is INACTIVE and applies nothing. This command sets its
    /// status to ACTIVE. The agent starts to apply its stacks on its next
    /// poll. Requires an admin PAK.
    Activate(AgentRef),

    /// Stop an agent from applying its stacks.
    ///
    /// This command sets the status of the agent to INACTIVE. The agent keeps
    /// the resources that it applied, but it applies no new changes until you
    /// activate it again. Requires an admin PAK.
    Pause(AgentRef),

    /// Add a label to an agent.
    ///
    /// A stack that has the same label goes to the agent. The label has the
    /// form key:value, for example env:prod. If the agent has the label
    /// already, the command changes nothing. Requires an admin PAK.
    Label(AgentLabelArgs),

    /// List the agents with their name, id, status, cluster and labels.
    ///
    /// An admin PAK lists all agents. A generator PAK lists the agents that are
    /// registered with its generator.
    List,
}

#[derive(Debug, Subcommand)]
pub enum StackCommand {
    /// Add a label to a stack.
    ///
    /// The stack goes to each agent that has the same label. The label has
    /// the form key:value, for example env:prod. If the stack has the label
    /// already, the command changes nothing. Requires an admin PAK or the PAK
    /// of the generator that owns the stack.
    Label(StackLabelArgs),

    /// Send a stack to one agent, whatever the labels of the agent are.
    ///
    /// The agent must be registered with the generator that owns the stack. If
    /// the target exists already, the command changes nothing. Requires an
    /// admin PAK or the PAK of the generator that owns the stack.
    Target(StackTargetArgs),

    /// List the stacks with their name, id and labels.
    ///
    /// An admin PAK lists all stacks. A generator PAK lists the stacks of its
    /// generator. Use --label to list only the stacks that have each label.
    /// Use --output json to get the ids for a script.
    List(StackListArgs),

    /// Show where a stack is and whether it is healthy.
    ///
    /// The latest revision, then each agent that has the stack with its
    /// health report. Requires an admin PAK or the PAK of the generator that
    /// owns the stack.
    ///
    /// With --wait, the command waits until each agent that has the stack
    /// reports the latest revision healthy. It prints one line for each
    /// change. Exit codes: 0 when the stack is healthy; 1 when an agent
    /// reports degraded or failing, when no agent has the stack, or on an
    /// error; 124 when the timeout ends.
    Status(StackStatusArgs),

    /// Show the retained Kubernetes events of a stack.
    ///
    /// The agents that apply the stack report the events of the objects
    /// they manage. The broker keeps a short window of them. Requires an
    /// admin PAK or the PAK of the generator that owns the stack.
    Events(StackTelemetryArgs),

    /// Show the retained pod log lines of a stack.
    ///
    /// Only pods whose template carries the stream-logs annotation are
    /// streamed. The broker keeps a short window. Requires an admin PAK or
    /// the PAK of the generator that owns the stack.
    Logs(StackTelemetryArgs),

    /// Delete a stack.
    ///
    /// Each agent that has the stack removes its resources on its next poll.
    /// With --wait, the command waits until each agent reports that it
    /// removed the resources. Exit status: 0 when each agent removed them, 1
    /// when an agent failed or on an error, 124 when --timeout ends the wait.
    /// Requires an admin PAK or the PAK of the generator that owns the stack.
    Delete(stack_delete::StackDeleteArgs),
}

#[derive(Debug, Args)]
pub struct StackRef {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,
}

#[derive(Debug, Args)]
pub struct StackStatusArgs {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,

    /// Wait until each agent that has the stack reports the latest revision
    /// healthy.
    #[arg(long)]
    wait: bool,

    /// Stop the wait after this many seconds and exit 124. If you do not
    /// give a timeout, the command waits with no limit.
    #[arg(
        long,
        value_name = "SECONDS",
        requires = "wait",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    timeout: Option<u64>,

    /// The time between two reads of the stack status, in seconds.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 5,
        requires = "wait",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    interval: u64,
}

#[derive(Debug, Args)]
pub struct StackListArgs {
    /// List only the stacks that have this label, in the form key:value
    /// (for example run:abc). Repeat the flag to give more labels: a stack
    /// must have each one.
    #[arg(long = "label", value_name = "LABEL", value_parser = parse_label)]
    labels: Vec<String>,

    /// The output format. table: one row for each stack. json: a JSON array
    /// of the stacks, as the broker gives them, each with its id.
    #[arg(long, value_enum, value_name = "FORMAT", default_value_t = OutputFormat::Table)]
    output: OutputFormat,
}

/// How a list command prints what it lists (BROKKR-T-0426).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Rows under a header, for a person.
    Table,
    /// One JSON array, for a script.
    Json,
}

/// Print a list as one pretty JSON array. An empty list prints `[]`, so a
/// script reads the same shape each time.
pub(crate) fn print_json<T: serde::Serialize>(items: &[T]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

#[derive(Debug, Args)]
pub struct StackTelemetryArgs {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,

    /// At most this many rows, newest first. The broker's default is 500.
    #[arg(long, value_name = "N")]
    limit: Option<i64>,
}

#[derive(Debug, Args)]
pub struct AgentCreateArgs {
    /// The name of the agent, for example prod-1.
    #[arg(value_name = "NAME")]
    name: String,

    /// The name of the cluster the agent runs in, for example us-east-1.
    #[arg(long, value_name = "CLUSTER")]
    cluster: String,

    /// A generator to register the agent with, by name or id. Repeatable.
    /// Every agent is also registered with
    /// the system generator.
    #[arg(long = "generator", alias = "tenant", value_name = "NAME_OR_ID")]
    generators: Vec<String>,
}

#[derive(Debug, Args)]
pub struct AgentRef {
    /// The name or the id of the agent.
    #[arg(value_name = "AGENT")]
    agent: String,
}

#[derive(Debug, Args)]
pub struct AgentLabelArgs {
    /// The name or the id of the agent.
    #[arg(value_name = "AGENT")]
    agent: String,

    /// The label to add, in the form key:value (for example env:prod).
    #[arg(value_name = "LABEL", value_parser = parse_label)]
    label: String,
}

#[derive(Debug, Args)]
pub struct StackLabelArgs {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,

    /// The label to add, in the form key:value (for example env:prod).
    #[arg(value_name = "LABEL", value_parser = parse_label)]
    label: String,
}

#[derive(Debug, Args)]
pub struct StackTargetArgs {
    /// The name or the id of the stack.
    #[arg(value_name = "STACK")]
    stack: String,

    /// The name or the id of the agent that gets the stack.
    #[arg(value_name = "AGENT")]
    agent: String,
}

/// The Helm command that installs an agent with these values (BROKKR-T-0373).
/// The broker URL is the one this CLI uses, without the `/api/v1` suffix; the
/// cluster may reach the broker by another address.
pub fn helm_install_command(
    broker_url: &str,
    pak: &str,
    name: &str,
    cluster: &str,
    generator_ids: &[uuid::Uuid],
) -> String {
    let url = broker_url.trim_end_matches('/');
    let url = url.strip_suffix("/api/v1").unwrap_or(url);
    let mut lines = vec![
        "helm install brokkr-agent oci://ghcr.io/colliery-io/charts/brokkr-agent \\".to_string(),
        format!("  --set broker.url={url} \\"),
        format!("  --set broker.pak={pak} \\"),
        format!("  --set broker.agentName={name} \\"),
        format!("  --set broker.clusterName={cluster}"),
    ];
    if !generator_ids.is_empty() {
        let ids: Vec<String> = generator_ids.iter().map(|id| id.to_string()).collect();
        let last = lines.len() - 1;
        lines[last].push_str(" \\");
        lines.push(format!(
            "  --set broker.generatorIds=\"{{{}}}\"",
            ids.join(",")
        ));
    }
    lines.join("\n")
}

/// Accept a label only in the one label shape, `key:value`. The broker
/// compares labels as exact strings, so `env=prod` would never match
/// `env:prod`; refusing it here stops that mistake before it is stored.
pub fn parse_label(raw: &str) -> Result<String, String> {
    let shape =
        || format!("the label \"{raw}\" must have the form key:value, for example env:prod");
    if raw.chars().any(char::is_whitespace) {
        return Err(format!("{}. A label cannot contain spaces", shape()));
    }
    if raw.len() > LABEL_MAX {
        return Err(format!(
            "the label \"{raw}\" is too long. The maximum is {LABEL_MAX} characters"
        ));
    }
    match raw.split_once(':') {
        Some((key, value)) if !key.is_empty() && !value.is_empty() => Ok(raw.to_string()),
        _ => Err(shape()),
    }
}

pub async fn agent(client: &BrokkrClient, command: AgentCommand) -> Result<(), String> {
    match command {
        AgentCommand::Create(args) => {
            let mut ids = Vec::with_capacity(args.generators.len());
            for generator in &args.generators {
                ids.push(
                    client
                        .resolve_generator_id(generator)
                        .await
                        .map_err(|e| e.to_string())?,
                );
            }
            let created = client
                .create_agent(&args.name, &args.cluster, ids.clone())
                .await
                .map_err(|e| e.to_string())?;
            let agent = created.agent;
            println!(
                "created agent \"{}\" ({}) in cluster \"{}\"",
                agent.name, agent.id, agent.cluster_name
            );
            println!("PAK: {}", created.initial_pak);
            println!("The PAK is shown once.");
            println!();
            println!("Install the agent:");
            println!(
                "{}",
                helm_install_command(
                    client.base_url(),
                    &created.initial_pak,
                    &agent.name,
                    &agent.cluster_name,
                    &ids,
                )
            );
            println!();
            println!(
                "The agent is INACTIVE. After it checks in, run: brokkr agent activate {}",
                agent.name
            );
        }
        AgentCommand::Activate(args) => {
            let agent = client
                .set_agent_status(&args.agent, AGENT_ACTIVE)
                .await
                .map_err(|e| e.to_string())?;
            println!(
                "agent \"{}\" ({}) is {}. It applies its stacks on its next poll.",
                agent.name, agent.id, agent.status
            );
        }
        AgentCommand::Pause(args) => {
            let agent = client
                .set_agent_status(&args.agent, AGENT_INACTIVE)
                .await
                .map_err(|e| e.to_string())?;
            println!(
                "agent \"{}\" ({}) is {}. It applies nothing until you run: brokkr agent activate {}",
                agent.name, agent.id, agent.status, agent.name
            );
        }
        AgentCommand::Label(args) => {
            let (agent, added) = client
                .add_agent_label(&args.agent, &args.label)
                .await
                .map_err(|e| e.to_string())?;
            if added {
                println!("added label \"{}\" to agent \"{}\"", args.label, agent.name);
            } else {
                println!(
                    "unchanged: agent \"{}\" has label \"{}\" already",
                    agent.name, args.label
                );
            }
        }
        AgentCommand::List => {
            let agents = client.list_agents().await.map_err(|e| e.to_string())?;
            if agents.is_empty() {
                println!("no agents");
                return Ok(());
            }
            // Only an admin PAK can read the labels of an agent. For a
            // generator PAK the broker answers 403, and the list has no
            // LABELS column.
            let mut show_labels = true;
            let mut rows = Vec::with_capacity(agents.len());
            for a in agents {
                let mut row = vec![a.name, a.id.to_string(), a.status, a.cluster_name];
                if show_labels {
                    match client.agent_labels(a.id).await {
                        Ok(labels) => row.push(join_labels(labels)),
                        Err(e) if e.status().map(|s| s.as_u16()) == Some(403) => {
                            show_labels = false
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                }
                rows.push(row);
            }
            let mut header = vec!["NAME", "ID", "STATUS", "CLUSTER"];
            if show_labels {
                header.push("LABELS");
            } else {
                rows.iter_mut().for_each(|r| r.truncate(header.len()));
            }
            print_table(&header, rows);
        }
    }
    Ok(())
}

pub async fn stack(client: &BrokkrClient, command: StackCommand) -> Result<(), String> {
    match command {
        StackCommand::Label(args) => {
            let (stack, added) = client
                .add_stack_label(&args.stack, &args.label)
                .await
                .map_err(|e| e.to_string())?;
            if added {
                println!("added label \"{}\" to stack \"{}\"", args.label, stack.name);
            } else {
                println!(
                    "unchanged: stack \"{}\" has label \"{}\" already",
                    stack.name, args.label
                );
            }
            // Which agents the stack's labels reach now (BROKKR-T-0380). An
            // admin sees every agent; a generator sees the agents registered
            // with it, which are the only ones a label can reach.
            let stack_labels = client
                .stack_labels(stack.id)
                .await
                .map_err(|e| e.to_string())?;
            let agents = client.list_agents().await.map_err(|e| e.to_string())?;
            let mut matching = Vec::new();
            for a in agents {
                let labels = client.agent_labels(a.id).await.map_err(|e| e.to_string())?;
                if labels.iter().any(|l| stack_labels.contains(l)) {
                    matching.push(a.name);
                }
            }
            println!("{}", label_match_line(&stack.name, &matching));
        }
        StackCommand::Target(args) => {
            let (stack, agent, added) = client
                .target_stack(&args.stack, &args.agent)
                .await
                .map_err(|e| e.to_string())?;
            if added {
                println!(
                    "targeted stack \"{}\" at agent \"{}\"",
                    stack.name, agent.name
                );
            } else {
                println!(
                    "unchanged: stack \"{}\" targets agent \"{}\" already",
                    stack.name, agent.name
                );
            }
        }
        StackCommand::List(args) => {
            let stacks = client
                .list_stacks_labeled(&args.labels)
                .await
                .map_err(|e| e.to_string())?;
            if args.output == OutputFormat::Json {
                return print_json(&stacks);
            }
            if stacks.is_empty() {
                if args.labels.is_empty() {
                    println!("no stacks");
                } else {
                    println!("no stack has each label: {}", args.labels.join(", "));
                }
                return Ok(());
            }
            let mut rows = Vec::with_capacity(stacks.len());
            for s in stacks {
                let labels = client.stack_labels(s.id).await.map_err(|e| e.to_string())?;
                rows.push(vec![s.name, s.id.to_string(), join_labels(labels)]);
            }
            print_table(&["NAME", "ID", "LABELS"], rows);
        }
        StackCommand::Status(args) => {
            let stack = client
                .find_stack(&args.stack)
                .await
                .map_err(|e| e.to_string())?;
            if args.wait {
                return wait_status(client, &stack, &args).await;
            }
            let objects = client
                .list_deployment_objects(stack.id)
                .await
                .map_err(|e| e.to_string())?;
            let health = client
                .stack_health(stack.id)
                .await
                .map_err(|e| e.to_string())?;
            let agents = client.list_agents().await.map_err(|e| e.to_string())?;
            print!("{}", status_report(&stack, &objects, &health, &agents));
        }
        StackCommand::Events(args) => {
            let stack = client
                .find_stack(&args.stack)
                .await
                .map_err(|e| e.to_string())?;
            let history = client
                .stack_events(stack.id, args.limit)
                .await
                .map_err(|e| e.to_string())?;
            if history.events.is_empty() {
                println!(
                    "no events for stack \"{}\" in the retained window",
                    stack.name
                );
                return Ok(());
            }
            let rows = history
                .events
                .into_iter()
                .map(|e| {
                    let object = format!(
                        "{}/{}",
                        e.involved_object["kind"].as_str().unwrap_or("?"),
                        e.involved_object["name"].as_str().unwrap_or("?")
                    );
                    vec![
                        e.observed_at.to_rfc3339(),
                        e.event_type,
                        e.reason,
                        object,
                        e.message,
                    ]
                })
                .collect();
            print_table(&["OBSERVED", "TYPE", "REASON", "OBJECT", "MESSAGE"], rows);
        }
        StackCommand::Logs(args) => {
            let stack = client
                .find_stack(&args.stack)
                .await
                .map_err(|e| e.to_string())?;
            let history = client
                .stack_logs(stack.id, args.limit)
                .await
                .map_err(|e| e.to_string())?;
            if history.lines.is_empty() {
                println!(
                    "no log lines for stack \"{}\" in the retained window. Only pods whose \
                     template carries the brokkr.io/stream-logs annotation are streamed.",
                    stack.name
                );
                return Ok(());
            }
            for l in history.lines {
                println!(
                    "{} {}/{}/{}: {}",
                    l.ts.to_rfc3339(),
                    l.namespace,
                    l.pod,
                    l.container,
                    l.line
                );
            }
        }
        StackCommand::Delete(args) => stack_delete::delete(client, args).await?,
    }
    Ok(())
}

/// The line after `stack label`: the agents the stack's labels reach now
/// (BROKKR-T-0380).
pub fn label_match_line(stack: &str, matching: &[String]) -> String {
    if matching.is_empty() {
        format!(
            "no agent matches the labels of stack \"{stack}\". The stack reaches none until \
             an agent that is registered with its generator has one of its labels."
        )
    } else {
        format!(
            "the labels of stack \"{stack}\" match: {}",
            matching.join(", ")
        )
    }
}

/// The text of `brokkr stack status` (BROKKR-T-0379).
pub fn status_report(
    stack: &brokkr_client::types::Stack,
    objects: &[brokkr_client::types::DeploymentObject],
    health: &brokkr_client::types::StackHealthResponse,
    agents: &[brokkr_client::types::Agent],
) -> String {
    let mut out = format!("stack \"{}\" ({})\n", stack.name, stack.id);
    match objects.first() {
        None => out.push_str("no revision yet: nothing has been pushed to this stack\n"),
        Some(o) => out.push_str(&format!(
            "latest revision: sequence {}, submitted {}{}\n",
            o.sequence_id,
            o.submitted_at.to_rfc3339(),
            if o.is_deletion_marker {
                " (a deletion marker: the agents remove the stack's resources)"
            } else {
                ""
            }
        )),
    }
    out.push_str(&format!("health: {}\n", health.overall_status));
    let name_of = |id: &uuid::Uuid| {
        agents
            .iter()
            .find(|a| a.id == *id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let mut rows: Vec<Vec<String>> = Vec::new();
    for object in &health.deployment_objects {
        for report in &object.agents {
            rows.push(vec![
                name_of(&report.agent_id),
                object.id.to_string(),
                report.status.clone(),
                report.checked_at.to_rfc3339(),
            ]);
        }
    }
    if rows.is_empty() {
        out.push_str(
            "No agent has reported on this stack yet. Target an agent or match a label, then \
             wait one poll.\n",
        );
    } else {
        rows.sort();
        out.push_str(&format_table(
            &["AGENT", "DEPLOYMENT OBJECT", "STATUS", "CHECKED"],
            &rows,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// `brokkr stack status --wait` (BROKKR-T-0422).
//
// The broker gives one health record for each agent and deployment object.
// The latest revision is the newest deployment object, so an agent is healthy
// at the latest revision only when it has a `healthy` record on that object.
// A healthy record on an older revision does not count.
//
// The broker's stack health returns only the records of the pairs that are
// served now: an agent that has the stack, on its latest revision
// (`DeploymentHealthDAL::list_by_stack` keeps `served_pairs`). The agents
// that have the stack and no report on the latest revision are in
// `pending_agents`. An ACTIVE one is `pending`; an INACTIVE one applies
// nothing, so it can never report, and the wait fails at once.
//
// A broker older than BROKKR-T-0422 sends no `pending_agents`. For it, the
// wait keeps each agent that it saw: an agent that drops out of the answer
// after a new revision is `pending`.
// ---------------------------------------------------------------------------

/// The exit code when the wait times out, as `timeout(1)` uses.
pub const EXIT_TIMED_OUT: u8 = 124;

/// How long after a revision is submitted the wait accepts that no agent has
/// reported on it. The agent reports health each 60 seconds by
/// default (`deployment_health_interval`), so this is two reports.
pub const NO_AGENT_GRACE_SECS: i64 = 120;

/// The state of an agent with no report on the latest revision yet.
const PENDING: &str = "pending";

/// The state of an INACTIVE agent with no report on the latest revision.
const INACTIVE: &str = "inactive";

/// The state of a stack at one read.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitSnapshot {
    /// The sequence of the latest revision; `None` when nothing was pushed.
    pub revision: Option<i64>,
    /// The latest revision is a deletion marker.
    pub deletion: bool,
    /// Seconds since the latest revision was submitted.
    pub revision_age_secs: i64,
    /// Each agent that has the stack, by name, with its status at the latest
    /// revision, `pending` when it has no report on it, or `inactive` when it
    /// has no report and is INACTIVE.
    pub agents: std::collections::BTreeMap<String, String>,
}

/// What one read of the stack means for the wait.
#[derive(Debug, Clone, PartialEq)]
pub enum WaitVerdict {
    /// Each agent reports the latest revision healthy.
    Healthy,
    /// The stack cannot become healthy: the text says why.
    Failed(String),
    /// Read again.
    Waiting,
}

/// How the wait ended.
#[derive(Debug, Clone, PartialEq)]
pub enum WaitOutcome {
    Healthy(String),
    Failed(String),
    TimedOut(String),
}

/// Build the snapshot of one read from the broker's answers.
pub fn wait_snapshot(
    objects: &[brokkr_client::types::DeploymentObject],
    health: &brokkr_client::types::StackHealthResponse,
    agents: &[brokkr_client::types::Agent],
    now: chrono::DateTime<chrono::Utc>,
) -> WaitSnapshot {
    let latest = objects.iter().max_by_key(|o| o.sequence_id);
    // An agent is named by its name. When two agents have the same name, the
    // id follows the name, so the two do not merge into one.
    let name_of = |id: &uuid::Uuid| match agents.iter().find(|a| a.id == *id) {
        Some(a) if agents.iter().filter(|b| b.name == a.name).count() > 1 => {
            format!("{} {}", a.name, a.id)
        }
        Some(a) => a.name.clone(),
        None => id.to_string(),
    };
    let mut states = std::collections::BTreeMap::new();
    for object in &health.deployment_objects {
        for report in &object.agents {
            let name = name_of(&report.agent_id);
            if latest.is_some_and(|l| l.id == object.id) {
                states.insert(name, report.status.clone());
            } else {
                states.entry(name).or_insert_with(|| PENDING.to_string());
            }
        }
    }
    for p in &health.pending_agents {
        let state = if p.status == brokkr_client::AGENT_ACTIVE {
            PENDING
        } else {
            INACTIVE
        };
        states
            .entry(name_of(&p.agent_id))
            .or_insert_with(|| state.to_string());
    }
    WaitSnapshot {
        revision: latest.map(|l| l.sequence_id),
        deletion: latest.is_some_and(|l| l.is_deletion_marker),
        revision_age_secs: latest
            .map(|l| (now - l.submitted_at).num_seconds())
            .unwrap_or(0),
        agents: states,
    }
}

/// Decide what a snapshot means. `grace_secs` is how long after a revision
/// the wait accepts that no agent has reported.
pub fn wait_verdict(stack: &str, s: &WaitSnapshot, grace_secs: i64) -> WaitVerdict {
    let Some(revision) = s.revision else {
        return WaitVerdict::Failed(format!(
            "stack \"{stack}\" has no revision: nothing has been pushed to it"
        ));
    };
    if s.deletion {
        return WaitVerdict::Failed(format!(
            "the latest revision of stack \"{stack}\" (sequence {revision}) is a deletion \
             marker. The stack cannot become healthy"
        ));
    }
    if s.agents.is_empty() {
        if s.revision_age_secs >= grace_secs {
            return WaitVerdict::Failed(format!(
                "no agent has stack \"{stack}\": no agent reported on revision {revision} in {} \
                 seconds. Target an agent or match a label",
                s.revision_age_secs
            ));
        }
        return WaitVerdict::Waiting;
    }
    let inactive: Vec<&str> = s
        .agents
        .iter()
        .filter(|(_, state)| *state == INACTIVE)
        .map(|(name, _)| name.as_str())
        .collect();
    if !inactive.is_empty() {
        return WaitVerdict::Failed(format!(
            "stack \"{stack}\" cannot become healthy at revision {revision}: these agents have \
             the stack but are INACTIVE and apply nothing: {}. Activate them with brokkr agent \
             activate, or remove the stack from them",
            inactive.join(", ")
        ));
    }
    let bad: Vec<String> = s
        .agents
        .iter()
        .filter(|(_, state)| *state == "degraded" || *state == "failing")
        .map(|(name, state)| format!("{name} ({state})"))
        .collect();
    if !bad.is_empty() {
        return WaitVerdict::Failed(format!(
            "stack \"{stack}\" is not healthy at revision {revision}: {}",
            bad.join(", ")
        ));
    }
    if s.agents.values().all(|state| state == "healthy") {
        WaitVerdict::Healthy
    } else {
        WaitVerdict::Waiting
    }
}

/// The lines to print for the changes from `prev` to `cur`: one line for a
/// new revision, one for each agent whose state changed.
pub fn wait_change_lines(prev: Option<&WaitSnapshot>, cur: &WaitSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(revision) = cur.revision else {
        return lines;
    };
    if prev.and_then(|p| p.revision) != Some(revision) {
        lines.push(format!("latest revision: sequence {revision}"));
    }
    if cur.agents.is_empty() && prev.is_none_or(|p| !p.agents.is_empty()) {
        lines.push(format!("no agent has reported on revision {revision} yet"));
    }
    for (name, state) in &cur.agents {
        if prev.and_then(|p| p.agents.get(name)) == Some(state) {
            continue;
        }
        if state == PENDING {
            lines.push(format!(
                "agent \"{name}\": no report on revision {revision} yet"
            ));
        } else if state == INACTIVE {
            lines.push(format!(
                "agent \"{name}\": INACTIVE, no report on revision {revision}"
            ));
        } else {
            lines.push(format!("agent \"{name}\": {state} at revision {revision}"));
        }
    }
    lines
}

/// The agents that are not healthy, for the timeout message.
fn not_healthy(s: &WaitSnapshot) -> String {
    let rest: Vec<String> = s
        .agents
        .iter()
        .filter(|(_, state)| *state != "healthy")
        .map(|(name, state)| format!("{name} ({state})"))
        .collect();
    if s.agents.is_empty() {
        "No agent has reported on the latest revision.".to_string()
    } else {
        format!("Not healthy: {}.", rest.join(", "))
    }
}

/// Read the stack with `read` until the verdict is final or the timeout
/// ends. `print` gets each line of change.
pub async fn wait_for_stack<F, Fut>(
    stack: &str,
    mut read: F,
    interval: std::time::Duration,
    timeout: Option<std::time::Duration>,
    grace_secs: i64,
    mut print: impl FnMut(&str),
) -> Result<WaitOutcome, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<WaitSnapshot, String>>,
{
    let start = tokio::time::Instant::now();
    let mut prev: Option<WaitSnapshot> = None;
    loop {
        let mut snap = read().await?;
        // The broker drops an agent from the answer when a new revision comes
        // and the agent has not reported on it yet: keep it, as pending.
        if let Some(p) = &prev {
            for name in p.agents.keys() {
                snap.agents
                    .entry(name.clone())
                    .or_insert_with(|| PENDING.to_string());
            }
        }
        for line in wait_change_lines(prev.as_ref(), &snap) {
            print(&line);
        }
        match wait_verdict(stack, &snap, grace_secs) {
            WaitVerdict::Healthy => {
                let names: Vec<&str> = snap.agents.keys().map(String::as_str).collect();
                return Ok(WaitOutcome::Healthy(format!(
                    "stack \"{stack}\" is healthy at revision {} on each agent: {}",
                    snap.revision.unwrap_or_default(),
                    names.join(", ")
                )));
            }
            WaitVerdict::Failed(message) => return Ok(WaitOutcome::Failed(message)),
            WaitVerdict::Waiting => {}
        }
        let mut pause = interval;
        if let Some(limit) = timeout {
            let elapsed = start.elapsed();
            if elapsed >= limit {
                return Ok(WaitOutcome::TimedOut(format!(
                    "timed out after {} seconds: stack \"{stack}\" is not healthy at revision {}. {}",
                    limit.as_secs(),
                    snap.revision.unwrap_or_default(),
                    not_healthy(&snap)
                )));
            }
            pause = pause.min(limit - elapsed);
        }
        prev = Some(snap);
        tokio::time::sleep(pause).await;
    }
}

/// `brokkr stack status --wait`: exit 0 when healthy, 1 when not, 124 on
/// timeout.
async fn wait_status(
    client: &BrokkrClient,
    stack: &brokkr_client::types::Stack,
    args: &StackStatusArgs,
) -> Result<(), String> {
    println!(
        "waiting for stack \"{}\" ({}) to be healthy on each agent",
        stack.name, stack.id
    );
    let id = stack.id;
    let read = move || async move {
        let objects = client
            .list_deployment_objects(id)
            .await
            .map_err(|e| e.to_string())?;
        let health = client.stack_health(id).await.map_err(|e| e.to_string())?;
        let agents = client.list_agents().await.map_err(|e| e.to_string())?;
        Ok(wait_snapshot(
            &objects,
            &health,
            &agents,
            chrono::Utc::now(),
        ))
    };
    let outcome = wait_for_stack(
        &stack.name,
        read,
        std::time::Duration::from_secs(args.interval),
        args.timeout.map(std::time::Duration::from_secs),
        NO_AGENT_GRACE_SECS,
        |line| println!("{line}"),
    )
    .await?;
    match outcome {
        WaitOutcome::Healthy(message) => {
            println!("{message}");
            Ok(())
        }
        WaitOutcome::Failed(message) => Err(message),
        WaitOutcome::TimedOut(message) => {
            eprintln!("error: {message}");
            std::process::exit(EXIT_TIMED_OUT.into());
        }
    }
}

fn join_labels(mut labels: Vec<String>) -> String {
    if labels.is_empty() {
        return "-".to_string();
    }
    labels.sort();
    labels.join(",")
}

/// Print rows under a header, with each column padded to its widest cell.
pub(crate) fn print_table(header: &[&str], rows: Vec<Vec<String>>) {
    print!("{}", format_table(header, &rows));
}

fn format_table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let padded: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut out = line(header.to_vec());
    for row in rows {
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_match_line_names_the_agents_or_says_none() {
        let some =
            super::label_match_line("payments", &["prod-1".to_string(), "prod-2".to_string()]);
        assert_eq!(
            some,
            "the labels of stack \"payments\" match: prod-1, prod-2"
        );
        let none = super::label_match_line("payments", &[]);
        assert!(
            none.starts_with("no agent matches the labels of stack \"payments\"."),
            "{none}"
        );
        assert!(none.contains("registered with its generator"), "{none}");
    }

    #[test]
    fn helm_command_fills_the_values_and_drops_the_api_suffix() {
        let id = uuid::Uuid::nil();
        let cmd = super::helm_install_command(
            "http://broker:3000/api/v1",
            "brokkr_x",
            "prod-1",
            "us-east-1",
            &[id],
        );
        assert!(
            cmd.contains("--set broker.url=http://broker:3000 \\"),
            "{cmd}"
        );
        assert!(cmd.contains("--set broker.pak=brokkr_x"), "{cmd}");
        assert!(cmd.contains("--set broker.agentName=prod-1"), "{cmd}");
        assert!(
            cmd.contains("--set broker.clusterName=us-east-1 \\"),
            "{cmd}"
        );
        assert!(
            cmd.ends_with(&format!("--set broker.generatorIds=\"{{{id}}}\"")),
            "{cmd}"
        );
        let none = super::helm_install_command("http://broker:3000", "p", "a", "c", &[]);
        assert!(none.ends_with("--set broker.clusterName=c"), "{none}");
        assert!(!none.contains("generatorIds"), "{none}");
    }

    use super::*;

    // ---- stack status --wait (BROKKR-T-0422) ----

    use brokkr_client::types::{
        Agent, AgentHealthReport, DeploymentObject, DeploymentObjectHealthSummary, PendingAgent,
        StackHealthResponse,
    };
    use chrono::{Duration as ChronoDuration, Utc};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    fn agent(id: Uuid, name: &str) -> Agent {
        let now = Utc::now();
        Agent {
            id,
            name: name.to_string(),
            cluster_name: "c".to_string(),
            status: "ACTIVE".to_string(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
            k8s_api_latency_ms: None,
            k8s_reachable: None,
            k8s_reported_at: None,
            last_heartbeat: None,
        }
    }

    fn object(id: Uuid, sequence: i64, age_secs: i64, deletion: bool) -> DeploymentObject {
        let now = Utc::now();
        DeploymentObject {
            id,
            stack_id: Uuid::nil(),
            sequence_id: sequence,
            submitted_at: now - ChronoDuration::seconds(age_secs),
            created_at: now,
            updated_at: now,
            deleted_at: None,
            is_deletion_marker: deletion,
            yaml_content: String::new(),
            yaml_checksum: String::new(),
        }
    }

    /// The health response: for each deployment object, its reports as
    /// (agent id, status).
    fn health(per_object: &[(Uuid, &[(Uuid, &str)])]) -> StackHealthResponse {
        StackHealthResponse {
            stack_id: Uuid::nil(),
            overall_status: "unknown".to_string(),
            pending_agents: Vec::new(),
            deployment_objects: per_object
                .iter()
                .map(|(id, reports)| DeploymentObjectHealthSummary {
                    id: *id,
                    status: "unknown".to_string(),
                    healthy_agents: 0,
                    degraded_agents: 0,
                    failing_agents: 0,
                    agents: reports
                        .iter()
                        .map(|(agent_id, status)| AgentHealthReport {
                            agent_id: *agent_id,
                            status: status.to_string(),
                            checked_at: Utc::now(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn snap(revision: i64, agents: &[(&str, &str)]) -> WaitSnapshot {
        WaitSnapshot {
            revision: Some(revision),
            deletion: false,
            revision_age_secs: 0,
            agents: agents
                .iter()
                .map(|(n, s)| (n.to_string(), s.to_string()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn an_older_healthy_revision_does_not_count() {
        // prod-1 is healthy on revision 1, and has no report on revision 2.
        // prod-2 is healthy on revision 2.
        let (a1, a2) = (Uuid::new_v4(), Uuid::new_v4());
        let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
        let objects = [object(new, 2, 10, false), object(old, 1, 600, false)];
        let h = health(&[
            (old, &[(a1, "healthy"), (a2, "healthy")]),
            (new, &[(a2, "healthy")]),
        ]);
        let s = wait_snapshot(
            &objects,
            &h,
            &[agent(a1, "prod-1"), agent(a2, "prod-2")],
            Utc::now(),
        );
        assert_eq!(s.revision, Some(2));
        assert_eq!(s.agents["prod-1"], "pending");
        assert_eq!(s.agents["prod-2"], "healthy");
        assert_eq!(wait_verdict("payments", &s, 120), WaitVerdict::Waiting);

        // prod-1 reports the new revision healthy: the stack is healthy.
        let h = health(&[
            (old, &[(a1, "healthy"), (a2, "healthy")]),
            (new, &[(a1, "healthy"), (a2, "healthy")]),
        ]);
        let s = wait_snapshot(
            &objects,
            &h,
            &[agent(a1, "prod-1"), agent(a2, "prod-2")],
            Utc::now(),
        );
        assert_eq!(wait_verdict("payments", &s, 120), WaitVerdict::Healthy);
    }

    #[test]
    fn an_unknown_agent_is_named_by_its_id() {
        let a = Uuid::new_v4();
        let o = Uuid::new_v4();
        let s = wait_snapshot(
            &[object(o, 1, 0, false)],
            &health(&[(o, &[(a, "unknown")])]),
            &[],
            Utc::now(),
        );
        assert_eq!(s.agents[&a.to_string()], "unknown");
    }

    // A broker with BROKKR-T-0422 names the agents that have the stack and
    // no report on the latest revision: they are pending, so the wait does
    // not end healthy on the agent that reported.
    #[test]
    fn the_pending_agents_of_the_broker_are_pending() {
        let (a1, a2) = (Uuid::new_v4(), Uuid::new_v4());
        let o = Uuid::new_v4();
        let mut h = health(&[(o, &[(a1, "healthy")])]);
        h.pending_agents = vec![PendingAgent {
            agent_id: a2,
            name: "prod-2".to_string(),
            status: "ACTIVE".to_string(),
        }];
        let agents = [agent(a1, "prod-1"), agent(a2, "prod-2")];
        let s = wait_snapshot(&[object(o, 1, 0, false)], &h, &agents, Utc::now());
        assert_eq!(s.agents["prod-1"], "healthy");
        assert_eq!(s.agents["prod-2"], "pending");
        assert_eq!(wait_verdict("payments", &s, 120), WaitVerdict::Waiting);
        // A pending agent and no report at all: the stack has an agent, so
        // the no-agent grace does not apply.
        let mut h = health(&[]);
        h.pending_agents = vec![PendingAgent {
            agent_id: a2,
            name: "prod-2".to_string(),
            status: "ACTIVE".to_string(),
        }];
        let s = wait_snapshot(&[object(o, 1, 600, false)], &h, &agents, Utc::now());
        assert_eq!(wait_verdict("payments", &s, 120), WaitVerdict::Waiting);
    }

    #[test]
    fn an_inactive_pending_agent_fails_at_once() {
        let a = Uuid::new_v4();
        let o = Uuid::new_v4();
        let mut h = health(&[]);
        h.pending_agents = vec![PendingAgent {
            agent_id: a,
            name: "prod-1".to_string(),
            status: "INACTIVE".to_string(),
        }];
        let s = wait_snapshot(
            &[object(o, 1, 0, false)],
            &h,
            &[agent(a, "prod-1")],
            Utc::now(),
        );
        assert_eq!(s.agents["prod-1"], "inactive");
        match wait_verdict("payments", &s, 120) {
            WaitVerdict::Failed(m) => {
                assert!(m.contains("INACTIVE"), "{m}");
                assert!(m.contains("prod-1"), "{m}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            wait_change_lines(None, &s),
            vec![
                "latest revision: sequence 1",
                "agent \"prod-1\": INACTIVE, no report on revision 1"
            ]
        );
    }

    #[test]
    fn two_agents_with_one_name_stay_apart() {
        let (a1, a2) = (Uuid::new_v4(), Uuid::new_v4());
        let o = Uuid::new_v4();
        let s = wait_snapshot(
            &[object(o, 1, 0, false)],
            &health(&[(o, &[(a1, "healthy"), (a2, "failing")])]),
            &[agent(a1, "prod"), agent(a2, "prod")],
            Utc::now(),
        );
        assert_eq!(s.agents.len(), 2);
        assert_eq!(s.agents[&format!("prod {a1}")], "healthy");
        assert_eq!(s.agents[&format!("prod {a2}")], "failing");
    }

    #[test]
    fn degraded_or_failing_fails_at_once_and_names_the_agents() {
        let s = snap(
            3,
            &[
                ("a", "healthy"),
                ("b", "degraded"),
                ("c", "failing"),
                ("d", "pending"),
            ],
        );
        match wait_verdict("payments", &s, 120) {
            WaitVerdict::Failed(m) => {
                assert!(m.contains("not healthy at revision 3"), "{m}");
                assert!(m.contains("b (degraded)"), "{m}");
                assert!(m.contains("c (failing)"), "{m}");
                assert!(!m.contains("a (healthy)"), "{m}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_agent_waits_in_the_grace_then_fails() {
        let mut s = snap(1, &[]);
        s.revision_age_secs = 30;
        assert_eq!(wait_verdict("payments", &s, 120), WaitVerdict::Waiting);
        s.revision_age_secs = 121;
        match wait_verdict("payments", &s, 120) {
            WaitVerdict::Failed(m) => {
                assert!(m.starts_with("no agent has stack \"payments\""), "{m}");
                assert!(m.contains("Target an agent or match a label"), "{m}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_revision_and_a_deletion_marker_fail() {
        let s = wait_snapshot(&[], &health(&[]), &[], Utc::now());
        assert!(matches!(
            wait_verdict("payments", &s, 120),
            WaitVerdict::Failed(m) if m.contains("no revision")
        ));
        let o = Uuid::new_v4();
        let s = wait_snapshot(&[object(o, 4, 0, true)], &health(&[]), &[], Utc::now());
        assert!(matches!(
            wait_verdict("payments", &s, 120),
            WaitVerdict::Failed(m) if m.contains("deletion marker")
        ));
    }

    #[test]
    fn change_lines_print_only_what_changed() {
        let first = snap(1, &[]);
        assert_eq!(
            wait_change_lines(None, &first),
            vec![
                "latest revision: sequence 1",
                "no agent has reported on revision 1 yet"
            ]
        );
        // The same state again prints nothing.
        assert!(wait_change_lines(Some(&first), &first).is_empty());

        let second = snap(1, &[("prod-1", "pending")]);
        assert_eq!(
            wait_change_lines(Some(&first), &second),
            vec!["agent \"prod-1\": no report on revision 1 yet"]
        );
        let third = snap(1, &[("prod-1", "unknown")]);
        assert_eq!(
            wait_change_lines(Some(&second), &third),
            vec!["agent \"prod-1\": unknown at revision 1"]
        );
        assert!(wait_change_lines(Some(&third), &third).is_empty());

        // A new revision prints a line, and the agent's new state.
        let fourth = snap(2, &[("prod-1", "pending")]);
        assert_eq!(
            wait_change_lines(Some(&third), &fourth),
            vec![
                "latest revision: sequence 2",
                "agent \"prod-1\": no report on revision 2 yet"
            ]
        );
    }

    /// A reader that gives the snapshots in order, then the last one again.
    fn reader(
        snaps: Vec<WaitSnapshot>,
    ) -> impl FnMut() -> std::future::Ready<Result<WaitSnapshot, String>> {
        let mut i = 0;
        move || {
            let s = snaps[i.min(snaps.len() - 1)].clone();
            i += 1;
            std::future::ready(Ok(s))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_ends_healthy_and_prints_one_line_per_change() {
        let snaps = vec![
            snap(1, &[("prod-1", "pending")]),
            snap(1, &[("prod-1", "pending")]),
            snap(1, &[("prod-1", "unknown")]),
            snap(1, &[("prod-1", "healthy")]),
        ];
        let mut lines = Vec::new();
        let outcome = wait_for_stack(
            "payments",
            reader(snaps),
            std::time::Duration::from_secs(5),
            None,
            120,
            |l| lines.push(l.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            WaitOutcome::Healthy(
                "stack \"payments\" is healthy at revision 1 on each agent: prod-1".to_string()
            )
        );
        assert_eq!(
            lines,
            vec![
                "latest revision: sequence 1",
                "agent \"prod-1\": no report on revision 1 yet",
                "agent \"prod-1\": unknown at revision 1",
                "agent \"prod-1\": healthy at revision 1",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_times_out_and_names_the_agents_that_are_not_healthy() {
        let start = tokio::time::Instant::now();
        let outcome = wait_for_stack(
            "payments",
            reader(vec![snap(
                1,
                &[("prod-1", "healthy"), ("prod-2", "unknown")],
            )]),
            std::time::Duration::from_secs(5),
            Some(std::time::Duration::from_secs(12)),
            120,
            |_| {},
        )
        .await
        .unwrap();
        match outcome {
            WaitOutcome::TimedOut(m) => {
                assert!(m.starts_with("timed out after 12 seconds"), "{m}");
                assert!(m.contains("prod-2 (unknown)"), "{m}");
                assert!(!m.contains("prod-1"), "{m}");
            }
            other => panic!("{other:?}"),
        }
        // Reads at 0, 5, 10 and 12 seconds: the last read is at the timeout.
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(12));
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_fails_at_once_on_a_degraded_report() {
        let start = tokio::time::Instant::now();
        let outcome = wait_for_stack(
            "payments",
            reader(vec![
                snap(1, &[("prod-1", "pending")]),
                snap(1, &[("prod-1", "degraded")]),
            ]),
            std::time::Duration::from_secs(5),
            Some(std::time::Duration::from_secs(600)),
            120,
            |_| {},
        )
        .await
        .unwrap();
        assert!(
            matches!(&outcome, WaitOutcome::Failed(m) if m.contains("prod-1 (degraded)")),
            "{outcome:?}"
        );
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(5));
    }

    // The broker answers only the records of the latest revision. After a
    // new revision, an agent that was healthy drops out of the answer: the
    // wait keeps it as pending, and does not end healthy on another agent.
    #[tokio::test(start_paused = true)]
    async fn an_agent_that_drops_out_after_a_new_revision_stays_pending() {
        let mut lines = Vec::new();
        let outcome = wait_for_stack(
            "payments",
            reader(vec![
                snap(1, &[("prod-1", "healthy"), ("prod-2", "unknown")]),
                snap(2, &[("prod-2", "healthy")]),
                snap(2, &[("prod-1", "healthy"), ("prod-2", "healthy")]),
            ]),
            std::time::Duration::from_secs(5),
            None,
            120,
            |l| lines.push(l.to_string()),
        )
        .await
        .unwrap();
        assert!(
            matches!(&outcome, WaitOutcome::Healthy(m) if m.contains("revision 2")),
            "{outcome:?}"
        );
        assert_eq!(
            lines,
            vec![
                "latest revision: sequence 1",
                "agent \"prod-1\": healthy at revision 1",
                "agent \"prod-2\": unknown at revision 1",
                "latest revision: sequence 2",
                "agent \"prod-1\": no report on revision 2 yet",
                "agent \"prod-2\": healthy at revision 2",
                "agent \"prod-1\": healthy at revision 2",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_error_ends_the_wait() {
        let err = wait_for_stack(
            "payments",
            || std::future::ready(Err::<WaitSnapshot, String>("broker down".to_string())),
            std::time::Duration::from_secs(5),
            None,
            120,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err, "broker down");
    }

    #[test]
    fn label_must_be_key_value() {
        assert_eq!(parse_label("env:prod").unwrap(), "env:prod");
        assert!(parse_label("region:us:east").is_ok());
        for bad in ["prod", "env=prod", ":prod", "env:", "env: prod", ""] {
            let err = parse_label(bad).unwrap_err();
            assert!(err.contains("key:value"), "{bad}: {err}");
        }
        let long = format!("k:{}", "v".repeat(LABEL_MAX));
        assert!(parse_label(&long).unwrap_err().contains("too long"));
    }

    #[test]
    fn table_pads_columns() {
        let out = format_table(
            &["NAME", "ID"],
            &[
                vec!["a-long-name".into(), "1".into()],
                vec!["b".into(), "2".into()],
            ],
        );
        assert_eq!(out, "NAME         ID\na-long-name  1\nb            2\n");
    }
}
