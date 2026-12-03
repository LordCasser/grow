# Design: fix-bg-task-detail-viewer

## Root Cause Analysis

1. **Frame-1 modal self-destruction (`crates/codegen/pager/src/app/agent_view/render.rs`)**:
   - Grow v3 `sync_bg_tasks` creates `BgTaskState` with `scrollback_entry_id: None`.
   - `Tasks`-pane View button, double-click, and `Enter`/`Ctrl-F` construct `BlockViewerPane::for_bg_task(EntryId::new(0), task_id, &task.stdout, is_running)`.
   - `AgentView::draw` only special-cases `ViewerKind::PlainText` when resolving `entry` for the modal; for `ViewerKind::BgTask` it queries `self.scrollback.get_by_id(EntryId::new(0))`, receives `None`, and sets `self.block_viewer = None` before rendering anything.
   - `AgentView::handle_block_viewer_key` and `handle_block_viewer_mouse` have the same scrollback-only lookup, which would also prevent `Y` (`copy cmd`) on scrollback-less tasks.

2. **Stale stdout and missing exit/signal facts**:
   - `MonitorTaskEntry` only carries `running: bool`, dropping `TaskSnapshot::exit_code` and `TaskSnapshot::signal` when `ToolNotification::TaskCompleted` fires.
   - `sync_bg_tasks` reads `item.output_file` via unbounded `std::fs::read_to_string` only on initial insert (normally empty right after spawn) and never refreshes existing entries on updates or completion.
   - `tick_agent_block_viewer` passes `&task.stdout` to `viewer.tick_bg_task` without re-reading `task.output_file`, and `BlockViewerPane::tick_bg_task` uses `stdout.len()` alone as its change generation (which misses rolling tail updates once capped at `BG_TASK_MAX_STDOUT`).

## Architecture Decisions

1. **Single source of truth for `ViewerKind::BgTask`**:
   - Add `BgTaskState::to_scrollback_entry(&self) -> ScrollbackEntry` constructing a `RenderBlock::BgTask` (`Started` / `Completed` / `Failed` with `description` and `is_running`).
   - In `render.rs`, `viewer.rs` (`handle_block_viewer_key`, `handle_block_viewer_mouse`), resolve `ViewerKind::BgTask` from `self.session.bg_tasks.get(task_id)` directly (falling back to `scrollback.get_by_id` only if absent). If the task no longer exists in either store, close the viewer cleanly.
   - Preserve `BgTaskBlock::preamble` untouched (description + blank line + bash-highlighted soft-wrapped `$ command`) so all existing preamble invariants remain intact, and append a single compact status metadata line (`● Running · <elapsed>` / `● Completed · <elapsed> · exit 0` / `● Failed · <elapsed> · exit <code>` / `● Killed · <elapsed> · <signal>`, plus truncation cue when applicable) in `render.rs` when preparing `prepend_lines` for `ViewerKind::BgTask`.

2. **Bounded tail refresh & zero-jank UI polling**:
   - Add `BgTaskState::refresh_stdout_from_file(&mut self) -> bool`:
     - Uses `File::open` + `metadata().len()`.
     - Preserves existing in-memory `stdout` if the file is missing or currently 0 bytes while `self.stdout` is already populated (e.g. monitor events or replay fixtures).
     - Seeks to `len.saturating_sub(BG_TASK_MAX_STDOUT as u64)` when `len > BG_TASK_MAX_STDOUT as u64`, skips any leading UTF-8 continuation bytes after a mid-codepoint seek, sets `self.truncated = true` if seeked, and updates `self.stdout` and `self.stdout_line_count` when changed.
   - Keep `BgTaskState` free of polling fields (avoiding struct churn across tests); store the lightweight `bg_file_sig: Option<(u64, Option<SystemTime>)>` and `bg_last_file_poll: Option<Instant>` directly on `BlockViewerPane`.
   - `tick_agent_block_viewer` polls `task.output_file` only when the stat signature `(len, modified)` changes (and throttles files > 256 KiB to 200 ms), with an unconditional forced refresh on the `was_running && !is_running` edge.
   - Use a deterministic content fingerprint `bg_task_generation(stdout, is_running) -> u64` (never returning `u64::MAX`, which remains reserved for theme-switch invalidation) so rolling tail updates and empty running→finished placeholder transitions always redraw.

3. **Runtime status propagation**:
   - Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub exit_code: Option<i32>` and `pub signal: Option<String>` to `MonitorTaskEntry`.
   - Populate both in `spawn_tool_notification_pump` (`TaskCompleted`) alongside preferring `snap.display_command` when present, and mark `signal = Some("killed")` in `kill_background_task_for` when no exit/signal is recorded yet.
   - Map finished entries with non-zero `exit_code` or `Some(signal)` to `BgTaskStatus::Failed` in `sync_bg_tasks`, and call `refresh_stdout_from_file()` on both insert and update.

4. **Uniform viewer open + `Y` command copy**:
   - Add `AgentView::open_bg_task_viewer(&mut self, task_id: &str) -> bool` (force-refreshes stdout from file, constructs `BlockViewerPane::for_bg_task`, focuses `Scrollback`), shared by `Tasks`-pane double-click, View button, `Enter`/`Ctrl-F`, and scrollback `BgTask` double-click.
   - Refresh stdout on scrollback `Enter`/`Ctrl-F` (`dispatch_open_block_viewer`) and `Tasks`-pane `y` copy as well.
   - Enable `Y` (`copy cmd`) in `BlockViewerPane::shortcuts_hints` and `BlockViewerPane::handle_key` for `ViewerKind::BgTask`, backed by `RenderBlock::BgTask::copy_meta`.
