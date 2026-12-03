# Tasks

- [x] Add `PendingControlUpdates`, `ControlWatermarks`, and `control_mutex` to `ActiveSessionState`, and refactor `watch_task` spawn to pass `Weak<ActiveSessionState>`.
- [x] Implement unified `commit_control_updates_locked` and `flush_pending_controls_if_idle`, and route `switch_model_for`, `switch_agent_for`, `switch_behavior_for`, and sequence-aware wrappers through it.
- [x] Hook `flush_pending_controls_if_idle` into `watch_driver` idle boundary (before `DraftQueue` pop & `Goal` continuation), `cancel_turn_for`, and `submit_prompt_for` idle pre-check.
- [x] Pass monotonic `(generation, sequence)` control watermarks from `crates/codegen/pager/src/app/root/effects/mod.rs` and map superseded outcomes to `ControlRpcOutcome::Superseded`.
- [x] Add focused unit/integration tests covering mid-turn single/dual staging without phantom turns, Esc cancel sync survival, Orchestrator lock under staged behavior, and out-of-order sequence suppression.
- [x] Run `cargo test -p grow-runtime`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
