# Design: Fix post-compaction `[model-error] invalid_request` across wire protocols

## Context

In Solaris (`solaris-agent`), runtime control events and context summaries are persisted in the neutral journal as paired `synthetic: true` assistant/tool exchanges (`compacted_context_anchor`, `conversation_inbox_delivery`, `conversation_consulted`, `completion_output_required`, `completion_gate_reminder`, `completion_settle_feedback`, `tool_scheduling_results`, `task_board_notice`, `tool_changes_notice`). None of those synthetic names are declared in the provider request's `tools` array.

Previously, only `llm/openai_responses.rs` projected all `synthetic: true` tool pairs and trailing Layer 7 notices onto `role: "user"` wire items. `llm/chat_completions.rs` emitted all of them verbatim as undeclared `tool_calls` (plus `"reasoning_content": ""` and, after `u_1` compaction, zero `role: "user"` messages). `llm/anthropic_messages.rs` stripped only trailing Layer 7 notices, leaving `compacted_context_anchor` and mid-history synthetic pairs as undeclared `tool_use` blocks and disabling Extended Thinking after compaction.

## Goals / Non-Goals

- **Goals**:
  - Achieve full 3-protocol wire parity (`chat-completions`, `anthropic-messages`, `openai-responses`) for projecting `synthetic: true` tool pairs and trailing Layer 7 notices onto `role: "user"` wire content.
  - Guarantee that post-compaction requests across all 3 protocols contain zero undeclared tool names, valid role alternation, preserved Breakpoint 3 cache anchoring (Anthropic, when `messages.len() >= 2`), and accurate Extended Thinking admission (Anthropic).
  - Keep durable journal records, neutral pre-wire `payload.messages`, and non-synthetic real-tool wire encodings 100% unchanged.
- **Non-Goals**:
  - Do NOT change Grow's `behavior-goal` spec that pauses an active Goal on exhausted non-retryable `turn_failed` (the fix prevents the spurious `invalid_request` at the wire layer rather than swallowing real provider errors).
  - Do NOT change `SESSION_SCHEMA_VERSION` or journal record formats.
  - Do NOT fabricate `role: "user"` messages for non-synthetic real `role: "tool"` messages in `chat-completions` (preserving P0-1 tool-image degradation and existing unit tests).
  - Do NOT alter `compaction_plan_schema()` strict-mode compliance inside this change (tracked separately in `openspec/backlog.md`).

## Decisions

### 1. Shared synthetic formatting semantics across all 3 L2 adapters
- Match `openai_responses.rs` exact projection conventions so all 3 protocols present identical semantic structure to models:
  - **Synthetic assistant text & arguments normalization**: extract text from `blocks` (`type == "text"`) falling back to `content` (matching `openai_responses.rs:149-163`), and normalize `tc.get("arguments")` for both `Value::String` and non-null `Value` (`v.to_string()`), since tests and callers may supply either string or object arguments.
  - **`compacted_context_anchor`**: project the `tool` message's raw `content` (and any live image parts) directly as `user` content without wrapping in `<runtime_event>`.
  - **Other `synthetic: true` tool exchanges** (or `role: "tool"` whose `callId` was recorded in `synthetic_calls`):
    - When recorded `arguments` is non-empty and not `"{}"`:
      `<runtime_event name="{tool_name}">\n<arguments>{trimmed_args}</arguments>\n<result>{content_str}</result>\n</runtime_event>`
    - Otherwise:
      `<runtime_event name="{tool_name}">{content_str}</runtime_event>`
    - Extract live image parts strictly from `type == "image"` entries in `parts` (never delegating `<runtime_event>` to `chat_user_multimodal_content`, which would drop the wrapper when `parts` duplicates raw JSON text as in `tool_scheduling_results`).
  - **Trailing Layer 7 notices (`LAYER7_NOTICE_NAMES`)**: strip in a `while` loop from the tail first across all 3 adapters, guarding `callId` matching with `tcs[0]["id"].as_str().is_some_and(|id| !id.is_empty() && tail["callId"].as_str() == Some(id))` (preventing `Null == Null` matches), and fold non-empty notice texts in original order onto the tail `user` message at the end.

### 2. `chat_completions.rs` (`wire_input`) design
- **Strict live image predicate**: tighten `has_live_image_part`, `chat_user_multimodal_content`, and the matching predicate in `estimate_input_tokens` to require BOTH `mediaType` and `data` to be non-empty strings (matching `openai_responses.rs:45-48`).
- **Typed user content push helpers** (`push_chat_user_text(&mut messages, text: &str)` and `push_chat_user_blocks(&mut messages, blocks: Vec<Value>)`):
  - `push_chat_user_text`:
    - When `messages.last_mut()` is `role: "user"`: if `text.is_empty()`, no-op; if `content` is `Value::String(prev)`, keep `text` when `prev.is_empty()` else join with `"\n\n"`; if `content` is `Value::Array(arr)`, push `{"type": "text", "text": text}`.
    - Otherwise push `{"role": "user", "content": text}`.
  - `push_chat_user_blocks`:
    - If `blocks.is_empty()`, delegate to `push_chat_user_text(messages, "")` (guarantees `content: []` is NEVER emitted).
    - When `messages.last_mut()` is `role: "user"`: if `content` is `Value::Array(arr)`, extend `arr` with `blocks`; if `content` is `Value::String(prev)`, convert to `Value::Array` starting with `{"type": "text", "text": prev}` (if `!prev.is_empty()`) followed by `blocks`.
    - Otherwise push `{"role": "user", "content": Value::Array(blocks)}`.
- **Source loop encoding**:
  - `role: "user"`: if `has_live_image_part(parts_arr)` call `push_chat_user_blocks(&mut messages, chat_user_multimodal_content_blocks(text, parts_arr.unwrap()))` (preserving interleaved `[text, image, text]` ordering!), else `push_chat_user_text(&mut messages, text)`.
  - `role: "assistant"` with `is_synthetic && has_tool_calls`: record all `(id -> (name, args))` in `synthetic_calls`; do NOT emit `tool_calls` or `"reasoning_content": ""`. If extracted assistant text is non-empty, emit plain assistant text (merging with `"\n\n"` if `messages.last_mut()` is already a plain-text `assistant` with no `tool_calls` and no `reasoning_content`).
  - `role: "tool"` where `is_synthetic_tool`:
    - `compacted_context_anchor`: same path as `role: "user"` (`chat_user_multimodal_content_blocks` when live images exist, else `push_chat_user_text`).
    - Other synthetic tools: format `event_text` as `<runtime_event ...>`; if `has_live_image_part(parts_arr)`, build `vec![text(event_text), ...live image_url blocks]` and call `push_chat_user_blocks`, else `push_chat_user_text(&mut messages, &event_text)`.
  - Non-synthetic `role: "tool"` and non-synthetic `role: "assistant"`: keep exact existing behavior (preserving P0-1 in-place tool image degradation and `chat_completions/tests.rs` assertions).
  - Remove the now-dead `else if is_synthetic { wire["reasoning_content"] = json!(""); }` branch.
- After the loop, append each stripped trailing Layer 7 notice via `push_chat_user_text`.

### 3. `anthropic_messages.rs` (`wire_body`) design
- Keep the existing trailing Layer 7 notice `while` loop (with non-empty `callId` match) BEFORE durable message construction, Breakpoint 3 placement, and Extended Thinking evaluation.
- Tighten `anthropic_content_parts` and `has_img` in `role: "tool"` to require non-empty `mediaType` and non-empty `data`.
- Maintain a 1-to-1 `emitted_asst_signed: Vec<bool>` parallel to `messages` so Extended Thinking safety is immune to retroactive `push_user_blocks` `tool_result` insertion and merged consecutive assistants:
  - `push_user_blocks(&mut messages, &mut emitted_asst_signed, tool_results, other_blocks)`: push `true` onto `emitted_asst_signed` whenever a brand-new `user` message is pushed.
  - `push_assistant_blocks(&mut messages, &mut emitted_asst_signed, ablocks, this_asst_signed)`:
    - If `messages.last_mut()` is `role: "assistant"`: strip any `thinking`/`redacted_thinking` blocks from incoming `ablocks` (preventing illegal mid-message thinking blocks after `text`/`tool_use`), append remaining non-empty blocks, and set `emitted_asst_signed[last] = false` whenever `!this_asst_signed` or thinking blocks were stripped.
    - Otherwise push a new `assistant` message and push `this_asst_signed` onto `emitted_asst_signed`.
  - `[Conversation context]` fallback shim (`messages.insert(0, ...)`): also `emitted_asst_signed.insert(0, true)`.
- Source loop encoding:
  - `role: "assistant"` with `is_synthetic && has_tool_calls`: record `(id -> (name, args))` in `synthetic_calls`; if extracted assistant text is non-empty, call `push_assistant_blocks(..., vec![text], false)`; otherwise emit nothing.
  - Other `role: "assistant"`: build `ablocks` as before; `this_asst_signed = same_origin_model && ablocks.first().and_then(|b| b["type"].as_str()).is_some_and(|t| matches!(t, "thinking" | "redacted_thinking"))`; call `push_assistant_blocks(..., ablocks, this_asst_signed)`.
  - `role: "tool"` where `is_synthetic_tool`:
    - `compacted_context_anchor`: `anthropic_content_parts(content_str, parts)` with `" "` fallback if empty, pushed via `push_user_blocks(..., Vec::new(), blocks)`.
    - Other synthetic tools: `<runtime_event ...>` text block + live base64 image blocks extracted strictly from `type == "image"` parts, pushed via `push_user_blocks(..., Vec::new(), blocks)`.
  - Non-synthetic `role: "tool"`: unchanged `tool_result` pushed via `push_user_blocks(..., vec![tr], Vec::new())`.
- Evaluate `can_enable_thinking` ONCE after the loop (still BEFORE folding `trailing_layer7_notices`):
  - `last_pure_user_idx = messages.iter().rposition(|m| m["role"].as_str() == Some("user") && m["content"].as_array().is_some_and(|arr| !arr.is_empty() && arr.iter().all(|b| b["type"].as_str() != Some("tool_result"))))`.
  - `tail_start = last_pure_user_idx.map_or(0, |i| i + 1)`.
  - `can_enable_thinking = (tail_start..messages.len()).all(|i| messages[i]["role"].as_str() != Some("assistant") || (emitted_asst_signed[i] && first_block_is_signed(&messages[i])))`.

### 4. `openai_responses.rs` (`wire_body`) targeted hardening
- Tighten Layer 7 `callId` matching to require non-empty string `id` matching `tail["callId"]`.
- Guard the official-OpenAI `else if let Some(e) = enc` reasoning replay branch on `(!final_text.is_empty() || has_tool_calls)` so a kept `stop == "length"` reasoning-only assistant never emits an orphaned `encrypted_content` reasoning item without a following `message`/`function_call` item (preserving DeepSeek `reasoningFormat == "content"` reasoning-only replay tested in `openai_responses.rs:1703-1715`).

### 5. Legacy test update (`v0_5_0_protocols_multimodal_and_watch.rs`)
- Update `compaction_plan_json` to partition all 5 units (`u_1..u_5`) and assert `sess.compact(Some("main"), None).await.unwrap().is_some()` so `Req 4` genuinely exercises post-compaction + `post_event`.
- Update `Req 0` and `Req 4` assertions to verify zero undeclared `tool_use`, natural `role: "user"` without `[Conversation context]`, and Extended Thinking enabled, while keeping `Req 2` asserting `thinking` omitted on cross-model stripped real `tool_use`.

## Verification Plan

1. `solaris-agent` unit tests (`llm/chat_completions/tests.rs`, `llm/anthropic_messages.rs`, `llm/openai_responses.rs`):
   - Post-compaction (`compacted_context_anchor` + kept real tool turn + `task_board_notice` + `tool_changes_notice`) across `chat-completions` and `anthropic-messages`, including synthetic `role: "tool"` messages omitting `"name"` (matching `provider_tool_receipt_messages_for_model`).
   - Interleaved multimodal `[text, image, text]` real `user` messages vs multimodal `<runtime_event name="tool_scheduling_results">` + empty-image-field guards (never emitting `content: []`).
   - Anthropic: Extended Thinking enabled after compaction + signed tool turn; omitted when unsigned/foreign `assistant(tool_use)` + real `tool_result` has a merged synthetic runtime event; omitted on foreign/missing/synthetic plain-text assistant and merged consecutive assistants (with zero mid-message `thinking` blocks); Breakpoint 3 preserved when `messages.len() >= 2` and omitted cleanly when `messages.len() == 1`.
   - OpenAI Responses: orphaned `encrypted_content`-only reasoning item omitted when `final_text.is_empty() && !has_tool_calls`, while DeepSeek `content`-format reasoning-only replay stays intact.
2. `solaris-agent` live local HTTP SSE integration tests across all 3 protocols with a strict validator returning SSE `{"error":{"type":"invalid_request"}}` if any undeclared tool name, missing `user` turn, consecutive `user` turns (`chat-completions`), or invalid `thinking` block appears after compaction.
3. `grow-runtime` integration test verifying a Goal-active session completes compaction and continues seamlessly against a strict post-compaction wire validator without `[model-error] invalid_request` pausing the Goal.
