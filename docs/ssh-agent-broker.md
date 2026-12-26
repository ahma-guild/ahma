# SSH key broker — `git push` over SSH from inside the sandbox

**Status:** in progress (SPEC Quick Status; open items in SPEC §11). On by default. macOS and Linux (on Windows ssh still uses only your own agent). Terminal hooks (Claude Code's Bash tool and other hooked
shells) and commands run through MCP `run_terminal_command`. An MCP command that is refused
says so in an alert while it runs; there is no mid-command question yet, so a human grants
with `ahma permissions grant ssh-sign`. SPEC: [R-CRED](../SPEC.md).

## Why

A sandboxed command may never read a private key, and no grant can change that. What `git
push` needs is to *use* the key: to sign one login to one server. Before the broker, that
worked only if your key happened to be loaded in your SSH agent, and on macOS the agent
starts empty at every login while the ssh you type reads the key file directly, so the
first sandboxed push failed with `Permission denied (publickey)`. The usual workaround was
to rewrite remotes to HTTPS.

Forwarding the agent is also all or nothing: any sandboxed process may sign for any server
with any key the agent holds, silently.

The broker replaces both. Each command gets an SSH agent of its own, served by ahma outside
the sandbox. It signs only for a server the connection proves it is talking to, only with a
human's yes for that key, that server and that workspace, and it logs every signature and refusal in ahma's log.
The key never enters the sandbox.

## What happens on `git push`

1. The hooked command's `SSH_AUTH_SOCK` is the broker's socket. ssh asks it to sign the
   login to `github.com`.
2. ahma checks which server the connection is bound to — OpenSSH proves it with the
   server's own signature (`session-bind@openssh.com`) — and names it from `known_hosts`.
3. If you already allowed this key for this server in this workspace, it signs: through
   your own agent if the agent holds the key, otherwise with the key file, read on the host.
4. If not, it refuses, and the command's output gets one line:

   ```text
   Blocked until a human approves: ahma's SSH key broker did not sign for github.com with
   key SHA256:… (you@laptop) in this workspace. In Claude Code, re-run this command and
   ahma asks first; elsewhere a human runs `ahma permissions grant ssh-sign "SHA256:… for
   host:SHA256:…"` (add `--for 24h` for a lease), then re-run.
   ```

5. In Claude Code, re-running that command (and only that command) brings up Claude Code's
   own permission dialog first:
   *ahma: when this command last ran it asked to use your SSH key SHA256:… for github.com …
   Approve to let commands in this workspace sign with it for github.com for this
   session.* A yes records a session grant (it ends with that Claude Code session, and
   after 12 hours at most) and the retried push runs and signs. Other commands are never
   held for the question.

## Quickstart

Nothing to set up for an unencrypted ECDSA P-384 or ed25519 key in `~/.ssh`. For a new
key, `ssh-keygen -t ecdsa -b 384`, leaving the passphrase empty (see
[Key types](#key-types)).
Push; when the broker refuses, push again and answer the dialog that comes first (once
per session).

To allow a key for a server permanently, or for a while, from any terminal:

```bash
# The subject is printed in the refusal line; preview first, then --yes to write.
ahma permissions grant ssh-sign "SHA256:<key> for host:SHA256:<host key>"
ahma permissions grant ssh-sign "SHA256:<key> for host:SHA256:<host key>" --for 7d --yes
ahma permissions list --kind ssh-sign
ahma permissions revoke ssh-sign "SHA256:<key> for host:SHA256:<host key>" --yes
```

`ssh-keygen -Y sign` (signed commits, file signatures) is a separate destination,
`sshsig:<namespace>`, granted the same way.

## Keys the host does not sign with

Passphrase-protected keys, RSA keys, ECDSA keys other than P-384, and security keys
(`sk-*`) are used through your own SSH agent: load them once per login with `ssh-add <key>` (on macOS, `ssh-add
--apple-use-keychain <key>` keeps the passphrase in the keychain). The broker still asks
before the agent signs. `ahma doctor` says which of your keys need this.

## Key types

In December 2026 the NSA listed ECDSA P-256, Ed25519 and short RSA keys for replacement,
ahead of quantum computers that could break them. None has a public break, and ahma
refuses none of them: a refused key would only stop your push. Instead, the question that
allows a key for a server says where the key's type stands:

| Key | What the question adds |
| --- | --- |
| ECDSA P-384 | Nothing. |
| RSA, 3072 bits or more | Nothing. |
| Security key (`sk-*`) | Nothing: replacing one means buying hardware. |
| ML-DSA-44 with Ed25519 (`ssh-mldsa44-ed25519`) | Nothing. |
| ECDSA P-256 | One line, every time: the NSA lists it, and `ssh-keygen -t ecdsa -b 384` makes a stronger key. |
| RSA under 3072 bits | One line, every time, with the same command. |
| Ed25519 | One line, only while no grant names the key: the NSA lists it, no break is public, it stays supported, and ahma keeps watching. |

`ssh-keygen -t ecdsa -b 384` is the key ahma advises because every OpenSSH since 5.7 has
it, GitHub, GitLab and Bitbucket accept it, the broker signs with it from a key file with
no agent, and it is not on the NSA's list. Check your own git host before replacing a key:
a few accept RSA only.

OpenSSH 10.6 added a post-quantum key type, `ssh-keygen -t mldsa44-ed25519` (ML-DSA-44
combined with Ed25519). It is not the key ahma advises yet: measured 2026-12-19, GitLab
accepts it and GitHub and Bitbucket do not. The broker does not sign with it from a key
file, so like an RSA key it goes through your own agent, and ahma has not been tested
with one there. The advice changes when GitHub accepts it
([watch list](crypto-posture.md#watch-list)).

## Your own agent is not reachable around the broker

Your agent signs for any process that connects to it, and its socket is easy to find
(`launchctl getenv SSH_AUTH_SOCK`, or launchd's
`/private/var/run/com.apple.launchd.*/Listeners`). A command that ignored its
`SSH_AUTH_SOCK` and connected there would sign without asking. On macOS the sandbox
refuses that connect: your agent's socket (the one the broker forwards to) and launchd's
listener are denied to every sandboxed command, and only the broker's sockets are let
through. On Linux this is not denied yet (see [Limitations](#limitations)).

## Which agent a command gets (`[sandbox] ssh_agent`)

| Mode | Command's `SSH_AUTH_SOCK` | Broker | Direct connect to your agent (macOS) | Use it when |
| --- | --- | --- | --- | --- |
| `"broker"` (default) | the command's own broker | yes | refused | always, unless one of the others fits |
| `"passthrough"` | your own agent's, unchanged | no | allowed | your agent confirms every use itself (`ssh-add -c`); ahma warns at startup |
| `"off"` | removed | no | refused | sandboxed commands should never sign anything |

```toml
# ~/.ahma/settings.toml
[sandbox]
ssh_agent = "passthrough"
```

It is user-owned: a workspace's `.ahma/settings.toml` cannot set it, and an unknown value
stops ahma from starting rather than picking a mode.

## Limitations

- **Linux does not refuse a direct connect.** Landlock does not mediate a `connect(2)`
  to a socket on the filesystem, so a command that ignores `SSH_AUTH_SOCK` and connects
  to your agent's socket can still sign through it. ahma says so at startup. On Linux
  the broker only controls commands that use the agent they were given.
- **A command with no broker has no agent.** In `"broker"` mode the deny applies to every
  sandboxed command. Every command ahma runs gets a broker (hooked, MCP and pseudo-terminal
  commands alike); if one cannot be started, ssh in that command finds no agent it may use.
- **An agent socket whose path holds a `"`, a `\` or a control character** cannot be
  written into a sandbox rule, so ahma does not use it as the upstream and says so; the
  broker then signs only with key files.

## What is refused, always

| Request | Why |
| --- | --- |
| A login on a connection that did not prove its server (OpenSSH before 8.9, some libraries) | ahma signs only for a server it can name |
| A server whose host key is in no `known_hosts` entry | connect once from your own terminal to add it |
| A signature over data whose purpose ahma cannot read | it signs logins and `ssh-keygen -Y` signatures only |
| A forwarded connection (`ssh -A` onward) | it would hand the key's use to another machine |
| Adding, removing or locking keys, smartcard requests, other extensions | the broker lists and signs, nothing else |
| A connection from a process ahma did not spawn | another session's command does not borrow this one's grants |

## Reference

| Setting / file | Meaning |
| --- | --- |
| `[sandbox] ssh_agent` in `~/.ahma/settings.toml` | `"broker"` (default), `"passthrough"` or `"off"`; see above |
| `[[sandbox.ssh_sign]]` in `~/.ahma/settings.toml` | `always` and lease grants: `key`, `destination`, `workspace`, `granted_at`, optional `expires_at` |
| `<runtime dir>/ssh-sign/` | session grants, one file each, bound to the harness process |
| `<runtime dir>/agent/` | the brokers' sockets; a sandboxed command may connect, never create or remove |
| `~/.ahma/permissions-audit.jsonl` | every grant, kind `ssh-sign` |
| ahma's log (`ahma.log.<date>` in the log directory) | one line for each signature, refusal and refused operation: the outcome, the key's fingerprint and type, whether your agent or a key file signed, and the server's host-key fingerprint. Never the key's comment, a host name, a login name or a refusal's reason |

## See also

- [Security sandbox](security-sandbox.md) — why key files are unreadable, and what is.
- [Permissions and grants](permissions.md) — tiers, the ledger, the harness dialog.
- [Settings file](settings.md) — every `[sandbox]` key.
- [Cryptography posture](crypto-posture.md) — where every key type ahma uses stands.
- [SPEC R-CRED](../SPEC.md) (R-CRED.11 for the modes and the connect deny, R-CRED.12 for
  key types) and R6.2.3.
