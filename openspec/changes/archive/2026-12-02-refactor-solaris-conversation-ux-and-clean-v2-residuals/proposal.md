# Change: Refactor Grow v3 around Solaris Conversation Philosophy & Clean V2 Residuals

## Why

Grow v3 runs on Solaris Agent Core (`solaris-agent` v0.11.1), where multi-agent delegation is modeled as first-class independent **Conversations** coordinated through Solaris native control primitives (`conversation_spawn`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `task_board`, `ask_user`, `load_skill`, `search_skills`, `recall_context`, `read_artifact`, `search_tools`, and host-level `worktree_land`).

A comprehensive audit revealed multiple residual Grow v2 assumptions leaking into both runtime behavior, LLM prompts, and TUI UX:
1. **Misleading `pending · ` prefix in top-right status bar**: `session_usage_status_line` prepends `"pending · "` whenever a turn or child conversation is running, causing normal active execution in the Goal/Plan slot to appear stuck in `"pending"`.
2. **Dropped Solaris built-in tool I/O in `grow-runtime`**: Native Solaris tools bypass Grow's `LiveToolGateState`, so `RuntimeEvent::ToolCallState` emits `raw_input: None` and `raw_output: None`, stripping `conversationIds`, `wait`, `targetId`, `question`, `content`, `id`, and `query` from Pager!
3. **Residual v2 foreground-blocking subagent ghost**: `AgentView::has_running_foreground_subagent()`, `WaitingReason::Subagent`, and `_meta.subagentBackground` assume v2 synchronous blocking spawns (`is_background == false`), producing spurious `"Waiting on subagent…"` states while Solaris `conversation_spawn` is always non-blocking and only `conversation_observe(wait: true)` actually waits.
4. **Solaris system control tools rendered as generic `Run` tools**: `conversation_observe`, `conversation_spawn`, `task_board`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_consulted`, `worktree_land`, `load_skill`, `search_skills`, `recall_context`, `read_artifact`, `search_tools`, `search_tool`, `use_tool`, and `ask_user` are either missed by v2-only classifiers (leaking raw `Run conversation_observe` / `task_board` / `conversation_spawn` / `load_skill` into generic `"Running N tools"` groups) or lack system-level visual differentiation. Furthermore, `runtime_handler` re-emits duplicate `ToolCall` starts for already-suppressed tools.
5. **V2 `"Subagent"` terminology and broken v2 tool instructions in prompts & TUI**: System prompts (`primary.md`, `subagent.md`, `extensions/session.md`, `mandatory-core.md`, `presets.rs`) still instruct models to invoke deleted v2 tools (`ask_subagent`, `send_subagent_message`, `ask_parent`, `list_subagent`, `get_subagent_status`, `wait_subagent`), while TUI labels still show v2 RPC copy (`Subagents`, `result delivered` / `no result delivered`, `1 subagent still running`, `Ran 2 subagents`).

## What Changes

- **Runtime Solaris Built-In Tool I/O Projection (`grow-runtime`)**: Populate `RuntimeEvent::ToolCallState.{raw_input, raw_output}` from `session.tool_value(&call_ref)` (`prepared` / `rawArguments` JSON, `receiptContent` / `output` / `result`) whenever `LiveToolGateState` has no cached I/O, and parse JSON `result_text` on transcript replay so live and replayed projections match.
- **Usage Status Bar Cleanup (`pager`)**: Remove the misleading `"pending · "` prefix and dead `pending_work` parameter from `session_usage_status_line`.
- **Remove V2 Foreground-Subagent Ghost & Elevate `conversation_observe` (`pager`)**:
  - Delete `has_running_foreground_subagent()`, `_meta.subagentBackground` probing, `task_tool_background`, and `WaitingReason::Subagent`.
  - Introduce `WaitingReason::ConversationObserve { conversation_ids, subject, waits }` driven strictly by `conversation_observe` (`wait == true` blocks and is parkable; `wait == false` / omitted is a non-blocking check), resolving target conversation labels in `AgentView::enrich_waiting_activity`.
  - Fix `runtime_handler` duplicate `ToolCall` dispatch by checking `tracker.has_active_tool(&call_id)` (covering `pending_tools`, `suppressed_tools`, and `bg_deferred_tools`).
- **Solaris SDK System Action Classification & Visual Distinction (`pager`)**:
  - Suppress redundant scrollback tool rows already owned by dedicated panes/blocks: `task_board`, `conversation_spawn`, and `conversation_observe`.
  - Render explicit Solaris SDK & host system control actions (`conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_consulted`, `worktree_land`, `search_skills`, `recall_context`, `read_artifact`) as distinct system-action blocks using `theme.accent_system`, friendly human verbs + resolved target conversation titles, and excluded from generic `"Running N tools"` verb groups.
  - Map `load_skill`, `search_tools`/`search_tool`, `use_tool`, and `ask_user` cleanly by canonical tool name (removing dependency on dead v2 `variant` tags), and remove dead v2-only subagent tool shims (`wait_subagent`, `SubagentWait`, `spawn_subagent`, `ask_subagent`, `ask_parent`, `send_subagent_message`, `set_subagent_model`).
- **Solaris Conversation Philosophy Prompts & TUI Copy (`agent`, `grow-runtime`, `pager`)**:
  - Rewrite primary, child, and session-extension system prompts around Solaris's Conversation model (`conversation_spawn`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `task_board`, `worktree_land`), removing every reference to deleted v2 subagent tools.
  - Refactor TUI user-facing copy to Solaris Conversation language (`Conversations` section, `Conversation <agent> started / finished / failed / cancelled` without v2 `result delivered` prose, `N conversation(s) still running`, `Waiting on <subject>…`, `Started/Running N conversations`, and `No background tasks, workflows, or conversations.`).

## Impact

- Affected crates: `grow-runtime`, `agent`, `pager`
- Affected capabilities: `client-surfaces`, `local-coordination`
- Breaking compatibility: Intentionally removes obsolete Grow v2 subagent tool shims and v2 prompt references in favor of Solaris v3 Conversation architecture.
