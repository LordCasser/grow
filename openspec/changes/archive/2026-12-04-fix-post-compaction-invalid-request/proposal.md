# Change: Fix post-compaction `[model-error] invalid_request` across wire protocols

## Why

During long autonomous sessions (e.g., active Goal runs hitting the 75% background compaction watermark at ~754k tokens -> ~28k tokens), the very next sampling step immediately after compaction commits can fail with `[model-error] invalid_request`, terminating the turn and pausing the Goal.

Root cause investigation across `solaris-agent` L2 wire adapters verified that `[model-error] invalid_request` is emitted when an upstream streaming gateway/provider rejects a request via an SSE error frame (`details.upstream.type = "invalid_request"`), and revealed a protocol-parity gap between `openai-responses` (which already projects `synthetic: true` tool pairs and Layer 7 notices onto `role: "user"` items) and the other two protocols:

1. **`chat-completions` (`llm/chat_completions.rs`)**:
   - Does NOT strip trailing Layer 7 notices (`task_board_notice`, `tool_changes_notice`) and does NOT project `synthetic: true` tool pairs (`compacted_context_anchor`, `conversation_inbox_delivery`, `tool_scheduling_results`, `completion_settle_feedback`, `completion_gate_reminder`, `completion_output_required`, `conversation_consulted`).
   - Immediately after compaction commits (with `task_board` enabled by default in Grow, triggering `task_board_notice` with `reason: "compacted"`), `wire_input` emits undeclared tool names in `assistant.tool_calls` (`compacted_context_anchor`, `task_board_notice`, and any optional `tool_changes_notice`), emits synthetic `"reasoning_content": ""` on non-reasoning models, and—when the initial `user` unit `u_1` was compacted—sends `[system, assistant(tool_calls: ...), tool(...)]` with **zero `role: "user"` messages**. Strict OpenAI-compatible gateways and reasoning models reject these payloads with `invalid_request`.
2. **`anthropic-messages` (`llm/anthropic_messages.rs`)**:
   - Strips only trailing Layer 7 notices (`task_board_notice`, `tool_changes_notice`), leaving `compacted_context_anchor` and all mid-history `synthetic: true` tool pairs as raw `assistant(tool_use: "<undeclared>")` + `user(tool_result)` blocks. Strict Anthropic / Bedrock / Vertex / proxy gateways reject undeclared `tool_use.name` values with `invalid_request` / `invalid_request_error`.
   - Leaving `compacted_context_anchor` as an unsigned `assistant` message forces injection of a fake `[Conversation context]` user shim and silently disables Extended Thinking (`can_enable_thinking = false`) after compaction.
   - `last_real_user_idx` treats any `user` message containing *any* non-`tool_result` block as a fresh user turn boundary (`arr.iter().any(|b| b["type"] != "tool_result")`). Once a synthetic runtime event (`text`) merges into a `user` message that also contains a `tool_result` block, Anthropic still treats that `user` message as a continuation of the preceding `assistant` tool-use turn; misclassifying it as a fresh user boundary can send `thinking: enabled` after an unsigned assistant `tool_use`, causing Anthropic HTTP 400 `invalid_request_error`.
3. **`openai-responses` (`llm/openai_responses.rs`)**:
   - Already projects Layer 7 notices and `synthetic: true` tool pairs, but can still emit an orphaned official-OpenAI `encrypted_content` `reasoning` item with no following `message`/`function_call` if a retained `assistant` stopped on `length` during reasoning, which OpenAI Responses rejects as `invalid_request_error`.

## What Changes

- **Solaris `chat-completions` wire projection** (`solaris-agent/rust/src/llm/chat_completions.rs`):
  - Strip trailing Layer 7 synthetic notice pairs (`task_board_notice`, `tool_changes_notice`) with strict non-empty `callId` matching before message encoding and fold their text onto a `role: "user"` tail message.
  - Project all `synthetic: true` assistant/tool pairs (`compacted_context_anchor` as raw receipt content; other synthetic exchanges as `<runtime_event name="...">...</runtime_event>` plus live multimodal `image_url` parts extracted strictly from image parts) onto `role: "user"` messages without emitting undeclared `tool_calls` or synthetic `reasoning_content: ""`.
  - Use typed `Text` vs `Blocks` user-push helpers that merge adjacent `role: "user"` messages cleanly without corrupting interleaved `[text, image, text]` parts on real `role: "user"` messages or emitting illegal empty `content: []`, and tighten `has_live_image_part` / `estimate_input_tokens` to require non-empty `mediaType` and `data`.
  - Preserve non-synthetic `assistant(tool_calls)` and `role: "tool"` wire encoding verbatim (including P0-1 in-place tool image degradation and existing `estimate_input_tokens` / `wire_input` contracts).
- **Solaris `anthropic-messages` wire projection & Extended Thinking boundary** (`solaris-agent/rust/src/llm/anthropic_messages.rs`):
  - Preserve existing trailing Layer 7 notice stripping (with strict non-empty `callId` matching) BEFORE Breakpoint 3 (`cache_control`) placement and Extended Thinking evaluation.
  - Project all `synthetic: true` assistant/tool pairs (`compacted_context_anchor` as raw text/image blocks; other synthetic exchanges as `<runtime_event name="...">...</runtime_event>` plus live base64 image blocks) onto `user` messages via `push_user_blocks`, and tighten image guards to require non-empty `mediaType` and `data`.
  - Route all assistant block emissions through a single `push_assistant_blocks` helper backed by a 1-to-1 `emitted_asst_signed: Vec<bool>` parallel to `messages` (merging adjacent assistants cleanly and stripping mid-message `thinking` blocks on merge), and evaluate `last_pure_user_idx` once after the loop requiring non-empty content with zero `tool_result` blocks so Extended Thinking stays enabled after compaction + signed turns and is safely omitted whenever an unsigned/foreign/merged-stripped assistant remains in the active tool-use tail.
- **Solaris `openai-responses` targeted hardening** (`solaris-agent/rust/src/llm/openai_responses.rs`):
  - Tighten Layer 7 `callId` non-empty string matching and guard the official-OpenAI `else if let Some(e) = enc` reasoning branch so an `encrypted_content`-only reasoning item is not emitted without a following `message` or `function_call` item.
- **Pin updated `solaris-agent` revision in Grow** (`Cargo.toml`, `Cargo.lock`) and add end-to-end regression tests across all three wire protocols in `solaris-agent` plus a post-compaction Goal continuation integration test in `grow-runtime`.

## Impact

- Affected specs: `context-compaction`
- Affected repos/crates:
  - `solaris-agent/rust/src/llm/{chat_completions.rs,anthropic_messages.rs,openai_responses.rs}` + tests (`tests/v0_5_0_protocols_multimodal_and_watch.rs` and new post-compaction cross-protocol regression tests)
  - `grow` root `Cargo.toml` / `Cargo.lock` (updated `solaris-agent` `rev`), `openspec/backlog.md` (strict-mode `compaction_plan_schema()` debt recorded separately)
  - `crates/grow-runtime` (post-compaction continuation regression test under active Goal)
- Journal records and neutral pre-wire `payload.messages` remain 100% invariant (no storage schema migration).
