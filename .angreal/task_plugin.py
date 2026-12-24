import angreal  # type: ignore
import os
import subprocess
import sys

from utils import cwd

sys.path.insert(0, os.path.dirname(__file__))
import skill_check  # noqa: E402

plugin = angreal.command_group(name="plugin", about="Claude Code plugin tasks")

SKILLS = os.path.join(cwd, "plugin", "skills")
DOCS = os.path.join(cwd, "docs", "src", "content", "docs")
BINARY = os.path.join(cwd, "target", "debug", "brokkr")


@plugin()
@angreal.command(
    name="check",
    about="fail if a skill names a brokkr command or flag, or a docs page, that does not exist",
)
def check():
    """Build the CLI, then check each skill against its --help and the docs.

    The rules are in .angreal/skill_check.py and in the plugin's docs page
    (BROKKR-T-0429).
    """
    build = subprocess.run(["cargo", "build", "-p", "brokkr-cli"], cwd=cwd)
    if build.returncode != 0:
        return build.returncode
    problems = skill_check.check(SKILLS, DOCS, BINARY)
    for line in problems:
        path, rest = line.split(":", 1)
        print(os.path.relpath(path, cwd) + ":" + rest)
    if problems:
        print(f"{len(problems)} problem(s) in the skills", flush=True)
        return 1
    print("the skills name only commands, flags and docs pages that exist", flush=True)
    return 0


@plugin()
@angreal.command(name="test", about="run the tests of the skill check")
def test():
    return subprocess.run(
        [sys.executable, "-m", "unittest", "discover", "-s", ".angreal", "-p", "test_skill_check.py"],
        cwd=cwd,
    ).returncode
