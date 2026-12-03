## 1. Dependency Sync & Single-Logical-Provider Catalog (`grow-runtime`)
- [x] 1.1 Refresh `Cargo.lock` to pick up local `solaris-agent` `0.14.0`
- [x] 1.2 Replace `build_solaris_providers_and_key_map` with single-logical-provider `build_solaris_providers` emitting Solaris `v0.14.0` per-model `type`, `auth`, `baseUrl`, and `endpoint.headers` overrides only on diverging entries (never emitting explicit `null`)
- [x] 1.3 Remove `ActiveSessionState.model_key_map`, `canonicalize_solaris_model_key`, and all key-mapping indirection across `controller.rs` so canonical `<provider>/<slug>` keys flow 1:1 end-to-end

## 2. Structured Diagnostics & `attempt_retry` Projection (`grow-runtime`)
- [x] 2.1 Add `request_ref`/`attempt` to `RuntimeEvent::TextDelta` and `RuntimeEvent::ReasoningDelta`, and add `RuntimeEvent::AttemptRetry` in `crates/grow-runtime/src/events.rs`
- [x] 2.2 Implement `format_solaris_error_details` parsing Solaris `v0.13.0` nested `details.transport`, `rate-limit`, `stream-idle-timeout`, `incomplete-stream`, `invalid-stream`, `model-error`, and `context-overflow` fields, and wire it into `format_turn_failed_watch_message` and `attempt_retry`
- [x] 2.3 Project Solaris `delta.{requestRef, attempt}` and `attempt_retry` in `project_solaris_watch_event`

## 3. TUI & Headless Retry Handling (`pager`)
- [x] 3.1 Expose `AgentSession::handle_sampling_attempt` and wire `NotificationMeta.{sampling_request_id, sampling_attempt}` for live `TextDelta` / `ReasoningDelta` in `runtime_handler.rs`
- [x] 3.2 Handle `RuntimeEvent::AttemptRetry` in `runtime_handler.rs` (root + child views: discard uncommitted failed attempt preview, update `TurnActivity::Retrying` and child `activity_label`, ignore non-turn purposes) and refine `TurnActivity::Retrying` display in `views/turn_status.rs`
- [x] 3.3 Handle `RuntimeEvent::AttemptRetry` in `headless.rs` to truncate failed-attempt partial text/thought buffers in JSON output mode

## 4. Docs, Tests & Verification
- [x] 4.1 Update Solaris version notes in `docs/development.md` and `docs/architecture/README.md`
- [x] 4.2 Update and add unit/integration tests in `grow-runtime` (single-logical-provider multi-protocol validation + canonical `switch_model`/`conversation_spawn` for both default and override protocols, structured `turn_failed` formatting, `attempt_retry` projection) and `pager` (mid-stream draft discard preserving prior steps, pre-delta retry status, child retry status, non-turn retry isolation)
- [x] 4.3 Run `cargo test -p grow-runtime --lib --quiet`, `cargo test -p pager --lib --quiet`, `cargo build --release -p cli --bin grow`, `pty_e2e_smoke`, and `openspec validate --all --strict --no-interactive`; record `verification.md` and archive
