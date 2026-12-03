# client-surfaces Specification Delta

## ADDED Requirements

### Requirement: Direct MCP tool calls render through structured MCP presentation
Pager SHALL 将 Grow v3 直连注册的 `mcp__<server>__<tool>` 工具调用（包含实时事件与历史回放）统一投影为 `ToolCallBlock::UseTool`，归入 `VerbGroupKind::McpCall`，并在折叠行、展开面板、详情弹窗、状态栏、子会话活动与 Dashboard peek 中以可读的 `<Server> · <tool>` 形式展示，而非裸工具名或未截断原始 JSON。

#### Scenario: Direct MCP call collapsed and verb-grouped
- **WHEN** 实时工具事件或历史回放包含 `mcp__atlas__project` 及 JSON 对象参数
- **THEN** Pager 将其投影为 `ToolCallBlock::UseTool`，默认以折叠态展示 `Atlas · project` 与关键参数摘要，并归入 `VerbGroupKind::McpCall`（`Called N MCP tool(s)`）。

#### Scenario: Shallow JSON MCP output expands cleanly and opens full modal
- **WHEN** 用户展开包含浅层 JSON 对象输出（含 `null` 字段）的 `UseToolCallBlock` 或按 `Enter` 打开详情视图
- **THEN** 内联展开面板以 `key: value` 结构化行展示输入参数与非空输出字段（路径按会话目录或 `~` 缩短，长/嵌套输出按行数上限截断并提示 `press Enter to view`）；按 `Enter` 打开的 `BlockViewerPane` 展示完整未截断参数与完整输出/错误。

#### Scenario: Running MCP status avoids bash syntax highlighting
- **WHEN** 主会话或子会话正在执行 `mcp__atlas__project`
- **THEN** `TurnStatus` 与子会话活动标签展示 `Calling Atlas · project`（以及排队/审批/后台态的 `Atlas · project`），不带 `Run ` 前缀或 shell 语法高亮；Dashboard peek 展示 `MCP · Atlas`。

### Requirement: Built-in tool calls follow layered presentation with inspectable parameters
Pager SHALL 按核心工作区工具、子会话通信与系统控制原语、MCP 集成工具分层展示工具调用；实时与历史回放使用一致的工具类别判定，避免 `list_dir`、`lsp`、`write`、`hashline_*` 错配，并为内置系统控制工具与技能加载保留结构化输入参数及 `Enter` 完整详情视图。

#### Scenario: Built-in workspace tools route accurately on live and replay
- **WHEN** 会话实时执行或回放 `list_dir`、`lsp`、`write`/`write_file`、`hashline_read`/`hashline_edit`/`hashline_grep`
- **THEN** `list_dir` 路由到 `ToolCallBlock::ListDir`，`lsp` 展示操作类型、目标文件/符号与结构化参数，`write`/`write_file` 标记为创建文件，`hashline_*` 在回放与实时路径保持相同 `ToolKind`。

#### Scenario: System control primitives and skills expose parameters and detail viewer
- **WHEN** 会话调用 `conversation_send`/`conversation_ask`/`conversation_consulted`、`conversation_cancel`、`worktree_land`、`plan_control`、`create_goal`/`get_goal`、`workflow` 非运行动作、`monitor`、`search_skills`、`recall_context`、`read_artifact`、`list_active_sessions` 或 `load_skill`
- **THEN** 子会话通信保留独立 `CommunicationBody` 卡片与原始/协议数据切换，系统控制原语以 `accent_system` 独立行展示且不混入普通工具折叠组，展开或按 `Enter` 打开 `BlockViewerPane` 时可查看结构化输入参数与完整输出/错误（包括 `ToolCallBlock::Skill`）；`plan_control` 仍保持 Plan 视图点击识别。
