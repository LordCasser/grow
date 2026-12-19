# 架构总览（Grow v3）

Grow v3 采用清晰的**三层单进程本地架构**，行为契约以 [OpenSpec 规范索引](../../openspec/README.md) 为唯一权威：

```text
cli (`grow` 组合根)
 └── pager / pager-minimal / pager-render / headless (`grow -p`)
      └── grow-runtime (薄本地 Coding 宿主编排层)
           ├── agent / tools / mcp / hooks / sandbox / fast-worktree / hunk-tracker
           └── solaris-agent v2.0.1 (crates.io Apache-2.0，Schema v8 原生 `role: "event"`、三模式纯本地确定性 `recall_context` 与 `<unit_spine>` 压缩锚点索引、按对话保序的增量事件合并、PerSessionDir 存储、会话级锁、惰性前缀冷开、索引分页/摘要、无锁只读检视、`usage-statistics@0.4.0`、原生 `BindingFallbackPolicy`、`conversation_delegate`/`conversation_configure`/`conversation_terminate`、单逻辑多协议 Per-Model 覆写、有界自动重试与结构化上游错误诊断透传、异步 ReAct、动态工具组/纯数据 Skills、TaskBoard、CompletionGate 与多对话树内核)
```

## 核心设计不变量

1. **进程内多会话池与强类型精确路由（无内部 RPC / 无守护进程）**：
   - `cli`、`pager`、`pager-minimal` 与 `grow -p` 直接持有进程内 `Arc<grow_runtime::RuntimeController>`，不包含 `ACP` 服务或 `leader` 多进程守护进程；
   - [首次选择项目目录](../../openspec/specs/client-surfaces/spec.md#requirement-project-selection-remains-usable-during-background-mcp-startup)时，Pager 根据当前窗口的会话绑定和加载状态决定能否发起创建。全局 MCP 连接进度只用于显示。
   - [欢迎页首条输入](../../openspec/specs/client-surfaces/spec.md#requirement-first-input-stays-with-its-intended-session)先进入编辑框，在提交时选择目录。恢复、派生和工作树启动沿用各自的目标会话和输入队列。
   - `RuntimeController` 维护多活跃会话池（`sessions: IndexMap<String, Arc<ActiveSessionState>>` + `focused_id`），前端所有会话级命令均携带显式 `session_id` 精确路由（缺失即报错、绝不静默回退到其他会话），后台广播统一封装为 `RuntimeEventEnvelope { session_id, event }` 精准送达所属 `AgentView`；
   - 静止父会话执行 `/fork` 时原位调用 `parent_state.server.fork_session` 直接派生子会话，保留父会话句柄与易失 `SessionOverlay`，支持多视图并行切换与独立发问。
2. **控制面优先、内容按需分页加载（Control-First, Content-Lazy）**：
   - `SessionRuntimeSnapshot` 仅携带控制面权威状态与轻量 `history: HistoryMeta`（由 Solaris `v0.10.1` 零正文 `pread` 的 `message_summaries` 派生），不捆绑全量历史消息；`PromptCatalog` 按 `(cwd, config_revision, ...)` 缓存并随热更新失效；`SessionStart` Hooks 异步执行不阻塞会话打开；
   - 历史读取收敛到 `RuntimeController` 窄接缝：`read_messages_page(Latest|Before|After|Around, max_bytes)`、`read_timeline_catalog`、`read_prompt_history` 与 `inspect_session`/`list_session_summaries`，全面接入 Solaris `v0.10.1` 原生 `O(working_set)` 惰性前缀冷开、`messages_page`、`message_summaries` 与 100% 无写锁 `SessionInspector`（彻底消除手写 `journal.jsonl` 离线解析与 `O(N)` 全量 `messages()` 扫描）；
   - Pager 收到 `SessionLoaded` 后立即就绪控制面，在 `spawn_blocking` 后台线程异步完成 `TranscriptProjection` 与行宽预计算，经虚拟 `HistoryWindow`（保留 `ScrollAnchor` 与并发实时尾部）实现视口边界 `Before`/`After` 分页和全目录时间轴轨道 `Around` 跳转。
3. **统一 `GrowPaths` 分层目录、纯净引擎卷与会话级锁（零守护进程多终端并发）**：
   - `$GROW_HOME` 由纯值 `config::GrowPaths` 统一解析（一次规范化、零隐式写盘），按可信度与生命周期分层：根目录仅放用户配置/扩展与 `trust.toml`，`bin/` 放高信任可执行文件与发行版软链，`state/` 放持久机器状态，`cache/` 放可重建缓存，`logs/` 放诊断日志；
   - 引擎会话卷位于 `$GROW_HOME/state/sessions/<grow_session_id>/`（`StorageLayout::PerSessionDir` + `StorageLockScope::Session` + `sessions_dir = ""`，100% 纯引擎所有、零宿主文件），独占写锁由 Solaris 内核全权负责；会话元数据全部收敛至 Solaris `session:meta.metadata`（经 `Session::update_metadata` 原子写入、无锁 `list_session_summaries()` / `inspect_session()` 读取，不再维护独立 `meta.json`）；宿主侧每会话辅助文件（`resources.json`、工具大输出/图片/日志）隔离在 `$GROW_HOME/state/session-files/<grow_session_id>/`。多终端可并发运行不同会话，`/fork` 与删除直调 `AgentServer::fork_session` / `delete_session`。
4. **Coding Agents 系统提示词组合与正交 Directive 控制**：
   - 完整保留 `agents` 发现（内置 + `.grow/agents/**/*.md` + `~/.grow/agents/**/*.md` + `--agent`/`--agents`）与 `PromptContext` 分层提示词渲染（`PromptComposition::Extend | Full`、预加载 `skills`、`AGENTS.md`/`.grow/rules/` 开关、`tools`/`disallowedTools` 裁剪）；
   - `Profile("grow")` 保持完整 `birth_tools` 与确定性指纹，运行期 `/agent`、`/model`、`/effort`、四种 `Behavior`（`Normal` / `Orchestrator` / `Plan` / `Goal`，其中 `Orchestrator` 锁定前台为内置协调角色、禁止切换前台 `/agent`、将主会话工具收窄为只读探查 + 宿主专用 `worktree_land`，通过 `conversation_spawn` / `conversation_observe(wait: true)` 调度任意子代理完成任务）与 `settlePolicy` 统一通过原子 Solaris `Directive` 生效；Skills 通过纯数据 `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills` 注入（零磁盘写入）。
5. **异步 ReAct、Lane-1 `TaskBoard`、`CompletionGate` 与四类任务统合**：
   - 普通工具由 Solaris `ToolScheduler`（`ConcurrentPool` / `ExclusiveSerial`）异步重叠调度；主会话与可写子代理原生启用 Lane-1 `TaskBoard`，Pager 只读聚合子代理任务树；
   - `Stop`/`SubagentStop` Hooks 与轮内 `Goal` 验证在 `CompletionGate.on_before_settle` / `settle_presets` 内执行（无虚假 `Idle`；到达 `max_settle_bounces` 直接结算避免重复计数，基于真实 `session.usage()` 累计用量与根对话真实工具进展信号判定预算与连续阻塞，并支持可选 `[goal].verify_completion` 同模型有界超时 fail-open 单次 `ctx.probe()` 完成度审计，零 `SidebandCommit`）；
   - 多步子代理经 `ConversationRegistry` 与 `AgentServerOptions.resolve_spawn` 绑定动态隔离 `cwd` / worktree（git 仓库创建失败 fail-closed，内置编辑工具硬拦截绝对路径越界写入 `403 worktree-escape-denied`），主对话通过 `worktree_land(diff | apply | discard)` 审阅并落地变更；支持 `/tasks steer <id> <message>` 轻量纠偏与并发 `question_queue` / `permission_queue` 队列化审批；
   - `Monitor`、`/loop` 定时任务与跨安全点 `Goal` 续跑经 `Session::post_to_inbox(...)` 注入非用户 `Inbox` 事件唤醒主循环。
6. **非侵入式旁路（100% 共享前缀 KV Cache）**：
   - `Auto` 权限安全分类器、`/btw` 侧问与 `/recap` 回顾统一走 Solaris `ConversationHandle::probe()`，零主时间线污染。
7. **异步后台 MCP、三层配置模型与多会话热更新（[`live_config.rs`](../../crates/grow-runtime/src/live_config.rs)）**：
   - 进程级 `McpPool` 后台非阻塞并发握手（取所有已打开会话的并集启用配置，单会话 MCP 与核心内置工具覆盖经 Solaris 分支级 `OverrideScope::Session` 持久隔离于会话日志中，跨 `--resume`/`/fork`/`/rewind` 自动回填并按需连接全局禁用但本会话启用的 MCP server）并通过动态工具组（`mcp:<server>`）热注入所有活跃会话，支持 `notifications/tools/list_changed` 增量刷新与顶部状态栏进度提示；
   - 配置单一权威收口至 `$GROW_HOME/config.toml`（与已信任项目 `<cwd>/.grow/config.toml`），统一承载 `[pager]`、`[retry]`、`[recall]`、`[sandbox.profiles.<name>]`、`[mcp_servers.<name>]`、`[lsp.servers.<name>]` 与 `[hooks].disabled`，并按显式逐键分层策略阻止项目配置覆写用户安全、网络重试、历史召回预算与终端偏好（`sandbox.profile`、`permissions.mode`、`permissions.deny` 仅做并集、`hooks.disabled`、`folder_trust`、`retry`、`recall`、`ui`/`pager`/`dashboard`）；默认在根与所有子代理 Profile 上配置 Solaris 指数退避重试（`max_attempts = 10`、`initial_delay_ms = 1_000`、`max_delay_ms = 60_000`、`retry_on_mid_stream = true`）、`stream_idle_timeout_ms = 300_000`（`0` 可禁用，按语义事件间隔计时且受单会话 `/limits` 覆盖优先）与 `[recall]` 纯本地确定性召回/锚点目录预算（`max_page_bytes = 16_384`、`spine_max_bytes = 2_048`），编辑 `[retry]` 与 `[recall]` 经独立 `ConfigDomain::Retry` 热更新 Profile；易失机器 UI 状态（`slash_mru`、`dashboard` 布局、`hints`）独占写入 `$GROW_HOME/state/ui.json`，不回写人类 `config.toml`；
   - 配置在运行期分为磁盘快照（`DiskConfigSnapshot`）、会话覆盖（`SessionOverlay`：MCP/核心工具映射 Solaris `OverrideScope::Session` 分支持久化，Skills/Hooks 驻留会话内存并随 `/fork` 继承）与生效投影（`EffectiveConfig = Disk ⊕ SessionOverlay`）三层；TUI `/extensions` 内联作用域选择器区分当前会话（`Session`）与原子落盘（`GlobalDisk`），并额外提供 `/limits` 封装 Solaris 持久正整数硬上限 `Session::update_limits`（与可重置软性 Goal 预算解耦）；所有 TOML 写回受跨进程文件锁与语法校验保护；
   - 子进程动态 OS 沙箱与宿主受保护路径门控：启动时仅校验并安装子进程沙箱策略（宿主保留自身 `$GROW_HOME/state/`、日志与 LLM 网络权限），对全部派生子进程（`bash`、命令型 Hooks、stdio MCP/LSP）按各自 `effective_cwd`（含分配的工作树及其链接 `git-common-dir`）动态施加内核隔离并强制 `$GROW_HOME` 内核只读；宿主内置文件工具经不可绕过的受保护路径门控：硬拒绝 `trust.toml`/`bin/`/`cache/`/`logs/`/`state/`，对 `config.toml`、`AGENTS.md`、扩展目录及 `<cwd>/.grow/` 强制交互式 Diff 审批，并对已批准的 `config.toml` 写入执行跨进程加锁、TOML 语法校验（异常自动回滚）与原子落盘热更新；
   - 热更新监听器对自有配置文件使用 `blake3` 内容哈希（搭配 `ConfigEchoGuard` 自写回声抑制），对扩展目录树采用纯元数据指纹轮询，并同步广播/刷新池内全部活跃会话与失效 `PromptCatalog` 缓存；详细行为契约见 [OpenSpec 规范索引](../../openspec/README.md)。

## 阅读入口

- 宿主编排层细节：[crates/grow-runtime/README.md](../../crates/grow-runtime/README.md)
- 开发、构建与验证指南：[docs/development.md](../development.md)
- 行为契约与变更记录：[openspec/README.md](../../openspec/README.md)
- 既有专项设计资料（历史背景参考）：[Pager Motion](pager-motion.md)、[Pager Hyperlinks](pager-hyperlinks.md)、[依赖 Workarounds](dependency-workarounds.md)
