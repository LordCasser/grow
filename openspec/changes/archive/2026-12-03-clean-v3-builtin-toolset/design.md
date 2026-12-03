# Design: Clean Grow v3 Built-in Toolset

## Context

In Grow v3, Solaris owns `load_skill`, `search_skills`, `recall_context`, `search_tools`, `read_artifact`, `task_board`, `ask_user`, `conversation_*`, and dynamic `mcp:<server>` tool groups (`mcp__<server>__<tool>`). Grow's local `AgentBuilder` only needs to contribute the wired local workspace and runtime-host tools.

Currently `build_session_toolset` in `crates/grow-runtime/src/tools.rs` builds a full V2 `AgentDefinition` (`default_grow_build` / `grow_build_concise` / hashline) and filters a partial blacklist *after* `AgentBuilder::build()`. That leaves two classes of bugs:
1. Unwired V2 husks (`use_tool`, `search_tool`, `context_recall`, `ask_session`, `list_active_sessions`, `get_inquiry`) are registered directly into Solaris's `standalone` pool and confuse models.
2. `TemplateRenderer` is snapshotted from `AgentBuilder` before filtering, so tool descriptions (e.g. `BashTool`, `MonitorTool`) continue referencing `kill_command_or_subagent` instead of terminal-only `kill_task`.
3. `scope_tool_args_to_cwd` rewrites `file_path`/`path`/`target_file`/`directory` for isolated Git worktrees but misses `list_dir`'s `target_directory`.
4. `get_command_output` (read-only stdout polling) is missing from `is_intrinsically_read_only_tool`, causing unnecessary prompts in `Ask` mode and extra LLM probes in `Auto` mode.

## Decisions

1. **Pre-build pruning in `grow-runtime::tools`**: Sanitize `base_def.tool_config.tools` in `build_session_toolset` before calling `AgentBuilder::build()`:
   - Remove all V2 superseded/unwired tools (`todo_write`, `todo_read`, `load_skill`, `context_recall`, `search_tool`, `use_tool`, `ask_subagent`, `send_subagent_message`, `get_subagent_result`, `get_subagent_status`, `list_subagent`, `wait_subagent`, `set_subagent_model`, `spawn_subagent`, `task`, `ask_session`, `list_active_sessions`, `get_inquiry`, `ask_user_question`).
   - Replace `Grow:kill_task` (`kill_command_or_subagent`) with `ToolConfig::from(&KillTerminalCommandTool).with_name("kill_task")` (`KillTaskScope::TerminalOnly`), while keeping the `native_defs` loop filter as defense-in-depth.
   - Leave `crates/codegen/agent/src/config.rs` untouched so legacy `agent` crate unit tests remain intact.
2. **Worktree directory scoping**: Add `"target_directory"` to `scope_tool_args_to_cwd`, mapping both relative paths (including `"."`) and empty strings `""` to `effective_cwd` when `effective_cwd != root_cwd`.
3. **Permission & Auto fast-path alignment**:
   - Mark `get_command_output` intrinsically read-only in `is_intrinsically_read_only_tool` and remove dead V2 `todo_read`/`todo_write`/`list_active_sessions`/`get_inquiry`.
   - Include `kill_task` (and aliases) in `is_auto_fast_path_safe` (static `deny` rules still take precedence before `Auto` classification).
4. **Prompt & preset cleanup**:
   - Remove `search_tool`/`use_tool` preservation in `presets::effective_tools_for_agent` and alias `kill_command_or_subagent`/`kill_terminal_command` -> `kill_task`.
   - Update `crates/codegen/agent/prompts/audience/subagent.md` to reference `search_tools` and direct `mcp__<server>__<tool>` invocation instead of dead `use_tool`.
