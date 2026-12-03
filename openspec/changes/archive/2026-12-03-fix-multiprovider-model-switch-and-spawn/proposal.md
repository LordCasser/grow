# Change: Fix Multi-Protocol Provider Spawn Mapping and Pre-Session Model Switch Feedback

## Why

Two user-visible defects affect multi-protocol router providers (such as `magpie` and `neorouter`, which host `grok-*`, `gpt-*`, `glm-*`, `claude-*`, and `gemini-*` models across `responses`, `messages`, and `chat_completions`):

1. **Pre-session and mid-turn model selection gives no visible feedback and uses an incomplete bootstrap catalog**:
   - `model_state_from_runtime_config` manually builds `ModelInfo` instead of reusing `ModelInfo::from_resolved`, dropping provider/protocol descriptions, typed `reasoning_efforts`, and canonical `totalContextTokens` / `acceptsImages` metadata before `SessionCreated`.
   - When the user picks a model in `Pick model` or `/model` before `session_id` is bound (for example while the project picker is open or session startup is in flight), `Action::SwitchModel` / `Action::PatchEffort` only stores `deferred_model_switch` and returns empty effects, while the prompt footer, context bar, effort hints, and `Pick model` `(current)` marker continue projecting the stale bootstrap `session.models` with zero toast or visual indication.
   - Similarly, mid-turn model switches stage in `pending_controls` silently without user-visible confirmation until the turn ends.

2. **Multi-protocol provider primary grouping breaks `conversation_spawn` and leaks synthetic Solaris keys**:
   - `build_solaris_providers_and_key_map` derives each provider's primary `(protocol, base_url)` group from whichever model happens to appear first alphabetically in the TOML table (`claude-opus-5-5` overriding `api_backend = "messages"`), ignoring the provider's declared `[provider.<id>].api_backend` (`responses`) and `[provider.<id>.options].base_url`.
   - As a result, all provider-default `responses` models (`magpie/grok-4.6`, `magpie/grok-4.7`, `magpie/grok-4.7-fast`, `magpie/gpt-6.2-sol`, `magpie/gpt-6-luna`, `neorouter/grok-4.7`) are rewritten to synthetic Solaris keys (`magpie--openai-responses/<slug>`), causing `conversation_spawn` calls using canonical Grow model IDs (`magpie/grok-4.7-fast`, `magpie/gpt-6.2-sol`) to fail with `400 model-not-allowed`.
   - `build_subagent_entry_from_conv` reads Solaris `activeBinding.model` verbatim without reverse-mapping synthetic keys back to canonical `<provider>/<slug>` keys.
   - Note: full support for spawning *non-primary* protocol overrides under the same `<provider>/<slug>` (e.g. both `responses` and `messages` models under `magpie/*` simultaneously) requires Solaris SDK per-model protocol/auth overrides, which has been submitted to the Solaris SDK track for independent evaluation.

## What Changes

- **grow-runtime (`model-sampling`)**:
  - Expose provider-level default `(protocol, base_url)` groups via `RuntimeConfig::provider_default_groups` (`crates/grow-runtime/src/config.rs`).
  - Derive `primary_group` in `build_solaris_providers_and_key_map` from each provider's declared `(protocol, base_url)` instead of alphabetical model iteration order so provider-default models (including `magpie/grok-*`, `magpie/gpt-*`, `neorouter/grok-4.7`) retain their canonical `<provider>/<slug>` Solaris IDs.
  - Reverse-map any synthetic Solaris provider model key (`<provider>--<protocol>[--<hash>]/<slug>`) back to Grow's canonical `<provider>/<slug>` in `build_subagent_entry_from_conv` so subagent telemetry and UI rows never leak synthetic provider suffixes.

- **pager (`client-surfaces`)**:
  - Unify `model_state_from_runtime_config` to construct every entry with `grow_runtime::types::ModelInfo::from_resolved`, eliminating catalog drift between bootstrap and session snapshots.
  - Project pre-session `deferred_model_switch` into prompt footer labels, context-window fallback, effort availability, and `Pick model` / `Pick reasoning effort` current markers when `session_id.is_none()`, and pass `deferred_model_switch` model ID through project-picker session creation (`dispatch_project_selected` / `skip_picker_and_create_session`).
  - Surface clear toast feedback when a model/effort switch is queued before session creation or staged mid-turn while a turn is running.
