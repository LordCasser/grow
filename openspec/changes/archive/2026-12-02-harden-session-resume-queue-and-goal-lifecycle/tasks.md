# Tasks

- [x] Preserve persisted `meta.permission_mode` on `open_or_create_volume` resume (`!create_new`), add `permission_mode_override` to `HeadlessOptions`, and apply `snap.model_state.current_effort` in `apply_snapshot_to_agent`.
- [x] Make `DraftQueue::reorder` atomic, add `DraftQueue::push_front`, guard `submit_prompt_for` active→idle TOCTOU, restore popped items on failed steer/submit, and drain idle drafts in `queue_release_edit_for` & `queue_edit_text_for`.
- [x] Add `is_session_open` & `is_session_busy` on `RuntimeController` and update `Effect::DeleteSession` to avoid closing busy sessions and report accurate `runtime_invalidated`.
- [x] Add `GoalState.baseline_tokens` and Goal-window budget calculation in `goal.rs`; pause active Goals on root `turn_failed` and durably persist `meta.goal_state` on settle/idle/failure transitions in `controller.rs`.
- [x] Add unit tests covering resume `permission_mode` + `current_effort`, atomic `DraftQueue::reorder` + edit-release idle drain, busy session delete guard, and Goal `turn_failed` pause + `baseline_tokens` + persistence.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
