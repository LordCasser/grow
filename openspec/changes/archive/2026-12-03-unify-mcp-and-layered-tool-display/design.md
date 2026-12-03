# Design: Unify MCP and Layered Built-in Tool Display

## Context

In Grow v3 (Solaris runtime), only two categories of tool calls exist:
1. Built-in Grow/Solaris tools (core workspace tools, skill loading, sub-conversation communication/lifecycle, and session/plan/goal/workflow/monitor control primitives).
2. Dynamically registered MCP integration tools (`mcp__<server>__<tool>` and `search_tools`).

The pager already models specialized workspace tool blocks (`Execute`, `Read`, `Edit`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `UseTool`, `Skill`, `Other`), `VerbGroupKind::McpCall`, `system_action` (`accent_system`), `CommunicationBody`, and `BlockViewerPane`. However, direct v3 tool names bypassed several routes:
- `mcp__<server>__<tool>` bypassed `UseToolCallBlock` because `tracker.rs` only checked legacy `variant == "UseTool"` / `use_tool`.
- `list_dir` and `lsp` were mapped to `ToolKind::Search`, hijacking `list_dir` away from `ListDirToolCallBlock` and dropping `lsp` operation/location fields.
- `transcript_projection.rs::infer_protocol_tool_kind` drifted from `runtime_handler.rs::infer_tool_kind` (missing `GrowHashline:` and `write`/`hashline_*`).
- `OtherToolCallBlock` had no `input_args`, rendered unbounded raw lines after a blank spacer, and `BlockViewerPane::for_entry` formatted generic `Other` as raw `summary\nerror\noutput` while returning `None` for `Skill`.

## Goals / Non-Goals

- Goals:
  - Route every direct `mcp__<server>__<tool>` call (live and replay) into `UseToolCallBlock` and polish collapsed/expanded/modal/status/peek surfaces.
  - Ensure every visible built-in tool lands in the right visual tier with structured parameters on expand and full inspection via `Enter`.
  - Keep the implementation minimal by introducing one small shared formatting helper module (`scrollback/blocks/tool/structured.rs`) instead of new block variants or frameworks.
- Non-Goals:
  - Changing permission approval modal copy or `grow-runtime::permission::mcp_tool_display_name`.
  - Adding new `ToolCallBlock` or `VerbGroupKind` enum variants.

## Decisions

### 1. Three Visible Presentation Tiers (Plus Tier 0 Dedicated Panes)

- **Tier 0 (Dedicated Panes / Suppressed Plumbing)**: `task_board`/`todo_write`, `conversation_spawn`, `conversation_observe`, `get_command_output`/`kill_task`/`background_task`, `update_goal`, `scheduler_*`, and `workflow(run|control_run)`.
- **Tier 1 (Core Workspace Built-ins)**: `Execute`, `Read`, `Edit`, `ListDir`, `Search`, `WebFetch`, plus structured workspace rows for `lsp` (`LSP: <op>`), `read_artifact` (`Read artifact · <source>`), and standalone `Skill` (`load_skill`). Live and replay share consistent tool-kind inference (`list_dir` and `lsp` are handled before `ToolKind::Search`; `is_write_tool` recognizes direct `write`/`write_file`).
- **Tier 2 (Sub-Conversation, Communication & System Control)**:
  - **2A Communication** (`conversation_send`, `conversation_ask`, `conversation_consulted`, `ask_session`, `get_inquiry`): rich `CommunicationBody` card with inline preview, `accent_system`, target retargeting, and `ViewerKind::Communication` (`r` raw / `D` protocol data).
  - **2B Sub-Conversation & Worktree Lifecycle** (`conversation_cancel`, `worktree_land`): `accent_system`, `→ <target>` live retargeting, structured `input_args` + bounded output panel + structured `BlockViewer`.
  - **2C Session / Plan / Goal / Workflow / Monitor / Context Control** (`ask_user`, `search_skills`, `recall_context`, `plan_control`, `create_goal`, `get_goal`, `workflow` non-run actions, `monitor`, `list_active_sessions`, `submit_turn_output`): `accent_system`, excluded from ordinary tool verb groups, readable title, structured `input_args`, bounded output panel, and full `BlockViewer`. `RenderBlock::is_plan_control_tool` recognizes `"Plan: "` titles so clicking/selecting `plan_control` continues opening the Plan Viewer.
- **Tier 3 (MCP Integration Tools)**:
  - `search_tools` → `IntegrationSearchToolCallBlock` (`Searched N MCP tools`).
  - `mcp__<server>__<tool>` (and legacy `use_tool`) → `UseToolCallBlock` (`Called N MCP tools`).

### 2. Shared Structured Rendering (`scrollback/blocks/tool/structured.rs`)

- **MCP Naming**: Parse `mcp__<server>__<tool>` via `mcp::split_qualified_mcp_tool_name` (falling back to `<server>__<tool>`). Format server with title-cased words split on `_`/`-` (`Atlas`, `Chrome Devtools`) and keep the tool identifier crisp after ` · ` (`Atlas · project`, `Context7 · query-docs`).
- **Collapsed Preview**: Pick up to 2–3 high-signal scalar arguments (`action`, `operation`, `op`, `mode`, `command`, `query`, `symbol`, `name`, `path`, `file_path`, `file`, `target`, `url`, `id`, then remaining short scalars), shortening paths relative to `ctx.cwd` or `~`.
- **Expanded Inline Output**:
  - Render `input_args` compactly (no blank gap after header, bounded in inline view, full in `Enter` modal).
  - If `output` parses as a shallow JSON object (1..=12 non-null entries, all scalar or short scalar arrays), render clean `key: value` rows inside a `bg_dark` panel while omitting `null` noise (such as `"error": null`) and shortening absolute paths.
  - Otherwise pretty-print minified JSON or render raw text lines inside a `bg_dark` panel capped to `3` lines (`Truncated`) or `10` lines (`Expanded`) with `... (N more lines, press Enter to view)`.
- **Full Detail Viewer (`BlockViewerPane`)**:
  - `for_use_tool`: preamble shows `Server · tool` + raw qualified name; body renders full `Input` parameters and full `Output` / `Error`.
  - `for_other_tool`: replaces bare `format!("{}\n{}\n{}", ...)` for non-communication `ToolCallBlock::Other` AND enables `Enter` detail viewing for `ToolCallBlock::Skill`, rendering preamble + `Input` parameters + `Error` + full `Output`.

### 3. Cross-Surface Consistency

- `TurnStatus`: Render running `mcp__<server>__<tool>` as `Calling <Server> · <tool>` without bash highlighting; provide concise activity labels for `lsp`, `plan_control`, `create_goal`, `get_goal`, `monitor`, and `list_active_sessions`.
- `runtime_handler::format_child_tool_activity`: Format MCP calls as `Calling <Server> · <tool>` (and `Queued:` / `Waiting approval:` / `Backgrounded:` with `<Server> · <tool>`), plus friendly labels for the added Tier 2 built-ins.
- `views/dashboard/peek.rs`: Show `MCP · <Server>` for `UseTool`, and semantic labels for `system_action` rows instead of bare `"Tool"`.

## Risks / Trade-offs

- Existing unit tests for `OtherToolCallBlock` (coordination image suppression, Ask Q&A pairs, communication preview, advisory cards) must continue passing untouched; advisory/communication/Q&A rendering branches keep priority before structured input/output rendering.
- Keeping `OtherToolCallBlock::output` capped at `10` lines in `Expanded` (with `Enter` full modal) prevents giant JSON/tool outputs from flooding scrollback while preserving all short outputs (<= 10 lines) inline.
