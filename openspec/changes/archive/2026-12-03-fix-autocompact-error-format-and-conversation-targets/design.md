# Design: Auto-Compaction Wiring, Turn Error Formatting, and Title-First Conversation Targets

## 1. Solaris Auto-Compaction on Root and Subagent Profiles (`grow-runtime`)
- In `build_solaris_profiles` (`crates/grow-runtime/src/controller.rs`), resolve `cfg.compaction_model` through `model_key_map` when present in `merged_models` (matching `compact_session_for`), and build:
  ```rust
  let context_opts = ContextOptions {
      headroom_tokens: None,
      compaction: Some(CompactionOptions {
          prompt: None,
          background_trigger_ratio: None, // Solaris default 0.75
          blocking_limit_ratio: None,     // Solaris default 0.95
          model: compaction_model,
          tools_mode: None,               // Solaris default Inherit (preserves prompt cache)
      }),
      recall_synthesis: None,
  };
  ```
- Attach `opts.context = Some(context_opts.clone())` to every subagent profile and `root_opts.context = Some(context_opts)` to `grow`. Because live config reloads call `build_solaris_profiles` + `UpdateSurfacePatch::with_profiles`, `compaction_model` updates propagate live automatically.

## 2. Clean `TurnFailed` Formatting (`grow-runtime` + `pager`)
- In `grow-runtime::controller::project_solaris_watch_event` (`"turn_failed"`): preserve `error.message` and append concise structured `error.details` fields (such as `source`, `status`, `elapsedMs`, `estimatedInputTokens`, `availableInputTokens`) when present.
- In `pager::app::runtime_handler` (`RuntimeEvent::TurnFailed`): format via `format_turn_failed_detail(code, message)`:
  - When `message` is empty or case-insensitively equals `code`, map well-known Solaris codes (`transport`, `stream-idle-timeout`, `incomplete-stream`, `context-overflow`, `rate-limit`, `overloaded`, `invalid-request`, `turn-step-limit`, `turn-model-limit`, `turn-tool-limit`, `turn-duration-exceeded`) to clear human-readable explanations while retaining `[code]`, instead of duplicating `[transport] transport`.
  - When `message` carries distinct detail, render `[{code}] {message}` (or `{message}` if `code` is empty).

## 3. Title-First Cross-Conversation Targets & Retroactive Refresh (`pager`)
- Single source of truth in `crates/codegen/pager/src/app/subagent.rs`:
  - `format_conversation_target_label(info: &SubagentInfo, target_id: &str) -> String`:
    1. If `info.description` (after stripping any `[tag]` prefix) is non-empty and differs from `target_id`, return that title directly.
    2. Otherwise, if `info.subagent_type` yields a non-generic role, return `<short_role> (<6-char id>)` (taking the suffix after `/` so `Software-engineering/software-architect` becomes `software-architect (11afb7)`) so untitled sibling conversations remain immediately distinguishable.
    3. Otherwise return `target_id`.
- Scrollback header clamping: clamp scrollback target headers at 72 chars (instead of 40) so semantic titles are not prematurely clipped; spinner waits (`Waiting on …`) continue using `MAX_ACTIVITY_SUBJECT_CHARS` (40) with the title first so it is never eaten by a long role prefix.
- Retroactive + historical refresh:
  - Add `pub target_conversation_id: Option<String>` and `retarget_conversation_label(&mut self, new_target: &str) -> bool` on `OtherToolCallBlock`.
  - Populate `target_conversation_id` in `tracker.rs` for `conversation_send`, `conversation_ask`, `conversation_consulted`, `conversation_cancel`, and `worktree_land`.
  - In `ensure_child_subagent`, whenever a child's title/metadata updates, refresh all matching `OtherToolCallBlock` entries in `root.scrollback` and `root.subagent_views`.
  - In `apply_history_page_loaded` / `task_result.rs` / `project_transcript_messages`, refresh cross-conversation target labels in the hydrated scrollback against `root.session.subagent_sessions`.
  - Also resolve nested `parent_label` in `ensure_child_subagent` via `format_conversation_target_label` when `parent_id != "main"`.
