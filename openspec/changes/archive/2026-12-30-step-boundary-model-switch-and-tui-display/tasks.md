# Tasks

- [x] Implement step-boundary mid-turn `model`/`effort` `directive("steer", ...)` commit, `preserve_explicit_effort`, live-binding reversal ack, and `conversation_binding` -> `ModelChanged` projection in `crates/grow-runtime/src/controller/{mod.rs, controls.rs, watch_projector.rs}`
- [x] Implement persistent `AgentSession::prompt_model_label`, `pending_control_status` / `live_status` projection, `control_feedback_active`, next-step toast copy, mid-turn commit confirmation toast, and Minimal TUI footer projection in `crates/codegen/pager` and `crates/codegen/pager-minimal`
- [x] Add unit, `e2e_runtime`, and `runtime_contract_e2e` regression tests proving (a) multi-step mid-turn model switch takes effect on step 2 of the same turn, (b) single-step switch produces zero phantom turns and preserves `Esc` cancel survival + concurrent `/agent` explicit-effort precedence, (c) Full TUI and Minimal TUI persistently display `old → new` in footer and `control_status` in `turn_status` until authoritative `ModelChanged` resolves them
- [x] Run full regression tests, `cargo clippy --workspace --all-targets`, `openspec validate --all --strict --no-interactive`, and archive the change
