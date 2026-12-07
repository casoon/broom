---
title: With AI agents
description: Let a coding agent such as Claude Code or Codex find and clean build output, while every deletion still waits for your approval.
order: 4
---

## The command line is the interface

A coding agent with shell access runs `cargo broom` like any other command. Nothing has to be
installed for it beyond the binary: no plugin and no MCP server. Three properties make the CLI
suitable for an agent:

- **Read-only by default.** `inspect`, `budget`, `doctor` and `toolchains` never delete
  anything. A cleanup run without `--dry-run`, `--interactive` or `--yes` stops before it scans
  and exits with status 1, so a mistyped command removes nothing.
- **Machine-readable output.** Every subcommand takes `--format json` and writes the report to
  stdout. Without a terminal, the text report has no colours or progress bars.
- **A command to approve.** A dry run ends with the exact command that performs the cleanup it
  shows, with the same options (`rerun_command` in the JSON). The agent can put that command in
  front of you instead of composing its own.

`--interactive` is meant for a person at a terminal; an agent works with `--dry-run` and,
after your approval, `--yes`.

## The workflow

1. The agent runs `cargo broom inspect ~/code` or `cargo broom budget ~/code --limit 20GB` to
   see what is there.
2. It runs a dry run with the thresholds you asked for, for example
   `cargo broom --dry-run --keep-size 500MB --format json ~/code`, and summarises what would go
   and what is skipped, with the reason for each skipped target.
3. You approve the selection.
4. The agent runs the `rerun_command` from the dry run, adding `--trash` if you want the targets
   to stay recoverable.

The relevant fields of the JSON report:

| Field | Meaning |
| --- | --- |
| `total_reclaimed_bytes` | What the run removed, or would remove in a dry run |
| `skipped_count`, `skipped_bytes` | Targets left alone, and their size |
| `rerun_command` | The command that performs this run's cleanup |
| `results[].level` | `Coarse`, `Fine` or `Skipped` per target |
| `results[].details` | What was cleaned, or why a target was skipped |

## Instructions for the agent

Put a short rule into the instructions your agent reads in every session (`AGENTS.md`,
`CLAUDE.md` or the tool's equivalent), so it does not need to rediscover the policy:

```markdown
## Disk cleanup with cargo-broom

- To free disk space from Rust build output, use `cargo broom`, not `rm -rf target` or `cargo clean`.
- Start with `cargo broom inspect <dir>` and `cargo broom --dry-run --format json <dir>`.
- Summarise what would be removed and what is skipped, then ask before cleaning.
- After approval, run the `rerun_command` from the dry run. Add `--trash` unless told otherwise.
- Never pass `--yes` without approval in this conversation.
```

## Permissions

Let the agent run the read-only commands without asking and keep a confirmation on everything
that deletes. In Claude Code, for example, in `.claude/settings.json` or
`~/.claude/settings.json`:

```json
{
  "permissions": {
    "allow": [
      "Bash(cargo broom inspect:*)",
      "Bash(cargo broom budget:*)",
      "Bash(cargo broom doctor:*)",
      "Bash(cargo broom toolchains:*)",
      "Bash(cargo broom --dry-run:*)"
    ],
    "ask": ["Bash(cargo broom --yes:*)", "Bash(cargo broom -y:*)"]
  }
}
```

The rules match the start of the command, so `cargo broom --dry-run …` is allowed only when
`--dry-run` comes first. Do not allow `cargo broom registry:*` or `cargo broom project:*` as a
whole: those prefixes also cover runs with `--yes`.

## Scheduled runs

A run on a schedule needs no agent: the thresholds live in `broom.toml`, the confirmation is
`--yes` in the scheduled command, and `--format json` makes the log readable for an agent later.
See [Scheduled cleanup](../../reference/configuration/#scheduled-cleanup).

## Why there is no MCP server

An MCP server would wrap the same commands that an agent can already run, and it would move the
confirmation for a deletion from the command line into the client's tool approval. As long as
the agents that use cargo-broom have a shell, the CLI with the permissions above is the smaller
and stricter setup. An MCP server becomes worth it for assistants without shell access.
