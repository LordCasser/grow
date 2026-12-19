# Verification

- `cargo test --locked -p grow-runtime --lib config::tests:: -- --test-threads=1`: **17 passed, 0 failed**（包含 `repository_config_example_toml_parses_cleanly_as_v3_runtime_config`，验证无 `worktree_type`、`[toolset.bash]`、`[mcp].max_output_bytes`、`hooks.PreToolUse`，且取消注释 `[[hooks.pre_tool_use]]` 示例可通过 `hooks::config::HooksMap::from_toml_value` 解析并匹配 `run_terminal_command|write|search_replace`）。
- `cargo test --locked -p pager-render --lib appearance::config::tests:: -- --test-threads=4`: **passed**（包含 `repository_config_example_pager_section_deserializes_cleanly`，验证 `config.example.toml` 中 `[pager.*]` 严格反序列化为 `RawAppearanceConfig`）。
- `cargo test --locked -p pager --lib docs::tests:: -- --test-threads=4`: **20 passed, 0 failed**（包含 `embedded_docs_exclude_retired_v2_keys_and_invalid_hook_events` 扫描全部 `USER_GUIDE` 与 `REFERENCE_DOCS` 及全部 `/tutorial` 与 `/docs` 守卫）。
