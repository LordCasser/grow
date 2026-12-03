# Design: redesign-task-panel-for-solaris

## First-Principles Alignment with Solaris SDK v0.16

Solaris SDK v0.16 exposes two orthogonal primitives:
1. **Per-conversation `TaskBoard`** (`session.task_board(Some(cid))` & live `task_board` watch event): each conversation owns an independent checklist (`rev: u64`, `activeHeadline: Option<String>`, 5-state items: `pending`, `in_progress`, `blocked`, `done`, `skipped`).
2. **Conversation tree** (`session.conversations().list()`): each child conversation has `conversationId`, `parentId`, `lifecycle`, `profileKey`, `metadata.title`, and `activeBinding`.

### 1. Native 5-State `TodoStatus::Blocked`, Canonical Badge Strings & ConHost-Safe Glyph
- Add `TodoStatus::Blocked` to `tools::implementations::grow_build::todo::TodoStatus` (inherits existing `#[serde(rename_all = "snake_case")]` → `"blocked"`; `TodoStatus::tag()` returns `"[blocked]"`).
- Add `pub fn blocked_mark() -> &'static str` to `crates/codegen/pager-render/src/glyphs.rs` (`"\u{2298}"` on modern terminals, `"!"` on legacy Windows ConHost — 1-cell guaranteed).
- Map Solaris `"blocked"` directly to `TodoStatus::Blocked` in `grow_runtime::controller::parse_task_board_items` (removing the unused `meta["blocked"]` hack).
- `TodoCounts`: add `pub blocked: usize`, plus `TodoCounts::from_items(items: &[TodoItem]) -> Self`. `total()` sums all 5 states; `total_excluding_cancelled()` sums `in_progress + pending + blocked + completed`.
- **Canonical badge formatting** (unified across every surface):
  - `TodoBadgeFormat::Default`: `"{completed}/{total} ✓"` when `blocked == 0`, or `"{completed}/{total} !{blocked} ✓"` when `blocked > 0` (highlighting `!{blocked}` in `theme.accent_error`).
  - `TodoBadgeFormat::Colon` and `TodoBadgeFormat::Comma`: expand `statuses` to 5 entries including `(counts.blocked, blocked_mark(), theme.accent_error)`.
  - `TasksPane` per-child progress badge: empty when `total_excluding_cancelled() == 0`; otherwise `"{completed}/{total}"` (or `"{completed}/{total} !{blocked}"` when `blocked > 0`), colored `accent_error` if `blocked > 0`, `accent_success` if `completed == total`, else `text_secondary`.
- `TodoPane`: remove `child_todos` and `update_child_todos`. Render `Blocked` with `blocked_mark()` in `theme.accent_error`, keeping blocked items visible when `show_done == false`.
- `pager-minimal/src/todo.rs`: treat `Pending | InProgress | Blocked` as active in `todo_panel_visible`, render `Blocked` with `blocked_mark()` in `theme.accent_error`, and when overflowing (`!force && todos.len() > cap`), prefer displaying active (`Blocked | InProgress | Pending`) rows first so an active/blocked item at index >= 8 is never hidden behind completed rows.
- `pager/src/app/status_blocks.rs` (`/tasks`) and `bin/todo_pane_playground.rs`: add explicit `TodoStatus::Blocked` arms and blocked count display.

### 2. Single Canonical Event & `rev`-Safe Hydration (`grow-runtime` + `pager`)
- Remove duplicate `RuntimeEvent::TodosUpdated`. `controller.rs` emits ONLY `RuntimeEvent::TaskBoardUpdated { conversation_id, rev, active_headline, todos }`.
- `parse_task_board_items(board: &Value)` returns `(Option<u64>, Option<String>, Vec<TodoItem>)` extracting `board["rev"].as_u64()`.
- Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub task_board_rev: Option<u64>` to `SessionRuntimeSnapshot` and `SubagentEntry`, and `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub todos: Vec<TodoItem>` to `SubagentEntry`.
- **Avoid broadcast amplification**: `build_subagent_entry_from_conv(..., include_todos: bool)` populates `todos` on `build_runtime_snapshot` and first-seen child emission, while routine `SubagentUpdated` phase-change broadcasts set `include_todos = false` (carrying `task_board_rev` + `active_headline` without cloning 24 full items on every turn/phase transition).
- **Authoritative snapshot vs incremental/live precedence**:
  - `TodoPane` tracks `rev: Option<u64>` and exposes `hydrate_todos(items, rev)` (sets `todos`, `prev_counts`, `rev` without arming `badge_flash_until`) and `update_todos_with_rev(items, rev)` (updates and flashes when counts change).
  - Authoritative full snapshot (`apply_snapshot_to_agent` on initial bind, `/resume`, `/rewind`, or `SessionResynced`): calls `hydrate_todos(snap.todos, snap.task_board_rev)` on root and hydrates every child `AgentView.todo` and `SubagentInfo.{task_board_counts, task_board_rev, active_headline}` unconditionally (handling `/rewind` where `rev` decreases AND broadcast-lag catch-up where `rev` jumped ahead).
  - Live `RuntimeEvent::TaskBoardUpdated`: applies when `rev.is_none()` or `current_rev.is_none_or(|cur| rev >= cur)` (so empty live clear at `rev=5` beats stale `rev=4`). Updates `SubagentInfo.active_headline = active_headline` unconditionally (clearing stale headlines when `None`), updates `SubagentInfo.task_board_counts`, and updates `child.todo` — NEVER mutating `root.todo`.
  - Incremental `RuntimeEvent::SubagentUpdated`: only updates `child.todo` / `task_board_counts` if `entry.task_board_rev` is `Some(r)` AND `!entry.todos.is_empty()` AND `existing_rev.is_none_or(|cur| r > cur)` (never wiping or regressing live child boards on partial metadata updates).
  - Retire dead field `AgentView::child_todo_plan_received_live`.
- Store `active_headline: Option<String>` separately on `SubagentInfo` so `TextDelta`/`PhaseChanged` (`activity_label = "Thinking"/"Responding"`) never overwrite the current task headline; `TasksPane::from_subagent` prefers `active_headline` over `activity_label`, and suppresses the ` — {activity}` suffix when it duplicates `description`.

### 3. Conversation Tree, Width-Safe Overlay & Filter Alignment in `TasksPane` (`Ctrl+Shift+T`)
- **Separate tree-ordered subagent emission in `TasksPane::sync_at`**:
  - When `self.show_done == false`, select all running subagents **plus** their ancestor chain (walking `parent_id` with cycle guard) so a running grandchild whose `Persistent` parent is `idle` stays nested under its parent context row (`running_count` continues to count strictly `info.is_running()`).
  - Build a `parent_id -> Vec<&SubagentInfo>` map over visible subagents; sort each sibling bucket using the existing comparator (running-first → `type_label` → newest-first → stable id).
  - Perform cycle-guarded DFS (`visited` set, visual `depth` capped at `4`, matching Solaris `max_depth = 3` + 1 headroom) starting from depth-0 roots (`parent_id` is `None`, `"main"`, or absent from visible set), tracking per-level ancestor continuation (`ancestors_have_more`) to emit `│ `, `├ `, and `└ ` connectors in `TaskEntry::Agent.styled` ONLY (never in `label`/`search_text`).
  - Run a second pass over any remaining unvisited visible subagents as depth-0 fallback roots so pure cycles (`A <-> B`, `A -> A`) never silently vanish.
  - Sort only non-agent items (`bg_tasks`, `scheduled`) globally and prepend the DFS-ordered `TaskEntry::Agent` list before building group headers.
- **Width-safe overlay & attached status icon (`render_agent_overlay`)**:
  - Store `indent_width: u16` on `TaskEntry::Agent` (and shift `styled` by the tree prefix + 2 cols for the inline status icon, OR draw the status icon at `area.x + indent_w` right after the tree connector so nested rows keep their spinner/check visually attached to the child node!).
  - Reserve minimum left budget (`left_guard = area.x + indent_w + 2 + min_label_w`), clamp `clear_overlay_area` so it never erases `area.x..area.x + indent_w + 2`, guarantee `rx >= area.x + indent_w + 2`, and progressively drop lower-priority right badges when horizontal space is tight: drop `context_badge` first, then `model_text`, then `task_badge`, preserving `[↗][✗]` + elapsed duration.
- **Fix `ListPane` filter visual→physical index mapping**:
  - In `TasksPane::selected_entry` and `TasksPane::render_overlay`, map visual indices via `self.list_state.to_physical(vi)` (iterating `self.list_state.visible_range()` in `render_overlay`), ensuring `f`-filtered views paint overlays on the right rows and `Enter` drills into the selected child.
- **Child fullscreen view hint**: Append `Ctrl+T:todos` in child bottom shortcut bar when `child.todo.counts().total() > 0`.
