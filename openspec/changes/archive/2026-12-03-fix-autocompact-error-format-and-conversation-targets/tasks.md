## Tasks

- [x] Enable `ContextOptions { compaction: Some(CompactionOptions { .. }) }` on root (`grow`) and subagent profiles in `crates/grow-runtime/src/controller.rs`, forward structured `turn_failed` `error.details` if present, and add unit test coverage.
- [x] Format `RuntimeEvent::TurnFailed` cleanly without `[code] code` duplication in `crates/codegen/pager/src/app/runtime_handler.rs` and add unit tests.
- [x] Implement title-first `format_conversation_target_label` in `crates/codegen/pager/src/app/subagent.rs`, wire it across `runtime_handler.rs` (including nested `parent_label`), `agent_view/session.rs` (`lookup_conversation_subject`), `tracker.rs` (72-char header clamp + `target_conversation_id`), and `OtherToolCallBlock::retarget_conversation_label` for live `SubagentUpdated` and historical page hydration refresh.
- [x] Add unit tests in `grow-runtime` and `pager` covering auto-compaction profile config, `TurnFailed` formatting, title-first sibling disambiguation, retroactive sideband title refresh, and historical replay hydration.
- [x] Run `grow-runtime --lib` and `pager --lib` test suites, rebuild `./target/release/grow`, run PTY E2E verification, record `verification.md`, strictly validate, and archive.
