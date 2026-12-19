# Proposal: 对齐内置用户指南释放目录提示词与 UI 提示路径至 `cache/docs/user-guide`

## Why

在 `unify-grow-paths-and-layout` 将内置用户指南释放目录迁入分层缓存路径 `$GROW_HOME/cache/docs/user-guide/`（`GrowPaths::docs_dir().join("user-guide")`）后，两处面向模型与用户的路径提示仍残留旧路径 `docs/user-guide`：

1. `crates/codegen/agent/prompts/foundation/mandatory-core.md` 的 `<grow_client>` 交互式系统提示词仍指向 `~/.grow/docs/user-guide/`，导致模型在回答客户端用法问题时按旧路径检索失败。
2. `crates/codegen/pager/src/views/modal.rs` 的 `/docs`（How-to Guides）弹窗底栏提示常量 `DOCS_USER_GUIDE_REL` 仍为 `"docs/user-guide"` 而非 `"cache/docs/user-guide"`。
3. 内置用户指南 `05-configuration.md` 的 `File locations` 表未列出 `~/.grow/cache/docs/user-guide/`。

## What Changes

- 更新 `crates/codegen/agent/prompts/foundation/mandatory-core.md` 中 `<grow_client>` 的文档目录指引为 `~/.grow/cache/docs/user-guide/`，并在 `template.rs` 补充回归断言。
- 更新 `crates/codegen/pager/src/views/modal.rs` 中 `DOCS_USER_GUIDE_REL` 为 `"cache/docs/user-guide"`，并在测试中校验其与 `config::GrowPaths::docs_dir().join("user-guide")` 相对根路径完全一致。
- 在 `crates/codegen/pager/docs/user-guide/05-configuration.md` 的 `File locations` 表中补充 `~/.grow/cache/docs/user-guide/` 说明。

## Impact

- 涉及 crate：`agent`、`pager`。
- 涉及规范：`client-surfaces`。
