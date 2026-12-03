## Tasks

- [x] Extract `parse_solaris_context_budget` in `crates/grow-runtime/src/controller.rs` to read Solaris `estimatedInputTokens`, `contextTokens`, and `softTriggerTokens`, emit `RuntimeEvent::ContextUpdated` on model/agent/behavior binding changes, and add unit tests.
- [x] Unify `goal_status_line` with `session_usage_status_line` in `crates/codegen/pager/src/views/agent_status.rs` (`tok`, integer rounded `%`, `~% cache`), remove dead `_context_used`/`_active_subagent_tokens` parameters across call sites (`render.rs`, `replay_cmd/tree.rs`), and update/add unit tests.
- [x] Run `grow-runtime --lib` and `pager --lib` unit tests, rebuild `./target/release/grow`, run PTY E2E smoke tests, record `verification.md`, strictly validate, and archive.
