# Proposal: Fix Child Conversation Turn Footer & Immediate Goal Activation

## Why

Two live TUI and runtime UX regressions disrupt multi-conversation and Goal workflows:

1. **Duplicate / `0.0s` `Worked for` footers and ambiguous reply destination in child conversations**:
   - Both `RuntimeEvent::TurnCompleted` and `RuntimeEvent::ConversationPhaseChanged("idle"|"closed")` call `finalize_finished_child_view`, and when `SubagentUpdated` or a spawn-time `idle` flips `info.finished = true` before `TurnCompleted`, `elapsed` degrades to `Duration::ZERO` (`Worked for 0.0s`). Additionally, `finalize_finished_child_view` fails to reset `child.session.state` to `Idle` or key markers per `turn_id`, breaking multi-phase child conversations.
   - Child conversation replies end with the same plain muted `Worked for …` marker as root replies, leaving users unsure whether a child's phase summary is addressed to the human or has already been reported back to its parent conversation.
2. **Delayed Goal activation and blocked `/goal set` after switching to `Goal` behavior**:
   - Switching from `orchestrator` (or another behavior) to `goal` and sending the next user message does not bootstrap `GoalState` at prompt admission; the top `[:: Goal: Active]` bar stays absent and `/goal` / `get_goal` report `No active Goal in this session.` until the model eventually calls `create_goal` on its own.
   - Meanwhile, `/goal` completions hide `set` whenever `behavior_mode == BehaviorId::Goal && !has_unfinished_goal`, preventing users from invoking `/goal set` after switching to `goal` or clearing a goal.

## What Changes

1. **Single authoritative per-turn child footer with explicit parent-delivery provenance (`pager`)**:
   - Store `parent_id` and `last_finalized_turn_id` on `SubagentInfo`, reset child turn state & elapsed anchors cleanly across phases, make `RuntimeEvent::TurnCompleted` the single authoritative emitter of child turn-completion markers (eliminating spurious `0.0s` and duplicate `Worked for` entries from `ConversationPhaseChanged`), and use `SessionEvent::TurnCancelled` for killed/cancelled children.
   - Extend `SessionEvent::TurnCompleted` with optional `delivered_to: Option<String>` (plus `delivered_to_id` on `SessionEventBlock` for live nested parent title refresh) so child phase completions render with an `accent_assistant` left rail and `↗ Reported to <parent> · Worked for <elapsed>` (omitting duration instead of fabricating `0.0s` when duration is unknown).
2. **Immediate Goal activation on prompt admission & `/goal set` availability (`grow-runtime`, `pager`)**:
   - In `grow-runtime`, immediately bootstrap an `Active` `GoalState` from the user's non-empty prompt before `submit_parts` whenever `behavior == BehaviorId::Goal` and no active/paused/blocked Goal exists (`None` or `Completed`), persisting metadata and emitting `RuntimeEvent::GoalUpdated` immediately (while preserving `Paused`/`Blocked` Goals untouched per existing recovery rules).
   - Update `behavior_overlay_prompt(BehaviorId::Goal)` to reflect automatic Goal activation, reset `GoalDisplayState` elapsed floor in `pager` when a brand-new Goal replaces a previous Goal, and expose `/goal set` in slash completion whenever `!has_unfinished_goal` regardless of current behavior mode.

## Impact

- Affected specs: `client-surfaces`, `behavior-goal`
- Affected crates: `grow-runtime`, `pager`
