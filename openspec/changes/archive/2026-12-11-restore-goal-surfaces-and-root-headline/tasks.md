# Tasks: Restore Goal Surfaces, Root Task Headline, and Fence Label Hygiene

- [x] 1. Fix Markdown fence-label raw info slicing, suppress visible `code_language` labels above inline-rendered Mermaid diagrams, clean up `openspec/specs/client-surfaces/spec.md` source-path reference, and add unit tests in `crates/codegen/markdown/src/output.rs`.
- [x] 2. Restore pre-projection `BehaviorId::Goal` / `/goal` availability via `GROW_GOAL` in `AgentView::behavior_supported`, `SlashController::new`, and `/dashboard`, and add unit tests.
- [x] 3. Project and render `TaskBoard.active_headline` across `TodoPane`, `runtime_handler`, `pager-minimal` todo panel, and Dashboard `top_level_activity`, preserving height invariants and adding unit tests.
- [x] 4. Surface live session `GoalState` in `pager-minimal` prompt info, clear Goal/availability/todo state on session rebind or unbind, clamp `GoalState` token baselines on conversation `/rewind`, and add unit tests.
- [x] 5. Run Cargo test suites across `markdown`, `pager`, `pager-minimal`, and `grow-runtime`, and record results in `verification.md`.
