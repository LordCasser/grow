# Design: CI macOS Runner Scheduling & Release Push Deduplication

## 1. Eliminate `macos-15` Arm64 Self-Contention

- `local-coordination.yml` 的 `native` 矩阵验证跨平台运行时协调、导出与 CLI smoke 行为，不包含 arm64 专属指令或目标差异逻辑；arm64 原生编译、ad-hoc codesign 与 `scripts/test_cli_smoke.py` 已由 `release.yml` 的 `Build macos-aarch64`（`runner: macos-15`, `smoke: true`）完整覆盖。
- 将 `local-coordination.yml` 矩阵中的 `macos-15` 切换为 `macos-15-intel` 后，单次发布期间仅剩 `Build macos-aarch64` 一个作业申请 `macos-15` arm64 runner。

## 2. Deduplicate Redundant `push` Runs on Release Preparation Commits

- `release.yml` 的 `publish` 作业采用 fail-closed 依赖，要求四个 `workflow_call` 门禁结果全部为 `success`；因此 `workflow_call` 必须始终执行、绝不能被跳过。
- 为 `local-coordination.yml`（`jobs.native`）、`core-regression.yml`（`jobs.core`）与 `windows-session-storage.yml`（`jobs.session-creation`）添加作业级条件：
  ```yaml
  if: ${{ github.event_name != 'push' || !startsWith(github.event.head_commit.message, 'chore(release):') }}
  ```
- 当事件为 `workflow_call`、`pull_request`、`workflow_dispatch` 或普通代码 `push` 时条件为真；仅当直接 `push` 到 `main` 且顶层提交为 `chore(release):` 时跳过冗余的 `push` 副本，由紧随其后的 `release.yml` 统一在不可变 release commit 上执行全量门禁。

## 3. Contract Verification

- 在 `scripts/tests/test_release_regression_contract.py` 新增两个测试：
  - 验证 `local-coordination.yml` 使用 `macos-15-intel` 而非 `macos-15`，且 `release.yml` 仍保留 `macos-aarch64` 在 `macos-15` 上构建并 smoke 验证。
  - 验证三个可复用回归工作流均声明上述作业级 `if:` 守卫，保证 `workflow_call` 无条件运行且 `chore(release):` push 去重不回退。
