# Proposal: Prepare Grow v3.1.1 Release

## Why

自 `v3.1.0` 发布以来，仓库合入了内置用户指南释放路径对齐、`commands/` 遗留目录退场、自定义 `GROW_HOME` 诊断标签修复以及 Grow 3.x `config.example.toml` 与嵌入式文档全面收口等修复，需发布补丁版本 `v3.1.1`。

## What Changes

- 将工作区版本由 `3.1.0` 升级至 `3.1.1`，并仅同步工作区 crate 在 `Cargo.lock` 中的版本号。
- 新增 `changelogs/3.1.1.md`，汇总自 `v3.1.0` 以来的变更并仅使用绝对 `https://` 链接。
- 完成全量本地回归测试、OpenSpec 严格与归档校验、附注标签 `v3.1.1` 及 `scripts/validate-release.sh v3.1.1` 验证。
