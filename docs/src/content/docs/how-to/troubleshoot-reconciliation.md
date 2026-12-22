---
title: Troubleshooting Reconciliation
---

This guide covers diagnosing common reconciliation problems: resources not being applied, resources not being deleted, and validation failures. For how reconciliation works conceptually, see [Reconciliation](../../explanation/reconciliation/).

## Resources Not Being Applied

If resources aren't appearing in your cluster:

1. **Check agent status**: Verify the agent is running and in ACTIVE status. Inactive agents skip deployment object requests.

2. **Check registration**: Confirm the agent is registered with the generator that owns the stack. Registration is enforced on the read path, so an unregistered agent is served nothing from that generator no matter how the stack is targeted:

   ```bash
   curl -s "$BROKER/api/v1/agents/$AGENT_ID/registrations" \
     -H "Authorization: Bearer $ADMIN_PAK"
   ```

   If the owning generator is missing from that list, register it — see [Register Agents with Generators](../agent-registration/).

3. **Check targeting**: Confirm the stack is associated with the agent — either explicitly via `GET /api/v1/agents/{id}/targets`, or dynamically through a shared label or annotation (see [Managing Stacks](../managing-stacks/#label-based-targeting)). A label match on a generator the agent never registered with looks correct in the stack's labels and still delivers nothing, which is the most common false lead here.

4. **Check agent logs**: Look for validation errors or API failures in the agent container logs.

5. **Check events**: Query the broker for events related to the deployment object to see if failures were reported.

## Resources Not Being Deleted

If resources persist after stack deletion:

1. **Verify deletion marker**: Check that a deletion marker deployment object was created for the stack (stack deletion creates one automatically).

2. **Check annotations**: Verify the resources carry the `k8s.brokkr.io/stack` **annotation**. Resources without this annotation aren't managed by Brokkr. Because it's an annotation, not a label, `kubectl get -l k8s.brokkr.io/stack=...` will find nothing—inspect annotations instead:

   ```bash
   # List resources of a kind with their stack annotation, then filter
   kubectl get deployments -A -o jsonpath="{range .items[*]}{.metadata.namespace}{'\t'}{.metadata.name}{'\t'}{.metadata.annotations.k8s\.brokkr\.io/stack}{'\n'}{end}" \
     | grep "$STACK_ID"
   ```

   See [Agent Annotations and Labels](../../reference/agent-annotations/) for all keys the agent stamps and reads.

3. **Check owner references**: Resources with owner references are skipped during pruning. They'll be cleaned up when their owner is deleted.

4. **Check the owner annotation**: The agent removes only the objects that have its own agent UUID in the `brokkr.io/owner-id` annotation. It does not remove an object without this annotation, or an object with the UUID of a different agent. If a person copied the `k8s.brokkr.io/stack` annotation to an object, remove that object manually.

5. **Check the agent status**: An `INACTIVE` agent removes nothing. Activate the agent. Then, on its first poll as `ACTIVE`, the agent removes the resources of each deleted stack.

6. **Check the agent logs after a restart**: When the agent starts, it finds the stacks that it applied from the annotations on the cluster objects. Then it removes the resources of each stack that the broker does not send. Look for the log line `found the stacks this agent applied on the cluster`. If the agent cannot list the objects (RBAC), it logs `could not read the stacks this agent applied from the cluster` and tries again on the next poll.

## Validation Failures

If deployments fail validation:

1. **Check YAML syntax**: Ensure the YAML in your deployment object is valid.

2. **Check API versions**: Verify the apiVersion and kind are correct for your Kubernetes version.

3. **Check namespaces**: If referencing a namespace, ensure it's either included in the deployment object or already exists in the cluster.

4. **Check CRDs**: If using custom resources, ensure the CRD is either included in the deployment object or already installed.

## Drift Detection

Brokkr doesn't continuously monitor for drift—it only reconciles during polling cycles. If resources are modified outside of Brokkr:

- The next deployment object apply will restore the Brokkr-managed state
- Fields not managed by Brokkr (not in the deployment object) will be preserved
- To force a reconcile, submit the same deployment object content again (it gets a new sequence ID)

## Related Documentation

- [Reconciliation](../../explanation/reconciliation/) - How the reconciliation loop works
- [Agent Annotations Reference](../../reference/agent-annotations/) - Tracking keys on applied resources
- [Deployment Health](../deployment-health/) - Monitoring applied resources
- [Managing Stacks](../managing-stacks/) - Stack lifecycle and deletion
- [Register Agents with Generators](../agent-registration/) - The registration gate that decides which stacks an agent is served
