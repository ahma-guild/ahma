# ahma_tui Crate Specification

* **Status**: Approved
* **License**: AGPL-3.0
* **Depends on**: `ahma_core`, `ahma_mcp`, `ahma_common`, `ahma_http_mcp_client`, `ahma_llm_monitor`
* **Used by**: `ahma_bin` (`ahma tui`)

## 1. User Story / Problem Statement

*As an interactive user, I want a unified terminal UI to monitor running background operations, chat with the local/remote LLM, and review/resolve security approval gates easily.*

## 2. Acceptance Criteria

Criteria specified in §3 or in the root SPEC are cited by id, not restated.

- **Terminal dashboard**: a full-screen ratatui UI with mouse support and Unicode detection.
- **Unified work view (R24, R24.3, R24.4, R24.9)**: what the screen shows until there is a
  conversation; the mouse wheel scrolls it.
- **A message box that is always there (R24.15)**: the keyboard starts in it, and what is sent
  from it is shown.
- **`@` names a file (R24.17)**: typed where a word starts, it lists the workspace's files
  through the worker and puts the chosen path in the message.
- **Current at startup (R24.2)**.
- **Live streaming**: an operation window appears when the hub reports `OpStarted` and streams
  `OpOutput` end to end; polling is only periodic reconciliation against the store of record
  (R24.6).
- **Interactive controls (R24.10.6)**: pin/unpin and cancel a running operation by hotkey or
  click.
- **Its own work is everyone's work (root R-HUB.9)**: `!` commands are reported through the
  TUI's own reporter connection, and marked wherever drawn: a `!` on the row, `UNSANDBOXED` in
  the detail pane and the identity footnote.
- **Chat**: connects to the configured LLM and streams replies with an animated thinking
  indicator.
- **Stoppable, visible turns (R24.10)**. `/compact` keeps the last 4 turns, so the model really
  sees less.
- **Small-model context harness (R24.12.8)**: with a limited-context model, each tool result is
  truncated head+tail with an explicit elision marker, and the conversation is trimmed (system
  prompt and latest messages kept, with an injected notice) to fit the model's context. Set by
  `--context-length <tokens>`, `--small-model-harness` / `--no-small-model-harness` and
  `--minimize-tokens` / `--no-minimize-tokens`; flags take precedence over settings (R-CFG1.2).
- **Sandbox scope panel (root R5.4(b), R-PERM.5.1)**: `/scope` toggles a sub-window showing
  the scope the server locked, parsed from the full `notifications/sandbox/configured` payload
  (`params.scope`): the R5.4 fields, the active-authority line (R7.5), any platform note
  (macOS reads-unconfined) and the `sandbox/failed` reason. The header and input-box
  `sandbox:` labels show the server-locked primary write root once reported; until then they
  show the launch directory with a trailing `?`, because it is a guess. NESTED/DEFERRED chips
  use a colour distinct from INITIALIZING.
- **Chat input prefixes**: `/` opens the command navigator; `#` asks the chat model to break a
  goal into steps; **`!` runs a command completely outside the sandbox**, at full user
  privilege. `!` is reachable only from a human keystroke in the input box — never from an LLM
  turn, a tool call or a replayed event — and every use is disclosed twice: a warning log line
  naming the command, and an `UNSANDBOXED` label on its output window. Disclosure, not
  prohibition, is what R7 requires of an escape hatch.
- **The command navigator ranks its matches.** What is highlighted is what Enter runs, so the
  best match must be first: `/q` and `/e` (any prefix of `quit` or `exit`) put `/quit` first,
  then a name prefix, a word prefix, a substring of the name, and last the description. The
  placeholders in a command's label (`[question]`, `<url>`) are never matched: they describe
  arguments, and `/q` once highlighted `/doctor [question]` above `/quit`. The highlight
  returns to the top whenever the query changes.
- **The command navigator is a menu until something is typed.** Opened with nothing typed, it
  lists the command table (R-UI.7) under the table's categories, in the categories' order and
  within one in the table's, each command once (a second spelling of a command is found by
  typing it), then the Agent Skills and the tools `/run` can call under headings of their
  own. A heading is never highlighted. Once something is typed the list is the ranked matches
  and has no headings. The highlighted row is always on screen, however far down the list it
  is: the list scrolls to it. Every letter typed there is part of the query (`j` and `k`
  once moved the highlight, so `/skill` could not be typed); the arrow keys move the
  highlight. The bottom edge names the keys that work there.
- **The command navigator never runs a placeholder.** A row's label shows its arguments as
  placeholders: `<name>` must be given, `[search]` and `{json}` may be left out. They tell the
  reader what to type and are never sent as the command. Enter on a row whose arguments are
  all optional runs it by its name (`/settings [search]` runs `/settings`). Enter on a row
  that needs an argument runs nothing: the name goes in the input with a space after it, and
  the row stays first in the list as the reminder of what to type. Enter once ran the label
  as it stood, so `/agent save <name>` saved a profile called `<name>` and
  `/mcp add http <url> [name]` stored a server whose URL was `<url>`. Tab does the same
  completion without running anything, and arguments typed after a command's name are run
  as typed.
- **Approval gates (root R-WEB.6, R-WEB.6.3, R-PERM.7.1, R-PERM.3.8, R-PERM.3.10, R-PERM.10(e), R-LINK.6)**: the TUI
  renders and resolves chat tool approval (`y`/`n`), sandbox scope grants and web egress; all
  three deny on Enter/Esc. A denied operation is selectable and `a` re-raises its grant
  question. The grant queue also holds the questions refused terminal-hook commands left for
  the harness dialog, read from their records (`harness_asks`) and answered by the TUI itself.
  A link a hooked command was refused is a question of its own (`state::LinkAskGate`), queued
  and withdrawn the same way, showing the question and guidance every surface shows
  (`links::policy::LinkQuestion::text`) and the answers `LinkQuestion::choices(Surface::TuiForHarness)`
  gives, deny first: `n` deny, `s` this site for this session, `a` always for this site — all
  repos, `r` — this repo only, `*` any site (only where it covers the link); no "this time",
  since nothing waits. Granting keys wait out `GRANT_ARMING_DELAY`; a saving key shows the exact
  line it writes and saves on its second press. The session answer is the hook-side session
  grant file (root R-LINK.4); every answer settles the recorded refusal, so Claude Code's dialog
  does not ask it too, and a deny is remembered for that harness's session. A session on every
  surface reads link questions (`session::harness_link_source`): `ahma web` and `ahma desktop`
  draw the same gate and give only deny and this site for this session
  (`HarnessLinkAsk::unsaved_choices`); the controller refuses a saving answer from a surface
  that may not save (root R-GUI.9). The line under the question is one
  text, `harness_asks::LINK_NOT_PAUSED`.
- **Trusted folders (root R-PERM.1.2, R-PERM.1.3)**.
- **Guided setup, help and settings (R24.12)**.
- **Minimal chrome (R24.11)**.
- **Honest panes (R24.8)**, including the log monitor: real-time log tailing with
  LLM-powered alert notifications.
- **Agent Skills (root R-SK8, R-SK8.3, R-SK8.4)**: `/skills`, `/<name> [args]` and
  `/skill <name> [args]`.
- **Tool-call session reuse (R25)**.

## 3. Requirements owned here

### R24: Live Task Tree (TUI observability)

`ahma tui` opened in a project directory is a **real-time view of all work being done on the
user's behalf in that project** — by every attached MCP client (Claude Code, Cursor,
Antigravity, …) and by the user's own TUI/CLI commands — rendered as a compact caller → subtask
tree. The view must be correct **at startup**, not only for events that happen afterwards.

- **R24.1 — Causality is stamped at the source.** Every `Operation` carries an optional
  `parent_id`: the operation — or synthetic group such as `session:<id>` for persistent-shell
  commands — that spawned it. The parent link is set where the operation is created (adapter),
  carried on `OperationEvent::Started`, and forwarded on the hub wire
  (`HubEvent::OpStarted.parent_id`). Observers **must not** infer hierarchy from descriptions
  or naming conventions.

- **R24.2 — Current at startup ("it just works").** On launch the TUI subscribes to the hub,
  which replays each instance's retained operation history (`OpStarted`, the bounded output
  window that followed it as ordinary `OpOutput` events, then terminal `OpFinished`) before
  live events — including the last hour restored from disk for instances that are no longer
  attached (R-HUB.7), so recent work does not disappear because the client that did it has
  closed. The replay populates the view before, and independently of, any MCP handshake. An
  operation still running when its hub went away replays `interrupted`. Replayed events carry
  wall-clock timestamps (`started_epoch_ms` / `ended_epoch_ms`) so elapsed/duration displays
  are **true times, not time-since-receipt**. When the replay reveals live work for the current
  project from an attached client, the TUI **opens that client's section** automatically; any
  user keystroke disarms this auto-open.

- **R24.3 — Project-scoped by default.** The view shows instances whose **committed** sandbox
  scope (R-HUB.6) covers, or lives inside, the directory the TUI was started in; an instance
  whose scope is not established yet reads *no scope yet* rather than being filtered out.
  `/projects` toggles all projects (R24.15.7). Matching is component-boundary path containment in either direction.
  Instances with no operations still render.

- **R24.4 — Compact tree with accordion drill-in.** Inside the open section (R24.9), one line
  per task: operations beneath the section header, children indented under their parent
  (session groups, spawned subtasks — arbitrary depth). Finished tasks resolve in place to a
  terminal glyph + duration. Space or click on a task expands it inline into its live output
  tail (running) or historic output/result summary (finished); expanding one task collapses the
  previously expanded one (single-expand accordion), and Enter opens the full-screen operation
  detail overlay instead. Instance and session headers fold/unfold their subtree.

- **R24.5 — Additive wire evolution.** The hub socket has no version to negotiate, so every
  protocol change is additive: a new `#[serde(default)]` field (`parent_id`,
  `started_epoch_ms`, `ended_epoch_ms`, `partial`, `interrupted`, `unsandboxed` on `HubEvent`;
  `client`, `session_id`, `client_pid`, `ended_epoch_ms` on `Register`/`InstanceInfo`;
  `turn_id` on a prompt, its cancel and each message of its reply, root SPEC R-HUB.15), or a
  new message type that an older reader skips — never a renamed or removed field or message.
  Mixed-version hub / instance / TUI combinations keep interoperating, with one exception:
  the hub's token (root SPEC R-HUB.13) is a header on the connection's upgrade request, not a
  field of any message, so the NDJSON bytes are unchanged; a client that predates it is
  refused and told to restart. The MCP client identity
  (`clientInfo.name`, learned at `initialize` — after hub registration) is conveyed by the
  reporter **reconnecting and re-registering** (reconnect-to-relabel), which also re-replays
  state, not by an `UpdateInstance` message.
  - **A reader skips what it does not know.** A message whose `type` this build does not
    recognise is logged and skipped, never treated as a protocol error. Malformed JSON is still
    an error — a desynchronised stream must not pretend to make progress.
  - **The constraint is on the bytes, not on the Rust types.** Restructuring
    `ClientMsg`/`HubMsg` is permitted whenever the JSON is unchanged, and forbidden whenever it
    is not. The messages the hub forwards verbatim are declared once as `HubRelay` and embedded
    in both enums as `#[serde(untagged)] Relay(HubRelay)`, serializing with no envelope
    (`{"type":"ChatToken","token":"…"}`).
  - `hub::relay_wire_compat` asserts the serialized **string** and reads it back with a
    separately-declared enum, because a round trip through the same type moves both ends
    together and a `serde_json::Value` comparison hides a duplicated tag.

- **R24.6 — One task, one row.** An operation visible both through the hub (instance-tagged)
  and through the TUI's direct MCP status poll (untagged) renders once; the hub copy wins
  because it carries instance grouping.

- **R24.7 — One operation identity, computed at the source.** An operation's human-meaningful
  name is **data on the wire**, not a string an observer reverse-engineers. Observers **must
  not** derive an operation's name from its id, its description prose, or any other naming
  convention.
  - `HubEvent::OpStarted` carries `title` (a human command summary computed **server-side**,
    which is the only place that knows the command), plus `cwd`, the full `command`, and
    `origin` — which attached session initiated the work (`cursor` | `claude-code` | `tui` |
    `cli` | `hook` | …). `origin` is the **client's** identity where there is one, not the
    instance label, which is `ahma` for every session.
  - `HubEvent::OpFinished` carries a numeric `exit_code` in addition to its status string,
    because "failed" without an exit code is not actionable.
  - These are `#[serde(default)]` field additions (R24.5); a reader that receives no `title`
    falls back to the tool name.
  - **One identity line** is rendered from these fields and used **identically** in chat
    history, monitor rows, grant prompts (R-PERM.7), and per-operation log names: a status
    glyph, the `title`, the working directory, and the state — elapsed time while running,
    `exit N` plus duration when finished, or the denial reason when denied. An `origin` badge
    is shown when more than one origin is present in view.
  - History replay (R24.2) carries the same fields, so a TUI opened late shows what earlier
    operations were.

- **R24.8 — A pane must not lie about what it is showing.** Every one of the following binds
  **every** scrollable or size-capped pane — chat history, the log tail, operation windows, and
  each full-screen overlay.
  - **R24.8.1 — Scroll position is truthful.** When a pane is scrolled to its last row, its
    scrollbar thumb **must** be flush with the bottom of the track, and when it is at the first
    row the thumb **must not** be. `ratatui::ScrollbarState::content_length` counts scroll
    **positions** (`max_scroll + 1`), not content rows.
  - **R24.8.2 — Layout budgets what the renderer draws.** The height a pane is allocated
    **must** be computed from the same line count the renderer will emit, including any header,
    separator, or footer rows the renderer adds. The two **must** derive from one shared
    function.
  - **R24.8.3 — Overflow drops the preamble, never the outcome.** When output cannot fit its
    pane, the **tail** is what survives — the newest lines and the result. Echoes of the
    command are recoverable from the title or the detail overlay; the result is not.
  - **R24.8.4 — Truncated content is reachable.** Any pane that clips a line at its edge
    **must** offer a way to read the whole line — click-to-open into a wrapped, scrollable
    overlay, or a wrap toggle.
  - **R24.8.5 — A control names its own key.** Where a pane's title or footer advertises a
    toggle state, it **must** name the key that changes it, never an unrelated one.
  - **R24.8.6 — Identity is the footnote, work is the headline.** A detail pane for an instance
    answers *what was asked and how it went* first — outcome tallies and recent operation
    identities (R24.7) — and demotes transport, pid, uuid, and scope to a single dim line for
    connection debugging.

- **R24.9 — One section per client session; borderless; animated.** The work view fills the
  screen until there is a conversation; the message box is under it from the first frame
  (R24.15).
  - **A section per client session**, keyed by `session_id` so it keeps its place and its
    open/closed state when its instance re-registers (R-HUB.6). Hooked commands fold into one
    section (a hook is an instance per command), and this TUI's own `!` commands and chat tool
    calls are one section, *this terminal (you)*. A section's header names its client, its
    scope, whether something is running, the running/queued/succeeded/failed tallies, and the
    command it is running or last ran.
  - **Exactly one section is open**; opening another closes it over a 300 ms eased **layout**
    tween — heights move, colour does not. Interrupting a movement continues the outgoing
    section from the height it is currently drawn at rather than snapping back to full height
    first.
  - **Ordering is independent of activity.** A section that starts or finishes work must not
    change position under the cursor; liveness is the glyph and the tallies. Sections order by
    project, then kind, then client, and *this terminal (you)* is last.
  - **No box.** A section is a horizontal rule with its name written into it; there is no
    border around the sections. Overlays and modals keep theirs. The scrollbar stays, and obeys
    R24.8.1.
  - **One layout function.** The renderer and the hit-test read the same positions, so what is
    drawn and what is clickable cannot disagree — including mid-animation, when a section is
    showing fewer rows than it has (R24.8.2). A pane that is closed claims no clicks.
  - Identity — transport, pids, session id — is the footnote in the detail overlay, never the
    header (R24.8.6).

- **R24.10 — A chat turn is always stoppable and never silently lost.**
  - **R24.10.1 — Cancel reaches the loop.** Esc on an empty chat input, or Ctrl-C anywhere,
    stops the running turn: the TUI sends `CancelPrompt`, the hub routes it to the instance
    running the turn, and that instance aborts the agent loop, wakes any approval waiter, and
    ends the turn with one `AgentError`. The TUI ends the turn locally at once, so cancel works
    even when the hub is gone. A second Ctrl-C within 2 s quits.
  - **R24.10.2 — A turn ends visibly.** A prompt that cannot be delivered ends its turn with
    the reason; a model that has gone quiet for 60 s *while thinking or writing* — or for 10
    minutes while still reading its prompt, which is silent by nature — is marked stalled in
    the footer beside the key that cancels it. Waiting on the user or on a running tool is
    never a stall. `AgentError` stops the turn's timer exactly as `AgentDone` does. A model on
    this machine that Ollama is still loading into memory is its own phase ("loading into
    memory", from `GET /api/ps`, asked only of a loopback server and only until the model is
    resident or output starts; carried as `HubRelay::ChatStatus`). It gets the reading
    allowance, and the reading clock — and the measured reading speed — starts only once it is
    loaded.
  - **R24.10.3 — Stream events belong to a turn.** Chat events arriving while this TUI has no
    turn in flight (another TUI's turn, or output from one just cancelled) are ignored rather
    than opening a reply nothing will close. Text written before a tool call is a finished
    reply and is sent back to the model on later turns.
  - **R24.10.4 — Typing is not answering.** While the chat input holds text, gate keys
    (`y`/`a`/`n`, Enter) are text, and every gate says so; they answer once the input is empty.
    A word starting with `a` must never persist "always allow". The message box has the
    keyboard from the first frame (R24.15), so an empty box is where a message is about to be
    typed, and a tool approval is answered as every other question is (root R-PERM.3.5): a
    granting key (`y`, `a`) pressed in the first moment after it appears
    (`GRANT_ARMING_DELAY`) answers nothing, because it was typed for something else; `a`
    first says what it would save and is pressed again to save it, and anything else takes
    that offer back (every other key, whichever handler takes it, a paste, and an `a` that is
    typed as text); `n` rejects at once. An approval that waited under another question is
    unread from the moment that question leaves, and in a session that waits for a surface
    to report what it shows (root R-GUI.6) it is unread until one reports it. The rules are
    the controller's (`answer_tool_approval`), so they hold for a click as for a key.
  - **R24.10.5 — Quitting never surprises.** Ctrl-C and `/quit` quit at
    once when nothing is running; while operations or a turn are running they warn and quit on
    a second press. No bare letter quits where a letter can be the start of a message
    (R24.15.8).
  - **R24.10.6 — An operation is named by its instance and id.** Operation ids are unique only
    per instance, so cancel, pin, detail and live output resolve `(instance, id)`; cancel is
    routed through the hub (`CancelOperation`) to the owning instance, since the TUI's own MCP
    session cannot see another client's operations.
  - **R24.10.7 — A running turn always says what it is doing.** A status line pinned under the
    transcript (outside the scrolled rows) shows the liveness panel and the turn's phase in
    plain words, from real events only: the model reading its prompt (with the prompt's size
    and, once this session has measured the model's reading speed, the time left), thinking,
    writing (with tokens/second), running a named tool, or waiting for the user's answer (a
    still, dimmed panel — never animated as if the model were busy). When a large prompt on a
    slow model is the reason for the wait, a dim hint says what the user can do (`/compact`,
    `/model`). A turn over 10 s leaves a dim one-line summary (time, tokens read, reading and
    writing speed).
  - **R24.10.8 — A dropped connection is retried once, visibly.** When a turn fails for a
    connection reason (timeout, reset, 5xx) before any answer text arrived, the TUI sends the
    message again once and says so in the transcript; a second failure is reported with what to
    do next. A request error (4xx, refused tool, cancel) is never retried. Which is which comes
    from the typed `transient` flag the agent sends with the error (R-HTTP.2), never from the
    error's text. Both the notice and the final error lead with the plain one-line summary of
    which service failed (R-HTTP.3). These notices are the TUI talking to the user and are
    never sent to the model. A model on this machine (loopback endpoint) gets a 30-minute read
    window and no timeout retries (R-HTTP.2).

- **R24.11 — What a glance is for is always on screen.**
  - **R24.11.1 — One status header in every layout.** It **must** show the execution mode
    (R2.1), whether the ahma server and the hub are reachable — a lost connection spelled out
    with how long it has been down, never a glyph flip alone — the transport, and the sandbox
    as locked (R5.4).
  - **R24.11.2 — Each window shows its own LLM and spend.** A section's rule names the model
    its chat uses and, once used, its context fill and tokens in/out; the chat input's title
    shows the same for the window being typed to, plus tokens/second and elapsed time while a
    turn streams. Usage is charged to the in-flight turn's window. Context fill is shown only
    when the model's window size is known (`--context-length` or the provider's `num_ctx`), and
    cost only when a price is known — neither is guessed; an estimate is labelled as one.
  - **R24.11.3 — Chrome earns its place.** A pane that is part of the layout (chat, input,
    command windows, log, `/scope`) is framed by one title rule carrying its name and live
    facts — never a left, right or bottom border. Only floating overlays (pickers, modals,
    gates) keep a full border. A scrollable pane keeps its right column for the scrollbar. The
    work view gets the rows its content needs (at most half the body) and chat fills the rest;
    a conversation shorter than its pane sits at the bottom against the input. The chat agent's
    own tool session is part of "this terminal (you)", and a header never counts "0 clients".

- **R24.12 — It does what the user expects.**
  - **R24.12.1 — Help cannot drift from the keys.** The help overlay and footer **must** render
    from the one key table (`keymap::KEY_REFERENCE`) that tests check both ways: every
    documented key does something, and every bound key is documented.
  - **R24.12.2 — Setup is checked, and keys are not handled.** `/connect` (formerly `/setup`; `/setup llm` still reaches it) fetches the provider's
    model list before saving (the connection test) and offers only models the provider has. A
    cloud key is read from the environment and registered as a `${VAR}` reference; the TUI
    never asks for or stores the key. The environment is the session's own process's, so a
    missing key is answered with the variable to set and the surface to start again from a
    shell that has it, by name (`ahma tui`; `ahma desktop` in ahma's own window, root
    R-DESK.4). A provider the configuration already has at that address is not registered
    again, which is settled when its model list arrives. A URL-addressed provider carries its configured key to
    the agent loop. Only a client that declared MCP `sampling` at `initialize` (carried as
    `InstanceInfo.sampling`, a field addition per R24.5) is offered as a provider.
  - **R24.12.3 — A window's conversation is its own.** Switching windows switches transcript,
    and is refused while a reply is streaming. Transcripts are saved after each turn under
    `~/.ahma/transcripts/` — never in the project — readable only by the user (root
    R-LOG.13), and restored with `/resume`.
  - **R24.12.4 — Input behaves like a terminal.** ↑/↓ recall earlier input; a paste goes where
    the user is typing and is visible; replies render Markdown; a clipped tool call opens in
    full on click (R24.8.4); `x3` is a message and `/x3` the command.
  - **R24.12.5 — Chat stays on a model that exists.** A client's own model (`mcp://`) exists
    only while that client is connected. When it goes, chat moves to the most recent model ahma
    runs itself (`.ahma/session.toml` `recent`) — or to none, with a pointer to `/connect` — and
    says so; when the client returns and the user has not chosen another model meanwhile, chat
    moves back, also said. Local model servers are looked for again every 30 s while idle.
  - **R24.12.6 — Two levels of explanation.** `/intro` (alias `/getting-started`) shows ahma in
    one screen — one line per topic — and Enter opens a topic's second level. It opens by
    itself once, on the first run (marker `~/.ahma/intro-shown`). It names only commands that
    exist (tested against the command list).
  - **R24.12.7 — Every setting has a place in `/settings`.** Besides the editable tables, the
    panel shows what this folder is trusted with and has been allowed (trust, always-allowed
    tools, folders granted outside it, web allow/deny lists) and which model chat uses. Trust
    and the folder's tool grants change there only on a confirming second keypress, through the
    same audited ledger path as the gates (R-PERM.2.1), and like a save they are recorded under
    the session's surface (root R-GUI.7); everything else in that category names
    the command that changes it. `/settings <words>` jumps to the first matching row. Ahma's
    own window draws the same rows from data, with fewer of them to change (root R-GUI.18).
  - **R24.12.8 — A small model starts with the core tools and asks for more.** Every tool
    schema is prompt the model re-reads on every turn. When the small-model harness is on
    (always, for a model on this machine), the agent offers the core tools — read, list,
    search, write, edit, patch, run a command, await/status/cancel, todo — plus `more_tools`,
    which lists the other groups (one per bundle, `web`, `logs`, `sandbox`, `edit`, `project`,
    one per MCP server) and opens one from the next request on. Opened groups stay open for
    that folder while the process runs. Opening a group is not a permission: every tool still
    goes through approval. A tool that exists but was not offered is refused with the group
    that holds it, never run. The reading line names what is offered (`tools: core + git`); a
    cloud model is offered everything. `more_tools` exists only inside ahma's own agent loop —
    it is never listed to MCP clients.
  - **R24.13 — `/setup` is the guided settings view** (root SPEC R-SETUP.4). It is a full-window overlay opened by `/setup` or by `ahma setup` in a terminal. It covers the whole window, so no key of the panels underneath shows beside its own. It opens on the first proposed change, asked as a question with why, its benefit and its risk (a one-sentence introduction above it until the first answer); `Space` shows the exact change, its undo and who found it. `y` and `n` answer it and show the next, nothing is written before the last answer, one result screen then lists what was applied, failed, declined and refused, and a key leaves (`ahma setup` exits with it; typed `/setup` only closes the view). A no from ahma's own detectors is remembered per folder; `r` asks again. `d` opens the reference (Install, Settings, Allow & deny) and `p` returns to the proposals. A high-risk item needs a second `y`; there is no apply-all. `t` (or `/setup <words>`) hands the sentence to the chat model, which can only propose changes as data in an `ahma-proposal` block that is validated before it appears. `/connect` is the model wizard.
  - **R24.15 — There is always somewhere to type.** A window whose first screen had no visible
    place to type made talking to ahma something to find out about (`i`, or `/chat`), and made
    every letter a command.
    - **R24.15.1 — The message box is on the main screen in every state**, under the work view
      and whatever panes are open, and under a zoomed pane. The keyboard starts in it. Empty, it
      says what it is for and names the keys that start something else (`/`, `?`, `!`, `#`).
    - **R24.15.2 — What is sent is shown.** Sending a message, or running a command whose answer
      is written to the conversation, opens the conversation, and so does a warning ahma
      writes there at startup. Before, a command run from the first screen answered into a
      pane that was not on screen.
    - **R24.15.3 — Only the human moves the keyboard out of the box.** Esc on an empty box with
      no reply coming moves to the work list, and Esc or Tab comes back, with the conversation
      open or closed. The startup auto-open (R24.2) opens a section and leaves the keyboard
      where it is. Having the keyboard says nothing about which window was chosen: a click on
      a window's header chats with that window, and closes it only when it is the one already
      being chatted with. Closing the conversation (`/chat`) hides the transcript, not the box, and
      leaves the keyboard in it.
    - **R24.15.5 — Paging keys scroll what is on screen.** PgUp and PgDn page the pane the pointer
      is over, else the pane with the keyboard. The message box stands for the conversation; with
      no conversation open they page the work view. A zoomed pane is the only one shown, so they
      page it wherever the pointer was left. They never scroll a pane that is not shown.
    - **R24.15.4 — A key shown is a key that works where it is shown.** A hint on screen names
      a key only where pressing it does what the hint says with the keyboard where it is. What
      the work list offers is named by its command (R24.15.7), which works with the keyboard in
      the box or in the list (R24.15.8).
    - **R24.15.6 — A key acts when it goes down.** A terminal that reports a key coming up
      (Windows always does) reports one tap as two events. Only the press, and a repeat while
      it is held, is a key: a release types nothing and answers nothing. Read as a second
      press, the release of one `a` would be the second `a` that saves "always allow"
      (R24.10.4).
    - **R24.15.7 — What the work list does has a command.** `/projects [all|here]` shows this
      project's work or every project's, `/cancel [op_id]` cancels a running command,
      `/pin [op_id]` pins or unpins one, and `/access [op_id]` asks again for the access a
      denied one needed. With an id they act on the operation named, wherever it runs; without
      one, on the selected operation. One that did something says so in a line under the box;
      one that could not says why in the conversation (no such operation, not running, not
      denied), and never does nothing. These were the letters `f`, `c`, `p` and `a` of the
      work list until R24.15.8.
    - **R24.15.8 — In the work list and the log pane, a letter is the start of a message.** Neither
      has letter keys. A character typed while one of them has the keyboard, with AltGr or without (R24.15.10), moves the keyboard to the box
      and is typed there as the box takes it (on an empty box `/` opens the commands and `?`
      the help), so nothing typed on the first screen does anything the box would not do. The list is moved in with keys that are not text (↑ ↓, Home, End, PgUp, PgDn,
      Enter, Space, Tab, Esc), acted on with the commands of R24.15.7 or the pointer, and left
      with Ctrl-C or `/quit`. This retires `q`, `i`, `?`, `j`, `k`, `g`, `G`, `f`, `c`, `p`
      and `a` there: each made a word typed a moment after the keyboard moved quit ahma, cancel
      a command or hide the conversation. An open question keeps its own keys (R24.10) while
      the box is empty; with a draft in the box they are the draft's next letters, in the list
      as in the box. A full-screen detail view keeps its keys, and names them. The log pane is scrolled with ↑ ↓,
      Home, End, PgUp and PgDn, zoomed with Enter, and left with Tab or Esc. Its letters went
      the same way as the list's, once what they did had commands (R24.15.9): `q` (`/quit`),
      `i` (`/chat`), `?` (`/help`), `w`, `l` and `/` (`/log wrap`, `/log files`,
      `/log filter`), `z` (Enter), and `j`, `k`, `g`, `G` (the arrows, Home and End). The
      filter typed into the pane after `/` went with them: a filter is set with
      `/log filter [text]`, and the pane shows which is set.
    - **R24.15.9 — What the log pane's keys do has a command.** `/log wrap` wraps long lines or
      cuts them at the edge, `/log files` opens the list of log files to switch to, and
      `/log filter [text]` shows only the lines that have the text, or every line when no text
      is given. They work from the box, with the pane open or not; a filter that is set opens
      the pane, since its effect is otherwise not seen. Each says what it did in a line under
      the box. These were the pane's `w`, `l` and `/` until R24.15.8. Its `a`, which approved reading a log
      file through a link, is gone, and the pane has no key that approves. A log that is a
      link to a file outside the scope is a question, "Read this log file?", over the panes
      like every other (R24.10): it names the link and the file it points at, and says that
      a yes is saved for this folder in `~/.ahma/settings.toml`. It is raised by what the
      human does, choosing that log in the list or opening the pane on it, and never by the
      list of logs arriving. Only `y` reads the file, and not in the question's first moment
      (root R-PERM.3.5); `n`, Enter and Esc leave it blocked at once, and a no is not asked
      again until the human chooses that log again. A yes is for the file the question
      named: the link is resolved again at the answer, and a question whose log is gone or
      whose link now points elsewhere is taken back. The answer is a key pressed by a person
      at the terminal (root R9.2), so it has no command, and a session that may not save an
      answer (a browser tab, root R-GUI.9) is not asked. In place of a blocked log the pane
      says where to be asked.
    - **R24.15.10 — A character typed with AltGr is a character.** The Windows console reports a
      character typed with AltGr (`@`, `{`, `[`, `]`, `}`, `\`, `|`, `~`, `€` on a Nordic or German
      layout) as Ctrl and Alt held with that character, because Windows makes AltGr out of the two.
      Read as a chord it was typed nowhere, the message box included. On Windows, wherever text is
      taken (the message box, the work list and the log pane of R24.15.8, the command navigator and
      a picker's filter), Ctrl+Alt with a printable character is that character, with Shift as it
      was pressed. The console does not say which it was, so Ctrl and Alt held by hand type the
      key's character there too, and the box's own Ctrl+Alt keys (start and end of the line, top
      and bottom of the text) give way to it. On every other terminal AltGr text arrives with no
      modifier and Ctrl+Alt with a character stays a chord. A question is answered by a key pressed
      alone (R24.10): a character typed with AltGr answers none, since the console reports AltGr
      with a key the layout gives no character as that key's letter. This rule comes from how the
      console's key records are read; it has not been checked on a Windows console.
  - **R24.16 — Files: the workspace's folders and documents, read through the worker.**
    `/files [folder]` opens a view over the whole screen, on the session's workspace or on a
    folder below it. It shows one folder at a time, folders first: a folder's name ends in
    `/`, and a file has its size beside it. ↑ and ↓, PgUp and PgDn, Home and End, and the
    wheel move the highlight; Enter or → lists the highlighted folder or opens the
    highlighted document; ← or Backspace leaves a document, or goes up one folder; Esc
    leaves a document, and on a folder closes the view. A document whose name ends in `.md`
    or `.markdown` is drawn as Markdown, by the renderer the conversation uses, and any
    other text as it is written; the same keys scroll it. The bottom row names the keys that
    work where the view is (R24.15.4). None is a letter (R24.15.8), and nothing typed while
    the view is open reaches the message box.
    - **R24.16.1 — The terminal reads nothing itself.** Every folder and every document
      **must** be asked of the session's MCP worker, with `files_list` and `files_read` rooted
      at the workspace (root R26.7), in the session `/run` uses (R25). What the worker will
      not return (a hidden file, one `.gitignore` leaves out, a file over 1 MiB, a binary
      file, a path team policy forbids) is shown as the worker's own sentence where the
      content would be. A session that cannot reach its worker says so and shows nothing:
      there is **no** fallback to reading the disk.
    - **R24.16.2 — The view cannot leave the workspace.** Where the view is, is the folder
      names walked down from the workspace. Going up removes the last one, and at the
      workspace does nothing and asks for nothing. `/files <folder>` naming `..`, an absolute
      path or a drive opens nothing and says the folder is not inside the workspace. The
      worker checks every path again, with links followed (root R26.7).
    - **R24.16.3 — An answer is taken only by the request still waited for.** The answer to
      a request the human has moved on from (they went up, opened something else, or closed
      the view) **must** be dropped. It never replaces what is on screen.
    - **R24.16.4 — What a file holds is text on the screen and nothing more.** A document,
      a file's name and a refusal are not ahma's words. A control character in one **must
      not** reach the terminal as a control character: a tab is drawn as spaces, and any
      other, or a character that reorders the text around it (a bidirectional override or
      isolate), as `U+FFFD`.
    - **R24.16.5 — It is not part of the conversation.** A read made for the view adds no
      entry to the conversation and is shown to no model, and the worker records no read for
      it (root R26.7), so opening a file here does not let a model edit it unseen (root R26.1).
    - **R24.16.6 — Where the files are a panel, the command says where.** A browser tab and
      ahma's own window show the workspace's files in the page's Files panel (root R-GUI.15).
      `/files` typed there opens nothing; it is answered with where the panel is (root
      R-GUI.9).
  - **R24.17 — `@` names a file in a message.** Typing `@` in the message box where a word
    starts opens a list of the workspace's files over the screen. What is typed next is
    shown in the list's own line and narrows it; ↑ and ↓ move the highlight and wrap; Enter
    or Tab puts the highlighted file's path in the message; Esc closes the list. These are
    the command navigator's keys, and the list's bottom edge names them (R24.15.4). The
    box's own line says `@` is there. A browser tab and ahma's own window have the same
    list in the page's message box, by these rules; root R-GUI.17 says what being a page
    changes.
    - **R24.17.1 — Found by the worker.** The files **must** be asked of the session's MCP
      worker, with `files_list` and a `query`, rooted at the workspace (root R26.7), in the
      session `/run` uses (R25). R24.16.1 applies as it stands: a hidden file, one
      `.gitignore` leaves out and one team policy forbids are never listed, a session that
      cannot reach its worker says so in the list, and nothing falls back to reading the
      disk. At most 50 files are listed, a match in the file's own name first, and the list
      says when more matched.
    - **R24.17.2 — Only a typed `@`, and only where a word starts.** The list opens when `@`
      is typed at the start of a line or after white space. An `@` after any other character
      (`bob@example.com`) is a character. Pasted text never opens it, and nothing typed in
      the command navigator does. The name has no white space: a space ends it.
    - **R24.17.3 — What is chosen is text.** Choosing a file puts its path below the
      workspace in the message, in place of the `@` and what was typed after it, with one
      space after it. The path has `/` between its parts on every operating system, and is
      written between backticks when it holds white space. Nothing is read and nothing is
      attached: the message sent is the text in the box (R24.15.2), and a model that wants
      the file reads it with its own tools, which is the read root R26.1 asks for. A file
      whose name holds a control character, or one that reorders the text around it
      (R24.16.4), is not listed: what goes in the box is what the row showed.
    - **R24.17.4 — Nothing typed is lost, and Enter never sends half a name.** Esc, a space
      and a paste close the list and leave `@` and what followed it in the message as text;
      Backspace over the `@` closes it and leaves the box as it was. While a search is on
      its way and no file is listed, Enter and Tab do nothing. When there is nothing to
      choose (no file matches, or the worker refused), Enter sends the message as typed.
    - **R24.17.5 — One search at a time, and a row always matches what is typed.** While a
      search is on its way no other is made; when it answers, what is typed then is asked
      for if it has changed. The rows listed are the files last found whose path has what is
      typed now, so a row never shows a file that does not match. An answer to anything but
      the search on its way is dropped (R24.16.3), and when an answer replaces the list the
      highlight stays on the same file if it is still listed.
  - **R24.14 — Only a typed `!` runs outside the sandbox.** The host shell runs exactly one
    kind of command: one the human typed after `!` (R-HUB.9), in a terminal or in ahma's own
    window (root SPEC R-DESK.4), never in a browser session (R-GUI.9). Everything else the TUI starts
    runs as an agent command does. A `#goal` shell step is model-written, so it **must** run
    as `run_terminal_command` in the TUI's MCP session (R25), inside the session's sandbox,
    with no fallback to the host shell when that session cannot be reached: the step fails
    and the rest of the plan is cancelled. A step whose command is still running when the
    tool replies follows the operation it started and ends when that operation ends. A card
    that mirrors an operation something else started is shown and may be cancelled, but is
    **never** run by the TUI, whatever its status: the step queue starts only plan steps that
    have not started.

### R-UI: One session, one controller, any surface

`ahma tui` is one surface over a session; the same session can have another (root SPEC R-GUI). What that
takes is a seam, and these rules keep it.

- **R-UI.1 — A session knows nothing of its surface.** `Session` holds the state of one human's view
  of ahma and the connections that feed it (the hub, the MCP server, local tasks, ticks). It names no
  terminal or browser type. A surface implements `Frontend`: it waits for its own raw input, decodes it,
  applies it to the session, and presents the state. `run_session` is the one loop that joins them — the
  same ordering, drain bound and tick for every surface — so surfaces differ in what they draw and read,
  not in how a session behaves.
- **R-UI.2 — The rules live once, in the controller.** Whether an answer is taken — that the question
  named is the one on screen, that it was shown and read before a granting answer counts (R-PERM.3.5),
  that a saving answer waited for the exact line it writes (R-PERM.2), that a session may give it at all
  (root R-GUI.9) — is decided by `controller::answer_*` and nowhere else. A surface's key handler decodes
  a key into an `Intent` and calls the controller; it does not repeat a rule. A rule that binds one surface
  binds all of them.
- **R-UI.3 — An intent names its target.** An `Intent` carries a decision id, an operation, a section
  key — never a position or a selection — so it means the same thing whichever surface sent it and
  whatever that surface had selected, and a question that has gone is `Stale`, not applied to its
  successor. A `Report` tells the session what a surface showed; it is a fact the rules depend on, not a
  request, and a report about another question unlocks nothing.
- **R-UI.4 — Capabilities say what a session may do.** `Capabilities` are enforced where text is parsed
  (`submit_text`, `dispatch_nav_command`), not by what a surface offers: a `!` or a `/setup` typed into
  chat reaches the same parser. The terminal has every capability; a restricted session has the commands
  it is named for and no more, so a command added later is refused until it is opened. What a surface
  can draw is a capability of its own (`terminal_views`), apart from what it may save
  (`persistent_answers`): the folder-trust question, the first-run tour and a blocked log's question
  are drawn only by the terminal, and each saves its answer, so a session gets them only
  when its surface has both (`Capabilities::asks_in_terminal_views`). The model wizard (`/connect`) is
  not one of these: its two steps are pickers, a dialog any surface draws from data
  (`controller::Dialog::Connect`), so a session with no model is opened onto it wherever it runs
  `/connect`, and one that does not run it is told where it is run (`ahma tui` or `ahma desktop`).
  Closing the wizard, by Esc or by a surface closing its dialog, forgets the provider it was
  connecting. A session is never put in a state its surface cannot show.
- **R-UI.5 — Attendance.** A session subscribes to the hub only while a human is attached and leaves when
  they are not (root R-PERM.3.6, R-GUI.8); `Session::set_attended` is the one place that happens.
- **R-UI.7 — One command table.** Every slash command a surface advertises is one row of
  `commands::COMMANDS`: its usage (what is typed, and its arguments as a human reads them), a title for
  a menu, one line about it, a category, and an authority class. The class is the most that running the
  command can do, least first: `Shows` (changes nothing), `Session` (changes this session only),
  `Workspace` (a tool call, a model turn or a file, inside the session's workspace and sandbox),
  `Answers` (answers an approval question), `Saves` (writes the human's settings, configuration or
  profiles, which outlive the session), `Host` (starts a program outside the sandbox). Choosing a model
  or a provider is `Session`: the choice is used by this session, and whether it is also remembered in
  the human's settings is the surface's `persistent_answers` (R-UI.4), as it is for an approval's
  answer. The terminal's navigator and the page's `/` menu read this table, and each surface's help is
  held to it by a test, so a command cannot be listed, described or classed in two places that drift. The table describes and `Capabilities` enforces
  (R-UI.4): each restricted surface has a test that holds its allow-list to the classes, so that no
  command above `Workspace` runs there, and every command at or below it that is refused there is named
  with its reason.
- **R-UI.6 — A chat entry keeps its id while it exists**, and an id is never reused, so a surface can tell
  an entry that changed from one that moved.
- **R-UI.8 — Who a message goes to is named, and choosing it is not a toggle.** A session's messages go
  to ahma, or to the one window it was pointed at. `Intent::ChatWith` names that window (R-UI.3) and
  means "point at it": sent for the window already chosen it changes nothing, so a double click, or the
  same request from a second tab, cannot leave the human talking to something they did not choose.
  `Intent::ChatWithAhma` is the way back, and it too changes nothing when chat is already ahma's. Neither
  is taken while a reply is coming: the reply streams into the conversation on screen, and moving would
  pour one window's answer into another's. The session answers `TurnRunning`, and the surface says so where the
  human asked. A surface shows who the next message goes to beside where it is typed, by the name its
  work list gives that window, with the way back next to it. That name is one function
  (`work_view::SectionHeader::title`): the terminal's list, its message box and the page all call it, so
  two windows of one client are told apart everywhere and no surface calls one window two things. A
  session's own work is in a section named for where the human is (`work_view::own_section_name`):
  *this terminal (you)* in `ahma tui`, *this page (you)* in a browser tab, *this window (you)* in ahma's
  window. Another session's section is named for where *its* human is
  (`work_view::other_session_name`): *terminal (pid N)*, *window (pid N)* or *page (pid N)*, from the
  surface the session said it is when it registered with the hub (`hub::Surface::session_label`, sent
  as the registration's label). A session from a build that does not say is named as a terminal, and
  a browser tab registers nothing with the hub today, so no *page* section is listed yet. The
  terminal's own keys still open and close a window's chat with one key (R24); they do not go through
  `Intent::ChatWith`.
- **R-UI.9 — Asking about an operation names it, and asks ahma.** `Intent::AskAbout` names the operation
  by its instance and id (R-UI.3, R24.10.6): ids are unique only per instance, so an id alone can ask
  about another window's command. The question carries what ahma knows of that operation (its tool,
  status, arguments, alerts and the tail of its output) and goes to ahma, not to a window: chat is
  pointed back at ahma first, so the answer is read where the next message will go. What is written to
  the conversation names the operation by its title as well as its id. It is not taken while a reply
  is coming (`TurnRunning`), and an operation that is no longer listed is answered `Nothing`.
- **R-UI.10 — A command that saves says whether it did.** A command that writes a file a later
  session reads says so only when the file was written. `/mcp add` and `/mcp remove` write
  `.ahma/mcp-clients.toml` in the folder the servers were read from: when that cannot be
  written the reply says the change is in use for this session and was not saved, with why (it
  used to say "Added" or "Removed" over a file that had not changed). `/mcp remove` of a name
  that is no server says so and names the ones there are, and writes nothing. A server that
  an editor's own MCP configuration names is merged in each time the list is loaded, so
  removing it lasts for the session: the reply says that, and to remove it there.
- **R-UI.11 — What a session keeps for a folder is kept in that folder.** A session is for
  one workspace (`AppState::workspace`): the path a surface was opened with, else the
  directory it was started in. What it keeps for that workspace is read from and written to
  the workspace's `.ahma/`: the session file (`session.toml`: the model in use, the recent
  models, whether MCP is on, the active profile), agent profiles (`agent-profiles.toml`:
  `/agent list|save|load|delete` and `--profile`), the project's prompts (`prompts.toml`), an
  active profile's turn log (`conversations/`) and `/export markdown` (`exports/`). Those last
  two hold conversations: only the user may read them, and git ignores them (root R-LOG.13). Never the
  process's current directory. The two differ whenever a surface is opened for a folder it was not
  started in: `ahma tui <path>`, `ahma web <path>`, `ahma desktop <path>`, and every surface
  an agent opens (root R-PROC.7), which starts in the hub's runtime directory (root
  R-HUB.12). Read from the current directory, the model chosen in one workspace was the
  model of every other window an agent opened, and a workspace's own profiles were not
  found. `AppState::workspace_dir` is the one place the folder comes from. A session with no
  workspace has no such files: a command that needs one says so, and nothing is written.
  **The MCP server list (`mcp-clients.toml`, R-UI.10) is not among them yet**, and is still
  read from the directory the process started in. A listed stdio server is started when the
  session starts, outside the sandbox and before any question is asked, and an agent can
  open a surface for a folder without a human step (root R-PROC.7): reading the folder's own
  list would let a file in a repository start a program. Until that is decided, a surface
  opened for another folder does not see that folder's servers, and an external stdio server
  it starts is told the starting directory as its root.

### R25: Tool-call session reuse (TUI chat)

Chat tool calls from `ahma tui` **must** reuse a single negotiated MCP session rather than
performing a full `initialize`/`roots/list` handshake and spawning a fresh bridge subprocess
per call. The session id established by a tool call's `get_or_create_session` **must** be fed
back into `state.session_id` so every later tool call in the turn — and across turns — reuses
it instead of racing the bridge's session limit.
When the bridge no longer knows the session (HTTP 404, as MCP Streamable HTTP specifies; 403
from an older bridge), the call **must** drop it, negotiate a new one, feed that back the same
way, and retry once. The decision reads the error's kind
(`ahma_core::agent::ToolCallError::is_session_gone`), never its text: matching "HTTP 403" in
the message kept working for years after the bridge moved to 404, and never fired again.

## 4. Non-Functional Requirements

- **Resource Usage**: Must remain idle (low CPU) when no active rendering or updates are happening.
- **Terminal Recovery**: Must reliably restore terminal raw mode and clear alternate screens on exit, even upon panic.

## 5. Out of Scope

- Implementing the LLM or MCP protocol directly (delegated to the HTTP bridge or stdio endpoints).
