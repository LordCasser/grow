## REMOVED Requirements

### Requirement: Multi-protocol provider primary group follows declared provider defaults
**Reason**: Superseded by Solaris Agent SDK `v0.14.0` native per-model transport overrides (`type`, `auth`, `baseUrl`, `endpoint`, `outputLimitField`), eliminating synthetic `<provider>--<protocol>[--<hash>]` provider splitting and reverse key translation.
**Migration**: Emit one logical Solaris provider per `[provider.<id>]` with native per-model transport override fields and use canonical `<provider>/<slug>` keys end-to-end.

## ADDED Requirements

### Requirement: Single logical provider with native per-model transport overrides
`grow-runtime` SHALL emit one logical Solaris provider declaration per Grow `[provider.<id>]` using Solaris `v0.14.0` per-model transport overrides (`type`, `auth`, `baseUrl`, `endpoint`) rather than splitting mixed-protocol providers into synthetic provider IDs. Top-level provider fields (`type`, `baseUrl`, `auth`, and optional sanitized `endpoint.headers`) SHALL derive from the provider's declared `[provider.<id>]` defaults and primary matching model entry. Per-model override keys on `provider.models[]` SHALL be emitted only when a model diverges from its provider-level defaults (and SHALL NEVER emit explicit `null` values), so single-protocol providers and default-backend models emit zero transport override keys. Every configured model — including models overriding `api_backend`, `base_url`, credentials, or `extra_headers` — SHALL retain its canonical `<provider>/<slug>` key across `switch_model`, `conversation_spawn`, `sideband`, `compaction`, `session_title`, `update_surface`, and `SubagentEntry`.

#### Scenario: Mixed-protocol provider registers one logical provider and accepts canonical keys for every model
- **WHEN** `[provider.magpie]` declares `api_backend = "responses"` and defines `gpt-6.2-sol` and `grok-4.7-fast` (inheriting `responses`) alongside `claude-opus-5-5` (overriding `api_backend = "messages"`)
- **THEN** `build_solaris_providers` emits a single provider with `id = "magpie"` and `type = "openai-responses"`, omits transport override keys on `gpt-6.2-sol` and `grok-4.7-fast`, emits `"type": "anthropic-messages"` and `"auth": { "scheme": "x-api-key", "credentialRef": "magpie/claude-opus-5-5" }` on `claude-opus-5-5`, and both `switch_model` and `conversation_spawn` accept canonical `"magpie/grok-4.7-fast"` and `"magpie/claude-opus-5-5"` directly without synthetic provider IDs

#### Scenario: Model overriding base URL or custom headers stays under its logical provider
- **WHEN** a model under `[provider.router]` overrides `base_url` or `extra_headers` differently from the provider default
- **THEN** the model remains inside `provider.id = "router"` with canonical key `"router/<slug>"`, emitting `"baseUrl"` (never colliding with `endpoint.url`) and/or `"endpoint": { "headers": ... }` (using `{}` when clearing inherited provider headers) only on the diverging model entry

#### Scenario: Single-protocol provider emits zero model-level transport overrides
- **WHEN** all models under `[provider.deepseek]` share the provider's protocol, `base_url`, credentials, and headers
- **THEN** none of the `provider.models[]` entries include `type`, `auth`, `baseUrl`, `endpoint`, or `outputLimitField`, preserving identical `model_binding_hash` compatibility with existing v6 sessions
