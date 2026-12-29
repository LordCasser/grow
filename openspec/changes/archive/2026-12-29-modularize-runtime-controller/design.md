# Design: Modularize `grow-runtime` `RuntimeController`

## Module Layout & Boundaries

`crates/grow-runtime/src/controller.rs` becomes `crates/grow-runtime/src/controller/` with 9 cohesive production submodules plus `tests.rs`:

| Submodule | Responsibility |
| --- | --- |
| `mod.rs` | Public facade & re-exports, core state types (`RuntimeController`, `ActiveSessionState`, `SessionPoolState`, `NewSessionParams`, `ControlWatermark`, `ControlApplyOutcome`, `PromptStatusSnapshot`, `ExplicitSkillSelection`, `RecapGateState`), constructor, background services (`spawn_mcp_pool_reconciler`, `spawn_config_watcher`), pool lookup helpers, and shared session metadata/usage/context helpers. |
| `surface.rs` | Live config hot-reload (`reconcile_from_disk*`), MCP/hooks/skills catalogs and overrides, tool overrides, session limits, and CLI overrides. |
| `session_lifecycle.rs` | Session creation/resume/fork/rewind/close/shutdown (`new_session`, `load_session`, `fork_session*`, `rewind_session*`, `open_or_create_volume`, `teardown_session_state`, `close_session*`, `shutdown`). |
| `session_query.rs` | Read-only inspection & sideband operations (`snapshot*`, `latest_main_turn_id_for`, `reconcile_main_turn_for`, `query_prompt_status_for`, `has_pending_background_or_root_work`, `wait_for_background_work`, `wait_until_idle*`, `list_sessions*`, `search_sessions*`, `read_*`, `compact_session*`, `ask_btw*`, `session_recap*`, `suggest_next_prompt`, `start_trajectory_viewer*`). |
| `prompts.rs` | Foreground prompt submission (`submit_prompt*`), cancel/withdraw, draft-queue editing/draining/steering (`queue_*`, `drain_next_ready_draft_*`), skill expansion, prompt request IDs, local shell/bash turns, and background/scheduled task controls. |
| `controls.rs` | Serialized control switches (`switch_model*`, `switch_agent*`, `switch_behavior*`, `commit_control_updates_locked`, `flush_pending_controls_if_idle`), permission mode, HITL `resolve_interaction*`, Plan approval/reconstruction, and Goal slash/state controls. |
| `runtime_policies.rs` | Solaris SDK integration builders: `build_spawn_resolver`, stop/goal settle policies, `build_binding_fallback_policy`, `build_model_error_policy`, `sync_main_binding_into_state`, `build_runtime_providers`, and `build_runtime_profiles`. |
| `watch_projector.rs` | Live session event drivers (`spawn_watch_driver`, `project_watch_event`, `publish_live_usage_and_goal`, `spawn_interaction_driver`, `spawn_goal_command_driver`, `spawn_scheduler_subagent_bridge`) and tool/error/task-board projection (`format_turn_failed_detail`, `parse_task_board_items`, `extract_tool_call_*`). |
| `history.rs` | `IndexedHistoryReader` (`Session` / `SessionInspector`), paginated transcript projection (`read_messages_page_indexed`), cancelled partial output interleaving, rewind point resolution, timeline catalog, prompt history, subagent entry projection, and `build_runtime_snapshot`. |
| `tests.rs` | Existing `#[cfg(test)] mod tests` moved verbatim to keep production files concise while maintaining access to internal helpers via `use super::*;`. |

## API Preservation Invariant

Every item previously exposed as `pub` or `pub(crate)` by `crate::controller` is re-exported at the exact same path in `controller/mod.rs`. All `impl RuntimeController` inherent methods split across `surface.rs`, `session_lifecycle.rs`, `session_query.rs`, `prompts.rs`, and `controls.rs` remain inherent methods on `RuntimeController` with unchanged signatures and visibility.
