## Context

根据 `AGENTS.md` 与 `openspec/specs/development-workflow/spec.md`，“`openspec/specs/` 是已接受行为的唯一契约来源，`docs/` 只保存开发者说明，实现变化时同步更新规范、代码与文档”。

当前 `openspec/specs/local-coordination/spec.md` 共包含 31 条 `### Requirement:`，逐条对账结果如下：

1. **已彻底退役的 v2 跨进程 Peer IPC 与 `shell` Sideband/Inquiry 协议条文（20 条 → `REMOVED`）**：
   - `Peer handshake identity`、`Windows peer publication coexists with manifest readers`、`Peer success fits its existing result transport`、`Model session discovery lists online primary peers`：依赖已删除的跨进程本机 IPC、Windows manifest 与 `list_active_sessions`（Grow v3 不提供跨独立 OS 会话进程的隐式模型级互相发现或本地 socket 握手，每个会话由 Solaris `StorageLockScope::Session` 独立隔离）。
   - `Inquiry scoped operations`、`Parent-child inquiries use isolated Sideband execution`、`Parent intervention has explicit delivery timing`、`Inquiry presentation identifies the actual coordination participant`、`Inquiry snapshots retain completed tool evidence`、`Valid prior Sidebands do not disable later inquiries`、`Inquiry context visibility is scoped to each participant`、`Message acknowledgements retain durable receipt identity`、`Opinion replies use explicit message delivery`、`Inquiry identity and replay are durable across session recovery`、`Source inquiry startup admission is idempotent`、`Live source inquiry startup and queries share an admission boundary`、`Background subagent receipts expose the existing result wait`、`Inquiry snapshots reuse durable image descriptions`、`Coordination questions select evidence within the prepared route window`、`Completed children hand off through their final response`：均描述已删除的 `crates/codegen/shell` `SessionActor`、`ask_session`/`ask_parent`/`ask_subagent`/`get_inquiry`/`send_subagent_message` 以及 `receive_agent_message` 投影适配；v3 同树父子对话的派生、委派、只读旁路咨询、收件箱投递与等待收敛已完全由 Solaris SDK 内置 `conversation_*` 原语承担，并在 Grow 侧由规范末尾的 4 条 v3 需求约束。

2. **仍由 `crates/codegen/agent/prompts/` 与 `grow-runtime::presets` 承载但残留 v2 工具名/源码路径的协作指引条文（4 条 → `MODIFIED`）**：
   - `Delegation guidance names sufficient inputs and acceptance`：将旧 `task` 工具说明与 `tool-types/src/task.rs::build_task_description` 更新为 `conversation_spawn` / `conversation_delegate` 委派指引及现行提示词装配入口。
   - `Primary guidance advances independently ready work`：将已删除的 `wait_subagent` 与 `crates/codegen/tools/src/implementations/grow_build/subagent/wait.rs` 更新为 Solaris `conversation_observe(conversationIds: [...], wait: true)` 有界等待指引与 `presets.rs` / `primary.md` 装配入口。
   - `Coordination guidance bounds concurrency and write ownership`：将已删除的 `TaskToolInput` / `task/interaction.rs` 引用更新为子对话写入范围、`worktree_land` 隔离工作树交接与 `conversation_send` 回执语义。
   - `Child guidance respects inquiry and delivery boundaries`：将已删除的 `task/interaction.rs` 引用更新为 `subagent.md` 最终回复交付与 `conversation_ask` 只读快照咨询边界。

3. **现行完全有效且零 v2 残留的条文（7 条 → 原样保留）**：
   - 3 条通用角色协作原则（`Coordination guidance preserves audience ownership`、`Coordination guidance distinguishes exploration execution and acceptance`、`Delegated results carry evidence and bounded conclusions`）；
   - 4 条 v3 Solaris 协调契约（`System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools`、`Closed conversation delivery returns actionable recovery guidance and explicit child closure frees slots`、`Spawn-time and mid-flight safe-boundary child model and effort control`、`Delegated conversation turns and Schema v7 runtime event projection`）。

## Documentation Synchronization (`docs/architecture/local-coordination.md`)

重写 `docs/architecture/local-coordination.md`，聚焦当前 v3 真实架构：
- **单会话多对话监督树**：根对话 `"main"` 与通过 `conversation_spawn` / `conversation_delegate` 创建的子对话共享同一 Solaris `Session` 数据卷（`$GROW_HOME/state/sessions/<sid>/journal.jsonl`），不再存在跨进程 socket 协调层；
- **八项 `conversation_*` 协同原语与生命周期**：`ephemeral`（只读默认自动关闭）与 `persistent`（可多轮 `conversation_delegate` / `conversation_send` 并由 `conversation_terminate` 回收 `maxOpenChildren` 槽位）的职责边界；
- **工作区写隔离与合并闭环**：`isolate_worktree` 子代理通过 `resolve_spawn` 分配独立 Git worktree（硬路径围栏保护父工作区），完成后由根对话通过 `worktree_land(diff | apply | discard)` 审阅落盘并配合 `conversation_terminate` 释放槽位；
- **提示词分层装配**：`crates/codegen/agent/prompts/audience/{primary,subagent}.md` 与 `crates/grow-runtime/src/presets.rs`（含 Orchestrator 与动态模型/推理强度目录注入）。
