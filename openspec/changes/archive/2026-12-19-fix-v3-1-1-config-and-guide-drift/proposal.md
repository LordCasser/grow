# Proposal: Fix residual v2 config keys, hook examples, and guide drift

## Summary

在 `v3.1.1` 发布前审查中发现，`config.example.toml` 及嵌入式 `/docs`（`crates/codegen/pager/docs/user-guide/*.md` 与 `custom-hooks.md`）仍残留若干 Grow v3 未实现或已下线的配置键、环境变量、插件说明和错误大小写的 Hook 事件名，且 `[hooks]` 注释示例取消注释后无法被 `HooksMap::from_toml_value` 解析。

本次最小变更将示例配置、嵌入式文档及回归测试收口至与现行 `grow-runtime`、`hooks` 和 `pager-render` 实现及归档规范（`configuration-rules`、`client-surfaces`）完全一致。

## Scope

- `config.example.toml`：移除未接线的 `[cli].worktree_type`、`[toolset.bash]`、`[mcp].max_output_bytes`，补充活跃的 `[toolset.ask_user_question]`，修复注释 Hook 示例为 `[[hooks.pre_tool_use]]` 及规范工具名 `run_terminal_command|write|search_replace`。
- `crates/codegen/pager/src/docs.rs` 与 `crates/codegen/pager/docs/{custom-hooks.md,user-guide/{02-authentication,05-configuration,07-mcp-servers,10-hooks,11-custom-models,14-headless-mode}.md}`：清理未实现的 `[auth_provider]`、`[session]`、`[tools].respect_gitignore`、`[toolset.bash]`、`[mcp].max_output_bytes`、`[models]` 遗留键、`query_params`、`GROW_API_KEY`、`GROW_CLI_CHAT_PROXY_BASE_URL`、`GROW_SUBAGENTS`、`GROW_RESPECT_GITIGNORE`、`MCP_TIMEOUT`、`GROW_MCP_STARTUP_TIMEOUT_SECS`、已退场插件变量 `GROW_PLUGIN_*`，并修正 `Notification` -> `notification` 及 `Bash`/`run_terminal_cmd` -> `run_terminal_command`。
- 补充单元回归测试验证 `config.example.toml`（含取消注释后的 `[hooks]` 与 `[pager]`）及所有嵌入式文档不再出现上述失效配置项或错误 Hook 事件名。

## Why `skip_specs: true`

归档规范 `openspec/specs/configuration-rules/spec.md` 与 `openspec/specs/client-surfaces/spec.md` 已明确要求 `config.example.toml` 与嵌入式文档仅反映活跃的 Grow v3 契约。本变更不修改任何运行时行为或规范契约，仅消除文档与示例配置的残留漂移。
