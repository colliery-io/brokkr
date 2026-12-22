---
title: Agent Annotations and Labels
---

The agent stamps tracking metadata onto every Kubernetes object it applies, and uses a small set of labels and annotations to discover workloads for health checks, diagnostics, and log streaming. This page catalogs those keys. Constants are defined in `crates/brokkr-agent/src/k8s/objects.rs` and `crates/brokkr-agent/src/pod_logs.rs`.

## Annotations Stamped on Every Applied Object

During reconciliation, `create_k8s_objects()` sets these five annotations on each object parsed from a deployment object's YAML before server-side apply:

| Annotation | Value | Used for |
|------------|-------|----------|
| `k8s.brokkr.io/stack` | Stack UUID | Identifying which stack owns the object; pruning queries; kube-event ownership resolution |
| `k8s.brokkr.io/deployment-checksum` | SHA-256 checksum of the deployment object's YAML | Pruning: managed objects whose checksum no longer matches the current target state are deleted |
| `brokkr.io/deployment-object-id` | Deployment object UUID | Linking the applied object back to its deployment object record |
| `k8s.brokkr.io/last-config-applied` | Debug serialization of the object as applied | Inspection/debugging |
| `brokkr.io/owner-id` | Agent UUID | Ownership verification before the agent deletes an object |

The agent merges these keys into the manifest's own `metadata.annotations` (`crates/brokkr-agent/src/k8s/objects.rs`), so user-declared annotations are preserved — unless they collide with one of the five Brokkr keys, which always win. Annotations inside nested templates (for example a Deployment's `spec.template.metadata.annotations`) are untouched — that is where workload-level opt-ins like log streaming belong.

These annotations are set on the top-level objects the agent applies (Deployments, Services, and so on). They do **not** propagate to pods created by controllers: a Deployment's pods carry only whatever labels and annotations its pod template declares.

## The Mark of a Work Order

The agent marks what it applies for a work order with `brokkr.io/work-order-id`, the work order UUID:

| Work type | Where the mark is |
|-----------|-------------------|
| `custom` | An annotation on each object of the work order's YAML, set before server-side apply |
| `build` | A label on the `BuildRun` that the agent creates |

The mark is not put on pods. The agent finds the work order of a pod, or of the object of a Kubernetes event, by the mark on the object itself or on an owner up its `ownerReferences` chain: `Job` → `Pod`, or `BuildRun` → `TaskRun` → `Pod`. The walk follows only owners of kind `Job`, `TaskRun` or `BuildRun`. So the pods of a Deployment in a `custom` work order are not found; a work order watches only a `Job` to its end.

The agent sends the pod log lines and the Kubernetes events of what it finds to the broker with the work order id. A work order's pod needs no `brokkr.io/stream-logs` annotation. See [Work Orders](../work-orders/).

## Keys the Agent Looks For

| Key | Kind | Where it must be | Effect |
|-----|------|------------------|--------|
| `brokkr.io/deployment-object-id=<uuid>` | **Label** (or annotation) | On pods | An optional manual override. Deployment health and diagnostics both attribute pods to a deployment object automatically — checking the pod for this key directly, then walking its ownerReference chain up to the owning workload — so pods created by a Deployment, ReplicaSet, StatefulSet, or Job need no marking at all. Set it explicitly only to attribute a pod that the ownership chain cannot reach |
| `k8s.brokkr.io/stack=<stack-uuid>` | Annotation | On pods (for log streaming); on any object (for kube-event forwarding) | Marks the pod/object as belonging to a stack |
| `brokkr.io/stream-logs: "true"` | Annotation | On pods | Opts the pod into log streaming. Both this and the stack annotation must be present on the pod itself (`pod_logs.rs`) |

## Example: a Pod Template Opted Into Health and Log Streaming

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: myapp
spec:
  selector:
    matchLabels:
      app: myapp
  template:
    metadata:
      labels:
        app: myapp
        # diagnostics discovery / manual health override (UUID of the deployment object)
        brokkr.io/deployment-object-id: "7f5c0a31-93b2-4f64-a9d1-2c3e4b5a6d70"
      annotations:
        # log streaming opt-in: both annotations required on the pod
        k8s.brokkr.io/stack: "550e8400-e29b-41d4-a716-446655440000"
        brokkr.io/stream-logs: "true"
    spec:
      containers:
        - name: myapp
          image: myapp:1.2.3
```

The stack UUID is known before you author the manifest (the stack is created first), but the deployment object UUID is generated at creation time, so labeling pods with it requires a second revision once the first one's ID is known.

## Pruning Semantics

During each reconciliation the agent lists the objects annotated with the stack's `k8s.brokkr.io/stack` value and deletes those whose `k8s.brokkr.io/deployment-checksum` no longer matches current target state (`crates/brokkr-agent/src/k8s/api.rs:reconcile_target_state`). Two exemptions:

- Objects with `metadata.ownerReferences` are never deleted by the agent — their owning controller is responsible for cleanup.
- Before deleting, the agent verifies `brokkr.io/owner-id` matches its own agent UUID (`objects.rs:verify_object_ownership`).

When a stack leaves the stacks of the agent (for example, the stack is deleted), the agent removes each object that has the `k8s.brokkr.io/stack` value of that stack and its own `brokkr.io/owner-id`. After a restart, the agent finds the stacks that it manages from these two annotations on the cluster objects (`k8s/api.rs:managed_stack_ids`), on its first poll as `ACTIVE`. Thus a stack deleted while the agent was stopped is removed too.

## Related Documentation

- [Understanding Reconciliation](../../explanation/reconciliation/) — the apply/prune loop
- [Streaming Pod Logs and Live Tail](../../how-to/log-streaming/) — using the log-streaming opt-in
- [Monitoring Deployment Health](../../how-to/deployment-health/) — health discovery and statuses
