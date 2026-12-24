---
name: brokkr-ephemeral-run
description: Use when the user wants to start a set of services at one image tag with Brokkr, drive a soak test or a load test through them with the same tag, and tear everything down after; or to find and remove what such a run left behind. Triggers on "spin up at tag", "soak test", "load test with brokkr", "ephemeral environment", "tear down the stack", "clean up the run". Gives the steps, the exit codes and an angreal task template for a product repo.
---

# An ephemeral run with Brokkr

One run has five steps. Each step is one `brokkr` command, and each command that waits exits with the result. Do not write a polling loop around the CLI.

1. Choose a run id. Label everything of the run with `run:<id>`.
2. Apply the services at the tag as a stack.
3. Wait until each agent reports the stack healthy.
4. Run the load as a work order with the same tag, and wait for its result.
5. Tear down, also when an earlier step failed.

The angreal task template in `references/angreal_task.py` does all five. Copy it into the product repo's `.angreal/` folder and change the constants at the top. `references/load-job.yaml` is the Job of the load. `references/troubleshooting.md` says what to do when a step fails.

## The PAK

Use a **generator PAK**, never the admin PAK. The generator PAK creates, reads and deletes only the stacks and the work orders of its generator. Each agent of the run must be registered with the generator; an admin does this one time with `brokkr register`. In CI, give the PAK as the secret `BROKKR_PAK` and the broker as `BROKKR_BROKER_URL`. Do not pass the PAK with `--pak` on a command line that a log shows.

Check the PAK before a run:

```bash
brokkr whoami
```

## The run label

A label on a stack or a work order is a tag and a target: it also sends the stack to each agent with the same label. The broker refuses the key `run` on an agent, so `run:<id>` only tags. Give each stack and each work order of a run two kinds of label:

- the target, for example `env:soak`, that the agents of the run have;
- `run:<id>`, to find the run later.

A run id has lowercase letters, digits and `-`, up to 40 characters, for example `ci-4812`: it goes into the names of Kubernetes objects too. Put the run id in the stack name, so two runs never share a stack.

## The steps

```bash
RUN=ci-4812
TAG=1.4.0

# 2. Apply. Render the tag into the manifests first (the template does).
brokkr apply -f build/soak/services --stack "soak-$RUN" \
  --target-label env:soak --target-label "run:$RUN"

# 3. Wait for health. 0 healthy, 1 degraded or failing, 124 timeout.
brokkr stack status "soak-$RUN" --wait --timeout 600

# 4. Load. 0 COMPLETED, 1 FAILED, 124 timeout (the work order continues).
brokkr work-order create -f build/soak/load-job.yaml \
  --label env:soak --label "run:$RUN" \
  --max-retries 0 --max-run 4200 --wait --timeout 4500

# 5. Tear down. 0 each agent removed the resources, 1 failed, 124 timeout.
brokkr stack delete "soak-$RUN" --wait --timeout 300
```

Exit codes of every wait: `0` success, `1` failure or error, `124` timeout, `2` a wrong flag.

## A long test

The agent renews its claim while the Job runs, so `--claim-timeout` is the time an agent can be silent, not the length of the test. Keep the broker's default (3600). Bound the test with `--max-run` and with `activeDeadlineSeconds` in the Job. Use `--max-retries 0`: a retry starts the whole soak again.

Give the `--timeout` of the wait a margin over `--max-run`, so the agent reports the failure before the wait gives up.

## Teardown

Run the teardown in a `finally`, so it runs when any step fails. It does three things:

1. `brokkr stack list --label run:<id> --output json` and `brokkr stack delete <id> --wait` for each stack.
2. `brokkr work-order list --label run:<id> --output json` and `brokkr work-order delete <id>` for each work order that waits or runs.
3. Report the first failure, not the result of the teardown.

**A gap.** `brokkr work-order delete` does not stop a Job that an agent started. The Job runs to its end on the cluster. Thus give the Job `activeDeadlineSeconds` and `ttlSecondsAfterFinished`: the cluster stops it and removes it.

## Clean up after an earlier run

A run that was killed (a cancelled CI job) leaves its stacks. Find them by the run label and delete them:

```bash
brokkr stack list --label run:ci-4812
brokkr stack list --label run:ci-4812 --output json | jq -r '.[].id' |
  xargs -n 1 brokkr stack delete --wait --timeout 300
brokkr work-order list --label run:ci-4812 --output json | jq -r '.[].id' |
  xargs -n 1 brokkr work-order delete
```

## Docs

Link these pages; do not copy them.

- Stacks and the run label: https://colliery-io.github.io/brokkr/how-to/managing-stacks/
- Work orders: https://colliery-io.github.io/brokkr/how-to/work-orders/
- The CLI, each command and flag: https://colliery-io.github.io/brokkr/reference/cli/
- Generators and their PAKs: https://colliery-io.github.io/brokkr/how-to/generators/
- PAKs: https://colliery-io.github.io/brokkr/how-to/pak-management/
- Deployment health: https://colliery-io.github.io/brokkr/how-to/deployment-health/
