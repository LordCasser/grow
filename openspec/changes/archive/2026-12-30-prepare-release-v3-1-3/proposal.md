# Proposal: Prepare Grow v3.1.3 Release

## Why

自 `v3.1.2` 发布以来，仓库合入了回合内步边界模型切换与持久 TUI 状态显示修复（`2026-12-30-step-boundary-model-switch-and-tui-display`）以及 GitHub Actions CI `macos-15` runner 调度防争抢与 release push 去重优化（`2026-12-30-harden-ci-macos-runner-scheduling`），需发布补丁版本 `v3.1.3`。

## What Changes

- 将工作区版本由 `3.1.2` 升级至 `3.1.3`，并仅同步工作区 crate 在 `Cargo.lock` 中的版本号。
- 新增 `changelogs/3.1.3.md`，汇总自 `v3.1.2` 以来的变更并仅使用绝对 `https://` 链接。
- 完成全量本地锁版本回归测试与 Clippy 检查、OpenSpec 严格与归档校验、附注标签 `v3.1.3` 及 `scripts/validate-release.sh v3.1.3` 验证。
