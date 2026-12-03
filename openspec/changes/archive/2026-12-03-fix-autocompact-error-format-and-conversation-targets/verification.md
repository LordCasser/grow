# Verification Record: `fix-autocompact-error-format-and-conversation-targets`

## Contract Coverage

1. **`context-compaction` — Grow profiles enable Solaris automatic compaction with cache-preserving defaults**
   - `crates/grow-runtime/src/controller.rs` (`build_solaris_profiles`): sets `ContextOptions { compaction: Some(CompactionOptions { model, tools_mode: None, ..Default::default() }) }` on the root `grow` profile and every synthesized subagent profile during both session creation and live surface reload (`UpdateSurfacePatch::with_profiles`). Resolves `cfg.compaction_model` via `model_key_map` when present and leaves `tools_mode: None` (Solaris default `Inherit`) to preserve prompt-cache prefixes.
   - Verified by `crates/grow-runtime/src/controller.rs` profile builder unit tests (`context.compaction.is_some()` and `tools_mode.is_none()` on both `grow` and `coder`).

2. **`client-surfaces` — Turn failure notices avoid redundant code duplication and surface readable context**
   - `crates/grow-runtime/src/controller.rs` (`format_turn_failed_watch_message`): extracts structured `error.details` fields (`source`, `status`, `upstream.type`, `estimatedInputTokens`/`availableInputTokens`, `elapsedMs`) when Solaris supplies them.
   - `crates/codegen/pager/src/app/runtime_handler.rs` (`format_turn_failed_detail`): eliminates `[code] code` duplication and maps standard Solaris error codes (e.g., `transport` → `[transport] Upstream connection interrupted`, `context-overflow` → `[context-overflow] Request exceeded model context window`) while preserving structured detail strings verbatim.
   - Verified by `grow-runtime` `format_turn_failed_watch_message` tests and `pager` `turn_failed_detail_avoids_code_duplication_and_surfaces_structured_reason`.

3. **`client-surfaces` — Cross-conversation actions identify targets by conversation title and refresh live and on replay**
   - `crates/codegen/pager/src/app/subagent.rs`: implements title-first `format_conversation_target_label` (falling back to `<short-role> (<6-char id>)` when untitled so same-role siblings remain distinct), `lookup_conversation_target_label`, 72-char `clamp_conversation_target_header`, and `refresh_conversation_target_labels_in_scrollback`.
   - `crates/codegen/pager/src/scrollback/blocks/tool/other.rs`: stores `target_conversation_id` and provides `retarget_conversation_label` for `"… → <target>"` and `"Consulted by <target>"`.
   - Wired across `acp/tracker.rs` (`conversation_send`, `conversation_ask`, `conversation_consulted`, `conversation_cancel`, `worktree_land`), `app/runtime_handler.rs` (`resolve_tool_target_label`, nested `parent_label`, live `SubagentUpdated` in-place refresh across root and child scrollbacks), `app/agent_view/session.rs` (`lookup_conversation_subject` for `conversation_observe` wait headers), `app/agent_view/history_window.rs` (`project_transcript_messages` and `apply_history_page_loaded`), and `app/root/dispatch/task_result.rs` (child history page hydration).
   - Verified by `cross_conversation_targets_use_title_and_refresh_on_late_sideband_title`, `conversation_observe_wait_resolves_child_conversation_subject`, and `historical_replay_hydration_resolves_cross_conversation_target_titles`.

## Executed Checks

| Check | Command | Result |
| --- | --- | --- |
| `grow-runtime` unit tests | `cargo test -p grow-runtime --lib --quiet` | **91 passed**, 0 failed (2.37s) |
| `pager` unit tests | `cargo test -p pager --lib --quiet` | **6,657 passed**, 0 failed, 7 ignored (11.26s) |
| Release binary build | `cargo build --release -p cli --bin grow` | **Succeeded** (`./target/release/grow`) |
| PTY E2E smoke suite | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4` | **29 passed**, 0 failed, 1 filtered out (36.22s) |
| OpenSpec strict validation (pre-archive & post-archive) | `openspec validate --all --strict --no-interactive` | Passed |
