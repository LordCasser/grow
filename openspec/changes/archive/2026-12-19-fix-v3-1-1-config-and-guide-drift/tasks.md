# Tasks

- [x] 清理 `config.example.toml` 中未接线的 `[cli].worktree_type`、`[toolset.bash]`、`[mcp].max_output_bytes`，补充 `[toolset.ask_user_question]`，并修正 `[hooks]` 示例为 `[[hooks.pre_tool_use]]` 与规范工具名
- [x] 更新 `crates/codegen/pager/src/docs.rs` 与嵌入式指南（`02-authentication.md`、`05-configuration.md`、`07-mcp-servers.md`、`10-hooks.md`、`custom-hooks.md`、`11-custom-models.md`、`14-headless-mode.md`），移除未实现 v2 配置/环境变量与失效 Hook 名称
- [x] 在 `grow-runtime`、`pager-render` 与 `pager` 中补充示例配置与嵌入式文档的单元回归测试
- [x] 运行定向单元测试与 `openspec validate --all --strict --no-interactive`，记录验证结果并归档变更
