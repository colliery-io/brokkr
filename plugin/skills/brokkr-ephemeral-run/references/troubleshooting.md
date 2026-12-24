# When a step fails

## `brokkr whoami` says admin, or an agent

Use a generator PAK. See https://colliery-io.github.io/brokkr/how-to/pak-management/

## `stack status --wait` exits 1 at once: no agent has the stack

No agent has the target label, or the agents with the label are not registered with the generator. Check:

```bash
brokkr agent list
brokkr registrations --generator <generator>
```

An admin registers an agent with `brokkr register --agent <agent> --generator <generator>`.

## `stack status --wait` names an INACTIVE agent

An INACTIVE agent applies nothing, and the wait exits 1. An admin activates it: `brokkr agent activate <agent>`.

## `stack status --wait` exits 1: degraded or failing

A pod does not start, often a wrong tag. Read the events and the logs:

```bash
brokkr stack events soak-<run>
brokkr stack logs soak-<run>
```

See https://colliery-io.github.io/brokkr/how-to/deployment-health/

## `stack status --wait` exits 124

The services did not become healthy in time. Raise `--timeout`, or read the events as above.

## The work order stays PENDING

No agent matches a target. A work order with only `run:<id>` matches no agent: give the target label too. With a generator PAK, a label matches only the agents registered with the generator.

## `work-order create --wait` exits 1: FAILED

Read the result and the logs of the Job:

```bash
brokkr work-order status <id>
brokkr work-order logs <id>
brokkr work-order events <id>
```

A failure after `--max-run` says so in the message.

## `work-order create --wait` exits 124

The wait ended; the work order continues. The teardown deletes it, but the Job runs on until `activeDeadlineSeconds`.

## `stack delete --wait` does not end

The wait names each agent that has not reported. An agent older than 0.13.0 never reports the removal: the wait ends only at its timeout. An INACTIVE agent removes nothing until it is activated.

See https://colliery-io.github.io/brokkr/how-to/managing-stacks/
