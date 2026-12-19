# `grow-runtime`

`grow-runtime` 是 Grow v3 的薄宿主编排层（Host Orchestration Layer），介于前端表示层（`cli` / `pager` / `pager-minimal`）与独立核心执行引擎 `solaris-agent`（`v2.0.1`，crates.io）之间。

## 职责边界

`grow-runtime` 只承接终端本地编程（Local Coding）宿主语义，不重复维护状态机、对话历史账本、任务板或模型采样协议：

1. **多活跃会话池、精确路由与分层 `PerSessionDir` 存储（[`controller`](src/controller.rs)、[`storage`](src/storage.rs)）**：
   - 通过纯值 `config::GrowPaths` 将 `AgentServer` 根路径指向 `$GROW_HOME/state/sessions/`，声明 `StorageLayout::PerSessionDir` + `StorageLockScope::Session` + `sessions_dir = ""`（`$GROW_HOME/state/sessions/<grow_session_id>/{journal.jsonl, artifacts/, index/, .lock}`），直接使用 `<grow_session_id>` 作为引擎 `session_id`，保持引擎卷 100% 纯净；会话元数据统一存于 Solaris `session:meta.metadata`（通过 `Session::update_metadata` 写入、无锁 `list_session_summaries()` / `inspect_session()` 读取，零独立 `meta.json`）；宿主工具的每会话文件隔离在 `$GROW_HOME/state/session-files/<grow_session_id>/`；
   - `RuntimeController` 维护进程内多活跃会话池（`sessions: IndexMap<String, Arc<ActiveSessionState>>` + `focused_id`），提供 `focus_session` / `close_session` 与全套 `*_for(Option<&str>, ...)` 显式寻址接口，并将广播封装为 `RuntimeEventEnvelope { session_id, event }` 严格路由至目标会话视图；
   - 每个会话通过 `Session::watch_with` 观察主对话和子代理。SDK 在默认有界队列中合并同一流未读的文本片段，保留每个对话内文本、推理、用量、重试及终态的相对顺序。Grow 过滤 SDK 的 `snapshot`、`activity` 和 `skills_changed`；若订阅溢出，重连后发送 Grow 的 `SessionRuntimeSnapshot`。待答审批由独立的 `interactions().subscribe(true)` 投递。见[实时事件订阅契约](../../openspec/specs/client-surfaces/spec.md#requirement-grow-filters-and-coalesces-the-live-solaris-session-watch)。
   - 独占写锁完全交由 Solaris 内核维护（宿主代码从不直接打开 `.lock`），多终端并发打开不同会话零争用，重复打开同一活跃会话触发 `409 session-already-open -> StorageError::VolumeLocked`；
   - 对已打开的静止父会话执行 `/fork` 时原位调用 `parent_state.server.fork_session` 而不关闭父会话、不丢失父会话易失 `SessionOverlay`，删除直调 `AgentServer::delete_session`；
   - `/rewind` 按需通过 `read_rewind_points_for` 将用户提示关联到提交前的 Solaris 安全点。确认后 `rewind_prompt_for` 读取原文并用所选分支和头节点校验回退，同步会话覆盖、Goal 用量基线与分页历史，保留工作区文件。见[手动回退契约](../../openspec/specs/session-timeline/spec.md#requirement-manual-rewind-targets-the-start-of-a-selected-user-turn)。
   - 首次输出前，`withdraw_prompt_for` 用提交标识核对当前轮，等待取消并回到提交前的安全点。Pager 收到成功回执后才恢复草稿。见[取消与撤回契约](../../openspec/specs/client-surfaces/spec.md#requirement-cancellation-reconciles-the-editable-prompt-with-the-active-conversation)。
   - 受保护编辑在批准并开始派发后显示为运行中。Solaris 在调用记录上保留审批 ID，客户端按实际派发进度显示状态。[工具状态规范](../../openspec/specs/client-surfaces/spec.md#requirement-dispatched-edits-leave-the-approval-waiting-state)
2. **控制面优先快照、Solaris `v0.10.1` 索引分页/无锁检视与启动缓存（[`events`](src/events.rs)、[`controller`](src/controller.rs)、[`storage`](src/storage.rs)）**：
   - `SessionRuntimeSnapshot` 仅返回控制面状态与轻量 `history: HistoryMeta`（经 `Session::message_summaries` 零正文 `pread` 计算），彻底与全量 transcript 解耦；
   - 统一收敛历史读取至 `read_messages_page(Latest|Before|After|Around, max_bytes)`、`read_timeline_catalog`、`read_prompt_history`、`read_all_messages`、`inspect_session` 与 `list_session_summaries`：在线会话直调 Solaris `v0.10.1` `Session::{messages_page, message_summaries}`，离线或他进程持锁会话经 100% 无写锁 `AgentServer::inspect_session` 读取，消除全量 `messages()` 与手写 `journal.jsonl` 解析；
   - `PromptCatalog` 启用带热更新失效的缓存，`SessionStart` Hooks 异步触发不阻塞会话打开。
3. **Coding Agents 加载、分层系统提示词与纯数据 Skills（[`presets`](src/presets.rs)、[`controller`](src/controller.rs)）**：
   - 完整保留 Grow 作为 coding agent 的 `agents` 发现与加载链路：内置 agents（`grow` / `grow-build-concise` / `general-purpose` / `explore` / `browser-use`）、项目 `.grow/agents/**/*.md`（cwd→git-root）、用户 `~/.grow/agents/**/*.md`、CLI `--agent <name|path>` / `--agents <json>` 及 `[agent].name` / `[agent].definition` / `GROW_AGENT` 默认值；
   - 复用 `crates/codegen/agent` 的 `PromptContext` + `TemplateRenderer` 组合系统提示词：严格尊重 `PromptComposition::Extend | Full`、预加载 `skills`、`agentsMd` 开关（加载 `~/.grow/` + repo→cwd 的 `AGENTS.md` 与 `.grow/rules/*.md`）以及 `tools`/`disallowedTools`/`effort` 约束；
   - 通过 Solaris 纯内存 `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills` 注册并热更新 Skills（零磁盘写入，不引入 `SkillLoader`）；
   - 保持 `Profile("grow")` 静态指纹与完整 `birth_tools` 上限，将 `/agent`、`/model`、`/effort` 与四种 `Behavior`（`Normal` / `Orchestrator` / `Plan` / `Goal`）映射为原子 Solaris `Directive`（同步切换 `instructions`、`tools`、`allowAskUser` 与 `settlePolicy`，未收窄时显式传 `tools: null` 保留动态 `mcp:*` 工具），并在跨会话恢复时自动持久化/重绑；其中 `Orchestrator` 锁定前台为内置协调角色（拒绝 `/agent` 切换）、仅保留只读探查与根会话专用 `worktree_land` 工具，并通过多对话调度任意子代理完成任务；
   - 同步为启用的子代理（内置 + 自定义 `.grow/agents/*.md` + `--agents`）合成 Solaris 子代理 `ProfileDefinition`（支持 `isolation: worktree` 与 `[subagent].isolate_worktrees`，只读子代理采用 `RetentionPolicy::Ephemeral`，写工具强制 worktree 路径逃逸围栏 `403 worktree-escape-denied`，主对话提供 `worktree_land(diff | apply | discard)` 审阅与落地）。
4. **多协议 BYOK 路由、动态安全门与 `CompletionGate` 统合（[`config`](src/config.rs)、[`permission`](src/permission.rs)、[`auto_classifier`](src/auto_classifier.rs)、[`hooks_bridge`](src/hooks_bridge.rs)）**：
   - 解析 `~/.grow/config.toml` 与受信任工作区 `.grow/config.toml`，映射至 Solaris 原生三协议（`chat-completions`、`openai-responses`、`anthropic-messages`）；在根与全部子代理 Profile 上统一注入用户级 `[retry]` 指数退避重试（默认 `max_attempts = 10`、`1s -> 60s` 含等幅抖动与 `Retry-After`）、`stream_idle_timeout_ms = 300_000`（`0` 禁用）与 `[recall]` 纯本地确定性召回/压缩锚点目录预算（`max_page_bytes = 16_384`、`spine_max_bytes = 2_048`），并经独立 `ConfigDomain::Retry` 仅刷新 Profile 支持热更新；
   - 通过 `ApprovalPolicy::Dynamic` 读取 `eval_ctx.conversation_metadata["cwd"]`，串联本地 `PreToolUse` Hooks、不可绕过的宿主受保护路径门控（硬拒 `trust.toml`/`bin/`/`cache/`/`logs/`/`state/`，对 `config.toml`/`AGENTS.md`/扩展目录强制 Diff 审批并对 `config.toml` 写入执行加锁语法校验与原子回滚）、`deny > allow > ask` 规则、Unified Diff 预览及 `ConversationHandle::probe()` `Auto` 安全分类器；子进程沙箱由 `sandbox::install_subprocess_policy` 统一下沉到每个 `bash`/Hook/MCP/LSP 子进程（`$GROW_HOME` 内核只读）；
   - 通过 Solaris `CompletionGate.on_before_settle` + `settle_presets["hooks" | "goal"]` 原生承接本地 `Stop` / `SubagentStop` Hooks 与轮内 `Goal` 续跑门控（支持 `SettleDecision::Continue` / `Pause`，无虚假 `Idle`；按 `ctx.bounce_count >= ctx.max_settle_bounces` 短路杜绝重复计数，结合真实 `session.usage()` 累计 token 与 `LiveToolGateState` 根工具推进计数执行预算/阻塞判定，并支持可选 `[goal].verify_completion` 12s 有界超时 fail-open 同模型单次 `ctx.probe()` 完成度审计）。
5. **原生 Lane-1 `TaskBoard`、多会话常驻 MCP 池、子代理隔离与异步任务统合（[`tools`](src/tools.rs)、[`queue`](src/queue.rs)、[`goal`](src/goal.rs)、[`sideband`](src/sideband.rs)、[`trajectory`](src/trajectory.rs)）**：
   - 在主 `grow` 与可写子代理上原生启用 Solaris Lane-1 `TaskBoard`（取代旧串行 `todo_write`/`todo_read`），经由唯一事件 `RuntimeEvent::TaskBoardUpdated`（含 `rev`、`active_headline` 与 5 态 `TodoItem`）及 `SessionRuntimeSnapshot` 按对话严格隔离投影至各自 `TodoPane`，并在 `TasksPane` 中按 `parent_id` 树形呈现子对话进度徽章与 `active_headline`；
   - Solaris 按当前会话的有效工具池生成有界目录。`search_tools` 的模糊命中仅用于发现，精确完整名、查询范围内唯一的精确短名或显式 `names` 选择可让后续请求获得相应工具定义。`search_skills` 返回候选，技能正文由 `load_skill` 独立加载。实时工具事件与回放使用 [events.rs](src/events.rs) 定义的搜索回执展示命中与准入，详见[搜索结果契约](../../openspec/specs/client-surfaces/spec.md#requirement-discovery-results-reflect-the-conversation-receipt)。
   - 共享 `McpPool` 按池内所有已打开会话的并集维护后端连接，单会话 MCP 与核心内置工具覆盖通过 Solaris 分支级 `OverrideScope::Session` 持久化于会话日志中（跨 `--resume`/`/fork`/`/rewind` 自动回填并按需连接磁盘禁用但本会话启用的 MCP server），另提供 `update_session_limits_for` 封装 `Session::update_limits` 正整数硬上限（与 Goal 软预算解耦）；热更新与 `tools/list_changed` 自动广播刷新全部已打开会话；
   - Grow 按服务并发握手和执行 `tools/list`，把 50 ms 内的变化合并为 Solaris `update_surface` 补丁。新会话注册时从内存快照补齐打开期间到达的变化。服务返回空目录时移除该组。见[工具目录同步契约](../../openspec/specs/extension-runtime/spec.md#requirement-fresh-sessions-observe-concurrent-mcp-catalog-changes)。
   - 通过 `AgentServerOptions.resolve_spawn` 在 `conversation_spawn` 时绑定只读 `conversation_metadata`（含动态 `fast-worktree` 隔离路径）并透传至 `ToolContext`、`ApprovalEvaluationContext` 与 `TurnSettleContext`；
   - `Monitor`、`scheduler_*`（`/loop`）与跨安全点 `Goal` 续跑通过 `Session::post_to_inbox(...)`（Schema v8 原生 `role: "event"`）唤醒主循环；
   - `/btw` 与 `/recap` 走 Solaris `probe()` 旁路零主历史污染；`/trajectory` 读取 `journal.jsonl` 启动本地只读 HTTP 检视服务。

## 模块导航

| 模块 | 说明 |
| --- | --- |
| [`controller.rs`](src/controller.rs) | `RuntimeController` 门面：多活跃会话池、显式 `session_id` 寻址、分页历史与时间轴目录读接缝、原位 `fork_session`/`delete_session`、`PromptCatalog` 缓存、`TaskBoard`/`CompletionGate`/`resolve_spawn` 装配与多会话热更新 |
| [`events.rs`](src/events.rs) | 轻量 `SessionRuntimeSnapshot`（`HistoryMeta`）、`HistoryPageQuery`/`HistoryPage`/`TimelineCatalogEntry` 与带会话路由标签的 `RuntimeEventEnvelope` |
| [`presets.rs`](src/presets.rs) | Coding Agents 发现与解析、`PromptContext` 分层系统提示词渲染、纯数据 Solaris Skills 构建、`AGENTS.md`/`.grow/rules/` 加载、`AgentDefinition × BehaviorId` 预设与子代理 Profile 合成 |
| [`storage.rs`](src/storage.rs) | `PerSessionDir` + `StorageLockScope::Session` 纯引擎卷（`state/sessions/`）、Solaris `session:meta.metadata` 编解码与无锁枚举/重命名、Solaris 错误映射、`open_maintenance_server` |
| [`tools.rs`](src/tools.rs) | 本地工具与 `McpPool` 桥接、`conversation_metadata["cwd"]` 路径限定、多模态 `to_model_parts` 投影、动态审批门与 `ToolNotification -> post_to_inbox` 泵 |
| [`config.rs`](src/config.rs) | 分层配置加载、三协议模型目录校验、`[agent]`/`[subagents]` 选项、带写锁和语法保护的原子 TOML 写回与 MCP `doctor` 探针 |
| [`live_config.rs`](src/live_config.rs) | 三层配置模型（`DiskConfigSnapshot` / `SessionOverlay` / `EffectiveConfig`）、`ConfigEchoGuard` 自写回声抑制、自有文件内容哈希与扩展目录纯元数据热更新指纹 |
| [`hooks_bridge.rs`](src/hooks_bridge.rs) | 本地 `PreToolUse`/`PostToolUse`/`UserPromptSubmit`/`Stop`/`SubagentStop`/`SessionStart`/`SessionEnd` Hooks 桥接 |
| [`permission.rs`](src/permission.rs) / [`bash_splitting.rs`](src/bash_splitting.rs) / [`auto_classifier.rs`](src/auto_classifier.rs) | 静态权限规则、`tree-sitter-bash` 命令拆解、Unified Diff 预览与 `probe()` `Auto` 安全分类 |
| [`queue.rs`](src/queue.rs) / [`goal.rs`](src/goal.rs) / [`sideband.rs`](src/sideband.rs) / [`trajectory.rs`](src/trajectory.rs) | 草稿队列（编辑锁）、`Goal` 续跑仲裁、旁路记忆与 `/trajectory` 检视器 |
