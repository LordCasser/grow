# Verification: `fix-post-compaction-invalid-request`

## Summary
Verified post-compaction L2 wire projection parity across all three Solaris wire protocols (`chat-completions`, `anthropic-messages`, `openai-responses`), pinned `solaris-agent` rev `ed42d6fc3e52c9b069bfcee6e20a75a60fed20a2` in Grow, passed independent adversarial plan review (`3abd7a8d`) and independent adversarial code review (`594cf32b`, final **LGTM**), and confirmed Grow's active Goal survives post-compaction continuation cleanly across all three wire backends.

## Commands & Results

1. **OpenSpec validation (pre-archive)**:
   - `openspec validate --all --strict --no-interactive` → `18 passed, 0 failed` (`change/fix-post-compaction-invalid-request` + all 17 specs/changes).
2. **`solaris-agent` full test suite** (`ed42d6fc3e52c9b069bfcee6e20a75a60fed20a2` pushed to `LordCasser/solaris-agent` `main`):
   - `cargo test --lib` → `219 passed; 0 failed` (including new unit tests in `llm/chat_completions/tests.rs`, `llm/anthropic_messages.rs`, and `llm/openai_responses.rs`).
   - `cargo test --test v0_16_1_post_compaction_wire_projection` → `2 passed; 0 failed` (strict local-HTTP SSE validator across `chat-completions`, `anthropic-messages`, and `openai-responses` for both standard continuation and zero-raw-user `post_event` wake).
   - `cargo test --test v0_5_0_protocols_multimodal_and_watch` → `9 passed; 0 failed` (with `u_1..u_5` compaction plan fix and updated Req 0/Req 4 assertions).
   - `cargo test --test v0_6_0_settle_gate_task_board_and_fork` → `6 passed; 0 failed`.
   - `cargo test --test v0_11_1_openai_responses_reasoning_and_synthetic` → `7 passed; 0 failed`.
   - Full `cargo test` across all integration test suites → exit 0, 0 failures.
3. **Grow `grow-runtime` regression suite**:
   - `CARGO_NET_GIT_FETCH_WITH_CLI=true cargo update -p solaris-agent` → pinned `ed42d6fc3e52c9b069bfcee6e20a75a60fed20a2`.
   - `cargo test --locked -p grow-runtime active_goal_survives_post_compaction_continuation_against_strict_wire_servers -- --nocapture` → `1 passed; 0 failed` (`1.63s`), covering `chat_completions`, `anthropic`, and `responses` with real `task_board_notice(reason="compacted")`, zero-raw-user `/goal set` continuation, strict wire validation (zero undeclared calls, valid role alternation, Extended Thinking preserved on Anthropic), and deterministic settlement to `GoalStatus::Completed`.
   - `cargo test --locked --lib -p grow-runtime` → `105 passed; 0 failed` (`3.00s`).
4. **Independent Reviews**:
   - Adversarial plan review (`software-architect` `3abd7a8d`): 3 Blocking + 5 Important + 3 Minor findings resolved in OpenSpec before coding; `compaction_plan_schema()` strict-mode compliance logged separately in `openspec/backlog.md`.
   - Adversarial code review (`software-architect` `594cf32b`): `solaris-agent` production code passed clean; B1/I1/I2/I3 test hardening findings resolved in `crates/grow-runtime/src/controller.rs`, re-reviewed and approved with **LGTM**.
