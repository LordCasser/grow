# LLM Providers and BYOK

The application has no bundled model, inference endpoint, or inference credential. Before the
first connection, configure at least one provider model and select a global default in
`~/.grow/config.toml`.

```toml
[models]
default = "deepseek/deepseek-chat"

[provider.deepseek]
api_backend = "chat_completions"

[provider.deepseek.options]
base_url = "https://api.deepseek.com/v1"
env_key = "DEEPSEEK_API_KEY"

[provider.deepseek.models.deepseek-chat]
name = "DeepSeek Chat"
context_window = 128000
```

`provider/model` is the stable catalog ID. The model table key is also the routing model sent to
the API unless its `model` field overrides that value.

## Architecture constraints

- `[provider.<id>].api_backend` sets the default wire protocol; a model's own `api_backend`
  overrides it.
- `[provider.<id>.options]` owns endpoint and credential settings shared by its models.
- `[provider.<id>.models.<model>]` owns model metadata and per-model overrides.
- `[models].default` seeds only newly created sessions.
- A session persists its last selected `provider/model`; reopening it restores that exact model.
- The provider-qualified catalog ID is distinct from the optional provider-facing `model` wire
  name; only the catalog ID may be persisted.
- Session reasoning effort restores a reopened session's persisted choice, or otherwise seeds from
  the model's declared `reasoning_efforts`.
- Changing a model inside one session never changes the global default or another session.
- Session persistence stores model IDs and session options, never provider secrets or endpoint
  snapshots.
- Remote model lists and compiled presets are not catalog sources.
- Product login credentials are not inference credentials.

These constraints keep provider configuration global while model selection remains session-local.

## Agent control of a child conversation

The native `conversation_configure` tool lets a parent conversation update the `model` or reasoning `effort` of a delegated descendant conversation (`targetId` returned by `conversation_spawn`):

```json
{"targetId":"<child conversation ID>","model":"provider/model","effort":"high"}
```

At least one of `model` or `effort` is required (`effort: null` clears explicit effort). If the child conversation is currently `idle` or `paused`, the change applies immediately in place; if the child is `active`, it is queued and applied cleanly at the next safe turn/step boundary without aborting an in-flight provider stream. The parent's own model and effort remain unchanged, and the child's toolset, worktree, and permission ceiling are preserved.

For child creation and delegation options, see [Subagents](16-subagents.md).

## API backends

`api_backend` selects the request protocol, not a vendor name:

| Value | Request path | Protocol |
|---|---|---|
| `chat_completions` | `/v1/chat/completions` | OpenAI-compatible Chat Completions |
| `responses` | `/v1/responses` | OpenAI-compatible Responses |
| `messages` | `/v1/messages` | Anthropic-compatible Messages |

Choose the protocol exposed by the endpoint. A Claude model served by an OpenAI-compatible gateway
still uses `chat_completions`; an Anthropic-compatible gateway uses `messages`.

Set `api_backend` on the provider for its usual protocol, then override it on individual models
that use another protocol. If neither level sets it, Grow uses `chat_completions`:

```toml
[provider.gateway]
api_backend = "responses"

[provider.gateway.options]
base_url = "https://gateway.example/v1"
env_key = "GATEWAY_API_KEY"

[provider.gateway.models.primary]
# Inherits responses.

[provider.gateway.models.legacy]
api_backend = "chat_completions"

[provider.gateway.models.claude]
api_backend = "messages"
base_url = "https://gateway.example/anthropic/v1"
```

The model-level `base_url` is optional; use it when that protocol has a different endpoint URL.

## Provider options

Static keys are supported, but environment variables are preferred:

```toml
[provider.openai.options]
base_url = "https://api.openai.com/v1"
env_key = "OPENAI_API_KEY"
```

```toml
[provider.gateway.options]
base_url = "https://gateway.example/v1"
api_key = "sk-..."
```

Available shared options include:

- `base_url`
- `api_key`
- `env_key` (a string or ordered array of environment-variable names)
- `extra_headers`
- `env_http_headers`
- `context_window`

Loopback endpoints (`127.0.0.1`, `localhost`, or `::1`), such as a local Ollama-compatible server,
may omit both `api_key` and `env_key`. Remote non-loopback endpoints require `env_key` or
`api_key`.

## Model options

```toml
[provider.local]
api_backend = "chat_completions"

[provider.local.options]
base_url = "http://localhost:11434/v1"

[provider.local.models.qwen3-coder]
name = "Qwen 3 Coder"
context_window = 131072
max_output_tokens = 8192
```

A model may override shared provider options when required. Supported model fields include `model`,
`name`, `api_backend`, `base_url`, `api_key`, `env_key`, `extra_headers`, `context_window`,
`max_output_tokens` (`max_tokens` and `output_limit` are accepted as aliases), `supports_images`
(`vision` and `input_modalities` are also recognized), and `reasoning_efforts`.

### Reasoning effort

Grow uses one internal set of effort values across providers: `none`, `minimal`, `low`, `medium`,
`high`, `xhigh`, and `max`. The selected API backend translates the session value to its wire
format: Chat Completions sends top-level `reasoning_effort`, Responses sends `reasoning.effort`,
and Messages uses its thinking/output-config fields.

Provider APIs do not expose a common model-capability discovery mechanism. Declare the exact
levels accepted by each configured model with `reasoning_efforts`; declaration order is also the
`Ctrl+X E` and `/effort` picker order (when omitted, Grow defaults to `["low", "medium", "high"]`):

```toml
[models]
default = "deepseek/deepseek-v4-pro"

[provider.deepseek]
api_backend = "chat_completions"

[provider.deepseek.options]
base_url = "https://api.deepseek.com/v1"
env_key = "DEEPSEEK_API_KEY"

[provider.deepseek.models.deepseek-v4-pro]
name = "DeepSeek V4 Pro"
context_window = 1048576
reasoning_efforts = ["none", "high", "max"]
```

Table entries with a `value` field (`{ value = "high" }`) are also accepted and deduplicated in
declaration order. `Ctrl+X E`, `/effort`, and `/model` all use the same model-declared list. The
selected value is stored with the session, so reopening a session restores its last effort.

## Auxiliary model roles

Optional role keys under `[models]` route background or specialized operations to dedicated `provider/model` entries from your configured catalog (falling back to the active session model when omitted):

```toml
[models]
default = "primary/main"
subagent = "primary/coder"          # default model for spawned child conversations
classifier = "fast/guard"           # Auto permission mode safety classifier
compaction = "fast/summarizer"      # context compaction model
session_title = "fast/title"        # automatic session title generator
```

Every configured selector must match a `provider/model` key defined under `[provider.<id>.models.<slug>]`.

## Missing or invalid configuration

Interactive startup validates the model catalog before authentication, model prefetch, or ACP
connection. When configuration is absent, it prints a provider-neutral template and offers to open
`~/.grow/config.toml` in `$VISUAL`, `$EDITOR`, or `vi`.

Non-interactive and stdio modes return an actionable error instead. They never synthesize a model or
connect to a bundled endpoint.
