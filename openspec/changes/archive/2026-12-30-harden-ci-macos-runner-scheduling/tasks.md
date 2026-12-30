# Tasks

- [x] 将 `.github/workflows/local-coordination.yml` 的 `macos-15` 矩阵项改为 `macos-15-intel`，并添加 `chore(release):` push 去重守卫
- [x] 为 `.github/workflows/core-regression.yml` 与 `.github/workflows/windows-session-storage.yml` 添加 `chore(release):` push 去重守卫
- [x] 在 `scripts/tests/test_release_regression_contract.py` 增补 `macos-15` 防争抢与 `chore(release):` push 去重契约测试
- [x] 运行脚本单测、YAML 语法检查与 OpenSpec 校验，记录 `verification.md` 并归档变更
