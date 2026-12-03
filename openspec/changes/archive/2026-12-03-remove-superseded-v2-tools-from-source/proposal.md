# Proposal: remove-superseded-v2-tools-from-source

## Problem
After migrating Grow to the v3 runtime, `crates/codegen/tools` and `crates/codegen/agent` still compile, register, and emit 20+ superseded V2 tool implementations (`use_tool`, `search_tool`, `context_recall`, `todo_write`, `todo_read`, `load_skill`, `ask_user_question`, `spawn_subagent`/`task`, `list_subagent`, `get_subagent_status`, `get_subagent_result`, `wait_subagent`, `set_subagent_model`, `ask_session`, `list_active_sessions`, `get_inquiry`, `deploy_app_stub`, and `KillTaskTool` aliased to `kill_command_or_subagent`). As a transitional workaround, `grow-runtime/src/tools.rs` strips those tools out at runtime via `sanitize_builtin_toolset_definition` and carries legacy compatibility aliases (`kill_command_or_subagent`, `TodoWriteOutput`).

## Proposal
Eliminate superseded V2 tool implementations and V2 preset entries at their source across `tools`, `agent`, and `grow-runtime`:
1. Delete dead V2 tool implementations and subagent coordinator machinery from `crates/codegen/tools/`, retaining only the lightweight shared UI/scheduler data types still consumed by `pager`, `pager-minimal`, `scheduler`, and `grow-runtime` (`todo::{TodoItem, TodoPriority, TodoStatus}`, `ask_user_question::types`, `load_skill::LoadSkillOutput`, `task::types`).
2. Simplify `grow_build::kill_task` to terminal-only `KillTerminalCommandTool` and update fallback names from `kill_command_or_subagent` to `kill_task` across `tools` (`bash`, `monitor`, `terminal`) and `agent` (`prompt/template.rs`).
3. Clean all toolset presets and builder wiring in `crates/codegen/agent/src/{config.rs, builder.rs, agent.rs}` so presets emit only wired v3 native tools + `kill_task` directly.
4. Remove the runtime stripping shim (`sanitize_builtin_toolset_definition`, `is_superseded_builtin_tool_name`, `TodoWriteOutput` branch) and legacy `kill_command_or_subagent` alias from `crates/grow-runtime/src/{tools.rs, presets.rs, auto_classifier.rs}`, updating `tool-authorization` spec accordingly.
