# Change: clean-v3-builtin-toolset

## Why

Grow v3 constructs its native host toolset via the legacy V2 `AgentBuilder` and only post-filters `todo_*`, `*_subagent*`, and Solaris `RESERVED_TOOL_NAMES`. As a result, multiple V2 duplicate or unwired dead tools (`use_tool`, `search_tool`, `context_recall`, `ask_session`, `list_active_sessions`, `get_inquiry`) remain exposed in Solaris's `standalone` tool pool, `kill_command_or_subagent` still advertises V2 subagent cancellation semantics, `subagent.md` tells child agents to invoke MCP tools via dead `use_tool`, `scope_tool_args_to_cwd` omits `list_dir`'s `target_directory` (causing isolated worktree children to list the root checkout), and `get_command_output` lacks read-only classification (triggering unnecessary Ask/Auto permission checks when polling background commands).

## What Changes

- Prune V2 superseded and unwired tools (`use_tool`, `search_tool`, `context_recall`, `ask_session`, `list_active_sessions`, `get_inquiry`, `todo_write`, `todo_read`, `load_skill`, `ask_user_question`, and legacy `*_subagent*` / `task`) from `AgentDefinition.tool_config.tools` in `grow-runtime::tools::build_session_toolset` BEFORE `AgentBuilder::build()`, so both Solaris tool registration and `TemplateRenderer` stay clean v3.
- Replace V2 `kill_command_or_subagent` (`KillTaskTool`) with terminal-only `KillTerminalCommandTool` named `kill_task`, keeping `canonical_tool_alias` compatibility for agent definitions that disallow `kill_command_or_subagent`.
- Remove legacy `search_tool`/`use_tool` preservation from `presets::effective_tools_for_agent` and update `crates/codegen/agent/prompts/audience/subagent.md` to direct child agents to Solaris `search_tools` and direct `mcp__<server>__<tool>` calls.
- Fix `scope_tool_args_to_cwd` to rewrite `target_directory` (including empty/`"."` relative targets) for isolated worktree child conversations.
- Classify `get_command_output` as intrinsically read-only in `permission::is_intrinsically_read_only_tool` (dropping unwired V2 entries) and include `kill_task` in `auto_classifier::is_auto_fast_path_safe`.

## Impact

- Affected specs: `tool-authorization`
- Affected code: `crates/grow-runtime/src/tools.rs`, `crates/grow-runtime/src/presets.rs`, `crates/grow-runtime/src/permission.rs`, `crates/grow-runtime/src/auto_classifier.rs`, `crates/codegen/agent/prompts/audience/subagent.md`
