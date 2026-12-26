# Built-in File Tools

**Status:** tests-pass.

ahma ships its own file tools — read, write, edit, patch, list, find and search
— for clients that have none of their own (ahma's own agent in `ahma tui`, the
`agent` sub-agent tool, and MCP clients without native file tools). Clients with native equivalents (Claude Desktop, Claude Code, GitHub Copilot
CLI, Cursor, VS Code) are not offered `read_file`, `write_file`,
`replace_in_file`, `multi_edit`, `apply_patch`, `list_dir`, `file_search`,
`grep_search` or `todo_write`, so a model never has two ways to write the same
file. `fetch_webpage` is offered to every client.

## The rules

- **Read before you change.** `write_file` over an existing file,
  `replace_in_file`, `multi_edit`, and an `apply_patch` update or delete are
  refused unless the session has read that file and it has not changed since
  (by the model, a tool, or the user). Creating a new file needs no read. Each
  successful write re-records the file, so consecutive edits do not need a
  re-read.
- **One place per edit.** `old_str` must match exactly once; add surrounding
  lines to make it unique, or pass `replace_all: true` to change every match.
- **All or nothing.** `multi_edit` applies its edits in order and writes only if
  all succeed; `apply_patch` computes every file operation before it writes any.
- **Atomic writes.** A file is replaced by writing a temp file beside it and
  renaming, keeping its permissions — a crash leaves the old file or the new one.
- **A miss says what is there.** "Not found" says whether the text matches when
  whitespace is ignored, or where its first line is, so the next try can be right.
- **The file's line endings are kept.** A CRLF file is matched with `\n` text and
  written back as CRLF.
- **Output is bounded.** `read_file` returns up to 2000 numbered lines and says
  how to continue; `grep_search` caps at 200 matches; `fetch_webpage` at 50,000
  characters. Each says when it cut something and how to narrow.
- **Edits wait for writers.** While a command that may write the workspace is
  running (a build, a test run), an edit to that workspace is refused with the
  command's id — `await` or `cancel` it first, so its result describes one
  version of the code (`tools.edit_guard`, default on; see
  [workspace-queue.md](workspace-queue.md)).
- **The same guard as every write.** All of it goes through ahma's write guard
  (refusing git hooks, `.ahma/`, venv interpreters; disclosing editor/harness
  auto-run config) and the execution audit log — see
  [security-sandbox.md](security-sandbox.md).

## Quickstart

```text
read_file     {"path": "src/lib.rs"}
                → "     1\tuse std::io;\n     2\t…"   (numbers are not part of the file)
replace_in_file {"path": "src/lib.rs", "old_str": "fn old()", "new_str": "fn new()"}
                → "Edited src/lib.rs (1 replacement):\n    12\tfn new() {…"
multi_edit    {"path": "src/lib.rs", "edits": [{"old_str": "a", "new_str": "b"},
                                               {"old_str": "c", "new_str": "d"}]}
apply_patch   {"patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@ fn main\n-    old();\n+    new();\n*** Add File: src/new.rs\n+pub fn n() {}\n*** End Patch"}
grep_search   {"query": "TODO", "context": 2, "include_pattern": "**/*.rs"}
file_search   {"pattern": "**/*.toml"}          → newest first
```

Models trained on other harnesses can use those names: `Read`, `Write`, `Edit`,
`str_replace`, `MultiEdit`, `Grep`, `Glob`, `LS`, `WebFetch`, `TodoWrite`,
`Bash`, `shell`, `patch` — and their argument names (`file_path`,
`old_string`, a Grep `pattern`…) are mapped to ahma's.

## Reference

A relative path is below the workspace: `src/lib.rs` is `<workspace>/src/lib.rs`, wherever
ahma's own process runs. An absolute path is used as given. Either way the file must be inside
the sandbox scope.

| Tool | Key arguments | Behaviour |
|---|---|---|
| `read_file` | `path`, `start_line`/`offset`, `end_line`/`limit` | Numbered lines, 2000 by default, lines cut at 2000 chars, binary refused |
| `write_file` | `path`, `content` | Create, or overwrite a file read and unchanged since |
| `replace_in_file` | `path`, `old_str`, `new_str`, `replace_all` | Unique match unless `replace_all`; returns the edited lines |
| `multi_edit` | `path`, `edits[]` | Ordered edits, all or nothing |
| `apply_patch` | `patch`, `base_dir` | `*** Begin Patch` format: Add / Delete / Update (with `@@` anchors, `*** Move to:`); whitespace-tolerant context matching; all or nothing |
| `list_dir` | `path` | One level, sorted |
| `file_search` | `pattern`, `base_dir` | Glob on the relative path; `.gitignore` respected, hidden skipped; newest first; ≤ 1000 |
| `grep_search` | `query`, `base_dir`, `is_regex`, `case_sensitive`, `include_pattern`, `context`, `output_mode` (`content`/`files`/`count`), `max_results` | `.gitignore` respected; binary and >10 MB files skipped |
| `todo_write` | `todos[]` (`content`, `status`) | Replaces the session's task checklist (shown in `ahma tui`) |
| `fetch_webpage` | `url`, `query` | Readable text, ≤ 50,000 chars; `query` keeps matching lines. Governed by `[web]`; a redirect to another host follows `[web] on_redirect_to_new_domain` ([permissions.md](permissions.md#web-domains-and-redirects)) |

## What ahma's own surfaces read for a person

Two more tools exist for ahma's own surfaces (`ahma web`, `ahma desktop`,
`ahma tui`) to show a person a folder or a document. No model is offered them:
they are in no tool list, and ahma's own agent is not given them. A model has
`list_dir`, `file_search` and `read_file`, and these two give it nothing those
do not.

| Tool | Key arguments | Behaviour |
|---|---|---|
| `files_list` | `path`, `root`, `query` | One folder: folders first, then files by name; what `.gitignore` leaves out and hidden entries are not listed; ≤ 2000 entries, `truncated` says when there were more. With `query`: files below `path` whose path has every word, a match in the file's own name first, ≤ 50. JSON `{path, entries: [{name, is_dir, size_bytes}], truncated}` |
| `files_read` | `path`, `root` | The whole file exactly as it is on disk, with no line numbers; refused above 1 MiB, for a binary file and for a folder |

`ahma tui`'s `/files` view uses them ([Browsing files](tui.md#browsing-files)),
and so does the Files panel of `ahma web` and `ahma desktop`
([what you see](web.md#what-you-see)). The list that `@` opens in the message
box uses `files_list` with `query`, in the terminal
([Naming a file with `@`](tui.md#naming-a-file-with-)) and on the page
([Naming a file with `@`](web.md#naming-a-file-with-)).

Both need `path` and `root`, the folder the panel is rooted at, as absolute
paths. A surface reads through the session's own MCP worker and never by
itself, so what a browser tab can show is what the session's tools can read:

- The path, with links followed, must be inside the session's scope, and be
  `root` or inside it: the scope also holds the temp directory and granted
  folders, and a panel rooted at the workspace does not follow a link out of
  it.
- What a listing leaves out is not opened by naming it either. Below `root`, a
  hidden file or folder, one `.gitignore` leaves out, and anything inside such
  a folder is refused as "not shown". So `.env`, `.git/` and `target/` are
  neither listed nor read. `.gitignore` counts inside a git repository, as it
  does for git.
- Team policy's read rules apply ([cedar-policy.md](cedar-policy.md)). A folder
  policy forbids is refused, and a file it forbids is left out of a listing.
- These checks are ahma's own. The kernel sandbox confines the commands a
  session runs; it does not confine the worker's own reads.
- A person opening a file has shown the model nothing, so it does not count as
  the read an edit needs (the first rule above).

## See also

- [SPEC.md](../SPEC.md) R26 (the file-tool contract), R1.5 (built-in tool names)
- [security-sandbox.md](security-sandbox.md) — the scope and write guard these run under
- [tui.md](tui.md) — ahma's own agent, the main user of these tools
- [workspace-queue.md](workspace-queue.md) — the edit guard and the write queue it waits on
