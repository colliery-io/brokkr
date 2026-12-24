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
