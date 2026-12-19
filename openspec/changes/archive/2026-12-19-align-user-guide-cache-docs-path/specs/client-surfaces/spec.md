## ADDED Requirements

### Requirement: Built-in user guide extraction path aligns across disk cache, TUI tip, and client prompt
Grow 启动时（除无副作用只读子命令 `--version`、`grow doctor`、`grow du` 外）SHALL 将内置用户指南 Markdown 释放至 `$GROW_HOME/cache/docs/user-guide/`（由 `GrowPaths::docs_dir().join("user-guide")` 唯一定义），并通过版本与内容哈希 `.stamp` 跳过重复写入及清理已移除的托管 `NN-*.md` 文件。TUI `/docs`（How-to Guides）弹窗底栏路径提示与交互式会话 `<grow_client>` 系统提示词 SHALL 一致指向 `cache/docs/user-guide`，不得引用已废弃的根级 `~/.grow/docs/user-guide/`。

#### Scenario: 交互式系统提示词与 `/docs` 弹窗路径和实际释放目录一致
- **WHEN** 渲染交互式会话系统提示词以及打开 `/docs`（How-to Guides）弹窗渲染底栏提示
- **THEN** `<grow_client>` 系统提示词指向 `~/.grow/cache/docs/user-guide/`，`/docs` 弹窗底栏显示 `~/.grow/cache/docs/user-guide`（自定义 `GROW_HOME` 时为 `$GROW_HOME/cache/docs/user-guide`），与 `extract_user_guide_docs` 的实际落盘目录完全一致。
