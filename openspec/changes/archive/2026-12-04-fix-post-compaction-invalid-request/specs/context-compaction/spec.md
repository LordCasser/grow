# context-compaction Delta Specification

## ADDED Requirements

### Requirement: Post-compaction wire requests project synthetic anchors cleanly across all protocols
After compaction commits, the runtime's L2 wire encoders (`chat-completions`, `anthropic-messages`, and `openai-responses`) SHALL project `compacted_context_anchor`, trailing Layer 7 notices (`task_board_notice`, `tool_changes_notice`), and mid-history `synthetic: true` tool exchanges onto `user`-role wire content rather than emitting undeclared tool calls (`tool_calls`, `tool_use`, or `function_call`) or synthetic empty `reasoning_content`, without mutating durable journal records. On `anthropic-messages`, projected synthetic pairs that emit no assistant text SHALL preserve Breakpoint 3 placement (whenever at least two durable messages remain) and Extended Thinking eligibility, while `user` messages containing any `tool_result` block SHALL NOT reset the signed-thinking requirement for preceding unsigned assistant tool-use turns.

#### Scenario: Post-compaction Chat Completions request replaces undeclared synthetic calls with user context
- **WHEN** compaction replaces initial conversation units with `compacted_context_anchor` and the next `chat-completions` step also attaches trailing Layer 7 notices (e.g. `task_board_notice` with `reason="compacted"`, and optional `tool_changes_notice` when domain/MCP tools changed)
- **THEN** the outbound `chat-completions` wire `messages` array contains zero undeclared synthetic `tool_calls`, zero synthetic `reasoning_content: ""` fields, starts after `system` with a `role: "user"` message carrying the compaction anchor receipt, merges adjacent `role: "user"` segments cleanly without emitting empty `content: []`, and preserves real `assistant`/`tool` exchanges verbatim.

#### Scenario: Post-compaction Anthropic Messages request eliminates undeclared tool_use and preserves Extended Thinking
- **WHEN** compaction commits on an `anthropic-messages` session with Extended Thinking enabled and the next step emits `compacted_context_anchor` followed by optional same-origin signed tool turns and trailing Layer 7 notices
- **THEN** the outbound `anthropic-messages` wire `messages` array contains zero undeclared `tool_use` blocks (`compacted_context_anchor`, `task_board_notice`, `tool_changes_notice`, `conversation_inbox_delivery`, etc.), begins naturally with `role: "user"` carrying the compaction anchor without injecting a synthetic `[Conversation context]` shim, preserves Breakpoint 3 `cache_control` on the second-to-last durable message whenever at least two durable messages remain, and keeps `thinking: {"type": "enabled", ...}` active.

#### Scenario: Merged synthetic event on a tool_result user message does not falsely enable Anthropic thinking
- **WHEN** an `anthropic-messages` history contains an unsigned or cross-model `assistant` `tool_use` followed by its real `tool_result` and a mid-history synthetic exchange (`conversation_inbox_delivery`, `tool_scheduling_results`, or `completion_settle_feedback`) whose projected text merges into that same `user` message
- **THEN** the encoder recognizes that `user` message as a `tool_result` continuation rather than a fresh user turn boundary and omits `thinking` so the upstream provider does not reject the request with `invalid_request_error`.

#### Scenario: Active Goal survives automatic or manual compaction without spurious model-error abort
- **WHEN** a Grow session with an active Goal compacts context and immediately executes the next sampling step against a strict wire server rejecting undeclared tool calls or missing user turns
- **THEN** the post-compaction step succeeds without `[model-error] invalid_request` and the active Goal continues rather than pausing on turn failure.
