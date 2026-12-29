# Proposal: Prepare Grow v3.1.2 Release

## Why

自 `v3.1.1` 发布以来，仓库合入了 Grow v3 队列与回合生命周期契约修复、单队列有序运行时事件总线与无头模式滞后对账、Pager 队列投影收口与 v2 轮询看门狗退场、进程内 Pager ↔ Runtime 契约测试套件、运行时缓存卫生与工作区 Clippy 护栏以及 `grow-runtime` 控制器模块化拆分等 6 项已归档变更，需发布补丁版本 `v3.1.2`。

## What Changes

- 将工作区版本由 `3.1.1` 升级至 `3.1.2`，并仅同步工作区 crate 在 `Cargo.lock` 中的版本号。
- 新增 `changelogs/3.1.2.md`，汇总自 `v3.1.1` 以来的变更并仅使用绝对 `https://` 链接。
- 完成全量本地锁版本回归测试与 Clippy 检查、OpenSpec 严格与归档校验、附注标签 `v3.1.2` 及 `scripts/validate-release.sh v3.1.2` 验证。
