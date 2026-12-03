# Change: fix-bg-task-detail-viewer

## Why

In Grow v3, background tasks are tracked solely in `AgentSession::bg_tasks` (`scrollback_entry_id: None`) without emitting legacy `RenderBlock::BgTask` scrollback entries. Double-clicking, clicking the View button, or pressing `Enter`/`Ctrl-F` on a running or completed task in the `Tasks` pane opens `BlockViewerPane::for_bg_task` with sentinel `EntryId(0)`, which `AgentView::draw` immediately closes on the very first frame because `scrollback.get_by_id(EntryId(0))` returns `None`. Furthermore, `MonitorTaskEntry` drops `exit_code`/`signal` on completion, `sync_bg_tasks` reads `output_file` only once at spawn (typically 0 bytes), and the open viewer never tails updated output from disk.

## What Changes

- Propagate `exit_code` and `signal` (and user-facing `display_command` when present) on `MonitorTaskEntry` from `TaskCompleted` and explicit kill paths in `grow-runtime`, mapping non-zero exits or signals to `BgTaskStatus::Failed` in `pager`.
- Add bounded tail-reading `BgTaskState::refresh_stdout_from_file` (capped at `BG_TASK_MAX_STDOUT` with UTF-8 boundary alignment) and `BgTaskState::to_scrollback_entry` so `ViewerKind::BgTask` renders directly from `session.bg_tasks` without requiring a scrollback entry.
- Render task description, syntax-highlighted `$ command`, live status/elapsed/exit metadata, and streaming/final output (with clear empty-state placeholders) inside `BlockViewerPane`, enable `Y` (`copy cmd`) for `ViewerKind::BgTask`, and poll `output_file` with stat-gating while the viewer is open.
- Unify `Tasks`-pane double-click, View button, `Enter`/`Ctrl-F`, and scrollback `BgTask` entry opening so all entry points refresh stdout from disk before opening.

## Impact

- Affected specs: `client-surfaces`
- Affected code: `crates/grow-runtime/src/events.rs`, `crates/grow-runtime/src/tools.rs`, `crates/grow-runtime/src/controller.rs`, `crates/codegen/pager/src/app/session/mod.rs`, `crates/codegen/pager/src/app/runtime_handler.rs`, `crates/codegen/pager/src/app/agent_view/{mod.rs,mouse.rs,panes.rs,render.rs,selection.rs,viewer.rs}`, `crates/codegen/pager/src/app/root/{mod.rs,dispatch/transcript.rs}`, `crates/codegen/pager/src/views/block_viewer.rs`
