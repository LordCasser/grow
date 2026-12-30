# Verification

- `cargo test -p grow-runtime --lib -- --test-threads=1`: **149 passed, 0 failed** (incl. new `mid_turn_model_switch_applies_at_next_step_boundary_inside_same_turn` proving Step 2 executes on the new model + effort inside the same turn, `ModelChanged` arrives before `TurnCompleted`, `A -> B -> A` mid-turn reversal emits immediate `ModelChanged` ack, zero phantom turns, and existing `midturn_controls_coalesce_without_phantom_turns_survive_cancel_and_enforce_watermarks`).
- `cargo test -p grow-runtime --test e2e_runtime -- --test-threads=4`: **36 passed, 0 failed**.
- `cargo test -p pager --test runtime_contract_e2e -- --test-threads=4`: **13 passed, 0 failed** (incl. new `mid_turn_model_switch_displays_transition_and_applies_on_next_step` driving full `AppView ↔ dispatch ↔ effects ↔ RuntimeController ↔ Solaris` multi-step turn).
- `cargo test -p pager-minimal --lib -- --test-threads=4`: **108 passed, 0 failed** (incl. new `prompt_info_and_status_show_pending_mid_turn_model_switch`).
- `cargo test -p pager --lib -- --test-threads=4`: **6651 passed, 0 failed, 7 ignored** (incl. updated `mid_turn_model_switch_shows_queued_toast_without_mutating_committed_model` covering effort-only `medium → high`, model `old → new`, `live_status`, and mid-turn `ModelChanged` confirmation toast).
- `cargo test -p pager --test settings_e2e -- --test-threads=4`: **236 passed, 0 failed**.
- `cargo test -p cli --bin grow -- --test-threads=4`: **2 passed, 0 failed**.
- `cargo clippy -p grow-runtime -p pager -p pager-minimal -p cli --all-targets`: exit 0 (`await_holding_lock = "deny"`, 0 warnings in all newly added/edited code).
- `openspec validate --all --strict --no-interactive` & post-archive validation: all passed cleanly.
