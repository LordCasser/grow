# Design: Grow v3.1.1 Release Preparation

- 根 `Cargo.toml` `[workspace.package].version` 更新为 `3.1.1`。
- 使用 `cargo update -w` 仅刷新工作区内部 crate 在 `Cargo.lock` 中的版本号，不引入任何第三方依赖版本变动。
- `changelogs/3.1.1.md` 按 `v3.1.0` 发布说明体例撰写，对比基线为 `v3.1.0...v3.1.1`，所有 Markdown 链接均为绝对 `https://` 地址，确保通过 `scripts/validate-release.sh`。
- 提交后创建附注标签 `git tag -a v3.1.1 -m "Grow v3.1.1"`，推送并触发 `.github/workflows/release.yml` 全平台发布。
