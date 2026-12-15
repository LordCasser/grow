# 发布前复查

- v3.0.7 的主目录启动问题及独立复查发现的启动、派生和工具更新问题分别归档于 decouple-project-picker-from-mcp-progress、preserve-first-input-during-session-startup 和 repair-mcp-registration-and-empty-catalogs。核对 21 个工作区包版本及 crates.io Solaris SDK 1.3.0。
- `cargo test --locked --offline -p grow-runtime -p pager -p pager-minimal -p mcp --lib --test e2e_runtime --no-fail-fast -- --test-threads=1` 通过 6,905 项、忽略 7 项。发布契约脚本执行 43 项，其中 1 项跳过。
- 在带版本标记的 v3.0.8 构建上核对 13 个隔离终端场景与 7 项 CLI 冒烟检查，覆盖正常会话、恢复、派生、主目录和 MCP 交错。使用临时配置、回环模型和受控 stdio 服务。
