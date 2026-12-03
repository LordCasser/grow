# Verification: fix-mid-turn-interject-preempt-and-thinking-split

## Implemented Changes
- **`crates/grow-runtime/src/controller.rs`**:
  - Switched `submit_prompt_for(..., true)`, `queue_interject_for`, and `steer_conversation_for` from Solaris `"steer"` to Solaris `"interrupt"` with `cancel_running_tools = false` and `cascade_children = false` so Send now / second Enter / `Ctrl+Enter` / subagent steer preempt in-flight Thinking/model streaming immediately without cancelling running tools or discarding queued drafts.
  - Added `drain_next_ready_draft_as_steer` and `drain_next_ready_draft_as_steer_from_gate`, wired at `LiveToolGateState::bind_steer_context` and invoked at completed root tool-step boundaries (`wrap_native_tool`, `wrap_mcp_tool`, and `project_watch_event` terminal `"tool"` events for Solaris-native tools, deduplicated per `call_ref` and skipped on `Cancelled`), preserving `held_by_edit_id` and `Idle` fallback for text-only turns.
- **`crates/grow-runtime/src/tools.rs` & `crates/grow-runtime/src/queue.rs`**:
  - Added `draft_queue_weak`, `session_event_tx`, `steered_tool_calls`, and step-boundary drain hooks on `LiveToolGateState`.
- **`crates/codegen/pager/src/acp/tracker.rs`**:
  - Sealed `self.sampling_attempt` into `self.accepted_sampling_attempts` (and removed its preview entry) inside `finish_streaming_for_interjection` so late buffered deltas from an interrupted attempt are silently rejected instead of splitting a Thinking block across the user prompt bubble.

## Verification Commands & Results
1. `cargo test -p grow-runtime --quiet`: **100 passed** (unit) + **20 passed** (`e2e_runtime`, including new `e2e_mid_thinking_send_now_and_force_interject_preempt_immediately` and `e2e_plain_enter_draft_steers_at_tool_step_boundary_and_respects_edit_hold`).
2. `cargo test -p pager --lib --quiet`: **6685 passed**, 0 failed, 7 ignored (including new `acp::tracker::tests::interjection_seals_active_sampling_attempt_against_late_thinking_deltas`).
3. `cargo test -p pager-minimal --lib -- --test-threads=1 --quiet`: **105 passed**, 0 failed.
4. `cargo check -p cli --bin grow`: **passed** (0 errors, 0 warnings).
5. `openspec validate --all --strict --no-interactive`: **19/19 passed**.
