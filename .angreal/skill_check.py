"""Check the skills of the Claude Code plugin against the CLI and the docs.

The rules (BROKKR-T-0429), also in docs/src/content/docs/how-to/claude-code-plugin.md:

- A command is a line of a fenced code block, or an inline code span, that
  runs `brokkr`: the line starts with `brokkr`, or a part of it after `|`,
  `;`, `&&` or `||` starts with `brokkr` or with `xargs ... brokkr`. A line
  that ends with `\\` goes on to the next line.
- Each subcommand of a command must exist, and each flag (`--name` or `-x`)
  must be a flag of that subcommand in `brokkr ... --help`.
- Each link to https://colliery-io.github.io/brokkr/<path> must name a page
  in docs/src/content/docs: <path>.md, <path>.mdx or <path>/index.md.
- A command that ends with `# skill-check: skip` is not checked. A line
  `<!-- skill-check: skip -->` skips the next code block. Use them for an
  example of a wrong call.

Only the markdown files of plugin/skills are read.
"""

import pathlib
import re
import shlex
import subprocess

DOCS_URL = "https://colliery-io.github.io/brokkr/"
SKIP_MARK = "# skill-check: skip"
SKIP_BLOCK = "<!-- skill-check: skip -->"

_LINK = re.compile(re.escape(DOCS_URL) + r"([^\s)>\]`'\"]*)")
_INLINE = re.compile(r"`(brokkr [^`]+)`")
_SEPARATORS = re.compile(r"\|\||&&|\||;")
_FLAG = re.compile(r"(?<![\w-])(--?[A-Za-z][\w-]*)")


class Help:
    """The subcommands and the flags of each command path, from --help."""

    def __init__(self, binary):
        self.binary = binary
        self._cache = {}

    def get(self, path):
        """(subcommands, flags) of `brokkr <path>`, or None if it does not exist."""
        key = tuple(path)
        if key not in self._cache:
            result = subprocess.run(
                [self.binary, *path, "--help"], capture_output=True, text=True
            )
            self._cache[key] = parse_help(result.stdout) if result.returncode == 0 else None
        return self._cache[key]


def parse_help(text):
    """Read the Commands: and the Options: sections of a clap help text."""
    commands, flags, section = set(), {}, None
    for line in text.splitlines():
        if not line.strip():
            continue
        if not line.startswith(" "):
            section = line.rstrip(":").strip().lower()
            continue
        stripped = line.strip()
        if section == "commands":
            name = stripped.split()[0]
            if name != "help":
                commands.add(name)
        elif section == "options" and stripped.startswith("-"):
            # "-f, --filename <PATH>  Text": the flags come before the text.
            head = re.split(r"\s{2,}", stripped)[0]
            takes_value = "<" in head
            for flag in _FLAG.findall(head):
                flags[flag] = takes_value
    return commands, flags


def commands_in(line):
    """The token lists of the brokkr commands in one line of shell."""
    if line.rstrip().endswith(SKIP_MARK):
        return []
    found = []
    for part in _SEPARATORS.split(line.split(" #")[0]):
        try:
            tokens = shlex.split(part, comments=True)
        except ValueError:
            tokens = part.split()
        if tokens and tokens[0] == "xargs":
            tokens = tokens[tokens.index("brokkr"):] if "brokkr" in tokens else []
        if tokens and tokens[0] == "brokkr":
            found.append(tokens[1:])
    return found


def check_command(tokens, help_):
    """The problems of one command: a missing subcommand or flag."""
    path = []
    known = help_.get(path)
    if known is None:
        return ["cannot run brokkr --help"]
    subcommands, flags = known
    problems = []
    tokens = iter(tokens)
    for token in tokens:
        if token == "--":
            break
        if token.startswith("-") and token != "-":
            flag = token.split("=", 1)[0]
            if flag not in flags:
                where = " ".join(["brokkr", *path])
                problems.append(f"unknown flag {flag} for `{where}`")
            elif flags[flag] and "=" not in token:
                next(tokens, None)  # the value of the flag
            continue
        if not subcommands:
            continue  # an argument of the command
        if token not in subcommands:
            where = " ".join(["brokkr", *path])
            problems.append(f"unknown command `{token}` of `{where}`")
            break
        path.append(token)
        subcommands, flags = help_.get(path) or (set(), {})
    return problems


def check_link(path, docs_root):
    """The problem of one docs link, or None."""
    page = path.split("#")[0].strip("/")
    if not page:
        candidates = [docs_root / "index.md", docs_root / "index.mdx"]
    else:
        candidates = [docs_root / f"{page}.md", docs_root / f"{page}.mdx",
                      docs_root / page / "index.md", docs_root / page / "index.mdx"]
    if any(c.is_file() for c in candidates):
        return None
    return f"docs page not found: {DOCS_URL}{path}"


def check_file(path, help_, docs_root):
    """Each problem of one markdown file, as (line number, message)."""
    problems = []
    in_block = skip_block = skip_next = False
    pending, pending_line = "", 0
    for number, line in enumerate(pathlib.Path(path).read_text().splitlines(), 1):
        for link in _LINK.findall(line):
            problem = check_link(link, docs_root)
            if problem:
                problems.append((number, problem))
        stripped = line.strip()
        if stripped.startswith("```"):
            in_block = not in_block
            skip_block = in_block and skip_next
            skip_next = False
            continue
        if not in_block:
            if stripped == SKIP_BLOCK:
                skip_next = True
            elif stripped:
                skip_next = False
            for span in _INLINE.findall(line):
                for tokens in commands_in(span):
                    problems += [(number, p) for p in check_command(tokens, help_)]
            continue
        if skip_block:
            continue
        if not pending:
            pending_line = number
        if stripped.endswith("\\") and not stripped.endswith(SKIP_MARK):
            pending += stripped[:-1] + " "
            continue
        full, pending = pending + stripped, ""
        for tokens in commands_in(full):
            problems += [(pending_line, p) for p in check_command(tokens, help_)]
    return problems


def check(skills_root, docs_root, binary):
    """Each problem of each skill file, as "path:line: message"."""
    help_ = Help(binary)
    lines = []
    for path in sorted(pathlib.Path(skills_root).rglob("*.md")):
        for number, message in check_file(path, help_, pathlib.Path(docs_root)):
            lines.append(f"{path}:{number}: {message}")
    return lines
