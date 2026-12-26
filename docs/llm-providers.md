# LLM Provider Configuration

Ahma speaks two wire formats. Every OpenAI-compatible server uses `/chat/completions`:
local ones (Ollama, vLLM, LM Studio, llama.cpp) and remote ones (OpenAI, Azure OpenAI,
OpenRouter, Together, Fireworks). Anthropic uses its native Messages API, chosen
automatically for `api.anthropic.com` or with `kind = "anthropic"` on a provider.

## Named providers in `~/.ahma/config.toml`

Define providers once and reference them by name instead of repeating connection
details (and risking literal API keys) in every tool file:

```toml
# ~/.ahma/config.toml

[[providers]]
name          = "ollama-local"
base_url      = "http://localhost:11434/v1"
default_model = "llama3.2"
# No api_key — local Ollama does not require authentication

[[providers]]
name          = "workstation"
base_url      = "http://workstation.local:11434/v1"
default_model = "gemma4"

[[providers]]
name          = "openai"
base_url      = "https://api.openai.com/v1"
default_model = "gpt-4o-mini"
api_key       = "${OPENAI_API_KEY}"   # ← env-var reference, not a literal key

[[providers]]
name          = "azure-openai"
base_url      = "https://my-resource.openai.azure.com/openai/v1"
default_model = "my-gpt-4o-deployment"   # the deployment name
api_key       = "${AZURE_OPENAI_KEY}"

[[providers]]
name          = "anthropic"
base_url      = "https://api.anthropic.com/v1"
default_model = "<model>"
api_key       = "${ANTHROPIC_API_KEY}"
```

Or manage them from the command line, or with `/connect` in `ahma tui` or in ahma's own
window ([`ahma desktop`](desktop.md)):

```bash
ahma llm add --name openai --base-url https://api.openai.com/v1 --model gpt-4o-mini --api-key '${OPENAI_API_KEY}'
ahma llm list
ahma llm test openai
ahma llm remove openai
```

`ahma llm list` never prints a key. A provider shows `no key`, `key: <set>`, or the reference
itself when the setting is exactly one (`key: ${OPENAI_API_KEY}`). A setting that holds more
than a bare reference, such as `${OPENAI_API_KEY:-sk-…}`, is shown as `<set>`, because the part
after `:-` is a key. A URL that carries credentials (`https://user:pass@host/…`, or a query
such as `?api-key=…`) is listed without them, and says so. Keep the key in an environment
variable and reference it; do not put it in the URL. On macOS and Linux only you can read
`~/.ahma/config.toml` (mode `0600`): ahma sets that when it writes the file and each time it
starts (SPEC R-LOG.13).

`/connect` never asks for a key. For Anthropic and OpenAI it reads `ANTHROPIC_API_KEY` or
`OPENAI_API_KEY` from the environment of the surface it runs in, fetches the provider's model
list with it (the connection test), and when you choose a model writes the provider above
with `api_key = "${VAR}"`: the reference, never the key. In ahma's window the two steps are
dialogs, and each says this above its rows before you choose. A browser tab
([`ahma web`](web.md)) does not run `/connect`: it says to use `ahma tui` or `ahma desktop`.

The environment is that of the process, so **start it from a shell that has the key**:
`ahma tui` or `ahma desktop` after the `export`. A window started from the Dock, a launcher or
an agent has the environment of whatever started it, which may not include what your shell
profile exports. Without the key, `/connect` names the variable to set and the surface to
start again, and saves nothing.

### Configuring the provider in a tool file

A `livelog` tool names its model inside its `livelog` block:

```json
{
  "name": "analyse-logs",
  "tool_type": "livelog",
  "livelog": {
    "llm_provider": {
      "base_url": "http://localhost:11434/v1",
      "model": "llama3.2"
    }
  }
}
```

> **Note**: tool files cannot yet reference a named provider; inline the connection
> details and use `${ENV_VAR}` for any API key field.

## API key security

**Never write a literal API key in a tool definition file.**  
The `api_key` field in any `llm_provider` block supports `${ENV_VAR}` interpolation.
Ahma will expand the placeholder at runtime from the process environment and will
**warn** (via the log) if it detects a value that looks like a real key (starts with
`sk-`, `AKIA`, `ghp_`, etc.) written literally.

```json
{
  "livelog": {
    "llm_provider": {
      "base_url": "https://api.openai.com/v1",
      "model": "gpt-4o-mini",
      "api_key": "${OPENAI_API_KEY}"
    }
  }
}
```

Set the key in your shell before starting ahma:

```bash
export OPENAI_API_KEY="$(cat ~/.secrets/openai-key)"
ahma serve stdio
```

ahma does not read `.env` files. The variable must be in the environment ahma runs in: export
it before your editor starts, or set it in the `env` block of the ahma entry in your MCP
client config. The hub keeps a secret-looking variable only when a provider here names it
with `${VAR}`, or `[sandbox] env_allow` lists it, so a key that only a project's own
`livelog` tool reads must be in `env_allow` ([security-sandbox.md](security-sandbox.md)).

## LM Studio (`[lmstudio]` in `~/.ahma/settings.toml`)

[LM Studio](https://lmstudio.ai/) runs local LLMs and exposes an OpenAI-compatible
API through its built-in **Local Server**. Ahma auto-registers an `lmstudio`
provider from these settings.

### Starting the server

Open LM Studio, load a model, then go to the **Developer** tab and click
**Start Server**. Or start it headless:

```bash
# Start the server (loads the last-used model)
lms server start
```

The server listens on `http://localhost:1234/v1` by default.

### Changing the model in settings.toml

Set `model` to the identifier of the model loaded in LM Studio (shown next to the
loaded model in the app):

```toml
[lmstudio]
model = "openai/gpt-oss-20b"
```

The `[lmstudio]` settings register a provider named `lmstudio` for chat. A `livelog` tool
still inlines it: `"llm_provider": {"base_url": "http://localhost:1234/v1", "model": "openai/gpt-oss-20b"}`.

## Provider compatibility table

| Provider | `base_url` pattern | Notes |
|----------|--------------------|-------|
| Ollama | `http://localhost:11434/v1` | No auth needed |
| vLLM | `http://localhost:8000/v1` | Token optional (set `--api-key` on server) |
| LM Studio | `http://localhost:1234/v1` | No auth needed |
| llama.cpp server | `http://localhost:8080/v1` | No auth needed |
| OpenAI | `https://api.openai.com/v1` | `api_key` required |
| Azure OpenAI | `https://<resource>.openai.azure.com/openai/v1` | `api_key` required; the model is your deployment name. The older `/openai/deployments/…?api-version=` URLs are not supported. |
| Together AI | `https://api.together.xyz/v1` | `api_key` required |
| Fireworks | `https://api.fireworks.ai/inference/v1` | `api_key` required |

## Context window

ahma sizes its conversation budgets and compaction to the model's context
window. You rarely need to set it:

1. **A size you configured wins**: `--context-length`, `[tools] context_length`
   in `~/.ahma/settings.toml`, or a provider's `num_ctx` in `~/.ahma/config.toml`.
2. **Otherwise ahma asks the server on this machine**, through each server's own
   API, how much context it gives the model: Ollama (`/api/ps`, the size the
   model is loaded with), LM Studio (`/api/v0/models`), llama.cpp (`/props`),
   vLLM (`max_model_len`) and LiteLLM (`/model/info`). The TUI's context meter
   shows the reported size.
3. **Until the server states one** (Ollama states it once the model is loaded),
   a model running on this machine is budgeted at 16,384 tokens and asked
   again on the next turn.

A model served on this machine also gets the small-model budgets: it reads
every token of the prompt on local hardware. A LiteLLM proxy on localhost
forwards the work elsewhere, so it keeps the normal budgets. Remote endpoints
are never asked.

### Ollama: its own API, and a size you can choose

ahma talks to Ollama through Ollama's own chat API (`/api/chat`), chosen
automatically: by the default port `11434` or an `ollama` host name, and
otherwise when the server answers as Ollama. Its OpenAI-compatible `/v1`
endpoint ignores a requested context size (checked against Ollama 0.35: every
size loaded the model at the server default), so `/api/chat` is the only way a
size you choose takes effect. Your `base_url` stays `http://host:11434/v1`.

Ollama is the one server that takes a context size per request:

- Leave it unset and Ollama picks the size; ahma reads it back from `/api/ps`.
- Set `num_ctx` in the provider entry, or `/provider numctx <tokens>` in the
  TUI, to load the model at that size. A smaller size uses much less memory
  (a 3B model: 3 GB at 8,192 tokens, 13 GB at 131,072).

Other servers fix the size when they load the model (LM Studio's load
settings, llama.cpp's `--ctx-size`, vLLM's `--max-model-len`); ahma reads it.

## Testing connectivity

```bash
# Quick reachability check (replace URL and model as needed)
curl http://localhost:11434/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"llama3.2","messages":[{"role":"user","content":"ping"}],"max_tokens":5}'
```

`ahma llm test <name>` does the same against a named provider's `/models` endpoint.

### When a provider is unreachable

Requests to a provider retry transient failures — a refused connection, a dropped connection,
HTTP 429 or 5xx — up to three times with backoff, honouring `Retry-After`. A model on this
machine is not re-sent its prompt after a timeout: it is slow, not gone, and a re-send makes it
start reading again. A completion that is not streamed is never re-sent after a timeout
either, local or remote: the provider has probably done the work and billed it already,
and a second attempt would pay for it again. If every attempt fails, the message leads with which endpoint is down and
what to check, then the technical detail:

```text
Couldn't reach your local model server at localhost:11434.
Check the model server is running, then send your message again.
Details: error sending request for url (http://localhost:11434/v1/chat/completions): … Connection refused (gave up after 4 attempts over 3.4s)
```

In `ahma tui`, a turn that fails this way before any answer arrived is sent again once
automatically. The rules are in [SPEC.md](../SPEC.md) R-HTTP.

### When a provider answers with an error

A provider's error message is text ahma did not write, and a gateway in front of a provider
can echo the request in it, the API key header included. Before ahma logs the message, shows
it in the chat or saves it in a transcript, it:

- puts it on one line and replaces secret-shaped values with `[REDACTED]`, using the rules
  command output goes through ([execution-audit-log.md](execution-audit-log.md#redaction));
- keeps the first 300 characters and says how many more there were.

```text
The model provider at gateway.example.com had an internal error.
This is usually temporary. Try again shortly.
Details: LLM API error (HTTP 502): upstream rejected Authorization: [REDACTED] for this route
```

At the default log level ahma's log has the HTTP status and that same message. The whole
response body is written to the log only at `debug` level (`RUST_LOG=debug`), redacted the
same way and clipped to 2000 characters.

Redaction recognises secrets by their shape: an `Authorization` header, a bearer token, a
value after a key named like a password, token, secret or API key, and the key formats of a
few providers. A secret in any other shape is not recognised. Names, email addresses and
prompt text that a gateway echoes are not secrets by shape and are not removed; the
300-character limit bounds how much of them is kept. The rule is [SPEC.md](../SPEC.md)
R-LOG.5.

## Tool calling

- **External MCP tools work with every provider.** ahma names a tool on an external MCP
  server `server::tool`; OpenAI and Anthropic accept only letters, digits, `_` and `-` in a
  function name. Each request sends such a tool as `server__tool` and maps the model's calls
  back, so nothing changes in your configuration.
- **Parallel tool calls stay separate.** Some servers stream several tool calls in one turn
  without numbering them. ahma starts a new call at each new call id, so two calls never
  merge into one with both argument sets glued together.
- **The request fits the model.** OpenAI's own API and Azure OpenAI get
  `max_completion_tokens`; every other server gets `max_tokens`. Reasoning models (o1, o3,
  o4, gpt-5) are sent no `temperature`, since they accept only the default.
- **An error is reported as itself.** When a provider rejects a request, the chat shows the
  provider's own message. ahma retries a turn without tools only when the provider says the
  model does not support tools, and never once tools have already run in the conversation.
  What the chat shows of the message is described under
  [When a provider answers with an error](#when-a-provider-answers-with-an-error).

## See also

- [docs/settings.md](settings.md) — `[lmstudio]`, `[agent]` and the chat token budgets
- [docs/live-log-monitoring.md](live-log-monitoring.md) — `livelog` tools, the main provider consumer
