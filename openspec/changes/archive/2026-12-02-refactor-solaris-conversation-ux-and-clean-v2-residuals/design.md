# Design: Solaris Conversation UX & V2 Residual Cleanup

## Architectural First Principles

Grow v3 is built directly on Solaris Agent Core. In Solaris, delegation is not a synchronous/background RPC subagent hack — every delegated unit is a **first-class Conversation** in a shared session tree, controlled through reserved SDK primitives:
- `conversation_spawn`: non-blocking creation/launch of a child conversation (rendered via Conversation lifecycle blocks and the Conversations pane).
- `conversation_observe`: read or wait (`wait: true`) on target `conversationIds` (surfaced as a first-class system wait in Turn Status, never as a generic `Run conversation_observe` tool row).
- `conversation_ask` / `conversation_consulted`: sideband read-only consultation across conversations (rendered as a system collaboration action with Question/Answer body).
- `conversation_send`: inbox message / steer / follow-up delivery to another conversation (rendered as a system collaboration action with Message body).
- `conversation_cancel`: explicit cancellation of a descendant conversation (rendered as a system control action).
- `task_board`: per-conversation structured task board (suppressed from scrollback tool noise; shown in TodoPane).
- `load_skill` / `search_skills` / `recall_context` / `read_artifact` / `search_tools` / `ask_user` / `worktree_land`: native SDK/host system actions rendered cleanly rather than raw snake_case `Other` tools.

## Key Design Decisions

### 1. Projecting Solaris Built-In Tool I/O in `grow-runtime`
In `crates/grow-runtime/src/controller.rs`, the `"tool"` watch branch calls `session.tool_value(&call_ref)` and `gate.get_call_io(&call_ref)`. Because Solaris built-in tools execute inside Solaris rather than through `LiveToolGateState`, `cached_io.raw_input` and `cached_io.raw_output` are `None`.
- Add pure helper functions `extract_solaris_tool_input(tool_val: &Value) -> Option<Value>` and `extract_solaris_tool_output(tool_val: &Value) -> Option<Value>`:
  - `raw_input`: prefer `tool_val["prepared"]` when non-null object; else parse `tool_val["rawArguments"]` as JSON (falling back to `tool_val["arguments"]`).
  - `raw_output`: prefer `tool_val["receiptContent"]` (parsed as JSON when valid object/array, else `Value::String`) or `tool_val["output"]` / `tool_val["result"]`.
- Use `cached_io.raw_input.or_else(...)` and `cached_io.raw_output.or_else(...)` when emitting `RuntimeEvent::ToolCallState`.
- In `pager/src/transcript_projection.rs`, when projecting completed `TranscriptToolCall` results, attempt `serde_json::from_str::<Value>(s)` for JSON objects/arrays before falling back to `Value::String` so replayed Solaris system tools render identically to live ones.

### 2. Clean Usage Status Slot
In `crates/codegen/pager/src/views/agent_status.rs`, remove `pending_work: bool` and the `"pending · "` prefix from `session_usage_status_line`. Telemetry uncertainty remains explicitly represented by `≥` (incomplete usage) and `~` (partial cache measurement) without overloading the Goal/Plan phase slot with `"pending"`.

### 3. Replacing V2 `WaitingReason::Subagent` with `WaitingReason::ConversationObserve`
- Delete `AgentView::has_running_foreground_subagent()`, `WaitingReason::Subagent`, `_meta.subagentBackground`, and `task_tool_background`.
- Add `WaitingReason::ConversationObserve { conversation_ids: Vec<String>, subject: Option<String>, waits: bool }`:
  - `label()` renders `format!("Waiting on {subject}…")` when `subject` is resolved, else `"Waiting on conversations…"`.
  - `as_diagnostics_label()` returns `"waiting_conversation_observe"`.
  - `is_parkable_wait` returns `true` for `WaitingReason::ConversationObserve { waits: true, .. }`.
  - `blocking_wait_reason` inspects `conversation_observe`: extracts `conversationIds` (and fallback `conversationId`/`targetId`) and `waits = raw_input["wait"].as_bool() == Some(true)`.
  - `AgentView::enrich_waiting_activity` resolves `conversation_ids` against `session.subagent_sessions` (formatting `Type · description` or description, appending `+ N more` when observing multiple conversations).
- Guard `runtime_handler.rs`'s `ToolCallState` initial `SessionUpdate::ToolCall` emission with `!target.session.tracker.has_active_tool(&call_id)` so suppressed tools do not re-trigger `handle_tool_call` on subsequent updates.

### 4. System-Action Chrome Without Type Bloat
Following "如非必要，勿增实体", avoid adding a redundant `RenderBlock` variant. Instead, extend `OtherToolCallBlock` with `system_action: bool`:
- `ToolCallBlock::verb_group_kind()` returns `None` whenever `b.is_system_action()`, preventing Solaris control actions (`conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_consulted`, `worktree_land`, `search_skills`, `recall_context`, `read_artifact`) from being collapsed into ordinary `"Running N tools"` groups.
- In `OtherToolCallBlock::title_spans()`, `accent()`, and `bullet()`, system actions use `theme.accent_system` on the bold verb / rail / bullet (with `accent_running` while active and `accent_error` on failure), making system-level orchestration immediately distinguishable from ordinary tool calls.
- Enrich `tool_meta["grow/tool"]["targetLabel"]` in `runtime_handler.rs` whenever `raw_input` references `targetId` / `conversation_id` / `fromConversationId` matching a known child conversation (or `"main"`), so system action headers display friendly names instead of raw `conv_...` IDs.

### 5. Solaris Conversation Philosophy Prompts & TUI Terminology
- Update `crates/codegen/agent/prompts/audience/primary.md`, `subagent.md`, `extensions/session.md`, `foundation/mandatory-core.md`, and `crates/grow-runtime/src/presets.rs` to describe Solaris's native Conversation model (`conversation_spawn`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `task_board`, `worktree_land`) with zero dead v2 tool names.
- Update `SubagentBlock` (`scrollback/blocks/subagent.rs`) to remove `is_background` and v2 `"result delivered"` / `"no result delivered"` prose, rendering `Conversation <agent> started / finished / failed / cancelled`.
- Update `tasks_pane.rs` (`"Conversations"`), `turn_status.rs` (`"conversation"` watcher noun), `tool/mod.rs` (`VerbGroupKind::Subagent` → `"Started"/"Running"` + `"conversation"/"conversations"`), `status_blocks.rs`, `render.rs`, `subagent.rs`, `dashboard/peek.rs`, and `ui_settings.rs`.
