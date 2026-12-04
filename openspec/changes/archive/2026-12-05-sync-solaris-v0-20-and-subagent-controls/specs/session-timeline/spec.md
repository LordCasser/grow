# session-timeline Delta Specification

## MODIFIED Requirements

### Requirement: Cold session resume heals stale conversation model bindings
When `grow-runtime` opens or reloads a session whose persisted non-closed conversations reference a `model` absent from the active `RuntimeConfig.models` catalog (such as a deleted, renamed, or legacy split-protocol model key) or an `effort` unsupported by the target model, `grow-runtime` SHALL configure Solaris `v0.20.0` `AgentServerOptions::with_binding_fallback(BindingFallbackPolicy::custom(...))` via `build_binding_fallback_policy` (resolving candidates strictly against `ctx.live_defaults` and profile `allowed_models`, stripping legacy `provider--variant/`, matching unique model slugs, preferring `cfg.subagent_model` for children and `cfg.default_model` / `profile.default_model` for `main`, preserving compatible `ctx.current_effort()` or explicitly clearing unsupported effort) and reconcile via `Session::rebind(None, None)` without creating temporary bridge surfaces or retaining dummy entries for `closed` child conversations. After rebinding, `grow-runtime` SHALL synchronize `main`'s authoritative `activeBinding.{model, effort}` into session state, metadata, and `ContextInfo`.

#### Scenario: Resuming a session whose main model key was renamed or removed heals and accepts prompts
- **WHEN** a persisted Schema v7 session has `conversation:main.activeBinding.model = "magpie--anthropic-messages/glm-5.4"` (or any model key absent from current `config.toml`) and is opened via `load_session` while `"magpie/glm-5.4"` is configured
- **THEN** `load_session` heals `conversation:main.activeBinding.model` to `"magpie/glm-5.4"` via `BindingFallbackPolicy::Custom` and `Session::rebind`, leaves `implementation.compatible == true`, populates `ContextInfo.total` from `"magpie/glm-5.4"`'s real `context_window` rather than the `200K` fallback, and subsequent `submit_prompt` calls succeed without `implementation-incompatible`.

#### Scenario: Resuming a session with a closed child referencing a removed model remains usable
- **WHEN** a persisted Schema v7 session contains a `closed` child conversation bound to a removed model key alongside `main`
- **THEN** `load_session` heals `main` (and any non-closed children) natively via `BindingFallbackPolicy::Custom`, leaves the `closed` child immutable without retaining dummy entries in the live provider surface, maintains `implementation.compatible == true`, and subsequent `submit_prompt` calls on `main` succeed.

## ADDED Requirements

### Requirement: Schema v7 usage-statistics@0.4.0 decoding and live main binding synchronization
`grow-runtime` SHALL decode Solaris `v0.20.0` `usage-statistics@0.4.0` payloads by reading `tokens[dimension]["observed"]` for `input`, `output`, `cacheWrite`, and `reasoning`, reading `cache.hitTokens` (falling back to `tokens.cacheRead.observed`) for `cached_read_tokens` so cache hits stay paired with `cache.eligibleInputTokens`, populating unknown-call counters from `cache.eligibleAttempts` (`attempts - eligibleAttempts`) and `tokens.cacheWrite.finalAttempts` (`attempts - finalAttempts`), and setting `PromptUsage.usage_is_incomplete` from `totals.incompleteAttempts > 0`. When Solaris emits a `conversation_binding` WatchStream event for `"main"` (or config hot-reload / rewind updates `"main"`'s binding), `grow-runtime` SHALL synchronize `current_model`, `current_effort`, persisted `GrowSessionMeta`, `ContextInfo`, and emit session-scoped live model/context update events so Pager chips stay synchronized across tabs. Opening a legacy pre-v7 session returning `session-schema-unsupported` SHALL report a clear diagnostic message indicating the unsupported schema version.

#### Scenario: Usage parser decodes structured v0.4.0 token metrics and incomplete-attempt status
- **WHEN** `parse_prompt_usage` or `parse_usage_response` parses a Solaris `v0.20.0` `Session::usage` payload containing object-typed `tokens.{input,output,cacheRead,cacheWrite,reasoning}.observed`, `cache.{eligibleAttempts,eligibleInputTokens,hitTokens}`, `tokens.cacheWrite.finalAttempts`, and `incompleteAttempts`
- **THEN** `PromptUsageModel` populates exact observed token counts (and falls back to `input + output` when `tokens.total` is `null`), pairs `cached_read_tokens` with `cache_read_known_input_tokens` via `cache.hitTokens` / `eligibleInputTokens`, derives unknown-call deltas from `attempts - eligibleAttempts` and `attempts - finalAttempts`, and sets `PromptUsage.usage_is_incomplete == (incompleteAttempts > 0)`.

#### Scenario: Main conversation binding fallback updates live runtime state and notifies clients
- **WHEN** Solaris emits a `conversation_binding` WatchStream event for `conversationId == "main"` with updated `model` and/or `effort` (including clearing `effort` to `null` or preserving compatible `effort` on model fallback)
- **THEN** `grow-runtime` updates `state.current_model`, `state.current_effort`, `state.meta`, and `ContextInfo` and broadcasts session-scoped `RuntimeEvent::ModelsUpdated` and `RuntimeEvent::ContextUpdated` so Pager updates the targeted tab's `current` model and `reasoning_effort` authoritatively without cross-contaminating peer tabs.
