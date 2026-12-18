## Why

Grow v3 迁移至 Solaris Core 后，已彻底删除 v2 `crates/codegen/shell/src/coordination/*` 跨进程 peer IPC 协调协议、`list_active_sessions` / `ask_session` / `get_inquiry` / `ask_parent` / `ask_subagent` / `send_subagent_message` / `wait_subagent` 工具以及 `scripts/test_local_coordination.py`，多智能体协作统一收敛至同 `Session` 内基于 Solaris `Conversation` 树（`conversation_spawn`、`conversation_delegate`、`conversation_configure`、`conversation_observe`、`conversation_ask`、`conversation_send`、`conversation_cancel`、`conversation_terminate`、`task_board` 与 `worktree_land`）的原生协调模型。

然而 `openspec/specs/local-coordination/spec.md` 与 `docs/architecture/local-coordination.md` 至今呈现严重的“v2/v3 双重人格”（记录于 `openspec/backlog.md` 第 9 项）：主规范前半部与中部共 20 条需求仍在规定已删除的 `ClientHello`/`ServerHello` 跨进程握手、Windows peer manifest 替换、`InquiryAnswered` -> `receive_agent_message` 适配与 `list_active_sessions`，4 条保留的协作提示词需求仍引用已删除的 `wait_subagent` 与 `crates/codegen/tools/src/implementations/grow_build/subagent/wait.rs`，与规范末尾 4 条 v3 Solaris `Conversation` 契约直接矛盾；`docs/architecture/local-coordination.md` 也仍在整篇描述已不存在的 v2 `shell` IPC 架构。

## What Changes

- 通过 `specs/local-coordination/spec.md` delta 规范：
  - 正式移除（`REMOVED Requirements`）20 条已随 v2 `crates/codegen/shell` 跨进程 peer IPC / 旧 subagent 通信层删除而失效的历史需求，并逐条注明退役原因与 v3 Solaris 对应机制；
  - 修订（`MODIFIED Requirements`）4 条在 v3 仍有效的模型协作提示词需求（`Delegation guidance names sufficient inputs and acceptance`、`Primary guidance advances independently ready work`、`Coordination guidance bounds concurrency and write ownership`、`Child guidance respects inquiry and delivery boundaries`），将其中的旧 `task`/`wait_subagent` 工具名与已删除源码证据路径对齐到现行 Solaris `conversation_spawn`、`conversation_delegate`、`conversation_observe(wait: true)`、`conversation_ask`、`conversation_send`、`worktree_land` 与 `crates/codegen/agent/prompts/`、`crates/grow-runtime/src/presets.rs`。
- 重写开发者架构文档 `docs/architecture/local-coordination.md`，使其如实反映 Grow v3 基于 Solaris `ConversationRegistry` 监督树、隔离 Git worktree（`worktree_land`）、`resolve_spawn` 模型/强度绑定及分层协作提示词的真实架构，彻底清除已删除路径与脚本引用。

## Impact

- 影响 `openspec/specs/local-coordination/spec.md`（归档时合入）、`docs/architecture/local-coordination.md`、关联引用链接（如 `crates/codegen/agent/README.md` 锚点核对）及 `openspec/backlog.md`。
- 不改变任何当前 v3 Rust 生产运行时逻辑（代码侧已在 v3 核心迁移中落地，本次使主规范与架构文档回归单一真相源）。
