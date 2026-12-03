# Verification: `sync-solaris-v0-14-0`

## Scope Verified
1. **Single logical Solaris provider (`v0.14.0`)**:
   - `Cargo.lock` resolves `solaris-agent` to `0.14.0`.
   - `build_solaris_providers` emits strictly one logical provider per Grow `[provider.<id>]`, omitting per-model transport override keys on single-protocol providers and default-backend models, and emitting only diverging `type`, `auth`, `baseUrl`, and `endpoint.headers` overrides without explicit `null`.
   - `ActiveSessionState.model_key_map` and `canonicalize_solaris_model_key` removed cleanly.
   - Verified by `single_logical_provider_uses_solaris_v0_14_per_model_overrides_and_canonical_spawn`: mixed `magpie` (`responses` default + `messages` + custom `chat_completions`) passes Solaris `v0.14.0` validation and supports canonical `switch_model` and `conversation_spawn` for both `magpie/grok-4.7-fast` and `magpie/claude-opus-5-5`.
2. **Structured diagnostics & `attempt_retry` (`v0.13.0`)**:
   - Verified by `format_turn_failed_watch_message_parses_solaris_v0_13_structured_details` covering `details.transport` (`stream-read-exception`, `http-5xx`), `rate-limit`, `stream-idle-timeout`, `incomplete-stream`, `invalid-stream`, and `model-error`.
   - Verified by `project_solaris_watch_event_emits_delta_attempt_metadata_and_attempt_retry` for `delta.{requestRef, attempt}` propagation and `RuntimeEvent::AttemptRetry` projection.
3. **Pager TUI & headless retry handling**:
   - Verified by `attempt_retry_discards_failed_draft_preserves_prior_step_and_updates_retry_activity`, `attempt_retry_pre_delta_and_child_conversation_update_status_cleanly`, and `json_emitter_truncates_failed_attempt_buffers_without_losing_prior_step`.

## Commands & Results
- `cargo test -p grow-runtime --lib --quiet`: **96 passed; 0 failed** (2.68s).
- `cargo test -p pager --lib --quiet`: **6670 passed; 0 failed; 7 ignored** (11.54s).
- `cargo build --release -p cli --bin grow`: **succeeded** (`Compiling solaris-agent v0.14.0`, 1m 02s).
- `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=2`: **28 passed; 1 failed** (`small_screen_tip_survives_slow_turn`: host macOS clipboard currently holds an image so the hint row painted `Image in clipboard · ctrl+v to paste` in place of the small-screen tip; unrelated to this change).
- `openspec validate --all --strict --no-interactive`: **passed** (pre-archive and post-archive).
