# 发布前复查

- 核对工作区版本：`Cargo.toml` 与 21 个发布包均为 `3.1.0`，`Cargo.lock` 同步锁定 crates.io 正式版 `solaris-agent = 2.0.1`（Schema v8）；其余内部辅助 crate 保持各自既有版本。
- 归档本轮行为变更 `2026-12-19-upgrade-solaris-v2-0-1-and-recall` 并同步主规范（`solaris-runtime-host`、`client-surfaces`）与 `changelogs/3.1.0.md`。
- 验证结果：
  - `cargo test --locked -p grow-runtime --lib -- --test-threads=1` 通过 135 项；`cargo test --locked -p grow-runtime --test e2e_runtime` 通过 30 项（含 Solaris 2.0.1 `<compacted_context>` + `<unit_spine>`、三模式 `recall_context` 零额外模型请求、`[recall]` 热重载、Schema v8 旧卷诊断隔离与 `VolumeLock` 并发 `fork/exec` 重开回归）。
  - `cargo test --locked -p pager --lib` 通过 6,656 项（忽略 7 项）；`cargo test --locked -p pager --test settings_e2e` 通过 236 项；`cargo test --locked -p pager-minimal`、`cargo test --locked -p pager-render --lib`（1,037 项）、`cargo test --locked -p cli --bin grow`（2 项）全部通过。
  - `python3 -m unittest discover -s scripts/tests` 通过 43 项（1 skipped）；`python3 scripts/test_cli_smoke.py --binary target/debug/grow` 全部冒烟通过；`openspec validate --all --strict --no-interactive` 与 `openspec validate --archived --no-interactive` 全部通过；`bash scripts/validate-release.sh v3.1.0` 通过。
