# Design: Reconcile `config.example.toml`, embedded guides, and regression guards

## Verification Targets Against Runtime Implementation

- `crates/grow-runtime/src/config.rs`:
  - `RuntimeConfig::from_toml_in` 解析 `[models]`（`default`, `subagent`, `classifier`, `compaction`, `session_title`）、`[provider.<id>.options]`（`base_url`, `api_key`, `env_key`, `extra_headers`, `env_http_headers`, `context_window`）、`[provider.<id>.models.<slug>]`（`model`, `name`, `api_backend`, `base_url`, `api_key`, `env_key`, `extra_headers`, `context_window`, `max_output_tokens` / `max_tokens` / `output_limit`, `supports_images` / `vision` / `input_modalities`, `reasoning_efforts`）、`[toolset]`（`file_toolset`, `hashline`）、`[mcp.disabled_tools]`；`validate_llm_configuration` 对非 loopback `base_url` 强制要求 `api_key` 或 `env_key`。
  - `GROW_MODEL`、`GROW_LSP`、`GROW_SUBAGENT_WORKTREE`、`GROW_GOAL_VERIFY_COMPLETION`、`GROW_WEB_FETCH`、`GROW_WEB_FETCH_ALLOW_LOCAL`、`GROW_AGENT`、`GROW_SANDBOX`、`GROW_HOME`、`GROW_ROOT`、`GROW_USER` 均有明确消费方；`GROW_API_KEY`、`GROW_CLI_CHAT_PROXY_BASE_URL`、`GROW_SUBAGENTS`、`GROW_RESPECT_GITIGNORE`、`MCP_TIMEOUT`、`GROW_MCP_STARTUP_TIMEOUT_SECS` 无消费方。
- `crates/codegen/hooks/src/event.rs` & `config.rs`:
  - `HookEventName` 仅接受精确 `snake_case` 事件键（如 `pre_tool_use`、`notification`），拒绝 `PreToolUse` 或 `Notification`。
  - 工具 Hook `matcher` 匹配规范注册工具名（如 `run_terminal_command`、`write`、`search_replace`），不展开 `Bash`/`Edit` 别名。
- `crates/codegen/pager-render/src/appearance/config.rs`:
  - `[pager.*]` 段反序列化为 `RawAppearanceConfig`。

## Regression Guards

1. 在 `crates/grow-runtime/src/config.rs` 扩展 `repository_config_example_toml_parses_cleanly_as_v3_runtime_config`，校验未接线键不存在且取消注释 `[[hooks.pre_tool_use]]` 示例后能通过 `hooks::config::HooksMap::from_toml_value`。
2. 在 `crates/codegen/pager-render/src/appearance/config.rs` 增加 `repository_config_example_pager_section_deserializes_cleanly`，严格反序列化 `config.example.toml` 的 `[pager]` 段。
3. 在 `crates/codegen/pager/src/docs.rs` 增加 `embedded_docs_exclude_retired_v2_keys_and_invalid_hook_events`，对 `all_docs()` 做防回归扫描。
