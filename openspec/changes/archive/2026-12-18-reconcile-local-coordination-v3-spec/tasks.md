## 1. 架构文档与引用同步

- [x] 1.1 重写 `docs/architecture/local-coordination.md`，完整反映 Grow v3 基于 Solaris `Conversation` 监督树、八项 `conversation_*` 原语、`resolve_spawn`、隔离 Git worktree + `worktree_land` 及分层提示词的真实架构，清除全部已删除的 v2 `crates/codegen/shell` IPC 与 `scripts/test_local_coordination.py` 引用。
- [x] 1.2 核对仓库内指向 `openspec/specs/local-coordination/spec.md` 与 `docs/architecture/local-coordination.md` 的文档链接（如 `crates/codegen/agent/README.md`、`openspec/README.md`），确保章节锚点全部有效。

## 2. 规范校验与 Backlog 收口

- [x] 2.1 运行提示词与协调相关单元/集成测试（`cargo test -p agent -p grow-runtime`）确认现行实现与修订后的 4 条指引需求及保留的 7 条 v3 需求完全一致，随后更新 `openspec/backlog.md` 核销「`local-coordination` 主规范 v2 残留条文对账」条目。
