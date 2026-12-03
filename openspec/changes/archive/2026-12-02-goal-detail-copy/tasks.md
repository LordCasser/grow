# Tasks: Goal Detail Click-to-Copy

- [x] 1. Extend `GoalDetailRenderOutput` and `render_goal_detail` in `crates/codegen/pager/src/views/goal_detail.rs` with top-border `[Copy goal]`/`[Copy]` and `[Copy report]` controls plus hover states.
- [x] 2. Wire `hit_goal_copy_objective` and `hit_goal_copy_report` into `AgentView` state, mouse click/hover handling, keyboard shortcuts (`c`/`y`/`r`), and overlay toast rendering (`agent_view/{mod.rs, session.rs, input.rs, render.rs}`).
- [x] 3. Add unit tests covering active and completed Goal copy buttons, narrow layout fallback, mouse click copy, keyboard `c`/`r` copy, and overlay toast visibility.
- [x] 4. Run targeted `pager` tests and `openspec validate --all --strict --no-interactive`, and record evidence in `verification.md`.
