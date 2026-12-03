# Tasks

- [x] Add `RuntimeEvent::BehaviorAvailabilityChanged`, `RuntimeEvent::WorkflowSettled`, and `SessionRuntimeSnapshot.behavior_availability` in `crates/grow-runtime/src/events.rs`, and extend `build_behavior_availability` in `crates/grow-runtime/src/presets.rs` with `pending_plan_approval`.
- [x] Add RAII `active_workflow_runs` tracking, `WorkflowSettled` emission, and availability publication hooks to `crates/grow-runtime/src/workflow_host.rs`.
- [x] Enforce Behavior transition guards (running workflow / pending Plan approval), Active Goal pause on leaving `Goal`, `create_goal` behavior sync, `/goal set` & `/goal resume` idle auto-wakeup, and monotonic `BehaviorAvailabilityChanged` publication in `crates/grow-runtime/src/controller.rs`.
- [x] Enforce monotonic revision acceptance on `ToolCallTracker::apply_behavior_availability`, handle `BehaviorAvailabilityChanged` and `WorkflowSettled`, converge persistent subagents on child `TurnCompleted`/`idle`, and surface `error.data` for host `SlashCommandExecuted` rejections in `crates/codegen/pager/`.
- [x] Add unit tests in `grow-runtime` and `pager` covering Behavior guards, Goal pause/wakeup, monotonic availability revisions, Workflow settlement convergence, persistent subagent completion/resume, and slash error detail rendering.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
