# ahma in the browser (`ahma web`)

> **Experimental** (introduced as `ahma gui`; renamed `ahma web` when it started returning to
> the prompt). Behaviour and flags may change.

`ahma web` shows what `ahma tui` shows — every editor session's work, hooked shell commands, a
chat with your model, and the permission questions — in a browser tab. It runs the same session
and the same rules as the terminal UI; only how a screen is drawn and how an answer arrives
differ.

## Why

A terminal is the right place for ahma's controls, but a browser window is often the one already
open beside your editor. A web page is also a larger attack surface than a terminal: anything on
your machine can try to talk to a local port, and a page you visit can try to talk to
`localhost`. So it is built around that: it listens on this machine only, it needs a single-use
code only the person who started it was given, it refuses requests that did not come from its
own page, it stops by itself when no tab is using it, and it is given less authority than the
terminal (see [What it will not do](#what-it-will-not-do)).

## Quickstart

```bash
# In your project root: start ahma for this directory, open your browser, return to the prompt
ahma web

# Print the address and the code only; type the code instead of pasting it
ahma web --no-open --no-copy

# Stay attached to this terminal, on a fixed port, for an SSH port-forward
ahma web --port 8765 --no-open --foreground
```

`ahma web` makes sure the per-user hub is running, starts its server in the background, opens
your browser and returns to the prompt. The terminal shows the address and a **pairing code**,
and the code is also **copied to your clipboard**: paste it into the page (⌘V or Ctrl+V) and the
tab pairs on its own. The chat then talks to an ahma session scoped to the directory you started
it in.

The code works once and for two minutes. Once used, it is cleared from the clipboard (unless you
have copied something else since). A reload, or another tab, means running `ahma web` again:
each run is its own server with its own code.

The server stops by itself a minute after its last tab closes (`--idle-timeout`), or a minute
after it started if no tab ever paired. Stopping closes its session, so the hub ends that
session's worker too.

To use it from another machine, forward the port over SSH
(`ssh -L 8765:127.0.0.1:8765 host`), run `ahma web --port 8765 --no-open --foreground` there,
and open `http://127.0.0.1:8765/` locally. There is no option to listen on another address.

**From an agent** (`/ahma web`), on macOS: the agent calls ahma's `ahma_command` tool and ahma
runs `ahma web` for the workspace itself, outside the sandbox, which cannot reach the hub. The
agent is told only that the page opened and the code is on your clipboard, never the address or
the code, and macOS's sandbox keeps every command from the clipboard. On Linux and Windows a
sandboxed command could read the clipboard, so an agent asks you to run `ahma web` instead
(SPEC R-PROC.7).

## What you see

The tab's icon is the ahma head, so the tab is easy to find among others.

- **Header**: connection, sync or async mode, sandbox state.
- **Work**: one section per client session, as in the terminal; open one to see its commands and
  their live output, cancel one, or ask for the question about a denied one again. *Ask about
  this* on a command asks ahma, in the chat, what it did and how it went: the question carries
  the command, its status and the end of its output.
- **Tools**: what ahma can call, under the work list. Closed, it says in one line whether the
  model is given ahma's tools, how many there are and how many MCP servers are on. Open, it
  lists ahma's own tools and each external MCP server you have configured, with the tools found
  on it; type in its filter to find a tool by name or description. It shows a server's host or
  program name and never its full address or command line, which can hold a key. It is a view
  of what this session last found. Type `/mcp refresh` to ask the servers again: a server that
  was not running when the session started is started and listed. Adding or removing a server
  is done in `ahma tui` (`/mcp add`, `/mcp remove`), and the panel shows that change once
  `ahma web` is started again.
  A tool marked *always allowed here* is one ahma no longer asks about in this folder: you
  answered "always allow" for it, or you trusted the folder and the tool stays inside it. One
  marked *not allowed by policy* is forbidden by your team's policy, whatever was saved. Type
  `always allowed` in the filter to list them. The marks are what the session last read (they
  follow an answer you save, and are read again with each message you send and by `/tools`,
  which prints the same list in the conversation); to take an answer
  back, use `ahma permissions revoke tool <name>` (see [permissions](permissions.md)). A tool
  with no mark makes no promise either way. The marks are for the folder this session was
  started in: a window working in another folder keeps its own saved answers, and an "always
  allow" you give it is saved for that folder and is not shown here.
  Its last group is your Agent Skills, each shown as the line that runs it (`/skill <name>`)
  with what it is for. Typing `/<name>` runs it too. Skills are read when the page's session starts; type `/skills` to read
  them again after adding one.
- **Files**: this workspace's files, under Tools. Open it to list the workspace's top folder.
  Click a folder to go into it, and a place in the line above the list (*Workspace / docs*) to
  go back up. Click a file to read it in the panel: Markdown is drawn with headings, lists,
  code and tables, as a reply is, and any other text file is shown as text. *Back to the
  folder* (or Esc) returns to the list. *Filter* narrows the list to names that have what you
  type. *Reload* asks for the folder again; the list does not follow the disk by itself.
  It is a view: nothing in it changes a file, and opening a file shows it to you, not to the
  model. Hidden files and anything `.gitignore` leaves out are not listed and cannot be
  opened. A file over 1 MiB, or one that is not text, is not shown, and the panel says so; a
  folder lists its first 2000 entries and says when there are more. The files are read by
  ahma's sandboxed worker, not by the page's server ([file tools](file-tools.md#what-ahmas-own-surfaces-read-for-a-person)).
  What you have open is this tab's alone, and a reload starts at the workspace again.
- **Chat**: with ahma, or with one window's model; stop a running reply. Type `@` in the
  message box to name a file ([below](#naming-a-file-with-)). Above the message box
  the page says who the next message goes to: **To ahma** until you press *Chat with this
  window* in the work list, then that window by the name the list gives it, with *Talk to ahma
  instead* beside it. The page's own work (a tool the chat ran, a `/run`) is in the section
  named **this page (you)**; in ahma's window it is **this window (you)**. Another ahma session
  on this machine is listed for what it is: *terminal (pid N)* for `ahma tui`, *window (pid N)* for
  `ahma desktop`. (A session from an older ahma is listed as a terminal; another browser tab's
  session is not listed.) Each keeps its own conversation. Who you are talking to does not change
  while a reply is coming; the page says so if you ask. A reply's Markdown is drawn as headings,
  lists, quotes, code and tables; a table wider than the conversation scrolls sideways in its
  own box. Text the writer struck out (`~~like this~~`) is shown with a line through it.
- **Log**: the ahma log.
- **Permission questions**: sandbox grants, web egress and tool approvals, pinned where they
  cannot be missed. Deny is always available and acts at once. An answer that grants becomes
  available a moment after the question has actually been on screen in a focused tab, so a
  keystroke meant for something else cannot grant it.
- **Web links a hooked command was refused** (`gh pr view --web` run by Claude Code): the same
  question the terminal UI shows, with the same rows in the same order (this site in this repo
  first), answered with deny or "this site, this session"; the saved answers are shown disabled,
  each naming the `ahma permissions grant open-url … --workspace '<repo>'` or `--all-repos` line
  that gives it ([open-links.md](open-links.md)).

Type `/` in the message box to list the slash commands, or press **Commands** beside it. The
list is grouped (Conversation, Model, Tools, Work, Agents, ahma, Help) and shows each command by
name with what you would type. Typing narrows the list, ↑ and ↓ move, Enter or Tab puts the
highlighted command in the box, and Esc closes the list. Opened with the button, choosing a
command that needs nothing more runs it at once and leaves a message you are writing alone; one
that needs an argument, such as `/run`, is put in the box for you to finish. Because a choice
there runs, nothing is highlighted until you press ↑ or ↓ or click a row, Enter runs only a row
you moved to, and Tab chooses nothing. Every
command the terminal UI has is listed; one a browser session does not run (see below) is shown
greyed, with why and where to run it instead, so the list also tells you what exists. The
terminal UI is where settings, setup and the doctor's fixes are used.

Five commands open a dialog over the page. Esc, Close or a click outside closes it, and a
permission question stays above it, answerable.

| Command | Dialog |
|---|---|
| `/help` | The page's own controls and the commands that run here. |
| `/intro` | ahma in one screen, written for the page. |
| `/scope` | What the sandbox allows: every writable and readable folder in full, your grants, where the scope came from. |
| `/model` | The models to choose from, the one in use marked. Click one, or move with ↑ ↓ and press Enter. |
| `/provider` | Where models come from; choosing one lists its models next. |

What the work list's buttons do can also be typed: `/projects [all|here]` is the project filter,
`/cancel <op_id>` is a running command's Cancel, and `/access <op_id>` is **Ask again** on a
command that was denied access.

### Naming a file with `@`

Type `@` in the message box where a word starts (at the start of a line, or after a space) and
a list of this workspace's files opens above the box. What you type next narrows it: any part
of the path will do, in any case. The list names its keys on its bottom edge.

| Key | What it does |
|-----|--------------|
| `↑` / `↓` | Move the highlight |
| `Enter` or `Tab`, or a click on a row | Put that file's path in the message |
| `Esc` | Close the list |

It is the terminal's list ([Naming a file with `@`](tui.md#naming-a-file-with-)), with the same
rules. What goes in the message is the file's path below the workspace, as text, with `/`
between its parts, and between backticks when it has a space in it. Nothing is read and nothing
is attached: the model reads the file with its own tools when it needs it. An `@` after another
character (`bob@example.com`) is just a character, and pasted text never opens the list. The
files are found by ahma's sandboxed worker, not by the page's server, so hidden files, what
`.gitignore` leaves out and what team policy forbids are never listed; at most 50 files are
listed, a match in the file's own name first, and the list says when more matched. While a
search is on its way and nothing is listed yet, `Enter` waits; when nothing matches, `Enter`
sends the message as you typed it. A file whose name holds a control character or an invisible
one is not listed: type its path by hand.

On the page what you type stays in the message box. So the list also closes, and leaves your
text as it is, when you type a space, paste, click elsewhere or move the cursor out of the
name. It does not open again for that `@`: type another one.

## What it will not do

The terminal runs as you, outside the sandbox. A browser tab is reached over a socket, so it is
trusted with less. ([`ahma desktop`](desktop.md)'s own window is not a browser tab, and runs
some of what follows: see that page.) A browser session cannot:

- run a command in the host shell (`!`, `/mcp add stdio`);
- give an answer that is saved to settings or outlives the session (`always`, a lease,
  always-allow for a tool);
- change a setting or apply a proposal, or run a slash command that is not on its allow-list.
  A model chosen with `/model` is used in this workspace; `~/.ahma/settings.toml` is not
  changed, so the terminal UI and your editors keep the model you set there.

`/mcp refresh` is the one command here that starts programs outside the sandbox. It starts
again the stdio MCP servers you have already configured, which are the ones a session starts
when it begins. It takes no argument, so it cannot name a new program; `/mcp add stdio`, which
can, stays in the terminal.

Each is refused by the controller where the text is parsed, not by hiding a button, and the
refusal says why that command is not run here and to use `ahma tui`. `/tasks`, `/chat` and
`/log` only move the terminal's panes; the page shows the work list, the conversation and the
log at once, so they answer with where each is, and so do `/mcp list`, whose servers are in
the Tools panel, and `/files`, whose files are in the Files panel. A command that only reads
something the page does not show yet (`/agent list`) is told that, not that it would change
something, and a command ahma does not know is called unknown. An Agent Skill runs here by its name, as `/<name>` or `/skill <name>`, as in
the terminal. A command of the same name is still the command: a skill named `setup` does not
make `/setup` run here.

Decisions made in the browser are recorded in the audit log under the surface `web` (records
written before the rename say `gui`, and are read as `web`).

## Security model

| Layer | What it does |
|---|---|
| Listener | `127.0.0.1` and `[::1]` only; a peer that is not loopback is refused. |
| Pairing | An 8-character code, single use, good for two minutes, retired after 5 wrong tries. It is shown on the controlling terminal and, unless `--no-copy`, put on the clipboard; never in a URL, argv, an environment variable or a file. A per-tab token is held in page memory only. |
| Clipboard | Other programs of yours can read the clipboard, so: ahma's macOS sandbox denies the pasteboard to every command it runs; the code is cleared from the clipboard once used and when the server stops; and if the code is used a second time — someone else got it first — every tab is disconnected and the server stops. On Linux and Windows, ahma's sandbox cannot keep a command from the clipboard: use `--no-copy` where that matters. |
| Lifetime | In the background, 15 wrong codes or an expired code stop the server (nobody is there to unlock it); with `--foreground`, Enter at the terminal unlocks and a new code is shown there. The server stops after `--idle-timeout` seconds with no tab connected. |
| Request guard | `Host` must be one of the server's own names (defeats DNS rebinding); `Origin` must equal the request's own origin; `Sec-Fetch-Site` must be `same-origin` or `none`. No CORS headers. |
| Page policy | CSP `default-src 'none'` with only `'self'` sources, Trusted Types required, `nosniff`, `no-referrer`, `no-store`. |
| Content | Markdown is parsed in the server into data, never HTML; control and bidirectional-override characters are escaped; links are not followed and images are not fetched. |
| Page code | First-party TypeScript with no runtime dependencies; the compiled files are committed and embedded in the binary. |
| Subscription | The page counts as an attached approval surface only while a paired tab is open. |

The browser, and any extension in it that can inject into the page, are inside what is trusted.
Pair from a profile whose extensions you trust. Where the OS has no filesystem boundary yet
(Windows), nothing stops a sandboxed command from reading the hub's token; see
[docs/security-sandbox.md](security-sandbox.md).

## Command reference

| Flag | Meaning |
|---|---|
| `[PATH]` | Sandbox scope for the session (default: the current directory). The saved model and agent profiles are read from this folder's `.ahma/`. |
| `--port N` | Port on loopback. `0` (default) picks a free one. |
| `--no-open` | Do not open a browser. |
| `--no-copy` | Do not copy the pairing code to the clipboard; type it from the terminal. |
| `--foreground` | Stay attached to this terminal: stop on Ctrl-C, show a code for another tab here, unlock pairing with Enter. |
| `--idle-timeout SECONDS` | Stop after this long with no tab connected (default 60; `0` never). |
| `--connect URL` | Server to monitor, as for `ahma tui`; default is the per-user hub. |
| `--profile NAME` | Launch with a specific agent profile. |

`ahma web` needs a terminal or a clipboard to give you the code; `--foreground` needs a terminal.
`ahma gui` was this command's old name and now says so. The web-egress policy commands that
used to be `ahma web allow|deny|…` are `ahma egress …`.

## Building the page

Developers: the page's source and build steps are in `ahma_gui/web/`.

## See also

- [docs/desktop.md](desktop.md): the same page in a window of its own, with no pairing.
- [docs/tui.md](tui.md): the terminal UI, which has more commands and the saved answers.
- [docs/permissions.md](permissions.md): how a question is routed and answered.
- [docs/hub.md](hub.md): the per-user hub both surfaces attach to.
- [docs/security-sandbox.md](security-sandbox.md): the macOS clipboard denial (R6.2.15).
- SPEC: root `R-GUI`, `R-UI`, R6.2.15; `ahma_gui/SPEC.md`.
