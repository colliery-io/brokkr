---
title: Install the Claude Code Plugin
---

The brokkr plugin gives Claude Code skills for Brokkr. The plugin is in the brokkr repository, and the repository is its own plugin marketplace. Thus the skills change with the CLI that they describe.

## Prerequisites

- Claude Code.
- Access to GitHub from the machine that runs Claude Code.

## Add the marketplace

In a Claude Code session, enter this command:

```text
/plugin marketplace add colliery-io/brokkr
```

This command adds the marketplace `brokkr`. In a shell, `claude plugin marketplace add colliery-io/brokkr` does the same. Claude Code reads the file `.claude-plugin/marketplace.json` on the default branch of the repository.

## Install the plugin

Enter this command:

```text
/plugin install brokkr@brokkr
```

The first `brokkr` is the plugin. The second `brokkr` is the marketplace. In a shell, `claude plugin install brokkr@brokkr` does the same.

Start a new session. The skills of the plugin load in the new session.

## Make sure that the plugin works

1. Enter `/plugin` and open the list of installed plugins. Make sure that `brokkr@brokkr` is in the list.
2. Ask Claude "What is Brokkr?". Claude uses the skill `brokkr-about` and gives links to this documentation.

## Update the plugin

The plugin has the same version as the Brokkr release. To get the skills of a new release, enter these commands in a shell:

```bash
claude plugin marketplace update brokkr
claude plugin update brokkr@brokkr
```

Then start a new session.

## Remove the plugin

Enter these commands in a shell:

```bash
claude plugin uninstall brokkr@brokkr
claude plugin marketplace remove brokkr
```

## Skills in the plugin

| Skill | Use |
|---|---|
| `brokkr-about` | Tells what Brokkr is and where its documentation is. |
| `brokkr-ephemeral-run` | Starts services at an image tag, drives a soak or load test with the same tag, and tears down. Gives an angreal task template for a product repo. |

## Check the skills

A skill must name only the commands, the flags and the docs pages that exist. Each pull request that changes the plugin, the CLI or the docs runs this check in CI. To run it in a clone of the repository:

```bash
angreal plugin check
```

The task builds the CLI and reads each markdown file in `plugin/skills`:

- A command is a line of a code block, or an inline code span, that runs `brokkr`: the line starts with `brokkr`, or a part of it after `|`, `;`, `&&` or `||` starts with `brokkr` or with `xargs ... brokkr`. A line that ends with `\` goes on to the next line.
- Each subcommand must exist, and each flag must be in `brokkr <subcommand> --help`.
- Each link to `https://colliery-io.github.io/brokkr/<path>` must name a page in `docs/src/content/docs`.

Each problem names the file, the line and the command or the link:

```text
plugin/skills/brokkr-ephemeral-run/SKILL.md:48: unknown flag --follow for `brokkr stack status`
```

To show a wrong call as an example, end the command with `# skill-check: skip`, or put the line `<!-- skill-check: skip -->` before the code block. The check does not read the commands in other files, such as the angreal task template of a skill. `angreal plugin test` runs the tests of the check.
