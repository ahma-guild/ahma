# ahma_vault Crate Specification

* **Status**: Approved (Experimental feature)
* **License**: MIT OR Apache-2.0
* **Depends on**: `ahma_common`
* **Used by**: `ahma_mcp` (`--task-vault`, re-exported as `ahma_mcp::vault`)

## 1. User Story / Problem Statement

*As a user giving an agent one task, I want that task confined to its own directory with
recoverable deletes and a record of what ran, so that the smallest safe scope is also the
easy one.* User guide: [docs/task-vault.md](../docs/task-vault.md).

## 2. Acceptance Criteria

- `TaskVault::create_at(root)` creates (or reuses, never overwriting the audit log) the
  layout `inputs/`, `workdir/`, `outputs/`, `trash/`, `audit.jsonl`. `TaskVault::create`
  picks `~/.ahma/tasks/<utc>-<slug>-<hex>/`.
- With `--task-vault <root>` (or `[sandbox] task_vault`), the sandbox scopes are exactly
  `workdir/` (the primary scope), `trash/` and `audit.jsonl`; `inputs/` and `outputs/` are
  outside them (`resolve_sandbox_scopes` in `ahma_mcp::shell::cli`).
- `rm_interceptor::RmInterceptor` recognises `rm` commands and moves their targets into
  `trash/` instead of deleting them; `trash::TrashManager` stages, lists and purges.
- `audit::AuditEvent` is the append-only JSONL wire format. The execution audit log
  (R-HANDOFF.10) uses the same format field for field.
- A `tool_call` line never holds a command or an argument as it was given. `ahma_mcp`, which
  writes the log, passes each string of `args_summary` through the redaction and the length
  limits of the execution audit log (root SPEC R-HANDOFF.10) before the line is written: the
  command, the working directory and the session id of a `run_terminal_command` call, and
  the whole argument map of any other tool. A `run_terminal_command` summary is still a JSON
  object afterwards. `audit.jsonl` is inside the sandbox scope, so a command the vault runs
  can read it. `audit::AuditWriter::tool_call` writes the summary it is given, unchanged.
- On Unix `audit.jsonl` is readable only by the user (`0600`, root SPEC R-LOG.13). The vault's
  directories get ordinary permissions, and ones that exist keep theirs.

## 3. Non-Functional Requirements

- Append-only: nothing in ahma rewrites or truncates `audit.jsonl`.

## 4. Out of Scope

- A vault management CLI, and per-vault network policy. Egress is governed by
  `--restrict-network` regardless of vault mode.
