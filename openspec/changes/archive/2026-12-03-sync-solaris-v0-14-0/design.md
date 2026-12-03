# Design: Sync Grow v3 to Solaris Agent SDK v0.14.0

## Context
Grow v3 embeds `solaris-agent` via workspace path dependency `../solaris-agent/rust` (now at `v0.14.0`). Previously, Grow carried two temporary adaptations:
1. `build_solaris_providers_and_key_map` split mixed-protocol providers (e.g. `[provider.magpie]` hosting `responses` and `messages` models) into synthetic Solaris provider IDs `<provider>--<protocol>[--<hash>]` and maintained `ActiveSessionState.model_key_map` plus `canonicalize_solaris_model_key` everywhere. Even after fixing primary-group assignment, models with overridden `api_backend` still could not be spawned via canonical `<provider>/<slug>` keys in Solaris.
2. `project_solaris_watch_event` ignored the new `attempt_retry` watch event, dropped `delta.{requestRef, attempt}`, and `format_turn_failed_watch_message` only inspected flat top-level `details` keys instead of Solaris `v0.13.0`'s nested `details.transport` and per-code structured diagnostics.

## Goals / Non-Goals
- **Goals**:
  - Emit strictly one logical Solaris provider per Grow `[provider.<id>]` with canonical `<provider>/<slug>` model keys everywhere (`switch_model`, `conversation_spawn`, `sideband`, `compaction`, `session_title`, `subagents`, `update_surface`).
  - Preserve bit-for-bit identical `model_binding_hash` for single-protocol providers and default-backend models by omitting override keys whenever a model inherits provider defaults.
  - Project Solaris `attempt_retry` and `delta.{requestRef, attempt}` into `grow-runtime` and `pager` so mid-stream retries cleanly discard uncommitted partial thinking/text blocks from the failed attempt without touching earlier committed turns or tool calls, and clearly display retry progress in TUI status.
  - Surface concise, readable diagnostics from Solaris `v0.13.0` structured `details` across `turn_failed` and `attempt_retry`.
- **Non-Goals**:
  - Do not keep legacy `<provider>--<protocol>` reverse-mapping shims (per project policy: no backwards compatibility debt).
  - Do not change Grow's direct HTTP client default (`DefaultProtocol::new()`, no implicit env proxy override) so local loopback gateways and existing no-proxy behavior remain unchanged.

## Decisions

### 1. Single-Logical-Provider Emission (`build_solaris_providers`)
- Group `ResolvedModelEntry` items strictly by `entry.provider_id`.
- Determine top-level `(prov_protocol, prov_base_url)` from `provider_defaults` (`[provider.<id>]` declared `api_backend` and `options.base_url`), falling back to `entries[0]`.
- Select `primary` as the first model entry matching `(prov_protocol, prov_base_url)` (or `entries[0]` if none match).
- Top-level provider JSON:
  - `id`: `prov_id`
  - `type`: `prov_protocol.as_solaris_type()`
  - `baseUrl`: `prov_base_url`
  - `auth`: `{ "scheme": auth_scheme_for_protocol(prov_protocol), "credentialRef": primary.key }`
  - `endpoint`: `{ "headers": prov_headers }` only when `prov_headers` (sanitized) is non-empty.
- Per-model entry overrides on `provider.models[]` (never emitting explicit `null`):
  - `type`: emitted only when `m.protocol != prov_protocol`. Solaris `v0.14.0` automatically resets `outputLimitField` to the effective protocol default.
  - `auth`: emitted (`{ "scheme": m_scheme, "credentialRef": m.key }`) only when `m_scheme != prov_scheme`, or `m.api_key != primary.api_key`, or `m.env_key != primary.env_key`, or loopback fallback differs when no key is configured.
  - `baseUrl`: emitted only when `m.base_url.trim() != prov_base_url`. Never emit `endpoint.url` so `baseUrl` and `endpoint.url` stay mutually exclusive.
  - `endpoint`: emitted (`{ "headers": m_headers }`) only when sanitized `m_headers != prov_headers` (including `{}` to clear inherited provider headers when needed).
- Delete `ActiveSessionState.model_key_map`, `build_solaris_providers_and_key_map`, and `canonicalize_solaris_model_key` completely.

### 2. Structured Diagnostics (`format_solaris_error_details`)
- Parse Solaris `v0.13.0` `public_diagnostics` output from top-level `details` (falling back to `/error/details`):
  - `transport`: nested `details.transport.{source, status, bytes, elapsedMs}`
  - `incomplete-stream`: `details.{bytes, elapsedMs}`
  - `stream-idle-timeout`: `details.{limit, elapsedMs}`
  - `rate-limit`: `details.{status, retryAfterMs}`
  - `model-error`: `details.upstream.type`
  - `invalid-stream`: `details.{status, code}`
  - `context-overflow` / flat fallback: `estimatedInputTokens`/`availableInputTokens`, flat `source`/`status`/`elapsedMs`.
- Reuse the same formatter for `turn_failed` messages and concise `attempt_retry` reasons.

### 3. Mid-Stream Retry & Draft Discard via Existing `StreamTracker` Lifecycle
- Add `request_ref: Option<String>` and `attempt: Option<u32>` to `RuntimeEvent::TextDelta` and `RuntimeEvent::ReasoningDelta`, populated from Solaris `delta` watch events.
- Add `RuntimeEvent::AttemptRetry { conversation_id, turn_id, request_ref, purpose, model, failed_attempt, next_attempt, max_attempts, delay_ms, code, had_delta, detail }`.
- In `pager/src/app/runtime_handler.rs`:
  - Pass `sampling_request_id = request_ref` and `sampling_attempt = attempt` in `NotificationMeta` for live `TextDelta` / `ReasoningDelta` (root and child).
  - On `RuntimeEvent::AttemptRetry` with `purpose == "turn"`:
    - Expose `AgentSession::handle_sampling_attempt` forwarding to `self.tracker.handle_sampling_attempt`.
    - If `!request_ref.is_empty()`, call `handle_sampling_attempt(request_ref, failed_attempt, SamplingAttemptState::Discarded, scrollback)` — this atomically removes ALL provisional blocks (both `Thinking` and `AgentMessage`) belonging to the failed `(request_ref, failed_attempt)` and blocks late out-of-order chunks, while preserving all earlier steps, committed messages, and tool calls.
    - If `request_ref.is_empty()` and `had_delta`, fall back to discarding active streaming `current_thinking` / `current_agent_msg`.
    - Set `TurnActivity::Retrying { attempt: next_attempt, max_retries: max_attempts, reason }` on the target view (and update child `SubagentInfo.activity_label` to `Retrying ({next_attempt}/{max_attempts})` or with concise reason).
    - Next attempt's first `TextDelta` / `ReasoningDelta` automatically clears `retry_activity` inside `AcpUpdateTracker::handle_update`.
  - In `views/turn_status.rs`, format `TurnActivity::Retrying` as `Retrying ({attempt}/{max_retries} · {reason})…` (or `Retrying ({attempt}/{max_retries})…` when `reason` is empty).
  - In `headless.rs`, track per-attempt buffer watermarks (`attempt_text_start`, `attempt_thought_start`) keyed by `(request_ref, attempt)` and truncate on `AttemptRetry { purpose == "turn", had_delta: true, .. }` so `--output-format json` does not concatenate aborted attempt output.

## Risks / Trade-offs
- Existing pre-`v0.14.0` sessions whose journal recorded synthetic `magpie--anthropic-messages/*` model bindings are intentionally not given compatibility shims per project architecture rules; single-protocol and default-backend sessions retain bit-for-bit identical `model_binding_hash` with zero session disruption.
