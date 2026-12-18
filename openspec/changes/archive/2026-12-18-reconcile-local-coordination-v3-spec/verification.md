# Verification: `reconcile-local-coordination-v3-spec`

## 1. 对账与同步范围

1. **Delta Spec（`openspec/changes/reconcile-local-coordination-v3-spec/specs/local-coordination/spec.md`）**：
   - 将 `openspec/specs/local-coordination/spec.md` 中 20 条已退役的 v2 本机跨进程 Peer IPC / `crates/codegen/shell` `SessionActor` / `ask_session` / `ask_parent` / `send_subagent_message` 协议条文标记为 `REMOVED`；
   - 将 4 条仍承载现行提示词契约但残留 v2 工具名（`wait_subagent`、`TaskToolInput` 等）的协作指引需求更新为 `MODIFIED`（对齐 Solaris `conversation_*` 原语、`worktree_land` 与 `crates/codegen/agent/prompts/audience/{primary,subagent}.md` + `crates/grow-runtime/src/presets.rs`）；
   - 原样保留 7 条零 v2 残留的通用角色原则与 v3 Solaris 协调需求。
2. **架构与模块文档同步**：
   - 重写 `docs/architecture/local-coordination.md`，完整记录 Grow v3 单会话多对话监督树（`StorageLockScope::Session` + `journal.jsonl`）、八项 `conversation_*` 协同原语、`ephemeral`/`persistent` 生命周期、`resolve_spawn` 绑定继承与独立 Git worktree 写隔离 + `worktree_land` 串行落盘闭环、Schema v7 事件投影（保留 `#父子消息与通信展示` 锚点兼容 `docs/architecture/agent-core-timeline.md` 引用）以及分层系统提示词装配；
   - 更新 `crates/codegen/agent/README.md`，清除已退役的 `list_subagent` / `get_subagent_status` / `wait_subagent` 模板变量表项与过时的 `prompts/extensions/session.md` 说明，修正为指向 `prompts/audience/primary.md`（`<conversation_coordination>`）、`openspec/specs/local-coordination/spec.md#requirement-primary-guidance-advances-independently-ready-work` 与 `docs/architecture/local-coordination.md`。

## 2. 测试验证

- `cargo test -p agent --lib`：**328 passed, 0 failed**（含 `conversation_coordination_guidance_uses_solaris_primitives_without_v2_subagent_tools`、`primary_audience_retains_task_wide_synthesis`、`subagent_audience_returns_evidence_without_expanding_scope`）。
- `cargo test -p grow-runtime --lib presets`：**9 passed, 0 failed**（含 `tools_directive_emits_null_when_unnarrowed_and_list_when_narrowed`、`isolated_worktree_subagents_permit_external_skill_companion_reads`）。
