# 验证记录

- `crates/codegen/agent/prompts/foundation/mandatory-core.md`：将交互式会话 `<grow_client>` 文档路径更新为 `~/.grow/cache/docs/user-guide/`，并在 `template.rs` 单测 `interactive_renders_grow_client_context` 断言新路径及排除旧根级路径，同时通过主/子 Agent 提示词字节预算测试。
- `crates/codegen/pager/src/views/modal.rs`：将 `DOCS_USER_GUIDE_REL` 更新为 `"cache/docs/user-guide"`，并在 `doc_picker_renders_tip_with_path` 断言渲染路径与 `config::GrowPaths::docs_dir().join("user-guide")` 严格相等。
- `crates/codegen/pager/docs/user-guide/05-configuration.md`：在 `File locations` 表补充 `~/.grow/cache/docs/user-guide/` 说明。
- 验证通过：
  - `cargo test --locked -p agent --lib prompt::`：201 passed, 0 failed
  - `cargo test --locked -p pager --lib doc_picker_tip_tests`：3 passed, 0 failed
  - `cargo test --locked -p pager --lib docs::tests`：19 passed, 0 failed
  - `cargo test --locked -p grow-runtime --lib presets::tests`：11 passed, 0 failed
  - `openspec validate --all --strict --no-interactive` 与 `openspec validate --archived --no-interactive` 全部通过。
