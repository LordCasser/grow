# Proposal: Restore Goal Surfaces, Root Task Headline, and Fence Label Hygiene

## Why

1. **Pre-session and Dashboard `Goal` availability regression**: Before an authoritative runtime `BehaviorAvailability` projection arrives (welcome screen, fresh `/new` tab prior to first turn, or `/dashboard`), `AgentView::behavior_supported` falls back to an obsolete v2 ACP `available_commands` check (`name == "goal"`), and `/dashboard` hardcodes `goal_available: false` in four command/slash sites. Because v3 no longer advertises `"goal"` through ACP commands, users cannot select `Goal` via `Shift+Tab`, `/behavior goal`, or `/goal` before session binding or from `/dashboard` even when `GROW_GOAL` is enabled by default.
2. **Root & child `TaskBoard.active_headline` dropped on main views**: Solaris `TaskBoard` carries `active_headline`, which subagent catalog/tree rows display, but `apply_snapshot_to_agent`, `ensure_child_subagent_inner`, and `RuntimeEvent::TaskBoardUpdated` discard `active_headline` when hydrating or updating `TodoPane`. As a result, neither the root conversation's `TodoPane`, `pager-minimal`'s inline todo panel, nor the Dashboard's working top-level session row shows the model's current task headline.
3. **Minimal mode Goal visibility and session/rewind lifecycle gaps**:
   - `pager-minimal`'s prompt info bar only displays `"goal"` when `current_behavior == BehaviorId::Goal`, hiding active/paused/blocked session `GoalState` once Behavior switches to `Normal` or `Orchestrator` (and omitting Goal status/objective summary).
   - Rebinding an `AgentView` to a different session ID or unbinding clears `behavior_mode` via `reset_behavior_binding` while leaving stale `goal_state`, `tracker.behavior_availability`, Goal detail/interrupt overlays, and `TodoPane` state behind.
   - Rewinding conversation turns via `RuntimeController::rewind_session_with_mode_for` can reduce cumulative session token totals below a persisted `GoalState`'s `baseline_tokens` / `baseline_usage`, causing subsequent Goal token accounting to under-count until totals catch back up.
4. **Markdown fence-label review defects (`separate-fence-label-from-code`)**:
   - Closed ```` ```mermaid ```` blocks that render inline Unicode diagrams still style the opening `mermaid` info string with `code_language`, producing a stray `mermaid` text row above inline diagrams whenever `code_language` is visible.
   - Opening fence info-string range lookup uses `find_substring(opening, lang, ...)` against `pulldown-cmark`'s unescaped `CowStr`, missing raw escaped or HTML-entity info strings (such as ```` ```c&#43;&#43; ````).
   - `openspec/specs/client-surfaces/spec.md` includes a concrete source file path line at the end of the fence-label requirement.

## What Changes

- Gate pre-projection `BehaviorId::Goal` support in `AgentView` and `/dashboard` on `GROW_GOAL` (defaulting to `true`) until an authoritative runtime `BehaviorAvailability` snapshot overrides it.
- Project `TaskBoard.active_headline` into `TodoPane` during snapshot hydration and live `TaskBoardUpdated` events, rendering it as a header line in `TodoPane` and `pager-minimal`'s todo panel, and surfacing it as the Dashboard top-level working activity label while waiting on the model.
- Expose live session `GoalState` summary to `pager-minimal`'s prompt info bar across behaviors, reset Goal/availability/todo UI state cleanly on session rebind or unbind, and clamp `GoalState` baseline usage when conversation `/rewind` lowers cumulative session token totals.
- Suppress `code_language` highlights on closed Mermaid fences that render inline diagrams, slice opening fence info-string byte ranges directly from the raw fence line, and remove concrete source paths from `openspec/specs/client-surfaces/spec.md`.

## Capabilities

### Modified Capabilities
- `client-surfaces`: Restore pre-session and Dashboard `Goal` availability under `GROW_GOAL`, surface `GoalState` in minimal mode, clear Goal/todo state across session rebinds, clamp Goal token baselines on conversation `/rewind`, suppress visible `mermaid` fence labels above inline diagrams, slice raw fence info strings without unescaped substring mismatch, and keep specs free of source paths.
- `task-planning`: Preserve and render `TaskBoard.active_headline` on `TodoPane`, `pager-minimal` todo panels, and Dashboard top-level working activity rows across snapshots and live updates.

## Impact

- `crates/codegen/markdown/src/{parse.rs,output.rs}`
- `crates/codegen/pager/src/{stream/tracker.rs,views/todo_pane.rs,views/dashboard/row.rs,minimal/api.rs,app/session/mod.rs,app/agent_view/session.rs,app/runtime_handler.rs,app/root/dispatch/dashboard.rs}`
- `crates/codegen/pager-minimal/src/{todo.rs,live.rs}`
- `crates/grow-runtime/src/controller.rs`
- `openspec/specs/client-surfaces/spec.md` & `openspec/changes/archive/2026-12-10-separate-fence-label-from-code/`
