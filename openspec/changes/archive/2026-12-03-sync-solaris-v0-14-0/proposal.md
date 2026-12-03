# Proposal: Sync Grow v3 to Solaris Agent SDK v0.14.0

## Why
Solaris Agent SDK `v0.13.0` and `v0.14.0` now natively solve the root causes behind Grow's multi-protocol provider workarounds, opaque `[transport] transport` errors, and silent or duplicated mid-stream retry output:
1. `v0.14.0` adds per-model transport overrides (`type`, `auth`, `baseUrl`, `endpoint`, `outputLimitField`) directly on `provider.models[]`, eliminating Grow's synthetic `<provider>--<protocol>[--<hash>]` provider splitting and `model_key_map` translation layer.
2. `v0.13.0` adds built-in automatic model retry (`Profile.limits.model_retry`), emits the `attempt_retry` WatchStream event alongside `(requestRef, attempt)` on `delta` events, and attaches structured prose-free diagnostics (`details.transport`, `rate-limit`, `stream-idle-timeout`, `incomplete-stream`, `invalid-stream`, `model-error`) to `turn_failed` and `attempt_retry`.

## What Changes
- Sync workspace lockfile (`Cargo.lock`) to local `solaris-agent` `0.14.0`.
- Replace synthetic multi-protocol provider splitting (`build_solaris_providers_and_key_map`, `ActiveSessionState.model_key_map`, `canonicalize_solaris_model_key`) in `grow-runtime` with single-logical-provider emission (`build_solaris_providers`) using Solaris `v0.14.0` native per-model `type`, `auth`, `baseUrl`, and `endpoint.headers` overrides.
- Propagate Solaris `delta` `(requestRef, attempt)` on `RuntimeEvent::TextDelta` / `ReasoningDelta` and add `RuntimeEvent::AttemptRetry` projected from Solaris `WatchStream` `attempt_retry`.
- Update `format_turn_failed_watch_message` and `format_solaris_error_details` to parse Solaris `v0.13.0` structured `details` (including nested `details.transport.{source, status, bytes, elapsedMs}`, `retryAfterMs`, `limit`, `bytes`, `invalid-stream`, `upstream.type`).
- Handle `RuntimeEvent::AttemptRetry` in `pager` (root + child TUI views via `StreamTracker::handle_sampling_attempt` discard + `TurnActivity::Retrying` status display, plus headless JSON buffer truncation).
- Update developer docs referencing older Solaris SDK versions.

## Capabilities

### New Capabilities
- None (extends existing `model-sampling` and `client-surfaces` contracts).

### Modified Capabilities
- `model-sampling`: Replace synthetic split-protocol provider mapping with single logical Solaris providers using native `v0.14.0` per-model transport overrides so every configured model uses canonical `<provider>/<slug>` end-to-end.
- `client-surfaces`: Parse Solaris `v0.13.0` structured failure diagnostics and surface automatic `attempt_retry` status while cleanly discarding uncommitted mid-stream draft blocks from failed attempts.

## Impact
- `Cargo.lock`
- `crates/grow-runtime/src/events.rs`, `crates/grow-runtime/src/controller.rs`
- `crates/codegen/pager/src/app/runtime_handler.rs`, `crates/codegen/pager/src/app/session/mod.rs`, `crates/codegen/pager/src/views/turn_status.rs`, `crates/codegen/pager/src/headless.rs`
- `docs/development.md`, `docs/architecture/README.md`
