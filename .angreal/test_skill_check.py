"""Tests of skill_check.py. Run: python -m unittest discover -s .angreal -p 'test_skill_check.py'"""

import pathlib
import tempfile
import unittest

import skill_check

ROOT_HELP = """Usage: brokkr [OPTIONS] <COMMAND>

Commands:
  apply   Make a folder of manifests the desired state of a stack
  stack   Label, target and list stacks
  help    Print this message

Options:
      --broker-url <BROKER_URL>  Broker base URL
      --pak <PAK>                Prefixed API Key
  -h, --help                     Print help
"""

STACK_HELP = """Usage: brokkr stack [OPTIONS] <COMMAND>

Commands:
  status  Show where a stack is
  delete  Delete a stack

Options:
      --pak <PAK>  Prefixed API Key
  -h, --help       Print help
"""

STATUS_HELP = """Usage: brokkr stack status [OPTIONS] <STACK>

Arguments:
  <STACK>
          The name or the id of the stack

Options:
      --wait
          Wait until each agent reports healthy. With --watch nothing

      --timeout <SECONDS>
          Stop the wait

      --output <FORMAT>
          [default: table]

          Possible values:
          - table: Rows under a header
          - json:  One JSON array

  -h, --help
          Print help
"""

APPLY_HELP = """Usage: brokkr apply [OPTIONS] --filename <PATH> --stack <STACK>

Options:
  -f, --filename <PATH>       Folder of manifests
      --stack <STACK>         Name of the stack
      --target-label <LABEL>  Targeting label. Repeatable
  -h, --help                  Print help
"""


class FakeHelp:
    TEXTS = {(): ROOT_HELP, ("stack",): STACK_HELP, ("stack", "status"): STATUS_HELP,
             ("stack", "delete"): STATUS_HELP, ("apply",): APPLY_HELP}

    def get(self, path):
        text = self.TEXTS.get(tuple(path))
        return skill_check.parse_help(text) if text else None


class ParseHelp(unittest.TestCase):
    def test_commands_and_flags(self):
        commands, flags = skill_check.parse_help(ROOT_HELP)
        self.assertEqual(commands, {"apply", "stack"})
        self.assertEqual(flags, {"--broker-url": True, "--pak": True, "-h": False, "--help": False})

    def test_long_help_ignores_text_and_values(self):
        _, flags = skill_check.parse_help(STATUS_HELP)
        self.assertEqual(set(flags), {"--wait", "--timeout", "--output", "-h", "--help"})
        self.assertFalse(flags["--wait"])
        self.assertTrue(flags["--timeout"])


class Commands(unittest.TestCase):
    def check(self, line):
        problems = []
        for tokens in skill_check.commands_in(line):
            problems += skill_check.check_command(tokens, FakeHelp())
        return problems

    def test_good_commands(self):
        self.assertEqual(self.check('brokkr stack status "soak-$RUN" --wait --timeout 600'), [])
        self.assertEqual(self.check("brokkr apply -f dir --stack s --target-label run:abc"), [])
        self.assertEqual(self.check("brokkr --pak x stack delete s --timeout=5"), [])

    def test_removed_flag(self):
        self.assertEqual(self.check("brokkr stack status s --follow"),
                         ["unknown flag --follow for `brokkr stack status`"])

    def test_unknown_command(self):
        self.assertEqual(self.check("brokkr stack remove s"),
                         ["unknown command `remove` of `brokkr stack`"])
        self.assertEqual(self.check("brokkr deploy x"), ["unknown command `deploy` of `brokkr`"])

    def test_flag_value_is_not_a_command(self):
        self.assertEqual(self.check("brokkr --pak stack stack status s"), [])

    def test_pipes_and_xargs(self):
        line = "brokkr stack list --label run:a --output json | jq -r '.[].id' | xargs -n 1 brokkr stack delete --nope"
        self.assertEqual(self.check(line), [
            "unknown command `list` of `brokkr stack`",
            "unknown flag --nope for `brokkr stack delete`",
        ])

    def test_other_lines(self):
        self.assertEqual(self.check("RUN=ci-1"), [])
        self.assertEqual(self.check("# brokkr stack remove"), [])
        self.assertEqual(self.check("echo brokkr stack remove"), [])

    def test_skip_mark(self):
        self.assertEqual(self.check("brokkr stack status s --follow  # skill-check: skip"), [])


class Files(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.dir.name)
        self.docs = self.root / "docs"
        (self.docs / "how-to").mkdir(parents=True)
        (self.docs / "how-to" / "work-orders.md").write_text("x")
        (self.docs / "index.md").write_text("x")

    def tearDown(self):
        self.dir.cleanup()

    def problems(self, text):
        path = self.root / "SKILL.md"
        path.write_text(text)
        return skill_check.check_file(path, FakeHelp(), self.docs)

    def test_names_the_line_and_the_flag(self):
        text = "# A skill\n\n```bash\nbrokkr stack status s \\\n  --wait --follow\n```\n"
        self.assertEqual(self.problems(text), [(4, "unknown flag --follow for `brokkr stack status`")])

    def test_inline_code(self):
        self.assertEqual(self.problems("Run `brokkr stack remove s` now.\n"),
                         [(1, "unknown command `remove` of `brokkr stack`")])
        self.assertEqual(self.problems("The skill `brokkr-about` and `brokkr@brokkr`.\n"), [])

    def test_skip_block(self):
        text = "<!-- skill-check: skip -->\n\n```bash\nbrokkr stack status s --follow\n```\n\n```bash\nbrokkr stack remove\n```\n"
        self.assertEqual(self.problems(text), [(8, "unknown command `remove` of `brokkr stack`")])

    def test_links(self):
        text = ("- https://colliery-io.github.io/brokkr/how-to/work-orders/\n"
                "- https://colliery-io.github.io/brokkr/how-to/work-orders/#delete\n"
                "- https://colliery-io.github.io/brokkr/\n"
                "- (https://colliery-io.github.io/brokkr/how-to/gone/)\n")
        self.assertEqual(self.problems(text),
                         [(4, "docs page not found: https://colliery-io.github.io/brokkr/how-to/gone/")])


if __name__ == "__main__":
    unittest.main()
