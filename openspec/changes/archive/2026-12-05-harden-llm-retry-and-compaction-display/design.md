# Design: Harden LLM Exponential-Backoff Retry & Chronological Compaction Display

## 1. Grow Model Retry & Stream Idle Timeout Configuration (`crates/grow-runtime/src/config.rs`)

### 1.1 Built-in Resilient Defaults
Solaris `v0.20.0` implements exponential backoff with `[0.5, 1.0]` equal jitter, `Retry-After` respect (`min(max_delay_ms, max(jittered, retry_after_ms))`), 0ms cancellation/interrupt preemption during sleep, and closed retry classification (`transport`, `rate-limit`, `incomplete-stream`, `stream-idle-timeout`) across both turn sampling (`sampling.rs`) and sideband/compaction sampling (`sideband.rs`).

Grow supplies resilient built-in defaults on `RuntimeConfig` (and ensures `RuntimeConfig::default()` matches `RuntimeConfig::from_toml(empty, None)` identically so `ConfigDomainHashes` stay invariant):

```rust
pub const DEFAULT_MODEL_RETRY_MAX_ATTEMPTS: u32 = 10;
pub const DEFAULT_MODEL_RETRY_INITIAL_DELAY_MS: u64 = 1_000;
pub const DEFAULT_MODEL_RETRY_MAX_DELAY_MS: u64 = 60_000;
pub const DEFAULT_MODEL_RETRY_ON_MID_STREAM: bool = true;
pub const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 300_000;
pub const MAX_STREAM_IDLE_TIMEOUT_MS: u64 = 86_400_000;
```

With `max_attempts = 10`, `initial_delay_ms = 1_000`, `max_delay_ms = 60_000`:
- Exponential base progression across the 9 retry sleeps: `1s, 2s, 4s, 8s, 16s, 32s, 60s, 60s, 60s` (`243s` max, `121.5s` min after `[0.5, 1.0]` equal jitter).
- Single-packet blips recover in `0.5–1.0s`; multi-minute gateway outages are absorbed across ~2–4+ minutes of backoff (~3.5–7 minutes wall-clock including upstream attempt latency); user `Esc` cancels in 0ms.
- `stream_idle_timeout_ms = Some(300_000)` (5 minutes) converts silently stalled half-open TCP streams into retryable `stream-idle-timeout` errors.
  - **Semantic-event-gap caveat (Solaris SDK boundary)**: Solaris `llm/attempt.rs` applies `stream_idle_timeout_ms` to stream open (`open_fut`) and gaps between yielded `ModelStream` events (`delta`, `usage`, `result`). Wire-level SSE keepalive comments (`: keep-alive`), Anthropic `ping`, `signature_delta`, `redacted_thinking`, and buffered tool-call argument deltas do not emit a `ModelStream` event. Thus 5 minutes also bounds silent TTFT or single tool-call JSON generation gaps; users with extraordinarily slow endpoints can raise `stream_idle_timeout_ms` or set `stream_idle_timeout_ms = 0` under `[retry]` to disable it.
  - **Sideband inheritance tradeoff (Solaris SDK boundary)**: Solaris `runtime/sideband.rs` unconditionally inherits `profile.limits.model_retry` (`SidebandOptions` exposes no per-call override). All non-compaction Grow sidebands (`suggest_next_prompt` 4s, `goal_critic` 12s, `auto_classifier` 15s, `child_title` 15s, `recap` 20s, `session_title` 30s, `/btw` 45s) remain bounded by their outer `tokio::time::timeout` guards, and Solaris's `SidebandCancelGuard` is disarmed during backoff sleep so outer timeouts drop cleanly without corrupting journal accounting. During a persistent retryable outage, those sidebands now run until their outer timeout instead of failing after ~3.5s.

### 1.2 Optional `[retry]` Table in `$GROW_HOME/config.toml`
`ModelRetryConfig`:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRetryConfig {
    pub max_attempts: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub retry_on_mid_stream: bool,
}
```
Supported keys under `[retry]` (all optional, inheriting the resilient defaults above):
- `max_attempts`: integer in `1..=10` (`1` disables automatic retries; matches `solaris_agent::MAX_MODEL_RETRY_MAX_ATTEMPTS`).
- `initial_delay_ms`: integer in `0..=60_000` (`0` allows deterministic zero-delay testing; matches `solaris_agent::MAX_MODEL_RETRY_INITIAL_DELAY_MS`).
- `max_delay_ms`: integer in `0..=300_000` (must be `>= effective initial_delay_ms`; matches `solaris_agent::MAX_MODEL_RETRY_MAX_DELAY_MS`).
- `retry_on_mid_stream`: boolean (default `true`).
- `stream_idle_timeout_ms`: integer (`0` disables idle timeout -> `None`; `1..=86_400_000` sets `Some(ms)`; omitted defaults to `Some(300_000)`).

Strict fail-closed validation rules in `RuntimeConfig::from_toml_in`:
- If top-level `retry` is present and is **not** a TOML table (e.g., `retry = "fast"` or `retry = 5`), fail closed (`[retry] must be a table`).
- Any unknown key inside `[retry]` (e.g., `max_attempt`, `maxAttempts`, `idle_timeout_ms`) fails closed, naming the unrecognized key and the 5 valid keys.
- Integer keys MUST be parsed via `toml::Value::as_integer()` (rejecting floats, strings, booleans) followed by checked `u32::try_from` / `u64::try_from` **before** range checks so negative integers and narrowing overflows (e.g., `4_294_967_297`) never silently wrap.
- Cross-field validation checks effective `max_delay_ms >= effective initial_delay_ms` and names both effective values on failure (e.g. `max_delay_ms = 500` without overriding `initial_delay_ms = 1_000` fails closed).
- `merge_trusted_project_config` adds `"retry"` to `USER_ONLY_TOP_LEVEL` so project `.grow/config.toml` cannot override the user's network retry/timeout policy.

## 2. Profile Wiring & Isolated Live Hot-Reload (`controller.rs`, `live_config.rs`)

1. **`crates/grow-runtime/src/controller.rs::build_runtime_profiles`**:
   - Construct `let model_retry = cfg.model_retry.to_solaris_options();`.
   - Set `opts.limits.model_retry = Some(model_retry);` and `opts.limits.stream_idle_timeout_ms = cfg.stream_idle_timeout_ms;` on **every synthesized subagent profile** AND on the **root `grow` profile** (`root_opts.limits`).
   - **Precedence with durable `/limits`**: Solaris `runtime/host.rs::effective_limits` gives session-scoped durable `limitOverrides.streamIdleTimeoutMs` (set via `/limits stream_idle_timeout_ms=...`) strict precedence over profile defaults, and `Session::update_limits` does not support clearing `streamIdleTimeoutMs` with `0`/`null`. Thus editing `[retry].stream_idle_timeout_ms` updates sessions without an explicit durable `/limits` override; existing durable per-session overrides remain authoritative.
2. **Dedicated `ConfigDomain::Retry` (`crates/grow-runtime/src/live_config.rs`, `controller.rs`)**:
   - Add `ConfigDomain::Retry` and `pub retry: blake3::Hash` on `ConfigDomainHashes` (hashing `model_retry` + `stream_idle_timeout_ms`).
   - Include `ConfigDomain::Retry` in `needs_surface_update` (`controller.rs:1779-1784`) without setting `models_changed`, `skills_changed`, or `agents_changed`.
   - When only `[retry]` changes on disk, live reconciliation executes **only** `build_runtime_profiles(...)` + `UpdateSurfacePatch::new().with_profiles(profiles)` -> `state.server.update_surface(patch)` — zero `PromptCatalog` disk re-scans, zero provider swaps, zero `session.rebind`, and zero spurious `RuntimeEvent::ModelsUpdated` broadcasts.

## 3. Pager Retry Delay Display & Chronological Compaction Ordering (`crates/codegen/pager/`, `crates/codegen/pager-minimal/`)

### 3.1 Backoff Delay Display on `TurnActivity::Retrying`
- Add `delay_ms: u64` to `TurnActivity::Retrying` (`crates/codegen/pager/src/stream/tracker.rs`) and update all pattern matches/test literals across `pager` and `pager-minimal` (`crates/codegen/pager-minimal/src/live.rs`).
- Extract `delay_ms` in `RuntimeEvent::AttemptRetry` (`crates/codegen/pager/src/app/runtime_handler.rs`).
- Add a single shared formatter `format_retry_activity_core(attempt: u32, max_retries: u32, delay_ms: u64, reason: &str) -> String` (plus overflow-safe `format_retry_delay_short(delay_ms: u64) -> Option<String>`):
  - `0` -> `None`
  - `1..1_000` -> `Some(format!("{delay_ms}ms"))`
  - `>= 1_000` -> `let secs = delay_ms.saturating_add(500) / 1_000;` -> `< 60 => "{secs}s"`, `secs % 60 == 0 => "{}m"`, else `"{}m{}s"`.
- Shared helper formats all 8 combinations of `(max_retries > 0, delay_ms > 0, !reason.trim().is_empty())` consistently across:
  - `views/turn_status.rs` (appending `…`, e.g., `Retrying (4/10 in 8s · sse-error-token)…`, or `Retrying (2/4 · rate-limit)…` when `delay_ms == 0`),
  - `runtime_handler.rs` child `info.activity_label` (e.g., `Retrying (2/4 in 800ms · http-5xx, HTTP 502)`).
- Keep terminal title (`notifications/title.rs`) and `subagent.rs` concise (`Retrying (4/10)`).

### 3.2 Remove `PendingCompaction` Deferral & Place Compaction Safely via `StreamUpdateTracker`
- Remove dead `PendingCompaction`, `StreamUpdateTracker::pending_compaction`, `defer_compaction`, `note_context_used`, and `AgentSession::{defer_compaction, note_context_used}` (zero callers of `note_context_used` exist in v3).
- Add `StreamUpdateTracker::record_compaction_block(&mut self, block: RenderBlock, scrollback: &mut ScrollbackState)` (exposed via `AgentSession::record_compaction_block`) and route **both** `SessionEvent::CompactionCompleted` and the zero-token compaction lifecycle notice in `runtime_handler.rs` through it:
  - First check whether a streaming preview is actively open and uncommitted (`self.current_thinking` or `self.current_agent_msg` present in `scrollback` with `!scrollback.is_committed(id)`).
  - If **no** streaming preview is actively open and uncommitted (blocking compaction, manual `/compact`, tool-execution phase, idle, or already-committed streaming entries), append immediately at the tail via `scrollback.push_block(block)` without consulting `sampling_preview_entries` (so completed previews retained across tool calls in fullscreen mode never pull later compactions backwards).
  - If an uncommitted active streaming entry exists at `anchor_idx`, walk backwards **contiguously** (`anchor_idx - 1`, `anchor_idx - 2`, ...) only while the immediately preceding entry is both uncommitted (`!scrollback.is_committed(prev_id)`) AND belongs to `self.sampling_preview_entries.get(active_key)` (capturing an uncommitted finished `Thinking` block immediately preceding an actively streaming `AgentMessage` of the same attempt, while stopping immediately at any committed entry or non-preview block such as an interleaved `ToolCall`). Insert before that earliest contiguous uncommitted anchor via `scrollback.insert_block_before(anchor, block)` (keeping `current_agent_msg` at `is_last == true` in `pager-minimal` so half-streamed drafts are never print-once committed prematurely or preserved across mid-stream `AttemptRetry` discard).
- Result: every compaction in a multi-compaction turn appears immediately in chronological order without overwriting earlier compactions, without truncating `pager-minimal` mid-stream output, and without teleporting an earlier compaction directly above a later unrelated `TurnFailed`.

## 4. Verification Plan

- **Unit tests (`grow-runtime`)**:
  - `config.rs`: default `ModelRetryConfig` and `stream_idle_timeout_ms` parity between `RuntimeConfig::default()` and empty TOML, valid `[retry]` overrides (`stream_idle_timeout_ms = 0`, `initial_delay_ms = 0`), fail-closed rejection of non-table `retry`, unknown keys, floats, booleans/strings, negative integers, `u32` narrowing overflow (`4_294_967_297`), out-of-range bounds, and `max_delay_ms < initial_delay_ms`, plus `merge_trusted_project_config` ignoring project `[retry]`.
  - `live_config.rs`: `ConfigDomainHashes::diff_domains` classifies `[retry]` / `stream_idle_timeout_ms` changes strictly under `ConfigDomain::Retry` (NOT `ConfigDomain::Models`).
  - `controller.rs`: `build_runtime_profiles` populates `limits.model_retry` and `limits.stream_idle_timeout_ms` identically on both root `grow` and subagent profiles.
- **E2E test (`grow-runtime`)**:
  - Scripted `Protocol` failing 5 consecutive attempts with retryable `Error::model("transport", true)` (exceeding Solaris's old 4-attempt ceiling) then succeeding on attempt 6 under configured `[retry]` (`max_attempts = 8`, `initial_delay_ms = 0`, `max_delay_ms = 0`), verifying all 5 `AttemptRetry` events (`max_attempts = 8`) and clean final turn completion without error.
- **Unit tests (`pager`, `pager-minimal`)**:
  - `runtime_handler.rs` & `turn_status.rs`: `AttemptRetry` propagates `delay_ms` into `TurnActivity::Retrying`, shared formatter handles `0`, `750ms`, `8s`, `1m`, `1m5s`, and `u64::MAX` safely across root and child status, and preserves mid-stream discard & non-turn isolation invariants.
  - `runtime_handler.rs` & `tracker.rs`:
    1. Multiple `CompactionSettled` events within one turn emit distinct `SessionEvent::CompactionCompleted` blocks in chronological order between tool/message blocks, and a later `TurnFailed` appears after post-compaction work rather than directly beneath a deferred compaction block.
    2. Mid-stream background `CompactionSettled` arriving while `current_thinking` / `current_agent_msg` is actively streaming inserts before the uncommitted preview anchor, keeping `current_agent_msg` at `is_last == true` (uncommitted in `pager-minimal`), allowing trailing `TextDelta`s to append normally, and preserving clean mid-stream `AttemptRetry` discard (even when `current_thinking` is already committed while `current_agent_msg` is uncommitted).
  - `pager-minimal`: compiles cleanly with `TurnActivity::Retrying { delay_ms, .. }` and passes `live.rs` / `commit.rs` tests.
