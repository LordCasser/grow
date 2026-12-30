# Tasks

- [x] 将根 `Cargo.toml` 工作区版本升至 `3.1.3`，并通过 `cargo update -w` 同步 `Cargo.lock` 中工作区 crate 版本
- [x] 撰写 `changelogs/3.1.3.md`（仅使用绝对 `https://` 链接，对比基线 `v3.1.2...v3.1.3`）
- [x] 运行完整本地锁版本回归套件（Workspace Clippy、Rust 单元/集成与契约测试、CLI 构建与版本校验、CLI smoke 测试与脚本契约测试）
- [x] 记录验证结果、通过 OpenSpec 校验并归档 `prepare-release-v3-1-3`，提交后打附注标签 `v3.1.3` 并通过 `bash scripts/validate-release.sh v3.1.3`
