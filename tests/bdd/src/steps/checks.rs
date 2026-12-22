/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! What the people see: the command's output, the broker's answer, and the
//! records the admin can read afterwards.

use std::time::{Duration, Instant};

use cucumber::then;
use reqwest::StatusCode;
use serde_json::Value;
use uuid::Uuid;

use crate::api;
use crate::world::World;

/// How long the cluster scenario waits for the agent's first report: one
/// poll (10 s in the test stack) and one health interval (60 s), with slack.
const REPORT_WAIT: Duration = Duration::from_secs(180);

// The command

#[then("the command succeeds")]
async fn command_succeeds(w: &mut World) {
    w.last_ok();
}

#[then("the command is refused")]
async fn command_refused(w: &mut World) {
    w.expect_error("error");
}

#[then("the command says it changed nothing")]
async fn command_unchanged(w: &mut World) {
    w.expect_output("unchanged:");
}

#[then("the broker refuses")]
async fn broker_refuses(w: &mut World) {
    let answer = w.answer();
    assert_eq!(
        answer.status,
        StatusCode::FORBIDDEN,
        "the broker answered {} ({}) with {}, not 403",
        answer.status,
        answer.code().unwrap_or("no code"),
        answer.body
    );
}

#[then("the broker answers")]
async fn broker_answers(w: &mut World) {
    let answer = w.answer();
    assert!(
        answer.ok(),
        "the broker answered {} ({}) with {}",
        answer.status,
        answer.code().unwrap_or("no code"),
        answer.body
    );
}

#[then("the output shows the PAK once")]
async fn output_shows_pak_once(w: &mut World) {
    w.printed_pak();
    w.expect_output("shown once");
}

#[then("the output names the next step")]
async fn output_names_next_step(w: &mut World) {
    w.expect_output("Next: brokkr register");
}

// Generators

#[then(expr = "the generator {string} exists")]
async fn generator_exists(w: &mut World, name: String) {
    let generator = w.generator(&name).clone();
    let listed = w
        .api
        .list_generators(w.admin())
        .await
        .expect("list the generators");
    let found = api::named(&listed, &generator.name).and_then(api::id_of);
    assert_eq!(
        found,
        Some(generator.id),
        "the broker does not list the generator {:?} with the id the command printed",
        generator.name
    );
}

#[then(expr = "there is one generator {string}")]
async fn one_generator(w: &mut World, name: String) {
    let real = w.real(&name);
    let listed = w
        .api
        .list_generators(w.admin())
        .await
        .expect("list the generators");
    let count = listed
        .iter()
        .filter(|g| g.get("name").and_then(Value::as_str) == Some(real.as_str()))
        .count();
    assert_eq!(count, 1, "{count} generators have the name {real:?}");
}

#[then(expr = "there is no generator {string}")]
async fn no_generator(w: &mut World, name: String) {
    let real = w.real(&name);
    let listed = w
        .api
        .list_generators(w.admin())
        .await
        .expect("list the generators");
    assert!(
        api::named(&listed, &real).is_none(),
        "the broker lists a generator {real:?}"
    );
}

#[then(expr = "the list has the generator {string}")]
async fn list_has_generator(w: &mut World, name: String) {
    let real = w.real(&name);
    w.expect_output(&real);
}

#[then("the list has no system generator")]
async fn list_has_no_system_generator(w: &mut World) {
    let run = w.last_ok();
    let system = run
        .stdout
        .lines()
        .any(|l| l.starts_with("system ") || l.starts_with("system\t"));
    assert!(
        !system,
        "the list shows the system generator:\n{}",
        run.show()
    );
}

#[then(expr = "the answer names the generator {string}")]
async fn answer_names_generator(w: &mut World, name: String) {
    let generator = w.generator(&name);
    let line = format!("PAK: generator \"{}\" ({})", generator.name, generator.id);
    w.expect_output(&line);
}

#[then(expr = "the generator {string} lists the agent {string}")]
async fn generator_lists_agent(w: &mut World, generator: String, agent: String) {
    let pak = w.generator(&generator).pak.clone();
    let agent = w.agent(&agent).name.clone();
    w.brokkr(&pak, &["agent", "list"]).await;
    w.expect_output(&agent);
}

#[then(expr = "the generator {string} lists the stack {string}")]
async fn generator_lists_stack(w: &mut World, generator: String, stack: String) {
    let pak = w.generator(&generator).pak.clone();
    let stack = w.real(&w.stack(&stack).name);
    w.brokkr(&pak, &["stack", "list"]).await;
    w.expect_output(&stack);
}

#[then(expr = "the generator {string} no longer finds the stack {string}")]
async fn generator_no_longer_finds_stack(w: &mut World, generator: String, stack: String) {
    let pak = w.generator(&generator).pak.clone();
    let stack = w.real(&w.stack(&stack).name);
    w.brokkr(&pak, &["stack", "status", &stack]).await;
    w.expect_error("no stack has the name or id");
}

#[then("the output shows the PAK once and says the previous one stopped")]
async fn output_shows_rotated_pak(w: &mut World) {
    w.printed_pak();
    w.expect_output("shown once");
    w.expect_output("previous PAK stopped");
}

#[then(expr = "the previous PAK of the generator {string} is refused")]
async fn previous_pak_refused(w: &mut World, generator: String) {
    let previous = w
        .generator(&generator)
        .previous_paks
        .last()
        .cloned()
        .expect("the generator has rotated its PAK");
    w.brokkr(&previous, &["whoami"]).await;
    w.last_refused();
}

#[then(expr = "the new PAK of the generator {string} names the generator")]
async fn new_pak_names_generator(w: &mut World, generator: String) {
    let pak = w.generator(&generator).pak.clone();
    let name = w.generator(&generator).name.clone();
    w.brokkr(&pak, &["whoami"]).await;
    w.expect_output(&format!("PAK: generator \"{name}\""));
}

// Agents

#[then(expr = "the agent {string} exists")]
async fn agent_exists(w: &mut World, name: String) {
    let agent = w.agent(&name).clone();
    let record = w
        .api
        .get_agent(w.admin(), agent.id)
        .await
        .expect("read the agent");
    assert_eq!(
        record.get("name").and_then(Value::as_str),
        Some(agent.name.as_str()),
        "the record {} is not the agent {:?}: {record}",
        agent.id,
        agent.name
    );
}

#[then(expr = "there is no agent {string}")]
async fn no_agent(w: &mut World, name: String) {
    let real = w.real(&name);
    let listed = w.api.list_agents(w.admin()).await.expect("list the agents");
    assert!(
        api::named(&listed, &real).is_none(),
        "the broker lists an agent {real:?}"
    );
}

/// The generator ids an agent is registered with.
async fn registrations(w: &World, agent: &str) -> Vec<Uuid> {
    let id = w.agent(agent).id;
    w.api
        .agent_registrations(w.admin(), id)
        .await
        .expect("list the registrations")
        .iter()
        .filter_map(|r| {
            r.get("generator_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .collect()
}

#[then(expr = "the agent {string} is registered with the generator {string}")]
async fn agent_registered(w: &mut World, agent: String, generator: String) {
    let generator_id = w.generator(&generator).id;
    let regs = registrations(w, &agent).await;
    assert!(
        regs.contains(&generator_id),
        "the agent {agent:?} is not registered with the generator {generator:?}: {regs:?}"
    );
}

#[then(expr = "the agent {string} is not registered with the generator {string}")]
async fn agent_not_registered(w: &mut World, agent: String, generator: String) {
    let generator_id = w.generator(&generator).id;
    let regs = registrations(w, &agent).await;
    assert!(
        !regs.contains(&generator_id),
        "the agent {agent:?} is registered with the generator {generator:?}"
    );
}

/// Every agent is registered with the system generator at creation. It is
/// the one registration that is with no generator of this scenario.
#[then(expr = "the agent {string} is registered with the system generator")]
async fn agent_registered_with_system(w: &mut World, agent: String) {
    let generators: Vec<Uuid> = w.generators.values().map(|t| t.id).collect();
    let regs = registrations(w, &agent).await;
    assert!(
        regs.iter().any(|g| !generators.contains(g)),
        "the agent {agent:?} has no registration beyond the scenario's generators: {regs:?}"
    );
}

#[then(expr = "the agent {string} is {word}")]
async fn agent_has_status(w: &mut World, agent: String, status: String) {
    let id = w.agent(&agent).id;
    let record = w
        .api
        .get_agent(w.admin(), id)
        .await
        .expect("read the agent");
    assert_eq!(
        record.get("status").and_then(Value::as_str),
        Some(status.as_str()),
        "the agent {agent:?} is not {status}: {record}"
    );
}

#[then(
    expr = "the output shows the Helm command for the agent {string} in cluster {string} with the generator {string}"
)]
async fn output_shows_helm(w: &mut World, agent: String, cluster: String, generator: String) {
    let agent = w.agent(&agent).name.clone();
    let generator_id = w.generator(&generator).id;
    w.expect_output("helm install brokkr-agent");
    w.expect_output(&format!("--set broker.agentName={agent}"));
    w.expect_output(&format!("--set broker.clusterName={cluster}"));
    w.expect_output(&format!("--set broker.generatorIds=\"{{{generator_id}}}\""));
}

#[then("the output says the agent is inactive and how to activate it")]
async fn output_says_inactive(w: &mut World) {
    w.expect_output("The agent is INACTIVE");
    w.expect_output("brokkr agent activate");
}

#[then(expr = "the answer names the agent {string} in cluster {string}")]
async fn answer_names_agent(w: &mut World, agent: String, cluster: String) {
    let agent = w.agent(&agent).clone();
    let line = format!(
        "PAK: agent \"{}\" ({}) in cluster \"{cluster}\"",
        agent.name, agent.id
    );
    w.expect_output(&line);
}

// The real agent at start-up

#[then(expr = "the agent finds the record {string}")]
async fn agent_finds_record(w: &mut World, agent: String) {
    let name = w.agent(&agent).name.clone();
    let run = w.last();
    let line = format!("Agent details fetched successfully for agent: {name}");
    assert!(
        run.output().contains(&line),
        "the agent did not report its record {name:?}:\n{}",
        run.show()
    );
}

#[then("the agent stops")]
async fn agent_stops(w: &mut World) {
    let run = w.last();
    assert!(!run.timed_out, "the agent kept running:\n{}", run.show());
    assert!(!run.ok, "the agent exited 0:\n{}", run.show());
}

fn expect_identity_error(w: &World, field: &str, record: &str, configured: &str) {
    let run = w.last();
    let line = format!(
        "The agent record of this PAK has the {field} \"{record}\", but the configuration says \"{configured}\""
    );
    assert!(
        run.output().contains(&line),
        "the agent's error does not say {line:?}:\n{}",
        run.show()
    );
}

#[then(
    expr = "the error says the record has the name {string} and the configuration says {string}"
)]
async fn error_names_name(w: &mut World, record: String, configured: String) {
    let record = w.agent(&record).name.clone();
    let configured = w.real(&configured);
    expect_identity_error(w, "name", &record, &configured);
}

#[then(
    expr = "the error says the record has the cluster {string} and the configuration says {string}"
)]
async fn error_names_cluster(w: &mut World, record: String, configured: String) {
    expect_identity_error(w, "cluster", &record, &configured);
}

#[then(expr = "the error names the Helm value {string}")]
async fn error_names_helm_value(w: &mut World, helm: String) {
    let run = w.last();
    let needle = format!("Set broker.{helm}");
    assert!(
        run.output().contains(&needle),
        "the agent's error does not name {needle:?}:\n{}",
        run.show()
    );
}

// Stacks

#[then(expr = "the command says it created the stack {string} with a first revision")]
async fn created_stack(w: &mut World, stack: String) {
    let real = w.real(&stack);
    w.expect_output(&format!("created stack \"{real}\": first revision"));
}

#[then(expr = "the command says the stack {string} is unchanged")]
async fn stack_unchanged(w: &mut World, stack: String) {
    let real = w.real(&stack);
    w.expect_output(&format!("unchanged: stack \"{real}\" already current"));
}

#[then("the status shows the latest revision and the health")]
async fn status_shows_revision_and_health(w: &mut World) {
    w.expect_output("latest revision:");
    w.expect_output("health:");
}

#[then("the status says no agent has reported yet")]
async fn status_says_no_report(w: &mut World) {
    w.expect_output("No agent has reported on this stack yet");
}

// BROKKR-T-0422: `brokkr stack status --wait`. The Run keeps no exit code, so
// the steps read the text; the CLI's own tests check the codes.

#[then(expr = "the wait says the stack is healthy on the agent {string}")]
async fn wait_says_healthy(w: &mut World, agent: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_output("is healthy at revision");
    w.expect_output(&format!("on each agent: {agent}"));
}

#[then(expr = "the wait stops at once and names the agent {string} as {word}")]
async fn wait_stops_at_once(w: &mut World, agent: String, state: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_error("is not healthy at revision");
    w.expect_error(&format!("{agent} ({state})"));
    let run = w.last();
    assert!(
        !run.stderr.contains("timed out"),
        "the wait ran to the timeout:\n{}",
        run.show()
    );
}

#[then(expr = "the wait times out and names the agent {string} as {word}")]
async fn wait_times_out(w: &mut World, agent: String, state: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_error("timed out after");
    w.expect_error(&format!("{agent} ({state})"));
}

#[then(expr = "the wait stops at once and says the agent {string} is inactive")]
async fn wait_stops_on_inactive(w: &mut World, agent: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_error("are INACTIVE and apply nothing");
    w.expect_error(&agent);
    let run = w.last();
    assert!(
        !run.stderr.contains("timed out"),
        "the wait ran to the timeout:\n{}",
        run.show()
    );
}

#[then(expr = "the list shows the agent {string} with the label {string}")]
async fn list_shows_agent_with_label(w: &mut World, agent: String, label: String) {
    let agent = w.agent(&agent).name.clone();
    let run = w.last_ok();
    assert!(
        run.stdout
            .lines()
            .next()
            .is_some_and(|h| h.contains("LABELS")),
        "the list has no LABELS column:\n{}",
        run.show()
    );
    let row = run
        .stdout
        .lines()
        .find(|l| l.starts_with(&agent))
        .unwrap_or_else(|| panic!("the list has no row for {agent:?}:\n{}", run.show()));
    assert!(
        row.contains(&label),
        "the row of {agent:?} lacks the label {label:?}: {row:?}"
    );
}

#[then(expr = "the list has the agent {string}")]
async fn list_has_agent(w: &mut World, agent: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_output(&agent);
}

#[then(expr = "the list does not have the agent {string}")]
async fn list_lacks_agent(w: &mut World, agent: String) {
    let agent = w.agent(&agent).name.clone();
    let run = w.last_ok();
    assert!(
        !run.stdout.contains(&agent),
        "the list has the agent {agent:?}:\n{}",
        run.show()
    );
}

#[then(expr = "the list has the stack {string}")]
async fn list_has_stack(w: &mut World, stack: String) {
    let real = w.real(&stack);
    w.expect_output(&real);
}

#[then(expr = "the list does not have the stack {string}")]
async fn list_lacks_stack(w: &mut World, stack: String) {
    let real = w.real(&stack);
    let run = w.last_ok();
    assert!(
        !run.stdout.contains(&real),
        "the list has the stack {real:?}:\n{}",
        run.show()
    );
}

#[then(expr = "the command says the labels of the stack {string} match the agent {string}")]
async fn labels_match_agent(w: &mut World, stack: String, agent: String) {
    let stack = w.real(&stack);
    let agent = w.agent(&agent).name.clone();
    w.expect_output(&format!("the labels of stack \"{stack}\" match: {agent}"));
}

#[then(expr = "the command says no agent matches the labels of the stack {string}")]
async fn no_agent_matches(w: &mut World, stack: String) {
    let stack = w.real(&stack);
    w.expect_output(&format!("no agent matches the labels of stack \"{stack}\""));
}

#[then("the command says each agent removes the stack's resources on its next poll")]
async fn deleted_stack(w: &mut World) {
    w.expect_output("removes its resources on its next poll");
}

#[then(expr = "the command says it sent the stack {string} to the agent {string}")]
async fn targeted_stack(w: &mut World, stack: String, agent: String) {
    let stack = w.real(&stack);
    let agent = w.agent(&agent).name.clone();
    w.expect_output(&format!("targeted stack \"{stack}\" at agent \"{agent}\""));
}

#[then(
    expr = "the error says the agent {string} is not registered with the generator that owns the stack {string}"
)]
async fn error_not_registered(w: &mut World, agent: String, stack: String) {
    let agent = w.agent(&agent).name.clone();
    let stack = w.real(&stack);
    w.expect_error(&format!(
        "agent \"{agent}\" is not registered with the generator that owns stack \"{stack}\""
    ));
}

#[then("the error names the command that registers it")]
async fn error_names_register(w: &mut World) {
    w.expect_error("brokkr register --agent");
}

/// Poll `brokkr stack status` as the generator until the table names the
/// cluster agent, or the wait is over.
#[then(expr = "the status of the stack {string} names the cluster agent within three minutes")]
async fn status_names_cluster_agent(w: &mut World, stack: String) {
    let owner = w.stack(&stack).owner.clone();
    let pak = w.generator(&owner).pak.clone();
    let real = w.real(&stack);
    let agent = w.cluster_agent_name().to_string();
    let start = Instant::now();
    loop {
        w.brokkr(&pak, &["stack", "status", &real]).await;
        let run = w.last_ok();
        let reported = run
            .stdout
            .lines()
            .any(|l| l.starts_with(&agent) && !l.contains("No agent has reported"));
        if reported {
            return;
        }
        assert!(
            start.elapsed() < REPORT_WAIT,
            "the cluster agent {agent:?} has not reported on the stack {real:?} after {REPORT_WAIT:?}:\n{}",
            run.show()
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

// The agent's lifecycle: the fleet record, the stack health, the registrations

/// The fleet record of an agent of the scenario, as the admin reads it.
async fn fleet_record(w: &World, agent: &str) -> Value {
    w.api
        .fleet_record(w.admin(), w.agent(agent).id)
        .await
        .unwrap_or_else(|e| panic!("read the fleet record of the agent {agent:?}: {e}"))
}

#[then(expr = "the fleet record of the agent {string} is {word}")]
async fn fleet_record_status(w: &mut World, agent: String, status: String) {
    let record = fleet_record(w, &agent).await;
    assert_eq!(
        record.get("status").and_then(Value::as_str),
        Some(status.as_str()),
        "the fleet record of the agent {agent:?} is not {status}: {record}"
    );
}

#[then(expr = "the fleet record of the agent {string} has a heartbeat under {int} seconds old")]
async fn fleet_record_fresh(w: &mut World, agent: String, seconds: i64) {
    let record = fleet_record(w, &agent).await;
    let age = record.get("heartbeat_age_seconds").and_then(Value::as_i64);
    assert!(
        age.is_some_and(|a| a < seconds),
        "the heartbeat of the agent {agent:?} is not under {seconds} s old: {record}"
    );
}

#[then(expr = "the fleet record of the agent {string} has a heartbeat at least {int} seconds old")]
async fn fleet_record_aged(w: &mut World, agent: String, seconds: i64) {
    let record = fleet_record(w, &agent).await;
    let age = record.get("heartbeat_age_seconds").and_then(Value::as_i64);
    assert!(
        age.is_some_and(|a| a >= seconds),
        "the heartbeat of the agent {agent:?} is not at least {seconds} s old: {record}"
    );
}

#[then(expr = "the fleet record of the agent {string} has no open connection")]
async fn fleet_record_not_connected(w: &mut World, agent: String) {
    let record = fleet_record(w, &agent).await;
    assert_eq!(
        record.get("ws_connected").and_then(Value::as_bool),
        Some(false),
        "the fleet record of the agent {agent:?} shows an open connection: {record}"
    );
}

#[then(expr = "the fleet record of the agent {string} counts {int} failing record(s)")]
async fn fleet_record_failing(w: &mut World, agent: String, count: i64) {
    let record = fleet_record(w, &agent).await;
    assert_eq!(
        record.get("health_failing").and_then(Value::as_i64),
        Some(count),
        "the agent {agent:?} does not count {count} failing: {record}"
    );
}

#[then(expr = "the fleet does not list the agent {string}")]
async fn fleet_has_no_agent(w: &mut World, agent: String) {
    let id = w.agent(&agent).id.to_string();
    let fleet = w.api.fleet(w.admin()).await.expect("read the fleet");
    assert!(
        !fleet
            .iter()
            .any(|r| r.get("agent_id").and_then(Value::as_str) == Some(id.as_str())),
        "the fleet still lists the agent {agent:?} ({id})"
    );
}

#[then(expr = "the PAK of the agent {string} is refused")]
async fn agent_pak_refused(w: &mut World, agent: String) {
    let pak = w.agent(&agent).pak.clone();
    w.brokkr(&pak, &["whoami"]).await;
    w.last_refused();
}

/// The agents that the health of a stack lists, over each of its objects.
async fn stack_health_agents(w: &World, stack: &str) -> Vec<String> {
    let id = w.stack_id(stack).await;
    let answer = w
        .api
        .stack_health(w.admin(), id)
        .await
        .expect("ask the broker for the health");
    assert!(
        answer.ok(),
        "the broker did not give the health of the stack {stack:?}: {} {}",
        answer.status,
        answer.body
    );
    answer
        .body
        .get("deployment_objects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| o.get("agents").and_then(Value::as_array))
        .flatten()
        .filter_map(|a| a.get("agent_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

#[then(expr = "the health of the stack {string} lists the agent {string}")]
async fn stack_health_lists(w: &mut World, stack: String, agent: String) {
    let id = w.agent(&agent).id.to_string();
    let agents = stack_health_agents(w, &stack).await;
    assert!(
        agents.contains(&id),
        "the health of the stack {stack:?} does not list the agent {agent:?}: {agents:?}"
    );
}

#[then(expr = "the health of the stack {string} does not list the agent {string}")]
async fn stack_health_omits(w: &mut World, stack: String, agent: String) {
    let id = w.agent(&agent).id.to_string();
    let agents = stack_health_agents(w, &stack).await;
    assert!(
        !agents.contains(&id),
        "the health of the stack {stack:?} still lists the agent {agent:?}"
    );
}

#[then(expr = "the registrations of the generator {string} do not name the agent {string}")]
async fn registrations_omit(w: &mut World, generator: String, agent: String) {
    let id = w.agent(&agent).id.to_string();
    let generator_id = w.generator(&generator).id;
    let registered = w
        .api
        .registered_agents(w.admin(), generator_id)
        .await
        .expect("list the registrations of the generator");
    assert!(
        !registered
            .iter()
            .any(|r| r.get("agent_id").and_then(Value::as_str) == Some(id.as_str())),
        "the generator {generator:?} still has a registration of the deleted agent {agent:?} ({id})"
    );
}

#[then(expr = "the target state of the agent {string} has the stack {string}")]
async fn target_state_has_stack(w: &mut World, agent: String, stack: String) {
    assert!(
        crate::steps::agent::served_object(w, &agent, &stack)
            .await
            .is_some(),
        "the target state of the agent {agent:?} does not have the stack {stack:?}"
    );
}

// The stack lifecycle (BROKKR-T-0398)

#[then(expr = "the stack {string} has {int} revision(s)")]
async fn stack_has_revisions(w: &mut World, stack: String, count: usize) {
    let id = w.stack_id(&stack).await;
    let revisions = w
        .api
        .revisions(w.admin(), id)
        .await
        .expect("list the revisions of the stack");
    assert_eq!(
        revisions.len(),
        count,
        "the stack {stack:?} does not have {count} revisions: {revisions:?}"
    );
}

#[then(expr = "the agent {string} serves the latest revision of the stack {string}")]
async fn agent_serves_latest(w: &mut World, agent: String, stack: String) {
    let id = w.stack_id(&stack).await;
    let revisions = w
        .api
        .revisions(w.admin(), id)
        .await
        .expect("list the revisions of the stack");
    let latest =
        api::latest(&revisions).unwrap_or_else(|| panic!("the stack {stack:?} has no revision"));
    let served = crate::steps::agent::served_object(w, &agent, &stack).await;
    assert_eq!(
        served,
        Some(latest),
        "the agent {agent:?} does not serve the latest revision of the stack {stack:?}"
    );
}

#[then(expr = "the health of the stack {string} is {word}")]
async fn stack_health_is(w: &mut World, stack: String, status: String) {
    let id = w.stack_id(&stack).await;
    let answer = w
        .api
        .stack_health(w.admin(), id)
        .await
        .expect("ask the broker for the health");
    assert_eq!(
        answer.body.get("overall_status").and_then(Value::as_str),
        Some(status.as_str()),
        "the stack {stack:?} is not {status}: {} {}",
        answer.status,
        answer.body
    );
}

#[then(expr = "the fleet record of the agent {string} counts {int} degraded record(s)")]
async fn fleet_record_degraded(w: &mut World, agent: String, count: i64) {
    let record = fleet_record(w, &agent).await;
    assert_eq!(
        record.get("health_degraded").and_then(Value::as_i64),
        Some(count),
        "the agent {agent:?} does not count {count} degraded: {record}"
    );
}

/// A deleted stack has no health: the broker does not find it, or it finds
/// no deployment object with a report.
#[then(expr = "the deleted stack {string} has no health")]
async fn deleted_stack_has_no_health(w: &mut World, stack: String) {
    let id = w.noted(&stack).id;
    let answer = w
        .api
        .stack_health(w.admin(), id)
        .await
        .expect("ask the broker for the health");
    let objects = answer
        .body
        .get("deployment_objects")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    assert!(
        !answer.ok() || objects == 0,
        "the deleted stack {stack:?} still has health: {}",
        answer.body
    );
}

#[then(expr = "the targets of the agent {string} do not name the deleted stack {string}")]
async fn targets_omit_deleted_stack(w: &mut World, agent: String, stack: String) {
    let id = w.noted(&stack).id.to_string();
    let targets = w
        .api
        .agent_targets(w.admin(), w.agent(&agent).id)
        .await
        .expect("list the targets of the agent");
    assert!(
        !targets
            .iter()
            .any(|t| t.get("stack_id").and_then(Value::as_str) == Some(id.as_str())),
        "the agent {agent:?} still has a target for the deleted stack {stack:?} ({id})"
    );
}

/// The health records of the last revision of a deleted stack. A refusal of
/// the broker is no record.
async fn deleted_revision_records(w: &World, stack: &str) -> Vec<Value> {
    let object = w.noted_revision(stack);
    let answer = w
        .api
        .object_health(w.admin(), object)
        .await
        .expect("ask the broker for the health of the deployment object");
    if !answer.ok() {
        return Vec::new();
    }
    answer
        .body
        .get("health_records")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

#[then(expr = "the last revision of the deleted stack {string} has no health records")]
async fn deleted_revision_has_no_records(w: &mut World, stack: String) {
    let records = deleted_revision_records(w, &stack).await;
    assert!(
        records.is_empty(),
        "the broker still returns the health of a revision of the deleted stack {stack:?}: {records:?}"
    );
}

#[then(expr = "the last revision of the deleted stack {string} has no {word} record")]
async fn deleted_revision_has_no_status(w: &mut World, stack: String, status: String) {
    let records = deleted_revision_records(w, &stack).await;
    assert!(
        !records
            .iter()
            .any(|r| r.get("status").and_then(Value::as_str) == Some(status.as_str())),
        "the broker kept a {status} report on a revision of the deleted stack {stack:?}: {records:?}"
    );
}

// Work orders (BROKKR-T-0399)

/// The status of a work order as the admin reads it: `PENDING`, `CLAIMED` or
/// `RETRY_PENDING` while it is open, `COMPLETED` or `FAILED` from the log,
/// and `None` when the broker no longer has it.
async fn work_order_status(w: &World, name: &str) -> Option<String> {
    let id = *w
        .work_orders
        .get(name)
        .unwrap_or_else(|| panic!("the scenario has not created the work order {name:?} yet"));
    let answer = w
        .api
        .get_work_order(w.admin(), id)
        .await
        .expect("read the work order");
    if answer.status == StatusCode::NOT_FOUND {
        return None;
    }
    assert!(
        answer.ok(),
        "the broker did not give the work order {name:?}: {} {}",
        answer.status,
        answer.body
    );
    answer
        .body
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[then(expr = "the work order {string} is {word}")]
async fn work_order_is(w: &mut World, name: String, status: String) {
    assert_eq!(
        work_order_status(w, &name).await.as_deref(),
        Some(status.as_str()),
        "the work order {name:?} is not {status}"
    );
}

/// Poll until the work order has the status: the maintenance task of the
/// broker moves it, each 10 seconds.
#[then(expr = "the work order {string} is {word} within {int} seconds")]
async fn work_order_is_within(w: &mut World, name: String, status: String, seconds: u64) {
    let start = Instant::now();
    loop {
        let now = work_order_status(w, &name).await;
        if now.as_deref() == Some(status.as_str()) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(seconds),
            "the work order {name:?} is {now:?}, not {status}, after {seconds} s"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Poll until the work order is no longer pending: it ended, it is flagged,
/// or it is gone. The scenario does not say which.
#[then(expr = "the work order {string} is not left PENDING within {int} seconds")]
async fn work_order_not_left_pending(w: &mut World, name: String, seconds: u64) {
    let start = Instant::now();
    loop {
        let now = work_order_status(w, &name).await;
        if now.as_deref() != Some("PENDING") {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(seconds),
            "the work order {name:?} is still PENDING {seconds} s after its only agent was deleted"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[then(expr = "the agent {string} has the work order {string} pending")]
async fn agent_has_pending(w: &mut World, agent: String, work_order: String) {
    assert!(
        crate::steps::agent::has_pending(w, &agent, &work_order).await,
        "the agent {agent:?} does not see the work order {work_order:?} pending"
    );
}

#[then(expr = "the agent {string} does not have the work order {string} pending")]
async fn agent_has_not_pending(w: &mut World, agent: String, work_order: String) {
    assert!(
        !crate::steps::agent::has_pending(w, &agent, &work_order).await,
        "the agent {agent:?} still sees the work order {work_order:?} pending"
    );
}

#[then(
    expr = "the fleet record of the agent {string} counts {int} pending and {int} claimed work order(s)"
)]
async fn fleet_record_work_orders(w: &mut World, agent: String, pending: i64, claimed: i64) {
    let record = fleet_record(w, &agent).await;
    assert_eq!(
        (
            record.get("pending_work_orders").and_then(Value::as_i64),
            record.get("claimed_work_orders").and_then(Value::as_i64),
        ),
        (Some(pending), Some(claimed)),
        "the agent {agent:?} does not count {pending} pending and {claimed} claimed: {record}"
    );
}

/// The log entry of a work order that ended, which must be there.
async fn work_order_log_success(w: &World, name: &str) -> Option<bool> {
    let id = *w
        .work_orders
        .get(name)
        .unwrap_or_else(|| panic!("the scenario has not created the work order {name:?} yet"));
    let answer = w
        .api
        .work_order_log(w.admin(), id)
        .await
        .expect("read the work order log");
    assert!(
        answer.ok(),
        "the log does not have the work order {name:?}: {} {}",
        answer.status,
        answer.body
    );
    answer.body.get("success").and_then(Value::as_bool)
}

#[then(expr = "the log has the work order {string} as a success")]
async fn log_has_success(w: &mut World, name: String) {
    assert_eq!(
        work_order_log_success(w, &name).await,
        Some(true),
        "the log does not have the work order {name:?} as a success"
    );
}

#[then(expr = "the log has the work order {string} as a failure")]
async fn log_has_failure(w: &mut World, name: String) {
    assert_eq!(
        work_order_log_success(w, &name).await,
        Some(false),
        "the log does not have the work order {name:?} as a failure"
    );
}

#[then("the broker says the work order is not claimable")]
async fn broker_says_not_claimable(w: &mut World) {
    let answer = w.answer();
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::NOT_FOUND, Some("work_order_not_claimable")),
        "the broker answered {} with {}",
        answer.status,
        answer.body
    );
}

#[then("the broker does not accept the work order")]
async fn broker_does_not_accept_work_order(w: &mut World) {
    let answer = w.answer();
    assert!(
        !answer.ok(),
        "the broker created a work order for a deleted agent: {} {}",
        answer.status,
        answer.body
    );
}

// A work order that ran in the cluster: its end, its log lines, its events
// (BROKKR-T-0406).

/// How long a scenario waits for the telemetry of a job after the work order
/// ended: the frames go up on the agent channel as the pod runs, so they are
/// there already or a moment later.
const TELEMETRY_WAIT: Duration = Duration::from_secs(60);

/// The id of a work order of the scenario.
fn work_order_id(w: &World, name: &str) -> Uuid {
    *w.work_orders
        .get(name)
        .unwrap_or_else(|| panic!("the scenario has not created the work order {name:?} yet"))
}

/// Poll the log until the work order is there, then give its entry. The
/// agent polls for work each 10 seconds, pulls the image and watches the Job.
async fn work_order_ends(w: &World, name: &str) -> Value {
    let id = work_order_id(w, name);
    let start = Instant::now();
    loop {
        let answer = w
            .api
            .work_order_log(w.admin(), id)
            .await
            .expect("read the work order log");
        if answer.ok() {
            return answer.body;
        }
        if start.elapsed() >= REPORT_WAIT {
            let now = w
                .api
                .get_work_order(w.admin(), id)
                .await
                .expect("read the work order");
            panic!(
                "the work order {name:?} is not in the log after {REPORT_WAIT:?}. The log answered {} {}. The work order is: {} {}",
                answer.status, answer.body, now.status, now.body
            );
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[then(expr = "the log has the work order {string} as a success within three minutes")]
async fn log_has_success_in_time(w: &mut World, name: String) {
    let entry = work_order_ends(w, &name).await;
    assert_eq!(
        entry.get("success").and_then(Value::as_bool),
        Some(true),
        "the work order {name:?} did not end as a success: {entry}"
    );
}

#[then(expr = "the log has the work order {string} as a failure within three minutes")]
async fn log_has_failure_in_time(w: &mut World, name: String) {
    let entry = work_order_ends(w, &name).await;
    assert_eq!(
        entry.get("success").and_then(Value::as_bool),
        Some(false),
        "the work order {name:?} did not end as a failure: {entry}"
    );
}

#[then(expr = "the logs of the work order {string} have the line of its job")]
async fn work_order_logs_have_line(w: &mut World, name: String) {
    let id = work_order_id(w, &name);
    let line = w.job_line(&name);
    let start = Instant::now();
    loop {
        let answer = w
            .api
            .work_order_logs(w.admin(), id)
            .await
            .expect("ask the broker for the logs of the work order");
        let found = answer.ok()
            && answer
                .body
                .get("lines")
                .and_then(Value::as_array)
                .is_some_and(|lines| {
                    lines
                        .iter()
                        .any(|l| l.get("line").and_then(Value::as_str) == Some(line.as_str()))
                });
        if found {
            return;
        }
        assert!(
            start.elapsed() < TELEMETRY_WAIT,
            "the logs of the work order {name:?} do not have the line {line:?} after {TELEMETRY_WAIT:?}. The broker answered {} {}",
            answer.status,
            answer.body
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[then(expr = "the events of the work order {string} name its job")]
async fn work_order_events_name_job(w: &mut World, name: String) {
    let id = work_order_id(w, &name);
    let job = w.job_name(&name);
    let start = Instant::now();
    loop {
        let answer = w
            .api
            .work_order_events(w.admin(), id)
            .await
            .expect("ask the broker for the events of the work order");
        // The Job's own events, and those of its pod (`<job>-<suffix>`).
        let found = answer.ok()
            && answer
                .body
                .get("events")
                .and_then(Value::as_array)
                .is_some_and(|events| {
                    events.iter().any(|e| {
                        e.pointer("/involved_object/name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| n.starts_with(&job))
                    })
                });
        if found {
            return;
        }
        assert!(
            start.elapsed() < TELEMETRY_WAIT,
            "the events of the work order {name:?} do not name the job {job:?} after {TELEMETRY_WAIT:?}. The broker answered {} {}",
            answer.status,
            answer.body
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

// Work orders of a generator (BROKKR-T-0410): what the `brokkr work-order`
// commands print.

/// The line of a table in the last output that starts with the id of the
/// work order.
fn work_order_row(w: &World, name: &str) -> Option<String> {
    let id = work_order_id(w, name).to_string();
    w.last_ok()
        .stdout
        .lines()
        .find(|l| l.trim_start().starts_with(&id))
        .map(str::to_string)
}

#[then(expr = "the status says no agent has claimed the work order")]
async fn status_says_pending(w: &mut World) {
    w.expect_output("status: PENDING. No agent has claimed it yet.");
}

#[then(expr = "the status says the agent {string} runs the work order")]
async fn status_says_claimed(w: &mut World, agent: String) {
    let agent = w.agent(&agent).name.clone();
    w.expect_output(&format!("status: CLAIMED. agent \"{agent}\" runs it"));
}

#[then(expr = "the status shows the result {word}")]
async fn status_shows_result(w: &mut World, result: String) {
    w.expect_output(&format!("result: {result}"));
}

#[then(expr = "the status shows the message {string}")]
async fn status_shows_message(w: &mut World, message: String) {
    w.expect_output(&format!("message: {message}"));
}

#[then(expr = "the status names the generator {string} as the owner")]
async fn status_names_owner(w: &mut World, generator: String) {
    let generator = w.generator(&generator).name.clone();
    w.expect_output(&format!("owner: {generator}"));
}

#[then(expr = "the list has the work order {string}")]
async fn list_has_work_order(w: &mut World, name: String) {
    assert!(
        work_order_row(w, &name).is_some(),
        "the list does not have the work order {name:?}:\n{}",
        w.last().show()
    );
}

#[then(expr = "the list does not have the work order {string}")]
async fn list_omits_work_order(w: &mut World, name: String) {
    assert!(
        work_order_row(w, &name).is_none(),
        "the list has the work order {name:?}, which is not of this generator:\n{}",
        w.last().show()
    );
}

#[then(expr = "the history has the work order {string} as a {word}")]
async fn history_has_work_order(w: &mut World, name: String, result: String) {
    let row = work_order_row(w, &name).unwrap_or_else(|| {
        panic!(
            "the history does not have the work order {name:?}:\n{}",
            w.last().show()
        )
    });
    assert!(
        row.split_whitespace().any(|cell| cell == result),
        "the history does not show the work order {name:?} as a {result}: {row}"
    );
}

#[then(expr = "the history does not have the work order {string}")]
async fn history_omits_work_order(w: &mut World, name: String) {
    assert!(
        work_order_row(w, &name).is_none(),
        "the history has the work order {name:?}, which is not of this generator:\n{}",
        w.last().show()
    );
}

#[then(expr = "the command says it deleted the work order {string}")]
async fn command_deleted_work_order(w: &mut World, name: String) {
    let id = work_order_id(w, &name);
    w.expect_output(&format!("deleted work order {id}"));
}

#[then(expr = "the broker no longer has the work order {string}")]
async fn broker_has_no_work_order(w: &mut World, name: String) {
    assert_eq!(
        work_order_status(w, &name).await,
        None,
        "the broker still has the work order {name:?}"
    );
}

#[then("the error says the work order belongs to another owner")]
async fn error_says_another_owner(w: &mut World) {
    w.expect_error("belongs to another owner");
}

#[then("the error says the agent is not registered with the generator")]
async fn error_says_agent_not_registered(w: &mut World) {
    w.expect_error("is not registered with your generator");
}

#[then("the command says no work orders wait or run")]
async fn command_says_no_work_orders(w: &mut World) {
    w.expect_output("no work orders wait or run");
}

/// Poll `brokkr work-order status` as the generator until the work order has
/// a result, or the wait is over. The agent in the cluster polls for work
/// each 10 seconds, pulls the image and watches the Job.
#[then(
    expr = "the generator {string} sees the work order {string} end as a {word} within three minutes"
)]
async fn generator_sees_end(w: &mut World, generator: String, name: String, result: String) {
    let pak = w.generator(&generator).pak.clone();
    let id = work_order_id(w, &name).to_string();
    let start = Instant::now();
    loop {
        w.brokkr(&pak, &["work-order", "status", &id]).await;
        let run = w.last_ok();
        if run.stdout.contains("result: ") {
            assert!(
                run.stdout.contains(&format!("result: {result}")),
                "the work order {name:?} did not end as a {result}:\n{}",
                run.show()
            );
            return;
        }
        assert!(
            start.elapsed() < REPORT_WAIT,
            "the work order {name:?} has no result after {REPORT_WAIT:?}:\n{}",
            run.show()
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Poll `brokkr work-order logs` as the generator until the line of the job
/// is there, or the wait is over.
#[then(
    expr = "the generator {string} reads the line of the job in the logs of the work order {string}"
)]
async fn generator_reads_job_line(w: &mut World, generator: String, name: String) {
    let pak = w.generator(&generator).pak.clone();
    let id = work_order_id(w, &name).to_string();
    let line = w.job_line(&name);
    let start = Instant::now();
    loop {
        w.brokkr(&pak, &["work-order", "logs", &id]).await;
        let run = w.last_ok();
        if run.stdout.lines().any(|l| l.ends_with(&line)) {
            return;
        }
        assert!(
            start.elapsed() < TELEMETRY_WAIT,
            "the logs of the work order {name:?} do not have the line {line:?} after {TELEMETRY_WAIT:?}:\n{}",
            run.show()
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

// Version compatibility (BROKKR-T-0414): the agent in the cluster, the frames
// of a stack, and the frames that a side could not read.

/// The fleet record of the agent in the cluster of the test stack.
async fn cluster_fleet_record(w: &World) -> Value {
    let id = w
        .cluster_agent_id
        .expect("the scenario has not looked up the cluster agent yet");
    w.api
        .fleet_record(w.admin(), id)
        .await
        .unwrap_or_else(|e| panic!("read the fleet record of the cluster agent: {e}"))
}

/// Poll the fleet record of the cluster agent until `holds`, for one minute:
/// an agent that the scenario just activated needs a heartbeat or two.
async fn cluster_fleet_record_until(w: &World, what: &str, holds: impl Fn(&Value) -> bool) {
    let start = Instant::now();
    loop {
        let record = cluster_fleet_record(w).await;
        if holds(&record) {
            return;
        }
        assert!(
            start.elapsed() < TELEMETRY_WAIT,
            "the fleet record of the cluster agent does not have {what} after {TELEMETRY_WAIT:?}: {record}"
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[then(expr = "the fleet record of the cluster agent has a heartbeat under {int} seconds old")]
async fn cluster_fleet_record_fresh(w: &mut World, seconds: i64) {
    cluster_fleet_record_until(w, "a fresh heartbeat", |record| {
        record
            .get("heartbeat_age_seconds")
            .and_then(Value::as_i64)
            .is_some_and(|age| age < seconds)
    })
    .await;
}

#[then("the fleet record of the cluster agent has an open connection")]
async fn cluster_fleet_record_connected(w: &mut World) {
    cluster_fleet_record_until(w, "an open connection", |record| {
        record.get("ws_connected").and_then(Value::as_bool) == Some(true)
    })
    .await;
}

#[then(expr = "the events of the stack {string} name its pod within three minutes")]
async fn stack_events_name_pod(w: &mut World, stack: String) {
    let id = w.stack_id(&stack).await;
    let pod = w.pod_name(&stack);
    let start = Instant::now();
    loop {
        let answer = w
            .api
            .stack_events(w.admin(), id)
            .await
            .expect("ask the broker for the events of the stack");
        let found = answer.ok()
            && answer
                .body
                .get("events")
                .and_then(Value::as_array)
                .is_some_and(|events| {
                    events.iter().any(|e| {
                        e.pointer("/involved_object/name").and_then(Value::as_str)
                            == Some(pod.as_str())
                    })
                });
        if found {
            return;
        }
        assert!(
            start.elapsed() < REPORT_WAIT,
            "the events of the stack {stack:?} do not name the pod {pod:?} after {REPORT_WAIT:?}. The broker answered {} {}",
            answer.status,
            answer.body
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[then(expr = "the logs of the stack {string} have the line of its pod within three minutes")]
async fn stack_logs_have_line(w: &mut World, stack: String) {
    let id = w.stack_id(&stack).await;
    let line = w.pod_line(&stack);
    let start = Instant::now();
    loop {
        let answer = w
            .api
            .stack_logs(w.admin(), id)
            .await
            .expect("ask the broker for the logs of the stack");
        let found = answer.ok()
            && answer
                .body
                .get("lines")
                .and_then(Value::as_array)
                .is_some_and(|lines| {
                    lines
                        .iter()
                        .any(|l| l.get("line").and_then(Value::as_str) == Some(line.as_str()))
                });
        if found {
            return;
        }
        assert!(
            start.elapsed() < REPORT_WAIT,
            "the logs of the stack {stack:?} do not have the line {line:?} after {REPORT_WAIT:?}. The broker answered {} {}",
            answer.status,
            answer.body
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// The list `key` of an answer of the broker, which must be a success.
fn telemetry_list(answer: &api::Answer, what: &str, key: &str) -> Vec<Value> {
    assert!(
        answer.ok(),
        "the broker did not give the {what}: {} {}",
        answer.status,
        answer.body
    );
    answer
        .body
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| panic!("no `{key}` in the {what}: {}", answer.body))
}

#[then(expr = "the logs of the work order {string} are empty")]
async fn work_order_logs_empty(w: &mut World, name: String) {
    let answer = w
        .api
        .work_order_logs(w.admin(), work_order_id(w, &name))
        .await
        .expect("ask the broker for the logs of the work order");
    let lines = telemetry_list(&answer, "logs of the work order", "lines");
    assert!(
        lines.is_empty(),
        "the work order {name:?} has log lines: {lines:?}"
    );
}

#[then(expr = "the events of the work order {string} are empty")]
async fn work_order_events_empty(w: &mut World, name: String) {
    let answer = w
        .api
        .work_order_events(w.admin(), work_order_id(w, &name))
        .await
        .expect("ask the broker for the events of the work order");
    let events = telemetry_list(&answer, "events of the work order", "events");
    assert!(
        events.is_empty(),
        "the work order {name:?} has events: {events:?}"
    );
}

/// The lines of the log of a container of the compose stack that hold
/// `needle`. A side that cannot read a frame of the other side drops it and
/// says so in its log, at the level `warn`. The log is the one place where
/// this shows for a side of the last release too: a released broker cannot
/// get a new counter (BROKKR-T-0414).
async fn container_log_lines_with(container: &str, needle: &str) -> Vec<String> {
    let output = tokio::process::Command::new("docker")
        .args(["logs", container])
        .output()
        .await
        .unwrap_or_else(|e| panic!("run `docker logs {container}`: {e}"));
    assert!(
        output.status.success(),
        "`docker logs {container}` failed. Set BDD_BROKER_CONTAINER and BDD_AGENT_CONTAINER when the compose project is not brokkr-dev:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // A container logs to both streams.
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    assert!(
        !text.trim().is_empty(),
        "the container {container} has an empty log: the check would pass for no reason"
    );
    text.lines()
        .filter(|l| l.contains(needle))
        .map(str::to_string)
        .collect()
}

/// What the broker writes when it drops a frame of an agent that it could
/// not read (`ws/handler.rs`; the same text in the last release).
const BROKER_DROPPED_FRAME: &str = "dropping undecodable WS frame";

/// What the agent writes when it drops a frame of the broker that it could
/// not read (`broker_ws.rs`; the same text in the last release).
const AGENT_DROPPED_FRAME: &str = "undecodable WS frame; dropping";

#[then("the broker has dropped no frame of an agent")]
async fn broker_dropped_no_frame(w: &mut World) {
    let dropped = container_log_lines_with(&w.env.broker_container, BROKER_DROPPED_FRAME).await;
    assert!(
        dropped.is_empty(),
        "the broker could not read {} frame(s) of an agent (pairing {}). The first:\n{}",
        dropped.len(),
        w.env.pairing,
        dropped[0]
    );
}

#[then("the agent in the cluster has dropped no frame of the broker")]
async fn agent_dropped_no_frame(w: &mut World) {
    let dropped = container_log_lines_with(&w.env.agent_container, AGENT_DROPPED_FRAME).await;
    assert!(
        dropped.is_empty(),
        "the agent could not read {} frame(s) of the broker (pairing {}). The first:\n{}",
        dropped.len(),
        w.env.pairing,
        dropped[0]
    );
}

// The cluster agent claims pushed and waiting work orders in time (BROKKR-T-0417).

/// Fail unless each time is under `seconds`; the message shows each one.
fn each_under(times: &[(String, f64)], seconds: u64, what: &str) {
    assert!(!times.is_empty(), "the scenario measured no work order");
    let shown: Vec<String> = times
        .iter()
        .map(|(name, time)| format!("{name}: {time:.2} s"))
        .collect();
    let late = times
        .iter()
        .filter(|(_, time)| *time >= seconds as f64)
        .count();
    assert!(
        late == 0,
        "{late} of {} work orders were not claimed in under {seconds} s. {what}: {}",
        shown.len(),
        shown.join(", ")
    );
}

/// The agent of the test stack polls each 10 seconds. A push makes the claim
/// one frame and two requests away, well under a second on a quiet machine;
/// the bound in the feature leaves room for a slow runner and is still less
/// than half a poll period.
#[then(expr = "the cluster agent claimed each of them in under {int} seconds")]
async fn each_claimed_in_time(w: &mut World, seconds: u64) {
    each_under(&w.claim_delays, seconds, "Times from creation to claim");
}

/// A work order that waited for the agent is claimed when the agent is free:
/// one read of the pending work orders and one claim after the job before it
/// ended, not the rest of a poll period.
#[then(
    expr = "the cluster agent claimed each one within {int} seconds of the end of the one before"
)]
async fn each_claimed_after_the_one_before(w: &mut World, seconds: u64) {
    each_under(
        &w.queue_waits,
        seconds,
        "Times from the end of the one before to the claim",
    );
}

/// The CLI cannot tell a name that no agent has from the name of an agent
/// that is not registered with the generator. The error says both
/// (BROKKR-T-0418).
#[then("the error says the agent may not be registered with the generator")]
async fn error_says_agent_may_not_be_registered(w: &mut World) {
    w.expect_error("or the agent is not registered with your generator");
}
