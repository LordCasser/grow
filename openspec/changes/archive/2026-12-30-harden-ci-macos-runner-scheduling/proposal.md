# Proposal: Harden CI macOS Runner Scheduling and Release Push Deduplication

## Why

在 `v3.1.2` 发布期间，`.github/workflows/release.yml` 多次因 GitHub Hosted `macos-15`（arm64）runner 池容量紧张在 15 分钟获取窗口超时失败（`The job was not acquired by Runner of type hosted even after multiple attempts`）。排查确认存在两处自致竞争：

1. `release.yml` 同时触发 `native-coordination-regressions`（`.github/workflows/local-coordination.yml`，包含 `macos-15`）和 `build`（`Build macos-aarch64` 使用 `macos-15`），令同一发布流程内有两个作业争抢受限的 `macos-15` arm64 池。
2. 推送 `chore(release): prepare Grow vX.Y.Z` 提交修改了 `Cargo.toml` / `Cargo.lock`，会立即在 `push` 事件上额外拉起 `local-coordination.yml`、`core-regression.yml` 与 `windows-session-storage.yml`，与紧随其后由 `release.yml` 通过 `workflow_call` 在同一不可变提交上执行的四个强制门禁完全重复，进一步放大 `macos-15` 与 `windows-2025` 池竞争。

## What Changes

- 将 `.github/workflows/local-coordination.yml` 的 macOS 矩阵项由 `macos-15` 调整为 `macos-15-intel`，消除与 `release.yml` 中 `Build macos-aarch64`（保留在 `macos-15` 上完成 arm64 原生构建与 CLI smoke 验证）的 `macos-15` arm64 池争抢，同时保持 macOS 15 跨平台协调与导出回归覆盖。
- 为 `.github/workflows/local-coordination.yml`、`core-regression.yml` 和 `windows-session-storage.yml` 的主作业增加 `if: ${{ github.event_name != 'push' || !startsWith(github.event.head_commit.message, 'chore(release):') }}` 门控，跳过 `chore(release):` 提交上的重复 `push` 触发，同时保证 `workflow_call`（发布强制门禁）、`pull_request`、`workflow_dispatch` 以及所有非发布提交的 `push` 无条件执行。
- 在 `scripts/tests/test_release_regression_contract.py` 增补静态契约测试，锁定 `macos-15` 非争抢约束与 `chore(release):` push 去重门控。
