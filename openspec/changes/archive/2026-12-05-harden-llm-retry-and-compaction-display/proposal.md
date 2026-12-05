# Proposal: Harden LLM exponential-backoff retry and fix chronological compaction display

## Why

Forensic investigation of real long-running Grow v3 Goal sessions (e.g., `01a243f6-a991-7ec0-a2c5-0c57d06bdc1b`) exposed two distinct reliability and observability defects:

1. **Fragile LLM network retry defaults & missing stream idle watchdog**: `grow-runtime` never configures `ProfileLimits.model_retry` or `ProfileLimits.stream_idle_timeout_ms` on root or subagent profiles. Solaris falls back to its minimal library defaults (`max_attempts = 4`, `initial_delay_ms = 500`, `max_delay_ms = 30_000`, `stream_idle_timeout_ms = None`), yielding only ~1.75–3.5 seconds of total client exponential backoff across 3 retries and zero protection against silently stalled half-open TCP streams. A brief 1–3 minute upstream gateway outage (such as simultaneous `sse-error-token` failures across active streams) aborts a 55-minute Goal turn prematurely.
2. **Misleading deferred compaction display in Pager**: `runtime_handler.rs` buffers `CompactionSettled` via legacy `StreamUpdateTracker::defer_compaction` into a single `pending_compaction` slot (whose `note_context_used` updater has zero callers in v3) and flushes it only inside `finish_turn()`. In multi-compaction turns this silently overwrites earlier compactions and teleports the last compaction's `Context compacted: X -> Y tokens` block to sit directly above a later unrelated `✗ Turn failed`, creating the false impression that compaction caused the turn failure.

## What Changes

- **Grow LLM retry & idle-timeout defaults + `[retry]` user config (`grow-runtime`)**:
  - Introduce `ModelRetryConfig` and `stream_idle_timeout_ms` on `RuntimeConfig` with resilient built-in exponential-backoff defaults (`max_attempts = 10`, `initial_delay_ms = 1_000`, `max_delay_ms = 60_000`, `retry_on_mid_stream = true`, `stream_idle_timeout_ms = Some(300_000)`), covering ~2–4+ minutes of pure backoff (with Solaris's `[0.5, 1.0]` equal jitter and `Retry-After` respect) while keeping first-retry recovery snappy (0.5–1s) and turning silent TCP stalls into retryable `stream-idle-timeout` attempts.
  - Support optional user-only `[retry]` overrides in `$GROW_HOME/config.toml` with strict fail-closed validation matching Solaris bounds (non-table `[retry]`, unknown keys, floats/negative integers, `max_attempts` outside `1..=10`, `initial_delay_ms > 60_000`, `max_delay_ms > 300_000`, `max_delay_ms < initial_delay_ms`, `stream_idle_timeout_ms` `0` to disable or `1..=86_400_000`).
  - Wire `limits.model_retry` and `limits.stream_idle_timeout_ms` onto both the root (`grow`) profile and every synthesized subagent profile in `build_runtime_profiles`, covering turn sampling, compaction, and sideband probes, and track them under a dedicated `ConfigDomain::Retry` so live config hot-reload updates open sessions via `UpdateSurfacePatch::with_profiles` without rebuilding prompt catalogs, rebinding models, or emitting spurious `ModelsUpdated` broadcasts.
- **Retry backoff visibility & chronological compaction rendering (`pager`, `pager-minimal`)**:
  - Surface `delay_ms` from `RuntimeEvent::AttemptRetry` on `TurnActivity::Retrying` via a shared formatter so turn status and subagent activity labels display the scheduled backoff wait (e.g., `Retrying (4/10 in 8s · sse-error-token)…`).
  - Remove dead `PendingCompaction` / `defer_compaction` / `note_context_used` buffering and route both `SessionEvent::CompactionCompleted` and zero-token compaction notices through `StreamUpdateTracker::record_compaction_block`, inserting before any active uncommitted streaming preview (preserving `pager-minimal` `is_last` streaming and mid-stream retry discard invariants) and otherwise appending immediately at the tail in chronological order.
- **Developer documentation**: Update `docs/architecture/README.md` and `crates/grow-runtime/README.md` to document `[retry]` and profile retry/watchdog defaults.

## Non-Goals

- Modifying upstream `solaris-agent` SDK retry algorithms or raising Solaris's `MAX_MODEL_RETRY_MAX_ATTEMPTS = 10` ceiling.
- Adding application-layer retry loops outside Solaris's authoritative attempt accounting and 0ms `Esc` cancellation boundary.
- Changing session title generation or resume-picker naming (handled in a separate dedicated OpenSpec change).
