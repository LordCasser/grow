# Tasks

## 1. OpenSpec & Adversarial Plan Review
- [x] 1.1 Write proposal, delta spec (`specs/local-coordination/spec.md`), design, and tasks; run `openspec validate --all --strict --no-interactive`.
- [x] 1.2 Dispatch independent adversarial plan review (`software-architect` subagent) covering `conversation_close` subtree/lock/worktree semantics, `target-closed` receipt sizing & compatibility, `observe` fields, prompts, and Pager rendering; incorporate valid findings and re-validate.

## 2. Solaris Implementation (`solaris-agent`)
- [x] 2.1 Add `conversation_close` built-in tool (`definitions/tool.rs`, `runtime/tools/builtin_catalog.rs`, `runtime/tools/registry.rs`, `runtime/collaboration/cancel.rs`, `runtime/execution/turn_driver.rs`, `runtime/execution/dispatch/collaboration.rs`, `session/session.rs`), add `BackgroundTaskManager::stop_conversation` (`runtime/scheduler/background.rs`), and replace `Session::conversations().close` with the convergent abort-then-atomic-commit `close_subtree_internal` (`session/directive/control.rs`, `session/registry.rs`).
- [x] 2.2 Enrich `send.rs` `target-closed` details (`retention`, `closedAt`, `canAsk`, tailored `hint`) and `registry.rs` `max-active-children` `hint`, add `serialized_inner_json_bytes`-bounded `bounded_error_receipt_and_record` in `runtime/tools/records.rs`, wire `public_diagnostics` sanitization and the shared `collaboration_error_receipt_and_record` helper across all collaboration error arms in `dispatch/collaboration.rs`, and wire `call_cancel` into `run_conversation_ask`.
- [x] 2.3 Add `acceptsSend` (and `closedAt` when closed) to `snapshot_observe_item` and `acceptsSend` to `spawn_child` output; update `builtin_catalog.rs`, `delegation.md`, and affected Solaris module `README.md` files.
- [x] 2.4 Add unit and integration tests in `solaris-agent` covering `conversation_close` (idle/paused/running subtree closure, HITL/unpaired-call/detached-bg-task cleanup, `foregroundConversationId` reset, slot reclamation, idempotency, strict args, `404`/`403`, leaf gating `P1-9`), enriched `target-closed` & `max-active-children` receipts, `acceptsSend`/`closedAt`, `public_diagnostics` sanitization, and `ERROR_CONTENT_MAX_BYTES` bounding; run full `cargo test`, commit, and push to `origin/main`.

## 3. Grow Integration & Pager UI
- [x] 3.1 Pin updated `solaris-agent` `rev` in Grow's `Cargo.toml` and refresh `Cargo.lock`.
- [x] 3.2 Update `crates/codegen/agent/prompts/audience/primary.md` and `crates/grow-runtime/src/presets.rs` with retention defaults (including non-Orchestrator modes), `target-closed` guidance, `worktree_land` + `conversation_close` ordering, and `conversation_close` lifecycle rules.
- [x] 3.3 Fix `crates/codegen/pager/src/stream/tracker.rs` (`communication_result` failed non-object `raw_output`, replay JSON error extraction in `system_control_tool_call_to_block`, `conversation_close` block + `system_tool_activity_description`), wire `format_child_tool_activity` & cancelled-status preservation in `crates/codegen/pager/src/app/runtime_handler.rs`, and update `other.rs` and `peek.rs`.
- [x] 3.4 Add regression tests in `grow-runtime`, `agent`, and `pager`, and run `cargo test --locked --lib -p grow-runtime`, `cargo test --locked -p agent`, and `cargo test --locked --lib -p pager`.

## 4. Independent Code Review, Verification & Archive
- [x] 4.1 Dispatch independent code review (`software-architect` subagent) over both `solaris-agent` and `grow` diffs; resolve all findings until LGTM.
- [x] 4.2 Record verification evidence in `verification.md`, check off tasks, run `openspec validate --all --strict --no-interactive`, run `openspec archive optimize-conversation-target-closed --yes`, re-run `openspec validate --all --strict --no-interactive`, and commit cleanly.
