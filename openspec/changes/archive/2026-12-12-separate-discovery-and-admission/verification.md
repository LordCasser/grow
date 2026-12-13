# 联调与验收记录

2026-12-12，在同级 Solaris Rust 开发源码和 Grow 锁定的公开包上分别验证。仓库保留公开包依赖和原始锁文件。本次没有发布包，也没有接入截图中的第三方服务。

## 场景核对

- `native_tool_search_distinguishes_matches_admissions_and_unavailable_results` 覆盖分组查询、返回 1 条共 12 条、无准入、进行中、明确零命中、缺失或损坏回执与失败详情。原有的分组结果解析会把原生回执误报为零。
- `discovery_receipts_match_live_updates_and_history` 对照实时事件与历史重放，验证两项显式选择、复制内容，以及有前缀的 Skill 搜索返回 1 条共 5 条。
- `e2e_async_mcp_background_arrival_session_vs_global_override_and_fork` 使用本地 stdio MCP 和脚本模型。工具进入动态池后首个请求不携带其定义，精确查询取得结构化回执，下一请求带上该定义。后续会话开关、分叉及重开均通过。
- Solaris 的 `discovery_scopes_before_ranking_and_commits_only_explicit_selections` 与 `layer_1_deferred_tools_skills_read_artifact_and_rewind_cas` 验证目录、排序、模糊和重名查询、批量选择的原子性、实际派发与恢复。四语言验收由 Solaris 的同名变更记录。

## 验证范围

- 用[开发指南](../../../../docs/development.md)中的临时 Cargo patch 构建和测试 Grow。Runtime 的 123 项、Pager 的 6,625 项及 `e2e_runtime` 的 24 项通过，Pager 另有 7 项按原设置忽略。首轮本机端口受限和关闭颜色导致 6 项失败，允许回环监听并启用彩色终端后完整复跑通过。
- `cargo build -p cli --bin grow` 联调构建通过。仓库脚本 `python3 scripts/test_cli_smoke.py --binary target/discovery/grow` 的 7 项检查通过。
- 还原锁文件后，以 `--offline --locked` 复验公开版 1.2.0 的两项 Pager 回归和动态 MCP 端到端测试。公开包没有新的搜索与选择语义，Grow 仍可读出其中的 `tools` 和 `admitted`。
- 归档前运行 `openspec validate --all --strict --no-interactive`，18 项通过。受控测试没有测量真实模型的调用次数、成本或时延。远端 `tool_catalog` 的游标错误超出本次变更范围。
