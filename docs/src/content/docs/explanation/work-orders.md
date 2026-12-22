---
title: "Work Orders & Build System"
---

This document explains the design rationale behind Brokkr's work order system and its integration with Shipwright for container builds. Work orders extend Brokkr beyond Kubernetes manifest distribution into task orchestration across clusters.

## Why Work Orders Exist

Brokkr's core workflow — pushing YAML deployment objects to agents — solves the "distribute manifests" problem well. But real-world operations need more:

- **Build container images** on specific clusters (near source registries, with GPU access, etc.)
- **Run one-off tasks** like database migrations, cleanup scripts, or certificate rotations
- **Execute maintenance operations** that need to happen on specific clusters

Work orders address these needs without changing the pull-based deployment model. They're a parallel system: deployment objects are continuous desired state; work orders are discrete, one-time tasks.

## Design Decisions

### Pull-Based, Not Push-Based

Like deployment objects, work orders use a pull model. The broker doesn't push commands to agents. Instead:

1. An admin or a generator creates a work order in the broker
2. Broker determines eligible agents via targeting rules
3. Agents poll for pending work orders they're authorized to claim
4. One agent claims and executes the work order
5. Agent reports completion (success or failure)

This preserves Brokkr's key property: clusters behind firewalls work without inbound connections.

When a work order is created, the broker also sends it on the WebSocket channel to each connected agent that it reaches. That message is a hint to poll now, on the connection the agent opened. The poll stays the source of truth: an agent with no connection gets the work order all the same, a few seconds later.

### Single-Claim Semantics

A work order is claimed by exactly one agent. This prevents duplicate execution — you don't want two clusters running the same database migration. The claiming process is atomic: the work order transitions from `PENDING` to `CLAIMED` in a single database transaction.

### Retry with Exponential Backoff

When a work order fails, the system supports automatic retries:

```
PENDING → CLAIMED → (failure) → RETRY_PENDING → (backoff expires) → PENDING → CLAIMED
```

The backoff follows the formula: `2^retry_count × backoff_seconds`

| Retry | Backoff (60s base) | Wait |
|-------|-------------------|------|
| 1st | 2¹ × 60 | 2 minutes |
| 2nd | 2² × 60 | 4 minutes |
| 3rd | 2³ × 60 | 8 minutes |

After `max_retries` failures, the work order moves to the log with `success: false`.

### Why Retryability Is Caller-Declared

The `retryable` flag on completion is set by the agent, not the broker. This is intentional: only the agent knows whether the failure was transient (network timeout, resource contention) or permanent (invalid YAML, missing permissions). Non-retryable failures skip the retry loop entirely.

### Stale Claim Detection

If an agent claims a work order but crashes before completing it, the work order would be stuck in `CLAIMED` forever. The broker's maintenance task detects stale claims:

- Each work order has a `claim_timeout_seconds` (default: 3600 = 1 hour)
- The agent renews its claim while the work runs. Each renewal starts the claim timeout again.
- If the agent does not renew for `claim_timeout_seconds`, the broker releases the claim back to `PENDING`
- The maintenance task runs every 10 seconds

Thus the claim timeout is the time that an agent can be silent. It is not the length of the run.

### Claim Renewal

A claim is a lease that the agent renews. The agent sends `POST /api/v1/work-orders/{id}/renew` every third of `claim_timeout_seconds` (at the 3600-second default, every 20 minutes). The broker records the time in `renewed_at`. A claim is stale when the later of `claimed_at` and `renewed_at` is older than `claim_timeout_seconds`.

The agent sends the first renewal immediately after the claim, before it applies the YAML. The answer tells the agent what to do:

- **200**: the broker can renew claims. The agent renews while the work runs.
- **404**: the broker is older and has no renew route. The agent uses the fixed watch window below `claim_timeout_seconds` (see [The watch window when the broker cannot renew](#the-watch-window-when-the-broker-cannot-renew)).
- **409**: the agent does not hold the claim. The agent applies nothing and reports nothing.

During the run, a 409 or a 404 means that the agent lost the claim: the broker released it, or another agent has it, or the work order was deleted. The agent stops the watch immediately and does not report a result. The broker also refuses a result from an agent that does not hold the claim (`403`). This prevents two results for one work order. The Job that the agent started is not removed: if the claim lapsed, another agent can claim the work order and start the Job again. Set `claim_timeout_seconds` long enough for a short broker outage.

The agent tries a failed renewal again at the next interval. If no renewal succeeds for `claim_timeout_seconds` less 10% (never less than 60 seconds less), the agent stops the watch before the broker can release the claim. It reports a failure that is not retried. The Job continues in the cluster.

An agent that is older than claim renewal never renews. Its claims lapse at `claimed_at + claim_timeout_seconds`, as before.

### Maximum Run Time

A work order can set `max_run_seconds` (`--max-run` in the CLI). When the work runs for this time, the agent stops the watch and reports a failure that is not retried. The agent does not cancel the Job. Without `max_run_seconds`, a Job can run for as long as the agent renews its claim.

## Work Orders for a Generator

A generator gives its agents two kinds of work. A **stack** is state that an agent keeps: the agent applies it, repairs drift, and removes it when the stack is deleted. A **work order** is a job that runs one time: an agent applies it, watches it to its end, and reports the result.

| You want to | Use |
|-------------|-----|
| Keep a Deployment, a Service or a ConfigMap in a cluster | A stack |
| Run a database migration, a backup, a test run or an image build one time | A work order |
| Run something on a schedule | A stack that holds a `CronJob`. A work order has no schedule |
| Know that a job ended, and how | A work order with a `batch/v1` `Job` |

### Who owns a work order

Until 0.12.0 only an admin could create a work order. A team that needed a migration on its own cluster needed an admin for each run. But a generator can already apply any manifest to the agents registered with it, through a stack. A job on those same agents gives a generator no new power over a cluster. So a generator can create work orders, with three rules:

- **Each work order has an owner**: the generator that created it, or an admin. The owner does not change, and the log entry keeps it.
- **Registration is the boundary.** A generator's work order reaches only the agents registered with that generator, by agent id, by label or by annotation. An agent with a matching label that is not registered with the generator does not get it. This is the rule that stacks follow.
- **Reads follow the owner.** A generator sees its own work orders, their results, and the pod logs and events of their jobs. It does not see the work orders of another generator or of an admin, also when they run on its agents. Two generators that share an agent do not read each other's jobs. An admin sees each work order.

### What a work order does not do

- **No schedule and no start time.** A work order can be claimed as soon as it exists.
- **No expiry.** A work order that no agent claims waits until someone deletes it. One exception: when its only target agent is deleted, or its owner generator is deleted, the work order goes with it.
- **No reconcile.** The agent applies the YAML one time. If someone deletes the Job from the cluster, Brokkr does not put it back. Only a `batch/v1` `Job` and a build are watched to their end; any other kind is applied and not watched.
- **No stop.** A delete of a claimed work order removes it from the broker. The Job that the agent started runs to its end in the cluster.
- **No log store.** The pod logs and events of a job are a short buffer: at most 6 hours.

See [Launch a Job with a Work Order](../../how-to/work-orders/) for the commands, and the [Timing](../../reference/work-orders/#timing) table for each number.

## State Machine

```
                    ┌──────────┐
                    │ PENDING  │◄─────────────────────┐
                    └────┬─────┘                      │
                         │ claim()                    │ backoff expires
                         ▼                            │
                    ┌──────────┐              ┌───────┴──────┐
                    │ CLAIMED  │              │RETRY_PENDING │
                    └────┬─────┘              └──────────────┘
                         │                            ▲
              ┌──────────┴──────────┐                 │
              ▼                     ▼                  │
     ┌────────────────┐    ┌────────────────┐         │
     │ complete_success│    │complete_failure │────────┘
     └────────┬───────┘    └────────┬───────┘  (retryable + retries left)
              │                     │
              ▼                     ▼
     ┌────────────────┐    ┌────────────────┐
     │  WORK_ORDER_LOG│    │  WORK_ORDER_LOG│
     │  success=true  │    │  success=false │
     └────────────────┘    └────────────────┘
```

## Targeting

Work orders support three targeting mechanisms: **hard targets** (explicit agent UUIDs), **label matching**, and **annotation matching**. At least one must be specified — the API rejects work orders with no targeting.

All three mechanisms use **OR logic**: an agent is eligible if it matches *any* of the specified targets, labels, or annotations. When multiple types are combined, they're also OR'd together — agent UUID-1 OR any agent with label `builder:true` can claim the work order.

> **Design note:** This differs from template matching, which uses **AND logic** (a template's labels must *all* be present on the stack). The rationale: work orders need to reach *at least one capable agent* (OR is permissive), while template matching needs to ensure *full compatibility* with a stack (AND is restrictive). See [Template Matching & Rendering](../template-system/) for comparison.

See the [Work Orders Reference](../../reference/work-orders/) for the complete targeting API with request body examples.

## Shipwright Build Integration

The primary built-in work order type is `build`, which integrates with [Shipwright](https://shipwright.io/) for container image builds.

The agent claims a build work order, applies the Shipwright `Build` resource, creates a `BuildRun`, watches it until completion, and reports back (including the image digest on success). See [Container Builds with Shipwright](../../how-to/shipwright-builds/) for the complete operational guide.

### Why Shipwright?

Shipwright provides a Kubernetes-native build abstraction:

- **No privileged containers** — uses unprivileged build strategies (Buildah, Kaniko, etc.)
- **Cluster-native** — builds run as Kubernetes resources, leverage cluster scheduling
- **Strategy flexibility** — swap between Buildah, Kaniko, ko, S2I without changing build definitions
- **Build caching** — strategies can cache layers for faster rebuilds

The agent watches a BuildRun for a limited time. The limit is 15 minutes, or `max_run_seconds` when that is shorter. When the broker cannot renew claims, the watch window that `claim_timeout_seconds` gives is also a limit (the same window as for a Job, see [The watch window when the broker cannot renew](#the-watch-window-when-the-broker-cannot-renew)). A long claim timeout cannot make the window longer than 15 minutes. The 15-minute limit is a compile-time constant in the agent. You cannot change it at runtime.

If the BuildRun is still running at the end of the window, the agent fails the work order and does not retry it. The agent does not cancel the BuildRun. The result message says that the BuildRun did not finish in the window, and that its final outcome is unknown to Brokkr. It does not say that the build failed. A retry is not safe: it would start a second BuildRun while the first one still runs.

## Work Order Log

Completed work orders (success or failure) are moved from the active `work_orders` table to the `work_order_log` table. This is an immutable audit trail:

| Active Table | Log Table |
|-------------|-----------|
| `work_orders` | `work_order_log` |
| Mutable (status changes) | Immutable (write-once) |
| Current/pending work | Historical record |
| Cleaned up on completion | Retained. An entry leaves only when its owner generator is hard-deleted |

The log records: original ID, work type, timing, claiming agent, success/failure, retry count, and result message.

## Custom Work Orders

Beyond builds, work orders support arbitrary YAML:

```json
{
  "work_type": "custom",
  "yaml_content": "apiVersion: batch/v1\nkind: Job\nmetadata:\n  name: db-migration\nspec:\n  template:\n    spec:\n      containers:\n      - name: migrate\n        image: myapp/migrate:v1\n      restartPolicy: Never"
}
```

Custom work orders server-side-apply every document in the YAML to the cluster. What happens next depends on the kind, and this distinction is the whole point of the feature:

- **`batch/v1` `Job`** — the agent watches each applied Job until the Job controller writes a terminal condition. `Complete` completes the work order with `success: true`; `Failed` completes it with `success: false` and the Job's own reason and message. A Job that lands in `ImagePullBackOff`, or whose pod exits non-zero, is a failed work order.
- **Every other kind** — applied only. The work order succeeds once the apply succeeds, and the result message names the kinds that were not monitored. Brokkr does not wait on them.

### Why only Jobs

`Job` is the only kind with an unambiguous terminal state. A `Deployment` never "completes" — it is continuous desired state. A `CronJob` completes repeatedly, forever. A `ConfigMap` has no notion of running at all. Inventing a completion signal for those would mean inventing a definition of "done" that the Kubernetes API does not have, and gating a CI/CD pipeline on a guess is worse than gating it on an honest "applied".

Ongoing health of continuously-running resources is a different question with a different answer: the deployment-object reconciler reports it as health status, not as work-order completion. See [Data Flows](../data-flows/).

Note that the terminal *condition* is the signal, not the `succeeded`/`failed` pod counters. A Job with a `backoffLimit` above zero shows `failed: 1` while it is still retrying and may yet succeed; only the condition means the Job is finished.

### The watch window

While the agent renews its claim, the claim cannot lapse, and only `max_run_seconds` limits the watch of a Job (see [Maximum Run Time](#maximum-run-time)).

### The watch window when the broker cannot renew

A broker that is older than claim renewal releases a claim once `claim_timeout_seconds` has elapsed (see [Stale Claim Detection](#stale-claim-detection)). A watch that outlived its claim would get the work order handed to a second agent while the first Job was still running — your migration, twice.

So, with such a broker, the watch window is derived from the work order's own `claim_timeout_seconds`, minus a safety margin of 10% (never less than 60 seconds) covering the apply, the poll interval, the completion report, and broker/agent clock skew. At the 3600-second default that is a 54-minute window. Raising `claim_timeout_seconds` on the work order raises the window with it.

If the window (or `max_run_seconds`) runs out with the Job still going, the work order is completed with `success: false` — but the result message says the Job *did not finish within the window*, explicitly distinct from the message for a Job that *ran and failed*. These are different operator situations: in the timeout case the Job is still running in the cluster, Brokkr did not cancel it, and its final outcome is unknown to Brokkr. Neither outcome is marked retryable, because re-dispatching a work order whose Job may still be running is the failure mode the bounded window exists to prevent.

> **Contrast with builds:** the build path also watches to completion, with the same limits, but never longer than 15 minutes. It watches a Shipwright `BuildRun`'s `Succeeded` condition, and it monitors exactly one resource — the BuildRun it created. When its window runs out, it also fails the work order without a retry and does not cancel the BuildRun. The custom path monitors whichever applied objects happen to be Jobs, with no 15-minute limit, and applies everything else without waiting.

## Related Documentation

- [Work Orders Reference](../../reference/work-orders/) — API endpoints and data model
- [Launch a Job with a Work Order](../../how-to/work-orders/) — a generator launches a job with the CLI
- [Container Builds with Shipwright](../../how-to/shipwright-builds/) — setup and usage guide
- [Data Flows](../data-flows/) — work order lifecycle in context
- [Architecture](../architecture/) — system-level view
