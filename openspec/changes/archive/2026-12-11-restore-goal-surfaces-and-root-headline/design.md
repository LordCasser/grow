# Design: Restore Goal Surfaces, Root Task Headline, and Fence Label Hygiene

## Context

Grow v3 manages `Goal` as a host-persisted session objective (`GoalState`) and native runtime `BehaviorId::Goal` gated by `GROW_GOAL` (enabled by default), while Solaris `TaskBoard` provides per-conversation task lists plus an optional `active_headline` summarizing current work. Separately, recent Markdown fence-label separation made `code_language` visible on its own line in Pager's theme, exposing edge cases for inline Mermaid rendering and escaped fence info strings.

## Decisions

### 1. Pre-Projection `Goal` Availability Uses `GROW_GOAL`
- Introduce a single helper `grow_goal_enabled() -> bool` (`config::env_bool("GROW_GOAL").unwrap_or(true)`).
- In `AgentView::behavior_supported(BehaviorId::Goal)`, once `session.tracker.behavior_availability()` is `Some(avail)`, honor `avail.goal_available`; before that projection arrives, return `grow_goal_enabled()` instead of scanning `available_commands` for `"goal"`.
- In `/dashboard` (`open_dashboard` selection context, `CommandContext` construction, and `/behavior` + `/permission` selection-context refreshes), pass `grow_goal_enabled()` for `goal_available` rather than `false`.

### 2. `TaskBoard.active_headline` Projection and Zero-Regression Layout
- Add `active_headline: Option<String>` (normalized to the first non-empty trimmed line) to `TodoPane`.
- Update `hydrate_task_board` and `update_task_board_with_rev` to carry `active_headline` alongside `items` and `rev`, preserving monotonic `rev` guards on live/incremental updates and resetting cleanly on authoritative snapshots or legacy `hydrate_todos` calls.
- When `active_headline` is `None`, `TodoPane::desired_height`, `TodoPane::render`, `pager-minimal::todo::todo_panel_visible`, `todo_panel_height`, and `todo_panel_lines` keep 100% identical row counts and output.
- When `active_headline` is `Some`:
  - `TodoPane` reserves one header row above the list (and offsets mouse hit-testing by 1 row).
  - `pager-minimal` renders the bold `◆ <headline>` row at the top of the todo panel, keeps `todo_panel_height` equal to `todo_panel_lines(...).len()`, and makes the panel visible during a running turn even before discrete todo items are added.
  - Dashboard `top_level_activity` prefers the root `TodoPane::active_headline()` when `resolve_turn_activity()` reports generic `TurnActivity::Waiting(WaitingReason::Model)`, without masking concrete tool, command, or input-needed states.

### 3. Minimal Mode `Goal` Status, Session Rebind Cleanup, and `/rewind` Baseline Clamping
- Add `pager::minimal_api::agent_goal_summary(&AgentView) -> Option<(&'static str, &str, bool)>` returning `(status_label, objective, is_warning)` from `session.goal_state`.
- In `pager-minimal::live::render_prompt_info`, enrich the `"goal"` behavior badge when `BehaviorId::Goal` has a `GoalState`, and append a dedicated `"goal · <status>"` (with truncated single-line objective when non-empty) segment when another Behavior is active on a session that still holds a `GoalState`.
- On session rebind to a distinct session ID (`bind_session_id`), `unbind_session_id`, and `AgentSession::reset_behavior_binding`, clear `goal_state`, `tracker.behavior_availability`, `show_goal_detail`, `goal_interrupt_view`, `goal_interrupt_buttons`, and `todo` so cross-session state never leaks.
- In `RuntimeController::rewind_session_with_mode_for`, when `rewind_conversation` rewinds turns and cumulative `read_goal_usage_totals(&state.session)` drops below `goal.baseline_usage` / `goal.baseline_tokens`, clamp each baseline field down to the rewound session totals, recompute `record_session_usage`, persist session metadata, and broadcast `GoalUpdated` before building the returned snapshot.

### 4. Raw Fence Info Slicing & Inline Mermaid Label Suppression
- Slice the raw info string directly from `opening = &self.text[range.start..body_start]` by skipping the leading `` ` `` or `~` fence delimiter run, stripping trailing `\r`/`\n`, and trimming ASCII spaces/tabs (`' '` and `'\t'`). This highlights the exact source bytes even when `pulldown-cmark` unescapes backslashes or HTML entities in `CowStr`.
- Record the highlight buffer index range (`opening_label_highlights`) created for the opening fence label and its trailing newline on `PendingCodeBlock`. If `Event::Text` subsequently renders the closed block as an inline Mermaid diagram (`try_push_mermaid` returns `true`), rewrite those recorded highlights to `self.ms.code_outer` so the entire `mermaid\n` line hides cleanly above the rendered diagram while unclosed/streaming or fallback Mermaid blocks retain their visible `mermaid` fence label.
