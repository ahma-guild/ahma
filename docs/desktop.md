# ahma in a window (`ahma desktop`)

> **Experimental.** Behaviour and flags may change. macOS and Windows; elsewhere it opens
> [`ahma web`](web.md).

`ahma desktop` opens the same view as [`ahma web`](web.md) — every editor session's work, hooked
shell commands, a chat with your model for the current directory, and the permission
questions, a web link a hooked command was refused among them (deny or this site for this
session here; the lasting answers, this repo first, name their grant line, [open-links.md](open-links.md))
— in a window of its own instead of a browser tab.

## Why

A browser tab is shared with everything else in the browser: its extensions, its other tabs,
its history. A window of ahma's own has none of that, and because the window and the server are
one process there is no pairing code to hand over: nothing else can pair with it at all. It
uses the web engine that is part of the operating system (WKWebView on macOS, WebView2 on
Windows), so it adds no browser engine to ahma's download.

## Quickstart

```bash
# In your project root: open a window for this directory, and return to the prompt
ahma desktop

# Stay attached to this terminal until the window closes
ahma desktop --foreground
```

Close the window to stop it: the server and its hub session go with it.

On Linux, where the operating system has no web engine of its own (WebKitGTK is a library that
servers and many desktops lack), and on a Windows machine without the WebView2 runtime,
`ahma desktop` says so and runs `ahma web` instead.

**From an agent** (`/ahma desktop`), on macOS: the agent calls ahma's `ahma_command` tool and ahma
opens the window for the workspace itself, outside the sandbox. Elsewhere, where the fallback to
`ahma web` would put the pairing code on a clipboard a sandboxed command can read, the agent asks
you to run it (SPEC R-PROC.7). The window uses that workspace's saved model and agent profiles,
not another folder's.

## What the window may do that a browser tab may not

A browser tab is reached over a socket, so it is trusted with less than a terminal. The window
is yours as a terminal is: nothing else can connect to it. So it also runs:

| You type | What happens |
|---|---|
| `!command` | Runs `command` in your shell, **outside the sandbox**, in the session's folder. The conversation says what was started, and its output is in the work list, marked as run outside the sandbox. |
| `/sync`, `/async`, `/minimize on\|off` | Saved to `~/.ahma/settings.toml`. |
| `/provider add …`, `/provider numctx …` | Saved to your provider configuration. |
| `/agent list\|save\|load\|delete` | This workspace's agent profiles (`.ahma/agent-profiles.toml`). |
| `/mcp add http\|stdio …`, `/mcp remove …`, `/mcp on\|off` | Changes which MCP servers ahma uses. `/mcp add stdio` stores a program ahma will start. |
| `/log file <path>` | Starts a log monitor on that file. |

Only what you type in the window runs. Nothing an agent, a tool or a file sends is ever typed
there: it is shown as text.

Not in the window yet, each answered with why and with `ahma tui`:

- `/setup`, `/connect`, `/settings` and `/doctor fix`, which open a view or a question the page
  cannot show yet;
- `/files`, the terminal's view of the workspace's files, which the page has no panel for yet;
- an answer that is saved (`always`, a 24-hour lease, always-allow for a tool). The window
  offers deny, once and for this session, as a browser tab does. A model chosen with `/model`
  is used in this workspace and is not written to your settings.

On Linux, and wherever `ahma desktop` opens `ahma web` instead, the session is a browser
session and none of this applies.

## How it is kept safe

| Layer | What it does |
|---|---|
| Pairing | None is offered. The server mints the window's token before it opens and refuses every pairing code, so a process that finds the port gets nothing. |
| Token | Handed to the page by a script the engine runs before the page's own code, only on the server's own origin, as a frozen property. Never in a URL, argv, a file or the environment. |
| Navigation | The window stays on its own server. Any other address, and any request for a new window, opens in your default browser instead. Developer tools are off. |
| Who can type | Only the window. Its server accepts no pairing code, and what the page shows is never markup, so nothing an agent, a tool or a file sends can type a `!` there. |
| Everything else | As for `ahma web`: loopback listener, same-origin guard, fixed page policy, server-side Markdown. Decisions and settings changed are audited under the surface `desktop`. |

## Command reference

| Flag | Meaning |
|---|---|
| `[PATH]` | Sandbox scope for the session (default: the current directory). The saved model and agent profiles are read from this folder's `.ahma/`. |
| `--foreground` | Stay attached to this terminal until the window closes. |
| `--connect URL` | Server to monitor, as for `ahma tui`; default is the per-user hub. |
| `--profile NAME` | Launch with a specific agent profile. |

## See also

- [docs/web.md](web.md): the same view in your browser, and the security model they share.
- [docs/tui.md](tui.md): the terminal UI.
- SPEC: root `R-DESK`, `R-GUI`; `ahma_gui/SPEC.md`.
