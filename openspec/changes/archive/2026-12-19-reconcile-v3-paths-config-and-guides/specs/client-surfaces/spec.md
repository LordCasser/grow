## MODIFIED Requirements

### Requirement: Built-in user guide extraction path aligns across disk cache, TUI tip, and client prompt
Grow 启动时（除无副作用只读子命令 `--version`、`grow doctor`、`grow du` 外）SHALL 将内置用户指南 Markdown 释放至 `$GROW_HOME/cache/docs/user-guide/`（由 `GrowPaths::docs_dir().join("user-guide")` 唯一定义），并通过版本与内容哈希 `.stamp` 跳过重复写入及清理已移除的托管 `NN-*.md` 文件。TUI `/docs`（How-to Guides）弹窗底栏路径提示与交互式会话 `<grow_client>` 系统提示词 SHALL 一致指向 `cache/docs/user-guide`，不得引用已废弃的根级 `~/.grow/docs/user-guide/`。内置 `/docs`（`USER_GUIDE`）与 `/tutorial`（`TUTORIAL_TOPICS`）的条目元数据及嵌入式 Markdown 内容 SHALL 与 Grow v3 的实际 `GrowPaths` 分层目录、单一 `config.toml` 配置表（`[pager.*]`、`[permissions]`、`[web_fetch]`、`[retry]`、`[recall]`、`[cli].crash_handler`、`[models].classifier`）、Solaris `v2.0.1` 会话/子会话工具原语（`conversation_*`、`ask_user`、`kill_task`、`task_board`）以及仅回退对话时间线的 `/rewind` 语义保持一致，且不得包含指向已移除 v2 文档（如 plugins、memory、agent-mode）的失效链接。

#### Scenario: 交互式系统提示词与 `/docs` 弹窗路径和实际释放目录一致
- **WHEN** 渲染交互式会话系统提示词以及打开 `/docs`（How-to Guides）弹窗渲染底栏提示
- **THEN** `<grow_client>` 系统提示词指向 `~/.grow/cache/docs/user-guide/`，`/docs` 弹窗底栏显示 `~/.grow/cache/docs/user-guide`（自定义 `GROW_HOME` 时为 `$GROW_HOME/cache/docs/user-guide`），与 `extract_user_guide_docs` 的实际落盘目录完全一致。

#### Scenario: 内置 `/docs` 与 `/tutorial` 目录及文档对齐 Grow v3 配置与路径契约
- **WHEN** 加载编译期嵌入的 `USER_GUIDE` 与 `TUTORIAL_TOPICS` 元数据和正文
- **THEN** 标题摘要与正文均使用 `config.toml` 中的 `[pager]`、`[permissions]`、`[web_fetch]`、`[retry]`、`[recall]` 与 `$GROW_HOME/{state,cache,logs}/` 分层路径，不包含对独立 `pager.toml`、`sandbox.toml`、`.grow/commands/`、跨会话 `memory` 或失效章节链接的引用，且所有教程章节满足单篇不超过 50 行的精简约束。
