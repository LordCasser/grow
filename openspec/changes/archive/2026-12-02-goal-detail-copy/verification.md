# Verification: Goal Detail Click-to-Copy

## Automated Tests
- `cargo test --offline -p pager --lib goal_detail`: **10 passed, 0 failed** (including new `detail_renders_copy_goal_and_complete_copy_report_controls` testing active `[Copy goal]`, complete `[Copy goal]` + `[Copy report]`, non-overlapping geometry, and narrow-terminal `[Copy]` fallback).
- `cargo test --offline -p pager --lib done_goal_status_click_opens_archived_completion_detail`: **1 passed, 0 failed**.
- `cargo test --offline -p pager --lib completed_goal_detail_copy_buttons_and_keys_copy_and_show_toast`: **1 passed, 0 failed** (verifies left-click on `[Copy goal]` and `[Copy report]`, keyboard `c` and `r`, keeping overlay open, visible copy toast rendered on the overlay border, and hit-area cleanup on close).

## OpenSpec Validation
- `openspec validate --all --strict --no-interactive`: **20 passed, 0 failed** before archive.
