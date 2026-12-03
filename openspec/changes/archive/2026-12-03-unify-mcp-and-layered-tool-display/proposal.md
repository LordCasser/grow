# Change: unify-mcp-and-layered-tool-display

## Why

Grow v3 registers MCP server tools directly as `mcp__<server>__<tool>` instead of the legacy `use_tool` wrapper, causing all live and replayed MCP tool calls to fall through into generic `OtherToolCallBlock` (raw `mcp__atlas__project`, blank spacer, raw pretty-printed JSON, `Ran 1 tool`, bash-highlighted turn status). Meanwhile, Grow has no non-MCP external tools: every remaining tool call is a built-in Grow/Solaris primitive, yet several built-ins (`list_dir`, `lsp`, `write`, `hashline_*`, `plan_control`, `create_goal`, `get_goal`, `workflow`, `monitor`, `list_active_sessions`) are misrouted, drop input parameters, or lack structured expand/detail views (`Skill` cannot even open in `BlockViewer`).

## What Changes

- Route direct `mcp__<server>__<tool>` calls (live and transcript replay) into `ToolCallBlock::UseTool`, parsing server/tool segments cleanly, rendering `Server · tool` with inline argument previews when collapsed, structured input/output panels when expanded (shallow JSON rendered as clean `key: value` omitting null noise; nested/long output capped with `Enter` hint), full `BlockViewer` modal, `VerbGroupKind::McpCall`, and clean MCP formatting in `TurnStatus`, child activity, and Dashboard peek.
- Organize all visible built-in tool calls into explicit visual tiers:
  - Tier 1 Core Workspace Built-ins (`bash`, `read_file`/`hashline_read`, `write`/`edit`/`hashline_edit`, `list_dir`, `grep`/`hashline_grep`, `lsp`, `web_fetch`/`web_search`, `read_artifact`, `load_skill`), fixing live/replay `infer_tool_kind` drift, `list_dir` hijacking by `Search`, `lsp` dedicated formatting, v3 `write` prefix, and `Skill` detail viewer opening.
  - Tier 2 Sub-Conversation, Communication & System Control (`conversation_send`/`conversation_ask`/`conversation_consulted`, `ask_session`/`get_inquiry`/`list_active_sessions`, `conversation_cancel`, `worktree_land`, `ask_user`, `search_skills`, `recall_context`, `plan_control`, `create_goal`, `get_goal`, `workflow`, `monitor`, `submit_turn_output`) with distinct `accent_system` styling, non-grouped visibility, preserved structured `input_args`, bounded output panels, and full `Enter` detail viewer.
  - Tier 3 MCP Integration Tools (`search_tools`, `mcp__<server>__<tool>`).

## Impact

- Affected specs: `client-surfaces`
- Affected code: `crates/codegen/pager/src/scrollback/blocks/tool/`, `crates/codegen/pager/src/scrollback/block.rs`, `crates/codegen/pager/src/acp/tracker.rs`, `crates/codegen/pager/src/transcript_projection.rs`, `crates/codegen/pager/src/views/block_viewer.rs`, `crates/codegen/pager/src/views/turn_status.rs`, `crates/codegen/pager/src/views/dashboard/peek.rs`, `crates/codegen/pager/src/app/runtime_handler.rs`
