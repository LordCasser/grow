# Tasks

## 1. OpenSpec & Adversarial Plan Review
- [x] 1.1 Write proposal, delta spec (`specs/context-compaction/spec.md`), design, and tasks; run `openspec validate --all --strict --no-interactive`.
- [x] 1.2 Dispatch independent adversarial plan review (`software-architect` subagent) covering all 3 wire protocols, compaction projection, and Grow Goal integration; incorporate all blocking/important findings, log strict-mode `compaction_plan_schema()` debt in `openspec/backlog.md`, and re-validate.

## 2. Solaris Wire Projection Fixes (`solaris-agent`)
- [x] 2.1 Update `solaris-agent/rust/src/llm/chat_completions.rs` (`wire_input` & `estimate_input_tokens`) with strict Layer 7 stripping, typed `push_chat_user_text` / `push_chat_user_blocks` helpers, `synthetic: true` tool-pair projection (`compacted_context_anchor` + `<runtime_event>` with image-only extraction), strict non-empty `mediaType`/`data` image guards, synthetic plain-text assistant merging, removal of synthetic `reasoning_content: ""`, and intact P0-1 real-tool encoding.
- [x] 2.2 Update `solaris-agent/rust/src/llm/anthropic_messages.rs` (`wire_body`) with strict Layer 7 `callId` matching, `synthetic: true` tool-pair projection, strict non-empty `mediaType`/`data` image guards, unified `push_assistant_blocks` merging (stripping mid-message thinking blocks on merge), and 1-to-1 `emitted_asst_signed` + pure-user (`!has_tool_result`) Extended Thinking evaluation.
- [x] 2.3 Update `solaris-agent/rust/src/llm/openai_responses.rs` (`wire_body`) with strict Layer 7 `callId` matching and orphaned `encrypted_content`-only reasoning guard (`!final_text.is_empty() || has_tool_calls`).
- [x] 2.4 Update `solaris-agent/rust/tests/v0_5_0_protocols_multimodal_and_watch.rs` (`u_1..u_5` compaction plan + `Req 0`/`Req 4` assertions) and add comprehensive unit + strict local-HTTP SSE post-compaction regression tests covering all 3 protocols (including `tool` messages without `"name"`).
- [x] 2.5 Run full `cargo test` in `/Users/lordcasser/workspace/projects/solaris-agent/rust`, commit, and push to `origin/main`.

## 3. Grow Pinning & Integration Verification
- [x] 3.1 Update `solaris-agent` `rev = "..."` in Grow's root `Cargo.toml` and run `cargo update -p solaris-agent` to refresh `Cargo.lock`.
- [x] 3.2 Add `grow-runtime` regression test(s) verifying post-compaction continuation under an active Goal succeeds cleanly against a strict wire server rejecting undeclared tool calls / invalid post-compaction payloads.
- [x] 3.3 Run `cargo test --locked -p grow-runtime` and confirm all tests pass cleanly.

## 4. Independent Code Review, Verification & Archive
- [x] 4.1 Dispatch independent code review (`software-architect` subagent) over both `solaris-agent` and `grow` diffs; resolve all findings until LGTM.
- [x] 4.2 Record verification evidence in `verification.md`, check off all tasks, run `openspec validate --all --strict --no-interactive`, run `openspec archive fix-post-compaction-invalid-request --yes`, re-run `openspec validate --all --strict --no-interactive`, and commit cleanly.
