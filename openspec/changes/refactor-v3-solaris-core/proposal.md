# Why

`grow` 自 `grok-build` 分叉演进至 `v2.6.20` 的过程中，底层一直沿用面向远端网关设计的 `MvpAgent` + 锁死版本的 `agent-client-protocol = "=2.0.0"`（衍生出 240+ 个非类型化 `"grow/*"` `_meta` 旁路）+ 多跳异步 `SessionActor`/`ChatStateActor` + 单体 `Timeline`（21,699 行，v27）与 Unix 专属 `working_snapshot`（8,944 行，v57），外加不再符合本地轻量定位的 `plugin-marketplace` 与 `leader` 多进程守护进程。四重状态表示分裂与跨 `.await` 持久化回执窗口导致维护阻尼失控。

与此同时，外部独立核心库 `solaris-agent`（`v0.7.0`）已提供正交且经过严密验证的会话执行基座（声明式 `PerSessionDir` 单会话内聚目录与中性 `.lock` 会话级排他锁 `StorageLockScope::Session`、单写批次 `journal.jsonl` + `> 8 KiB` 内容寻址 `artifacts/`、跨进程零写锁安全点 `fork_session` 与持锁原子 `delete_session`、短同步锁状态机、100% 同构多对话树 `ConversationRegistry` + `resolve_spawn_metadata` 动态隔离钩子、五车道自动重叠 `ToolScheduler`、第 1 车道原生对话级 `TaskBoard`、通用 `CompletionGate.on_before_settle` + `settle_presets`、正交事务 `Directive`、非侵入共享前缀 `sideband`/`probe`、选择性单元压缩 `CompactionView` + `recall_context`、持久化 `InteractionChannel` 及 13 类标准事件 `WatchStream`）。将 `grow` 重构为“原位保留全套本地 Coding TUI 与分叉后核心特性 + 薄宿主编排层 `grow-runtime` + `solaris-agent` 核心 SDK”，可以从根源消除内部协议与状态分裂。

# What Changes

- **裁剪冗余底座与产品壳（不保留后向兼容）**：
  - 移除插件与市场体系（`plugin-marketplace`、`agent::plugins`、`/plugins`、`/marketplace`、安装注册表与 CTA）；
  - 移除 `leader` 多进程守护进程、跨进程桥接与 `grow leader` 子命令；
  - 移除内部与外部 `ACP` 协议栈（`agent-client-protocol`、`acp-transport`、`grow agent` 服务、`pager/src/acp` 与 `pager/src/app/acp_handler`）；
  - 移除旧会话与采样内核（`shell`、`shell-base`、`chat-state`、`sampler`、`sampling-types`、`compaction`、`prompt-queue`、`token-estimation`、`extension-types`、`announcements`、`grow-http`、`codebase-graph` 等），旧会话磁盘格式（`v7 / Timeline schema 27`）随 `v3.0` 断代，不作自动迁移。
- **新建 `crates/grow-runtime` 薄宿主编排层并全面接入 `solaris-agent` `v0.7.0` 原生能力**：
  - 以 `$GROW_HOME` 为根挂载 `StorageLayout::PerSessionDir` + `StorageLockScope::Session`（默认中性 `.lock` 与 `journal.jsonl`），每个会话直接内聚于 `$GROW_HOME/sessions/<grow_session_id>/{journal.jsonl, artifacts/, index/, .lock, grow-session.json, file-baselines/}`，彻底消灭旧版套娃目录与品牌锁名；多终端并发打开不同会话零锁冲突，同会话冲突由 Solaris 返回 `409 session-already-open`，`/fork` 与会话删除直连原生 `AgentServer::fork_session`（支持跨进程历史安全点零写锁分叉）与 `AgentServer::delete_session`；
  - 维护进程级常驻 MCP 连接池（支持 `stdio` 与 `Streamable HTTP`），将外部 MCP 工具与本地 Coding 工具（标准/`concise`/`hashline` 文件读写编辑、PDF/图片读取、`bash`/`ptyctl`、`LSP`、`web_fetch`）统一封装为 `solaris_agent::ToolDefinition`，并以 Solaris 原生第 1 车道 `TaskBoard` 取代旧串行 `todo_write`；
  - 在宿主层承接全部分叉后标志性能力，并与 Solaris 异步 ReAct 架构正交统合：普通慢工具进入 `ConcurrentPool` 异步重叠与 `CompletionGate` 自动收口（废除 `background_tool` 旁路）；多步子任务映射为 `ConversationRegistry` 子对话，由 `AgentServerOptions.resolve_spawn_metadata` 动态按需分配独立 `fast-worktree` 并透传只读 `conversation_metadata` 至工具、动态审批、沙盒与 Hook；常驻服务、`Monitor` 监听与 `/loop` 周期任务通过 `post_event` 非用户 `Inbox` 汇入；本地 `Stop`/`SubagentStop` Hook 与 `Goal` 轮内旁路验收统一收入 `CompletionGate.on_before_settle` + `settle_presets`（消除假 `Idle`），跨里程碑续跑仍保留安全点与 `DraftQueue` 排空。同时保留五类 `Behavior`、`Agent` 角色切换、三态权限（含 `probe()` `Auto` 安全分类器、`sandbox` 与本地 `Hooks`）、Markdown `memory`（基于 `sideband()` 实现 `/flush` 与 `/dream`）、`/btw`、`/recap`、本地 `QueuePane` 草稿队列、伴随 `/rewind` 的文件快照回退及 `/trajectory` 独立 Web 调试器。
- **原位保留并去 ACP 化 `pager` + `pager-minimal` 全套 TUI 与 `grow -p` Headless**：
  - 完整保留 Fullscreen / Minimal 双渲染模式、本地 `/dashboard`、流式 Markdown / Mermaid / Kitty 图片、表格与文本拖拽选区、Verb Group 工具聚合、`Ctrl+X` 会话控制前缀及各核心功能弹窗，将其底层通道替换为直连 `grow-runtime` 的强类型 Rust 命令与事件流（含 `TaskBoard` / `activeHeadline` 实时投影）。

# Capabilities

### New Capabilities

- `solaris-runtime-host`：定义 `crates/grow-runtime` 装配 `solaris-agent` `v0.7.0` SDK 的核心宿主契约，涵盖 `PerSessionDir` + `StorageLockScope::Session` 存储与跨进程 `fork_session` / `delete_session`、进程级 MCP 连接池、本地 Coding 工具与 `sandbox`/`Hooks`/`Auto` 权限门、原生 `TaskBoard`、`CompletionGate` 统一 `Stop`/`Goal` 门控、`resolve_spawn_metadata` 子代理隔离、Rhai `Workflow` 编排及 `sideband` 记忆/侧问旁路。

### Modified Capabilities

- `client-surfaces`：定义 `cli`、`pager`、`pager-minimal` 与 Headless 入口切离 ACP / Leader / Plugin Marketplace 后，通过进程内强类型 `grow-runtime` 接口提供零退化本地 Coding 交互、草稿排队、`TaskBoard` 状态面与多终端会话感知的行为边界。

# Impact

- 新增 `crates/grow-runtime`，引入外部核心依赖 `solaris-agent`（`0.7.0`）；
- 重构 `crates/codegen/cli`、`crates/codegen/pager`、`crates/codegen/pager-minimal`、`crates/codegen/pager-render`、`crates/codegen/tools` 等保留模块，删除 `shell`、`chat-state`、`acp-transport`、`plugin-marketplace` 等三十余个历史 crate；
- 清理 `docs/development.md` 历史补丁流水账，建立清晰的三层模块 `README.md` 文档与重构后的用户指南。
