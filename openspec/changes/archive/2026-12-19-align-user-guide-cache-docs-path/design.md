# Design: 内置用户指南路径单一事实对齐

## Context

`config::GrowPaths::docs_dir()` 定义内置文档缓存根目录为 `$GROW_HOME/cache/docs`，`pager::docs::extract_user_guide_docs` 在 CLI 启动时将内置用户指南释放至 `$GROW_HOME/cache/docs/user-guide/`。系统提示词与 TUI `/docs` 弹窗提示需与该落盘契约严格对齐。

## Decisions

1. **保持 `mandatory-core.md` 静态确定性**：将 `<grow_client>` 中的路径字面量更新为 `~/.grow/cache/docs/user-guide/`（仅增加 6 字节，完全满足子 Agent 提示词字节预算，且不引入额外动态模板变量以保持系统头提示词跨渲染确定性）。
2. **用单测锁定 UI 相对路径与 `GrowPaths::docs_dir()` 一致性**：将 `modal.rs` 的 `DOCS_USER_GUIDE_REL` 更新为 `"cache/docs/user-guide"`，并在单元测试中断言 `paths.root().join(DOCS_USER_GUIDE_REL) == paths.docs_dir().join("user-guide")`，防止未来再次漂移。
