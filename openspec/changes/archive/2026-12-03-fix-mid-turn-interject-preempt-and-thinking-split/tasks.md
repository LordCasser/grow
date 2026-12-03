# Tasks: fix-mid-turn-interject-preempt-and-thinking-split

- [x] 1. Switch explicit user immediate interjections (`submit_prompt_for(..., true)`, `queue_interject_for`, `steer_conversation_for`) in `crates/grow-runtime/src/controller.rs` from Solaris `"steer"` to Solaris `"interrupt"` (`cancel_running_tools: false`).
- [x] 2. Implement step-boundary `steer` draining (`drain_next_ready_draft_as_steer`) for non-held `DraftQueue` items at root tool completion (`crates/grow-runtime/src/tools.rs` & `controller.rs`), preserving edit-hold and idle fallback.
- [x] 3. Seal the active `sampling_attempt` in `crates/codegen/pager/src/acp/tracker.rs::finish_streaming_for_interjection` so late buffered deltas from an interrupted attempt cannot split a Thinking block across the user prompt bubble.
- [x] 4. Add regression tests in `crates/grow-runtime/tests/e2e_runtime.rs` (mid-thinking immediate interrupt preemption + queued draft step-boundary steer) and `crates/codegen/pager/src/acp/tracker.rs` (late delta rejection after interjection), run full verification, write `verification.md`, and archive change.
