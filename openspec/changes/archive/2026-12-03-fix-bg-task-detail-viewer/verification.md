# Verification: fix-bg-task-detail-viewer

## Commands Executed

1. `cargo test -p pager --lib bg_task -- --nocapture`
   - Result: **39 passed; 0 failed** (0.28s), including all 4 newly added regression tests:
     - `views::block_viewer::tests::bg_task_viewer_handles_placeholders_rolling_tail_and_copy_cmd`
     - `app::agent_view::render::empty_state_logo_tests::double_clicking_scrollbackless_bg_task_keeps_viewer_open_with_cmd_and_output`
     - `app::root::tests::bg_task_block_viewer_ticks_live_output_file_and_final_flush`
     - `app::runtime_handler::tests::sync_bg_tasks_propagates_failure_status_and_refreshes_tail_output`
2. `cargo test -p grow-runtime --lib --quiet`
   - Result: **99 passed; 0 failed; 0 ignored** (2.57s)
3. `cargo test -p pager --lib --quiet`
   - Result: **6684 passed; 0 failed; 7 ignored** (11.11s)
4. `cargo build --release -p cli --bin grow`
   - Result: **Finished `release` profile [optimized] in 34.40s** (`target/release/grow`)
5. `openspec validate --all --strict --no-interactive`
   - Result: **19 passed, 0 failed**

## Scenario Coverage Check

- **Double-clicking a running task without a scrollback entry**: Verified by `double_clicking_scrollbackless_bg_task_keeps_viewer_open_with_cmd_and_output` (real `Tasks`-pane mouse double-click + full `AgentView::draw` frame persistence, description, `$ command` preamble, `Running` status, disk stdout, and `copy cmd` shortcut hint) and `bg_task_viewer_handles_placeholders_rolling_tail_and_copy_cmd` (`(waiting for output…)` / `(no output)`).
- **Live output streaming and terminal failure status**: Verified by `bg_task_block_viewer_ticks_live_output_file_and_final_flush` (stat-gated incremental streaming + final forced flush on completion) and `sync_bg_tasks_propagates_failure_status_and_refreshes_tail_output` (non-zero `exit_code`, `SIGTERM` signal, and >10 MiB UTF-8-safe tail truncation).
- **Copying command from a scrollback-less task viewer**: Verified by both `double_clicking_scrollbackless_bg_task_keeps_viewer_open_with_cmd_and_output` (`handle_block_viewer_key` with `Y`) and `bg_task_viewer_handles_placeholders_rolling_tail_and_copy_cmd` (`process_pending_copy`).
