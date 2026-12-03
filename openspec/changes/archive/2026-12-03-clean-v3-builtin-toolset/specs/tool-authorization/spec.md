# tool-authorization Specification Delta

## ADDED Requirements

### Requirement: Grow v3 built-in toolset exposes only wired v3 native tools
`grow-runtime::tools::build_session_toolset` SHALL 在构建 `AgentBuilder` 与 `TemplateRenderer` 之前剔除已被 Solaris v3 取代或未接线的 V2 遗留工具（`use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`todo_write`、`todo_read`、`load_skill`、`ask_user_question` 及旧 `*_subagent*`），并将终结后台终端/监控任务的工具收口为纯终端语义的 `kill_task`（`KillTerminalCommandTool`）。`presets::effective_tools_for_agent` SHALL 不再强制保留 `search_tool`/`use_tool`。

#### Scenario: Built-in toolset excludes V2 husks and renders terminal-only kill_task
- **WHEN** `build_session_toolset` 初始化 Grow v3 会话工具集
- **THEN** 注册工具列表不包含 `use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`kill_command_or_subagent`、`todo_write`、`todo_read` 或 `*_subagent*`；包含 `kill_task` 且 `MonitorTool`/`BashTool` 工具描述引用 `kill_task`。

#### Scenario: Agent allowlist does not re-inject legacy MCP wrappers
- **WHEN** 自定义 Agent 指定 `tools` 白名单或 `disallowed_tools` 含 `kill_command_or_subagent`
- **THEN** `effective_tools_for_agent` 仅按白名单筛选已注册工具（不额外保留 `search_tool`/`use_tool`），且 `kill_command_or_subagent` 别名可正确匹配 `kill_task`。

### Requirement: Isolated worktree scoping covers directory listing and background output polling stays read-only
隔离 Git worktree 子会话的相对路径重写（`scope_tool_args_to_cwd`）SHALL 覆盖 `list_dir` 的 `target_directory` 参数（含相对路径与空字符串）；后台终端输出读取工具 `get_command_output` SHALL 归类为固有只读工具，`kill_task` SHALL 在静态 deny 规则之后允许进入 Auto 快速路径。

#### Scenario: Worktree child lists its own directory
- **WHEN** 隔离 worktree 子会话（`effective_cwd != root_cwd`）调用 `list_dir` 并传入相对路径（如 `"."`、`"src"` 或 `""`）
- **THEN** `scope_tool_args_to_cwd` 将 `target_directory` 重写到子会话 `effective_cwd` 内对应目录，不落回主仓库目录；绝对路径保持原值。

#### Scenario: Background command polling does not prompt as mutating
- **WHEN** 会话在 `Ask` 或 `Auto` 权限模式下调用 `get_command_output`（无匹配 deny 规则）
- **THEN** 权限判定将其视为固有只读工具直接放行，不触发人工确认或 Auto 分类器 LLM probe。
