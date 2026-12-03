# Architecture Design: Grow v3 (`pager` + `grow-runtime` + `solaris-agent`)

## 1. 设计目标与职责切分

`grow v3.0` 按第一性原理将系统收敛为严格单向依赖的三层结构，彻底消灭“内部 JSON-RPC/ACP 协议序列化”与“多份会话状态手工对账”：

```text
cli (入口装配)
 ├── pager / pager-minimal / pager-render (纯终端交互与渲染层，零协议编解码)
 └── grow-runtime (本地 Coding 宿主编排层，强类型 Rust Handle + EventStream)
      ├── 本地能力族：tools (file/edit/hashline/pdf/bash/lsp/web_fetch) · ptyctl · sandbox · hooks · workflow (Rhai) · memory · mcp-pool · fast-worktree · hunk-tracker · config
      └── 核心状态与推理引擎：solaris-agent SDK (AgentServer · Session · ConversationRegistry · TurnScheduler · Directive · InteractionChannel · CompactionView · Sideband/Probe · WatchStream)
```

- **`solaris-agent` SDK（外部核心权威，`v0.7.0`）**：独占持有 `PerSessionDir` 单会话内聚存储（`journal.jsonl` + 统一内容寻址 `artifacts/` + 派生 `index/` + 中性 `.lock`）、`StorageLockScope::Session` 会话级排他锁与跨进程安全点 `fork_session` / 原子 `delete_session`、11 相位异步 `ReActLoop`、多协议模型流（`chat-completions` / `openai-responses` / `anthropic-messages`）与多模态图片块、五车道工具调度器（含第 1 车道 `TaskBoard`）、通用 `CompletionGate.on_before_settle` + `settle_presets`、同构多对话树（含 `resolve_spawn_metadata` 钩子）、选择性区间压缩与 `recall_context`、持久化 `InteractionChannel` 及 13 类标准事件 `WatchStream`。
- **`crates/grow-runtime`（本地 Coding 宿主所有者）**：负责将本地文件系统、PTY 进程组、OS 沙箱、LSP、Git Worktree、文件级回退快照、本地 Hooks、进程级 MCP 连接池、Rhai 确定性工作流、Markdown 跨会话记忆与 `Goal` 门控/续跑控制器装配到 `solaris-agent` 的公开原语之上，并向前端暴露强类型异步句柄 `RuntimeController` 与 `RuntimeEvent` 流。
- **`pager` / `pager-minimal`（终端视图所有者）**：保留全部渲染管线、快捷键、本地 `/dashboard`、弹窗与 Minimal 原生滚动体验；移除 `acp/`、`app/acp_handler/`、`leader_cluster/` 与插件市场视图，直接消费 `RuntimeController` 快照与 `RuntimeEvent`。

## 2. `PerSessionDir` 存储布局与会话级排他锁多终端并发

为避免引入旧版 8,776 行 `leader` 守护进程的复杂度，同时充分发挥 `solaris-agent@0.7.0` 的声明式存储与会话级锁能力：

1. **目录布局（零套娃、无 SDK 品牌名）**：
   - `AgentServer` 以 `$GROW_HOME` 为 `data_dir`，显式声明 `StorageOptions::new().with_lock_scope(StorageLockScope::Session).with_layout(StorageLayout::PerSessionDir)`（`sessions_dir = "sessions"`, `lock_file = ".lock"`, `journal_file = "journal.jsonl"`）；
   - 每个 Grow 会话直接使用其真实 `<grow_session_id>` 作为 Solaris `session_id`，全部文件内聚于单一目录 `$GROW_HOME/sessions/<grow_session_id>/`：
     - `journal.jsonl`、`artifacts/`、`index/`、`.lock`（SDK 独占管理，宿主严禁直触锁文件）；
     - `grow-session.json`（Grow 轻量摘要，记录标题、`cwd`、`worktree`、`GoalState` 与 `Behavior`，供 `/dashboard` 与 `/resume` 毫秒级枚举）；
     - `file-baselines/`（Grow `/rewind` 工作区文件基线快照）。
2. **多终端互斥与原子删除**：
   - 终端 1 打开会话 A 与终端 2 打开会话 B 时，两个 `AgentServer` 各自仅持有 `sessions/A/.lock` 与 `sessions/B/.lock`，完全并发无冲突；
   - 终端 2 尝试打开已被终端 1 占用的会话 A 时，`AgentServer::open_session` 返回 `409 session-already-open`，宿主映射为 `StorageError::VolumeLocked`；`/dashboard` 通过轻量活跃会话注册表（带 PID 存活检测）标记在线态，绝不触碰 `.lock`；
   - 会话删除直接委托 `AgentServer::delete_session`，在持会话锁验证静止边界后原子 `rename` 并清理整目录（含 `grow-session.json` 与 `file-baselines/`），杜绝并发删除空窗。
3. **原生跨进程 `/fork` 与文件级 `/rewind` 对齐**：
   - 执行 `/fork`（含 `--fork-session` 及指定历史 `point_id`）时，直接调用 `AgentServer::fork_session(parent_id, ForkSessionOptions { point_id, new_session_id, metadata })`：静止头部分叉自动校验静止，指定 `point_id` 时即使源会话正被另一终端活跃运行也能零写锁只读截取 `1..K` 历史、重写 `session:meta.sessionId` 并硬链引用附件；
   - `SafePointFileSnapshots` 将每次 Agent 文件写入前的基线绑定到当前轮关联的 Solaris `safe_point` ID；用户触发 `/rewind` 时，先执行 `session.rewind(point_id)`，再将工作区受跟踪文件还原到对应安全点基线。

## 3. 进程级 MCP 池、原生 `TaskBoard` 与本地 Coding 工具桥接

1. **进程级 MCP 客户端池（`grow_runtime::mcp_pool`）**：
   - `grow-runtime` 在进程生命周期内独立维护 MCP 连接池（支持 `stdio` 子进程与 `Streamable HTTP` 远端连接，服务 `/mcps` 面板实时启停与 `grow mcp doctor` 分阶段诊断）；
   - 已启用的 MCP 工具连同内置 Coding 工具统一包装为 `solaris_agent::ToolDefinition` 注册进 `AgentServerOptions.registered_tools`。
2. **四类任务形态与权限/沙箱的正交统合（贴合 Solaris 异步 ReAct，零双调度器冲突）**：
   - **普通异步工具（Normal Tool）**：只读工具（`read_file` 含 PDF/图片分流、`grep`、`list_dir`、`lsp`、`web_fetch`、`memory_search`/`memory_get`）设 `idempotent: true` 运行于 Solaris `ConcurrentPool`；文件与状态变更工具（标准/`concise`/`hashline` 下的 `write_file`、`search_replace`、`memory_write`）列入 `Profile.toolScheduling.serialTools` 并同步更新文件回退快照；单步命令工具（`bash`）挂载 OS `sandbox` 后同样进入 `ConcurrentPool`，实时输出经 `ToolContext.report_progress` 推往 `WatchStream`。旧版串行 `todo_write` 废弃，全面启用 Solaris 原生第 1 车道 `ImmediateControl` `TaskBoard`（`TaskBoardConfig::enabled()`），通过 `WatchStream` `task_board` 事件与 `activeHeadline` 直驱 `TodoPane`/`TasksPane`/`TurnStatus`；
   - **多步子 Agent 任务（Delegated Subagent Task）**：映射为 Solaris `ConversationRegistry` 子对话，由 `AgentServerOptions.resolve_spawn_metadata` 在宿主侧为并发 `coder` 子对话按需分配独立 `fast-worktree`（`explore` 直接继承根 `cwd`），只读 `conversation_metadata` 统一透传至工具执行、动态审批、沙盒与 Hook；
   - **常驻服务与事件监听器（Detached Service & `Monitor` Task）**：跨轮存活的常驻进程（如 `vite dev`）与持续事件监听脚本（`MonitorTool`）由 `grow-runtime` 进程表持有生命周期，启动工具在 `0ms` 内立即返回句柄；离散事件与异常退出经限流后调用 Solaris `conversation.post_event(...)` 写入 `Inbox`；
   - **周期任务（`/loop`）与自治 `Goal` 闭环**：`/loop` 定时节拍经 `post_event({ coalesceKey })` 防抖汇入；`Goal` 与本地 `Stop`/`SubagentStop` Hook 接入 `CompletionGate.on_before_settle` + 具名 `settle_presets`（`"hooks"` / `"goal"`），运行期通过 `Directive("settlePolicy")` 原子切换，轮内通过 `ctx.probe()` 零污染验收与 `SettleDecision::Continue`/`Pause` 消除假 `Idle`，跨里程碑仍正常提交 `SafePoint` 并排空用户 `DraftQueue`；
   - **统一权限门（`ApprovalPolicy::Dynamic`）**：读取 `eval_ctx.conversation_metadata["cwd"]`，依次执行①静态 `deny > allow > ask` 规则与保守命令扫描→ ②本地 `Hooks`（`PreToolUse`）→ ③会话权限模式裁决（`AlwaysApprove` / `Auto` `probe()` / `Ask` `InteractionChannel` + Unified Diff 预览）。

## 4. 五类 Behavior、Agent 角色、队列与旁路能力映射

1. **Coding Agents 分层系统提示词加载、选择与 Behavior 原子切换（保持 `implementationHash` 恒定）**：
   - 完整保留 `crates/codegen/agent` 的 Coding Agent 发现与提示词装配链路：内置 agents（`grow` / `grow-build-concise` / `general-purpose` / `explore` / `browser-use`）、项目 `<cwd>/.grow/agents/**/*.md`（沿 cwd→git-root 向上）、用户 `~/.grow/agents/**/*.md`、CLI `--agent <name|path>` / `--agents <json>` 与 `[agent].name` / `[agent].definition` / `GROW_AGENT` 默认值；
   - 复用 `PromptContext` + `TemplateRenderer` 渲染稳定系统头（`Mandatory Core + Audience`）与可变 Agent 角色层（严格区分 `PromptComposition::Extend` 与 `Full`、预加载 `skills`、`agentsMd` 控制的 `AGENTS.md` + `.grow/rules/*.md` 链），并将 `tools`/`disallowedTools`/`effort` 与 `BehaviorId` 工具集正交求交；
   - 根 `Profile("grow")` 静态固定注册全量工具白名单（`birthTools`）、`TaskBoardConfig::enabled()`、`settle_presets`（`"hooks"`、`"goal"`）及 `AgentDefinition × BehaviorId` 合成的 `instructionPresets`，并为每个启用的子代理（内置 + 自定义 `.grow/agents/*.md` + `--agents`）合成 Solaris 子代理 `ProfileDefinition`；
   - 切换模型、推理强度、主 Agent 角色（校验主 Agent 准入，禁止选中 `subagentOnly` 定义，持久化 `agent_name` 并发出 `RuntimeEvent::AgentChanged`）或协作模式时，通过单条正交 `Directive`（组合 `model`、`effort`、`instructions(preset | instructions)`、`tools`、`allowAskUser` 与 `settlePolicy`）在 `S1: BOUNDARY_COMMIT` 原子生效；会话恢复若检测到宿主页文件变更引发 `implementation.drifted`，自动调用 `session.rebind()` 保证 `/resume` 与 `/rewind` 永不卡死；
   - `Plan` 模式在非 `Executing` 阶段通过 `tools` 槽收窄为只读工具 + `plan_control`，批准后恢复读写工具面。
2. **宿主侧本地排队缓冲（`QueuePane`）**：
   - 运行中普通回车产生的待发提示词保存在 `grow-runtime` 内存队列（含逐项版本号与编辑锁），支持 TUI 零 I/O 实时编辑、删除、拖拽重排；
   - “立即插话（Send Now / `Ctrl+Enter`）”走 `session.directive("steer", ...)`；活跃轮次回到 `Idle` 时自动弹出队首调用 `session.submit(...)`。
3. **Rhai `Workflow` 宿主桥与零污染旁路（`/btw`、`/recap`、`/flush`、`/dream`）及 `/trajectory`**：
   - `workflow` crate 的 `Host` 实现通过 `session.conversations().create(...)` 派生受监督子对话并复用统一子目录元数据分配；
   - `/btw`、`/recap`、`/flush`、`/dream` 复用 `conversation.sideband()` / `probe()` 共享静态前缀；
   - `/trajectory` 本地 HTTP 页面直接只读解析 `$GROW_HOME/sessions/<sid>/journal.jsonl` 正交记录展示因果泳道。

## 5. 失败与恢复边界

- **进程中断与 `SIGKILL` 恢复**：打开已有会话卷时若检测到未闭合轮次或待决交互，调用 `session.recover().await` 执行 Solaris 两阶段确定性收尾（结算超时交互、将非幂等已派发工具标为 `result-unknown`），未过期 `ask_user` / `tool_approval` 自动经 `InteractionSubscription` 重新在 TUI 弹窗；
- **观察流落后（`503 slow-observer`）**：当高频输出导致 `WatchStream` 返回 `503 slow-observer(lastCommitSeq)` 时，`grow-runtime` 自动重新调用 `session.watch()` 获取首帧一致 `snapshot` 并刷新 TUI 视图，杜绝半截状态卡死。
