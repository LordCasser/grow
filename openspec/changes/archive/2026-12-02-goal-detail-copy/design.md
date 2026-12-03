# Design: Goal Detail Click-to-Copy

## Visual Layout & Responsiveness
Top border of the `Long-term Goal` overlay (`crates/codegen/pager/src/views/goal_detail.rs`):
- Left title: `" Long-term Goal "` (width 17, starts at `area.x + 1`).
- Right controls (pinned to the top border so they never scroll off-screen):
  - `[×]` at `area.right() - 5` (width 3).
  - Available middle-right width between title end (`area.x + 18`) and close start (`area.right() - 6`): `avail = area.width.saturating_sub(24)`.
  - When `goal.status == GoalDisplayStatus::Complete && goal.completion_report.is_some()`:
    - If `avail >= 26`: render `[Copy goal]` + space + `[Copy report]` + space + `[×]`.
    - Else if `avail >= 7`: render `[Copy]` (copies objective) + space + `[×]`.
  - Otherwise (Active / Paused / Blocked / BudgetLimited / Complete without report):
    - If `avail >= 12`: render `[Copy goal]` + space + `[×]`.
    - Else if `avail >= 7`: render `[Copy]` (copies objective) + space + `[×]`.

## Hit Testing & Input
- Extend `GoalDetailRenderOutput` with `copy_objective: Option<Rect>` and `copy_report: Option<Rect>`.
- Add `hit_goal_copy_objective: HitArea` and `hit_goal_copy_report: HitArea` on `AgentView` (reset alongside `hit_goal_close` whenever `show_goal_detail` closes or is not rendered).
- Include both hit areas in `AgentView` pointer-hover calculation and `MouseEventKind::Moved` handling.
- On left-click (`MouseEventKind::Down(MouseButton::Left)`):
  - `hit_goal_copy_objective` → `self.copy_to_clipboard(&objective)` (copies the raw `goal.objective` string without soft-wrap line breaks).
  - `hit_goal_copy_report` → `self.copy_to_clipboard(&report)` (copies the raw `goal.completion_report` Markdown string).
- On keyboard input while `show_goal_detail` is open (`key.modifiers.is_empty()`):
  - `KeyCode::Char('c') | KeyCode::Char('y')` → copy `goal.objective`.
  - `KeyCode::Char('r')` → when `goal.status == GoalDisplayStatus::Complete`, copy `goal.completion_report` if present.

## Copy Toast Visibility
Because `render_goal_detail` calls `Clear.render(area, buf)` after the scrollback toast is painted (and in `Complete` state expands nearly full screen), paint `self.active_toast()` in the bottom-right inside `output.area` right after `render_goal_detail` in `AgentView::render` (reusing `fit_toast_text`, identical to `line_viewer` and `block_viewer`).
