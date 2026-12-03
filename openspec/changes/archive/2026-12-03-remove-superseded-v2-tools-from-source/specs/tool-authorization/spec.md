# tool-authorization Specification Delta

## MODIFIED Requirements

### Requirement: Grow v3 built-in toolset exposes only wired v3 native tools
`agent` 内置工具集预设（`default_grow_build_toolset`、`grow_build_concise_toolset`、`grow_build_hashline_toolset`、`explore_toolset`、`workspace_grow_build_toolset`、`grow_computer_toolset`）与 `grow-runtime::tools::build_session_toolset` SHALL 从源码层直接仅包含已接线的 v3 本地工具，不再编入已被运行底座取代的 V2 遗留工具（`use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`todo_write`、`todo_read`、`load_skill`、`ask_user_question`、`deploy_app` 及旧 `*_subagent*`），并将终结后台终端/监控任务的工具直接定义为纯终端语义的 `kill_task`（`KillTerminalCommandTool`）。`presets::effective_tools_for_agent` SHALL 仅按白名单筛选已注册工具，不再保留 `search_tool`/`use_tool` 或 `kill_command_or_subagent` 旧别名。

#### Scenario: Built-in toolset excludes V2 husks and renders terminal-only kill_task
- **WHEN** `agent` 构建预设或 `build_session_toolset` 初始化 Grow v3 会话工具集
- **THEN** 注册工具列表直接不包含 `use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`kill_command_or_subagent`、`todo_write`、`todo_read`、`load_skill`、`ask_user_question` 或 `*_subagent*`；无需运行时剔除垫片即包含 `kill_task`，且 `MonitorTool`/`BashTool` 工具描述引用 `kill_task`。

#### Scenario: Agent allowlist does not re-inject legacy MCP wrappers
- **WHEN** 自定义 Agent 指定 `tools` 白名单或 `disallowed_tools` 含 `kill_task`
- **THEN** `effective_tools_for_agent` 仅按白名单筛选已注册工具（不额外保留 `search_tool`/`use_tool`），且不再依赖 `kill_command_or_subagent` 旧别名。
