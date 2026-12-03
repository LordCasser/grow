# Tasks: fix-bg-task-detail-viewer

- [x] 1. Propagate `exit_code`, `signal`, and `display_command` on `MonitorTaskEntry` in `grow-runtime` (`events.rs`, `tools.rs`, `controller.rs`).
- [x] 2. Add `BgTaskState::to_scrollback_entry` and bounded tail `BgTaskState::refresh_stdout_from_file` in `pager` (`app/session/mod.rs`), and update `sync_bg_tasks` (`app/runtime_handler.rs`) to preserve `Failed` status, `exit_code`/`signal`, and refreshed file stdout.
- [x] 3. Fix `BlockViewerPane` (`views/block_viewer.rs`) and `AgentView` (`agent_view/{mod.rs,mouse.rs,panes.rs,render.rs,selection.rs,viewer.rs}`, `app/root/{mod.rs,dispatch/transcript.rs}`) so `ViewerKind::BgTask` renders without scrollback entries, displays live status metadata and empty-output placeholders, supports `Y` (`copy cmd`), and polls `output_file` while open.
- [x] 4. Add focused unit tests covering scrollback-less double-click/open persistence, command preamble + live/final stdout streaming, tail truncation, `Y` copy command, and `Failed` exit-code propagation.
- [x] 5. Run `cargo test -p grow-runtime --lib --quiet`, `cargo test -p pager --lib --quiet`, `cargo build --release -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`; record verification and archive change.
