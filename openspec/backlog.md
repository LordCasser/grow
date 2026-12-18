# Backlog

这里只保留当前 Grow v3.0（Solaris Core）架构下仍然有效、已有明确边界或启动门槛的独立待办事项。已归档的 v2.6.x 历史记录与修复验证均保留在 `openspec/changes/archive/`，本轮已根源解决的 Grow 侧架构与性能事项见各对应 OpenSpec change（`prune-legacy-agent-and-watcher-remnants`、`sync-process-group-disarm-before-reap`、`align-terminal-grapheme-cell-grid`、`reuse-markdown-open-fence-lines`、`reconcile-local-coordination-v3-spec`、`migrate-v3-pty-regression-suites`）。

## 进行中或已立案但尚未实施的独立提案

- **MCP 多轮 elicitation**：宿主 SDK 接点仍未通过既定门槛，保留 [提案与任务](changes/add-mcp-multi-round-elicitation/tasks.md)。
- **子会话模型池选择（`select-subagent-model-pool`）**：保留独立设计门槛，见 [提案](changes/select-subagent-model-pool/proposal.md)。

## 跨版本保留的工程边界

| 项目 | 独立 owner / 修复边界 | 当前证据与启动门槛 |
| --- | --- | --- |
| v3 retained Plan runtime-owned review 决定的跨进程持久化 | `grow-runtime` controller retained plan / session metadata | `deferred_plan_reviewed_after_resume` 已验证 defer 持久化、重启重建与复审后单次实现；但 runtime-owned review approval 目前只写入进程内 `RetainedPlanState`，若在复审批准后、实现 turn 完成前崩溃重启，重建时仍会看到前一次 defer。后续应在既有 session metadata/Control 边界持久化该决定回执并保持旧决定幂等，不新增独立 store。 |

## 明确暂缓的方向

- **Remote Control / Agent Host 跨设备使用（暂缓、未排期）**：保留方向，不实施、不设日期；未来启动时另建 change，明确身份、权限、执行 owner、断线和恢复边界。决策见 [上游主题评审](changes/archive/2026-10-18-record-upstream-review-2bdd1d6/review.md)。
