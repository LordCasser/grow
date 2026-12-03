# client-surfaces Specification Delta

## REMOVED Requirements

### Requirement: Pager synchronizes Solaris v3 tools, behaviors, and dynamic slash commands from RuntimeController
**Reason**: Workflow behavior and workflow slash commands are retired from Grow v3; tool, behavior, and skill synchronization continues under `Pager synchronizes Solaris v3 tools, behaviors, and skill slash commands from RuntimeController`.
**Migration**: Replace with `Pager synchronizes Solaris v3 tools, behaviors, and skill slash commands from RuntimeController`.

### Requirement: Host slash commands dispatch directly to RuntimeController without silent fallthrough
**Reason**: `/workflow` host slash routing is retired from Grow v3; `/goal` host routing and explicit method-not-found errors continue under `Host goal slash commands dispatch directly to RuntimeController without silent fallthrough`.
**Migration**: Replace with `Host goal slash commands dispatch directly to RuntimeController without silent fallthrough`.

## ADDED Requirements

### Requirement: Workflow subsystem is removed from Grow v3
Grow v3 SHALL NOT expose Rhai Workflow definitions, execution engines, tools, `BehaviorId::Workflow`, `/workflow` slash commands, workflow overlays, or workflow scrollback/task projections.

#### Scenario: No workflow behavior, runtime tool, slash command, or UI surface exists
- **WHEN** Grow starts via CLI or TUI
- **THEN** `BehaviorId::Workflow`, the `workflow` runtime tool, `/workflow`, `/workflows`, `/workflow-run`, bundled `deep-research.rhai`, and workflow overlays/blocks are absent, and the supported Behaviors are `Normal`, `Orchestrator`, `Plan`, and `Goal`.

### Requirement: Pager synchronizes Solaris v3 tools, behaviors, and skill slash commands from RuntimeController
Pager SHALL synchronize active session tool capabilities, supported Behaviors (`Normal`, `Orchestrator`, `Plan`, `Goal`), and enabled user-invocable Skills directly from `RuntimeController` into session state and slash completion catalogs whenever a session opens, loads, resyncs, or reloads skills.

#### Scenario: Scheduler-gated and behavior-gated commands unlock on Solaris v3 session open
- **WHEN** a Grow v3 session opens or loads with `scheduler_create` active and Solaris v3 behaviors enabled
- **THEN** `session.available_tools` contains the active tool set so `/loop` is visible and executable, and `behavior_availability` advertises `Normal`, `Orchestrator`, `Plan`, and `Goal` so `/behavior goal` and `/goal` succeed.

#### Scenario: User-invocable skills appear in slash completion
- **WHEN** `Effect::RefreshAvailableCommands` runs or `RuntimeEvent::SkillsUpdated` arrives for a session with enabled user-invocable skills
- **THEN** those skills are projected into `session.available_commands` with `skill` provenance metadata so users can complete and invoke `/<skill>` from the prompt.

### Requirement: Host goal slash commands dispatch directly to RuntimeController without silent fallthrough
`Effect::ExecuteSlashCommand` SHALL strip leading `/` prefixes, route `/goal` runtime management commands to `RuntimeController`, emit a command receipt on success, and return an explicit method-not-found error for unrecognized host commands rather than silently succeeding.

#### Scenario: Goal host commands execute against the addressed session
- **WHEN** a user invokes `/goal set <objective>` or `/goal pause`
- **THEN** `Effect::ExecuteSlashCommand` routes the command to the targeted `session_id` on `RuntimeController` and projects the resulting state change or explicit rejection notice.

#### Scenario: Unrecognized host slash command fails explicitly
- **WHEN** `Effect::ExecuteSlashCommand` receives an unsupported command name
- **THEN** it returns an explicit `MethodNotFound` error rather than silently returning success.

## MODIFIED Requirements

### Requirement: Slash command dropdown aligns triggers left and displays restrained right-side taxonomy
斜杠指令补全下拉列表 SHALL 将 `/command` 触发词作为第一主列严格左对齐，选中态仅通过行底色与文字字重区分且不插入造成文字位移的前置符号；命令分类 SHALL 收敛为 `session`、`config`、`inspect`、`action` 四类（非内置来源直接展示 `skill`、`plugin` 而不重复打标），并以低对比淡灰文字置于右侧副列，在窄屏下优先隐藏右侧分类以保全 `/command` 完整可读。

#### Scenario: Standard width slash dropdown alignment
- **WHEN** 用户在输入框键入 `/` 打开补全下拉列表且可用宽度充足（≥ 56 列）
- **THEN** 所有行的 `/command` 起始列完全对齐，右侧显示淡灰小写分类或外部来源标签（无全大写亮蓝前缀、无 `❯` 选中前缀），`/docs` 描述文案使用 Grow 品牌名称。

#### Scenario: Narrow width slash dropdown degradation
- **WHEN** 斜杠下拉列表可用宽度收窄至 `< 56` 列或 `< 34` 列
- **THEN** 优先隐藏右侧分类标签、其次折叠描述列，确保 `/command` 触发词保持完整可见且不溢出边界。

### Requirement: Converged Grow v3 slash command catalog eliminates v2 leftovers and duplicate entry points
The Pager builtin slash command catalog SHALL remove retired v2 commands, workflow entry points, and memory entry points (`/release-notes`, `/remember`, `/memory`, `/flush`, `/dream`, `/share`, `/announcements`, `/workflow`, `/workflows`, `/workflow-run`) and converge overlapping entry points into orthogonal namespaces: `/permission`, `/behavior`, `/plan [view|<prompt>]`, `/goal`, `/resume [query|--prompts]`, `/usage [context]`, `/info`, `/extensions [mcps|skills|hooks]`, `/help [shortcuts]`, `/dashboard` (renamed from `/agents`), and `/settings` (absorbing `/compact-mode`, `/timestamps`, `/vim-mode`).

#### Scenario: Converged commands route sub-arguments to their unified targets
- **WHEN** a user invokes `/usage context`, `/info`, `/plan view`, `/help shortcuts`, `/extensions mcps`, `/extensions skills`, `/extensions hooks`, `/resume --prompts`, or `/resume <query>`
- **THEN** each command dispatches the corresponding modal tab, preview, search, or workspace action with argument completion, while retired duplicate or removed top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflow`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/mcps`, `/skills`, `/hooks`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`, `/agents`, `/release-notes`, `/remember`) and the removed `/usage info` sub-argument are no longer registered or accepted.

#### Scenario: Extensions modal stays accessible independently of legacy plugin flags
- **WHEN** a user invokes `/extensions` (including `mcps` or `skills`)
- **THEN** the Extensions modal opens without being silently swallowed by legacy `disable_plugins` gating.

### Requirement: Built-in tool calls follow layered presentation with inspectable parameters
Pager SHALL 按核心工作区工具、子会话通信与系统控制原语、MCP 集成工具分层展示工具调用；实时与历史回放使用一致的工具类别判定，避免 `list_dir`、`lsp`、`write`、`hashline_*` 错配，并为内置系统控制工具与技能加载保留结构化输入参数及 `Enter` 完整详情视图。

#### Scenario: Built-in workspace tools route accurately on live and replay
- **WHEN** 会话实时执行或回放 `list_dir`、`lsp`、`write`/`write_file`、`hashline_read`/`hashline_edit`/`hashline_grep`
- **THEN** `list_dir` 路由到 `ToolCallBlock::ListDir`，`lsp` 展示操作类型、目标文件/符号与结构化参数，`write`/`write_file` 标记为创建文件，`hashline_*` 在回放与实时路径保持相同 `ToolKind`。

#### Scenario: System control primitives and skills expose parameters and detail viewer
- **WHEN** 会话调用 `conversation_send`/`conversation_ask`/`conversation_consulted`、`conversation_cancel`、`worktree_land`、`plan_control`、`create_goal`/`get_goal`、`monitor`、`search_skills`、`recall_context`、`read_artifact`、`list_active_sessions` 或 `load_skill`
- **THEN** 子会话通信保留独立 `CommunicationBody` 卡片与原始/协议数据切换，系统控制原语以 `accent_system` 独立行展示且不混入普通工具折叠组，展开或按 `Enter` 打开 `BlockViewerPane` 时可查看结构化输入参数与完整输出/错误（包括 `ToolCallBlock::Skill`）；`plan_control` 仍保持 Plan 视图点击识别。
