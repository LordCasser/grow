# Design: Child Conversation Turn Footer & Immediate Goal Activation

## 1. Child Conversation Turn Lifecycle & Parent-Delivery Footer (`pager`)

### Root Causes
- `ensure_child_subagent` (`runtime_handler.rs`) sets `info.finished = true` on `SubagentUpdated` without capturing `duration_ms`. When `RuntimeEvent::TurnCompleted` subsequently arrives, `if !info.finished` is skipped and `elapsed` defaults to `Duration::ZERO`, rendering `Worked for 0.0s`.
- `RuntimeEvent::ConversationPhaseChanged` calls `finalize_finished_child_view(child, elapsed)` unconditionally on every terminal lifecycle (`"idle"`, `"closed"`, `"completed"`, `"failed"`, `"cancelled"`, `"terminated"`), even at spawn-time `idle` (`ran_turn == false`) or right after `TurnCompleted`.
- `finalize_finished_child_view` only called `tracker.finish_turn` (not `session.finish_turn` + `mark_turn_finished`) and keyed the marker globally as `subagent-finished:{sid}` rather than per `turn_id`, leaving `child.session.state` stuck in `TurnRunning` and breaking elapsed accounting across multi-phase child conversations.
- `SubagentInfo` did not persist `parent_id`, and `SessionEvent::TurnCompleted` carried no delivery provenance, so child phase summaries looked identical to human-facing root turns.

### Solution
1. **Per-turn child finalization ownership**:
   - Add `parent_id: Option<Arc<str>>` and `last_finalized_turn_id: Option<Arc<str>>` to `SubagentInfo`.
   - On child `RuntimeEvent::TurnStarted`: reset `started_at = now` when `finished || turns == 0`, clear `duration_ms = None`, clear `finished = false`, `status = None`, `error = None`, increment `turns`, and call `ensure_streaming_turn_active(child, &turn_id)`.
   - On child `RuntimeEvent::TurnCompleted`: compute honest `elapsed: Option<Duration>` in priority order: `child.turn_elapsed()` → `(!info.finished && info.turns > 0).then(|| info.started_at.elapsed())` → `info.duration_ms.map(Duration::from_millis)` (never fabricating `Duration::ZERO`). Deduplicate per `turn_id` via `last_finalized_turn_id`, record `duration_ms`, emit the parent `SubagentBlock::completed` once, and call `finalize_finished_child_view(child, elapsed, Some(&turn_id), &parent_label, parent_id.as_deref())`, which calls `child.session.finish_turn(&mut child.scrollback)` + `child.mark_turn_finished()` and pushes one `SessionEvent::TurnCompleted` keyed by `subagent-turn:{sid}:{turn_id}`.
   - On child `RuntimeEvent::ConversationPhaseChanged`: never emit a `SessionEvent::TurnCompleted` marker on `"idle" | "closed" | "completed"`; only settle running blocks and update `SubagentInfo` lifecycle metadata. For abnormal termination (`"cancelled" | "terminated"`) or `finalize_killed_subagent`, emit `SessionEvent::TurnCancelled` (if not already finalized) rather than `TurnCompleted`.
   - On `ensure_subagent_child_replayed`: pass `elapsed: info.duration_ms.map(Duration::from_millis)` and the resolved parent label/ID; skip pushing a replay fallback marker if `child_view.scrollback` already ends with a `SessionEvent::TurnCompleted`.
2. **Explicit parent-delivery visual framing**:
   - Extend `SessionEvent::TurnCompleted { elapsed: Option<Duration>, delivered_to: Option<String> }` and `SessionEventBlock.delivered_to_id: Option<String>`.
   - Root turns keep `delivered_to: None` and render identically (`Worked for …`, no left rail).
   - Child turns set `delivered_to: Some(parent_label)` (where root parent is `"main"` and nested child parent resolves to its semantic title via `lookup_conversation_target_label` + `clamp_conversation_target_header`) and render with `AccentStyle::static_color(accent_assistant)` (matching `↳ Delegated from …`) plus styled spans: bold `↗ Reported`, muted ` to `, bold `<parent>`, and optional muted ` · Worked for <elapsed>`.
   - Extend `refresh_conversation_target_labels_in_scrollback` so sideband title updates for a nested parent also refresh `SessionEvent::TurnCompleted.delivered_to` (and `UserPromptBlock.delegated_from` via `delegated_from_id` if present, or existing refresh hooks).

## 2. Immediate Goal Activation & `/goal set` Availability (`grow-runtime`, `pager`)

### Root Causes
- Switching `/behavior goal` switches `state.behavior` and sets Solaris `settlePolicy = "goal"`, but `submit_prompt_for` and draft-queue drains do not create `GoalState` when the user submits their task prompt. `state.goal` stays `None` (so `[:: Goal: Active]` does not appear and `/goal status` / `get_goal` report no active Goal) until/unless the model calls `create_goal` later in the turn.
- `GoalCommand::suggest_args` (`slash/commands/goal.rs` and `slash/acp_command.rs`) gates `set` behind `ctx.behavior_mode != BehaviorId::Goal && !has_unfinished_goal`, hiding `set` whenever the user is in `Goal` behavior without an active Goal.
- `RuntimeEvent::GoalUpdated` in `pager` carried `prev_floor` unconditionally across distinct Goals instead of resetting the floor when `created_at` changes.

### Solution
1. **Prompt-admission Goal bootstrap in `grow-runtime`**:
   - Add `maybe_bootstrap_goal_from_user_prompt(state, event_tx, plain_text)`: when `*state.behavior.read() == BehaviorId::Goal`, `plain_text.trim()` is non-empty, and `state.goal` is `None` or `Some(GoalStatus::Completed)`, immediately create `GoalState::new_with_baseline_usage(objective, None, read_goal_usage_totals(&state.session))`, reset `state.gate.reset_goal_progress_baseline()`, persist `meta.goal_state`, and emit `RuntimeEvent::GoalUpdated(Some(goal))` before `submit_parts`.
   - Preserve `GoalStatus::Active`, `GoalStatus::Paused`, and `GoalStatus::Blocked` untouched so paused/blocked recovery and accumulated spending remain intact.
   - Invoke this helper across all root user-prompt submission paths after `flush_pending_controls_if_idle` (`submit_prompt_for`, `drain_next_ready_draft_if_idle`, `submit_queued_draft_now_for`, and watch-driven idle draft drain).
   - Update `behavior_overlay_prompt(BehaviorId::Goal)` in `presets.rs` so the model knows the Goal is already active from the user's prompt.
2. **`/goal set` completion & fresh Goal timer floor in `pager`**:
   - Offer `set` whenever `!has_unfinished_goal` in both `slash/commands/goal.rs` and `slash/acp_command.rs`.
   - In `RuntimeEvent::GoalUpdated`, carry `prev_floor` only when `prev.created_at == next.created_at`.
