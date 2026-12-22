---
title: Deployment Health
---

Reference for the agent's deployment health monitoring: how pods are discovered, the status values reported, the conditions detected, and the health summary schema.

## Pod Discovery

On each check interval, the agent lists pods once — **across all namespaces** by default, or within a single namespace when the agent is deployed namespace-scoped (`rbac.clusterWide=false`, which sets `BROKKR__AGENT__WATCH_NAMESPACE` to the agent's own namespace). A namespace-scoped agent needs no cluster-wide pod list permission, and pods outside its namespace are invisible to health reporting even when the deployment objects that created them belong to it.

Each discovered pod is attributed to a deployment object by, in order:

1. the `brokkr.io/deployment-object-id=<uuid>` **label** on the pod (manual opt-in),
2. the same key as an **annotation** on the pod itself (bare `Pod` manifests applied by Brokkr are stamped with it),
3. walking the pod's controller `ownerReferences` chain upward (Pod → ReplicaSet → Deployment, Job → Pod, StatefulSet/DaemonSet → Pod, up to four hops) until it reaches a Brokkr-applied object carrying the annotation.

Standard controller-managed workloads submitted through Brokkr are therefore attributed automatically — no manual labeling is required. A deployment object reports `unknown` only when no pods can be attributed to it (for example, before pods are scheduled, for objects that create no pods, or when the pods live outside a namespace-scoped agent's watch namespace).

## Status Values

| Status | Meaning |
|--------|---------|
| `healthy` | All discovered pods are ready; no problematic conditions detected |
| `degraded` | One or more pods have a detected problematic condition |
| `failing` | A pod entered the `Failed` phase (`PodFailed`) |
| `unknown` | No pods were attributed to the deployment object, a pod is in the `Unknown` phase, or the health check errored |

## Detected Conditions

### Degraded conditions (container waiting states)

Reported when a container (or init container) is waiting with one of these reasons:

- `ImagePullBackOff`
- `ErrImagePull`
- `CrashLoopBackOff`
- `CreateContainerConfigError`
- `InvalidImageName`
- `RunContainerError`
- `ContainerCannotRun`

Init container conditions are prefixed: `InitContainer:<reason>`.

### Terminated issues (container terminated states)

Reported when a container terminated with one of these reasons:

- `OOMKilled` (also detected from the container's last terminated state, catching recent crashes)
- `Error`
- `ContainerCannotRun`

### Pod-level conditions

- `PodFailed` — pod entered the `Failed` phase; sets the overall status to `failing`

## HealthSummary

Each health report carries a structured summary:

```json
{
  "pods_ready": 2,
  "pods_total": 3,
  "conditions": ["ImagePullBackOff"],
  "resources": [
    {
      "kind": "Pod",
      "name": "my-app-abc123",
      "namespace": "production",
      "ready": false,
      "message": "Back-off pulling image \"myapp:invalid\""
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `pods_ready` | integer | Number of discovered pods in Ready state |
| `pods_total` | integer | Total number of pods discovered/attributed |
| `conditions` | array of strings | De-duplicated list of detected problematic conditions |
| `resources` | array | Per-resource details for pods with degraded waiting conditions |

Each `resources` entry has:

| Field | Type | Description |
|-------|------|-------------|
| `kind` | string | Resource kind (`Pod`) |
| `name` | string | Resource name |
| `namespace` | string | Resource namespace |
| `ready` | boolean | Whether the resource is ready |
| `message` | string or null | Human-readable status message from Kubernetes |

## API Endpoints

```
GET /api/v1/deployment-objects/{id}/health   # health records + overall_status for one deployment object
GET /api/v1/stacks/{id}/health               # aggregated health for a stack
PATCH /api/v1/agents/{id}/health-status      # agent-side reporting endpoint
```

### Pending agents

`GET /api/v1/stacks/{id}/health` also returns `pending_agents`: each agent that has the stack (by target, label or annotation) and has no report on the stack's latest revision. Each entry has `agent_id`, `name` and `status` (`ACTIVE` or `INACTIVE`). Only agents registered with the stack's generator are named. A client that waits for the stack to be healthy, such as `brokkr stack status --wait`, waits for these agents too. An older broker does not send the field.

```json
{
  "stack_id": "a1b2c3d4-...",
  "overall_status": "healthy",
  "deployment_objects": [
    {
      "id": "d1a2b3c4-...",
      "status": "healthy",
      "healthy_agents": 1,
      "degraded_agents": 0,
      "failing_agents": 0,
      "agents": [{ "agent_id": "6b1f...", "status": "healthy", "checked_at": "2026-11-07T15:00:30Z" }]
    }
  ],
  "pending_agents": [{ "agent_id": "7c2a...", "name": "prod-2", "status": "ACTIVE" }]
}
```

### Current records

The stack endpoint and the fleet counts (`health_failing`, `health_degraded`) use current records only. A record is current while the agent serves its deployment object: the latest object of a stack that is not deleted and that the agent has by target, label or annotation. An agent reports on those objects only.

The record of a replaced object, or of a stack the agent no longer serves, stays in the table, and `GET /api/v1/deployment-objects/{id}/health` still returns it.

The delete of a stack removes the health records of its objects, and the delete of an agent removes the health records of the agent. `GET /api/v1/deployment-objects/{id}/health` answers `404 deployment_object_not_found` for an object of a deleted stack.

A report is stored only for an object that is not deleted, in a stack the agent serves. A report that fails this check is dropped: the request still succeeds, and the other reports of the same request are stored.

## Related Documentation

- [Monitoring Deployment Health](../../how-to/deployment-health/) — configuration and troubleshooting
- [Agent Annotations and Labels](../agent-annotations/) — keys the agent stamps and looks for
