# Verification: Restore Goal Surfaces, Root Task Headline, and Fence Label Hygiene

## Automated Test Results

All unit and regression test suites passed (`exit_code = 0`):

1. **`markdown` (`cargo test --offline -p markdown`)**: **508 passed; 0 failed**
   - `output::code_block_span_tests::visible_fence_label_precedes_code_during_streaming_and_replay`
   - `output::code_block_span_tests::visible_fence_label_handles_escaped_info_nested_containers_and_inline_mermaid`
     - Verified raw byte slicing for HTML-entity / escaped info strings (`c&#43;&#43;` on opening fence line while `CodeBlockSpan::info` keeps `"c++"`).
     - Verified list-nested and blockquoted code fences keep visible labels on their own opening line without leaking into `CodeBlockSpan` body lines.
     - Verified closed ```` ```mermaid ```` fences that render inline diagrams suppress the opening `mermaid` label row (`output_line_range.start == 0`), while open/streaming Mermaid fences continue displaying `mermaid`.

2. **`pager-minimal` (`cargo test --offline -p pager-minimal`)**: **107 passed; 0 failed**
   - `todo::tests::todo_panel_renders_active_headline_with_matching_height` (verified `todo_panel_height == todo_panel_lines.len()` for headline-only and headline + overflowing todos, and zero change when `active_headline` is `None`).
   - `live::tests::prompt_info_shows_session_mode_flag` (verified live `GoalState` status & objective summary remain visible in prompt info even after switching Behavior to `Orchestrator`).

3. **`pager` (`cargo test --offline -p pager --lib ...`)**:
   - `app::agent_view::session::reconnect_usage_tests::presession_goal_support_honors_grow_goal_until_authoritative_projection`: **ok**
   - `app::agent_view::session::reconnect_usage_tests::rebinding_or_unbinding_clears_goal_availability_and_todo_state`: **ok**
   - `app::root::dispatch::tests::dashboard::dashboard_allows_staging_goal_behavior_when_grow_goal_enabled`: **ok**
   - `views::todo_pane::tests` (**7 passed; 0 failed**, including `active_headline_renders_header_row_and_preserves_rev_ordering`)
   - `views::dashboard::row::tests` (**45 passed; 0 failed**, including root `active_headline` surfacing in `top_level_activity` while waiting on the model)
   - `slash::` (**348 passed; 0 failed**, including `slash::commands::goal` and `slash::commands::behavior`)
   - `app::runtime_handler::tests::child_task_board_updates_stay_isolated_from_root_and_respect_rev_precedence`: **ok** (including root `"main"` and child `active_headline` projection)

4. **`grow-runtime` (`cargo test --offline -p grow-runtime --lib ...`)**:
   - `goal::tests` (**3 passed; 0 failed**)
   - `controller::tests::rewind_conversation_clamps_goal_baseline_usage_for_post_rewind_accounting`: **ok**
   - `controller::tests::rewind_modes_and_preview_honor_conversation_only_files_only_and_all`: **ok**
