"""An angreal task for a product repo: one ephemeral run with Brokkr.

Copy this file into the product repo's .angreal/ folder as task_soak.py and
change the constants below. Then:

    angreal soak --tag 1.4.0 --duration 3600

The task starts the services at the tag as a stack, waits until each agent
reports it healthy, runs the load as a work order with the same tag, and tears
down in a `finally`. The exit status is the first failure: 0 success, 1 a
failure, 124 a timeout.

It reads the broker and a generator PAK from BROKKR_BROKER_URL and BROKKR_PAK.
Never use the admin PAK.
"""

import json
import pathlib
import re
import string
import subprocess
import sys
import tempfile
import time

import angreal  # type: ignore

# Change these for the product repo.
SERVICES_DIR = "deploy/soak/services"  # manifests with ${TAG} and ${RUN_ID}
LOAD_JOB = "deploy/soak/load-job.yaml"  # see load-job.yaml
TARGET_LABEL = "env:soak"  # the label of the agents of the run
STACK_PREFIX = "soak"
HEALTH_TIMEOUT = 600  # seconds for the services to become healthy
TEARDOWN_TIMEOUT = 300  # seconds for the agents to remove the resources
MARGIN = 300  # seconds of the wait over the length of the load

RUN_ID = re.compile(r"^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$")


def brokkr(*args, capture=False):
    """Run one brokkr command. Give back its exit status (and its output)."""
    print("+ brokkr " + " ".join(args), flush=True)
    result = subprocess.run(["brokkr", *args], text=True, capture_output=capture)
    if capture:
        if result.returncode != 0:
            sys.stderr.write(result.stderr)
        return result.returncode, result.stdout
    return result.returncode


def render(source, target, values):
    """Copy a manifest with ${NAME} replaced. An unknown ${NAME} stays."""
    text = pathlib.Path(source).read_text()
    pathlib.Path(target).write_text(string.Template(text).safe_substitute(values))


def ids_with_label(kind, label):
    """The ids of the stacks or the work orders that have the label."""
    status, out = brokkr(kind, "list", "--label", label, "--output", "json", capture=True)
    if status != 0:
        return status, []
    return 0, [item["id"] for item in json.loads(out)]


def teardown(run_label):
    """Delete each stack and each waiting work order of the run."""
    first = 0
    status, stacks = ids_with_label("stack", run_label)
    first = first or status
    for stack in stacks:
        status = brokkr("stack", "delete", stack, "--wait", "--timeout", str(TEARDOWN_TIMEOUT))
        first = first or status
    status, orders = ids_with_label("work-order", run_label)
    first = first or status
    for order in orders:
        # A delete does not stop a Job that started: activeDeadlineSeconds does.
        first = first or brokkr("work-order", "delete", order)
    return first


@angreal.command(name="soak", about="start the services at a tag, run the load, tear down")
@angreal.argument(name="tag", long="tag", required=True, help="the image tag of the services and the load")
@angreal.argument(name="duration", long="duration", python_type="int", default_value="3600",
                  help="the length of the load, in seconds")
@angreal.argument(name="run_id", long="run-id",
                  help="the run id: lowercase letters, digits and -, up to 40 (default: a timestamp)")
@angreal.argument(name="keep", long="keep", is_flag=True, takes_value=False,
                  help="do not tear down at the end (to debug); clean up later by the run label")
def soak(tag, duration=3600, run_id=None, keep=False):
    run_id = run_id or time.strftime("run-%Y%m%d-%H%M%S")
    if not RUN_ID.match(run_id):
        print(f"error: run id {run_id!r}: use lowercase letters, digits and -, up to 40")
        return 2
    duration = int(duration)
    run_label = f"run:{run_id}"
    stack = f"{STACK_PREFIX}-{run_id}"
    values = {"TAG": tag, "RUN_ID": run_id, "DURATION": str(duration),
              "DEADLINE": str(duration + MARGIN // 2)}
    print(f"run {run_id}: tag {tag}, label {run_label}", flush=True)

    status = 0
    try:
        with tempfile.TemporaryDirectory() as work:
            services = pathlib.Path(work, "services")
            services.mkdir()
            root = angreal.get_root().parent
            for manifest in sorted(pathlib.Path(root, SERVICES_DIR).glob("*.y*ml")):
                render(manifest, services / manifest.name, values)
            job = pathlib.Path(work, "load-job.yaml")
            render(pathlib.Path(root, LOAD_JOB), job, values)

            status = brokkr("apply", "-f", str(services), "--stack", stack,
                            "--target-label", TARGET_LABEL, "--target-label", run_label)
            if status == 0:
                status = brokkr("stack", "status", stack, "--wait",
                                "--timeout", str(HEALTH_TIMEOUT))
            if status == 0:
                status = brokkr("work-order", "create", "-f", str(job),
                                "--label", TARGET_LABEL, "--label", run_label,
                                "--max-retries", "0", "--max-run", str(duration + MARGIN // 2),
                                "--wait", "--timeout", str(duration + MARGIN))
    finally:
        if keep:
            print(f"kept run {run_id}. Clean up later: brokkr stack list --label {run_label}")
        else:
            down = teardown(run_label)
            if down != 0:
                print(f"error: the teardown of run {run_id} failed ({down}). "
                      f"Find what is left: brokkr stack list --label {run_label}")
            status = status or down
    print(f"run {run_id}: exit {status}", flush=True)
    return status
