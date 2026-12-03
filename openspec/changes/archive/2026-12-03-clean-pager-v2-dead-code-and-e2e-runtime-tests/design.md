# Design: clean-pager-v2-dead-code-and-e2e-runtime-tests

## Strategy

1. **Zero-warning `pager-render` & `pager` cleanup**:
   - Replace deprecated `fetch_update` with `try_update` (`prompt_images.rs`, `media.rs`, `wrap_restore.rs`).
   - Delete unreachable `_` arms left over from the deleted external `#[non_exhaustive]` ACP crate (`acp/tracker.rs`, `slash/acp_command.rs`).
   - Delete dead V2 production code with zero callers anywhere (`app/agent_view/goal.rs`, `acp/mod.rs::wait_for_exit_not_supported`, `acp/tracker.rs::{error_code, extract_raw_value_text}`, `runtime_handler.rs::{project_ui_notice, apply_ui_notice, apply_models_state_update}`, `agent_view/{interactions::dismiss_resolved_interaction, links::rect_occluded, plan::activate_completed_plan_details, queue_edit::cancel_editing_queued_for_lost_row, session::{apply_child_todo_plan, advance_reconnect_cursor, mark_reload_todo_update}}`, `app/session/mod.rs::{last_cleared_goal_id, defer_authoritative_model_change, clear_deferred_authoritative_model_change, control_status, BehaviorControlResolution::{Rejected, ConfirmationRequired}}`, `app/subagent.rs::set_replay_grow_home_for_tests`, `config_toml_edit.rs::set_hint`, `scrollback/state/mod.rs::retarget_entry_ids`, `headless.rs` redundant `cancel_sent`, `headless/reducer/{mod::max_turns, acp::MaxTurnsReached}`, unused imports, unused fields on `SessionFlags` / `SessionMatch` / `TranscriptNode` / `TranscriptEvent` / `TranscriptSession` / `TranscriptSnapshot`).
   - Gate remaining test-only helpers (`session_load_identity`, `workflow_ingest`, `trajectory_ready_url`, `restart_minimal_transcript_after_reload`, `with_immutable_event_id`, `TemporaryTranscriptTree`, `read_config_document_for_edit`, `visible_history_session`, `active_toast_message`, `clear_transport_interactions_for_session`, `mark_reload_replay_seen`, `note_history_applied`, `defer_authoritative_agent_change`, `resolve_send_now_awaiting_confirm`, `history_window` test getters, `TranscriptProjection::from_trace`) with `#[cfg(test)]` so production builds compile zero dead code while preserving all 6,684 existing unit tests.
   - Update stale V2 comments in `memory_release.rs` (`updates.jsonl`) and `screen_mode_relaunch.rs` (`--no-leader`).

2. **Repair & neutralize `grow-runtime` E2E test suite**:
   - Move `crates/grow-runtime/tests/e2e_solaris_runtime.rs` to `crates/grow-runtime/tests/e2e_runtime.rs`.
   - Replace `OverrideScopeKind::SessionMemory` with `OverrideScopeKind::Session` and update the close/reopen MCP override assertion to match the archived durable `OverrideScope::Session` behavior (MCP overrides survive reopen instead of resetting).
