# Solaris 1.3.0 接入验收

2026-12-13 使用公开注册表包 `solaris-agent 1.3.0`，通过 Cargo 已配置的镜像获取。包内源提交为 `706295424a7e886cb7ff6cf0fa237f44f7d22bc4`，与上游 v1.3.0 一致。实际包 SHA-256 与锁文件中的 `119bb077eaf26bc081d7e07180fc9abc895106c8e9b0f55fe6fe14f648b630c1` 相符。锁文件仅变更该依赖的版本及校验和。未使用本地 SDK 覆写，未修改上游仓库。

## 场景核对

- `cargo tree --locked --offline -e features -i solaris-agent` 确认只启用 `rustls-no-provider`。锁文件无 aws-lc-rs 和 aws-lc-sys，Pager 的测试与开发构建依赖记录均为 `SOLARIS_CORE_VERSION=1.3.0`。原有上游诊断和自动压缩测试通过。
- `e2e_async_mcp_background_arrival_session_vs_global_override_and_fork` 使用本地 stdio MCP 和脚本模型，检查首轮目录、限定组的描述搜索、非法批次、重复名称批量选择与精确查询。五次请求的目标工具定义数量依次为 0、0、0、1、1。实时回执分别核对 totalMatched、tools 和 admitted。原有禁用、分叉和重开检查均通过。
- `discovery_ranks_skills_before_limiting_without_loading_bodies` 使用超过目录预算的 33 项 Skill，在 limit 为 1 时只返回精确 ID，并保留总命中数 33。后续请求没有 Skill 正文。首次测试的模拟结果缺少 text，补齐协议必填字段后复跑通过。
- `selection_and_search_count_requests_in_the_same_group` 验证两次查询与一次多名称选择共享活动组、分别计数。`discovery_receipts_match_live_updates_and_history` 核验活动分类、Dashboard 标签、复制与历史重放。父子活动标签、错误和缺失回执回归均通过。

## 运行记录

- `cargo test --locked --offline -p grow-runtime -p pager --lib --test e2e_runtime --no-fail-fast -- --test-threads=1` 通过 Runtime 123 项、端到端 25 项、Pager 6,626 项，Pager 另有 7 项按既有设置忽略。macOS 链接器提示 Pager 测试二进制的 __eh_frame 超过紧凑展开表上限，测试正常完成。
- `cargo test --locked --offline -p agent --lib -- prompt::template::` 通过 27 项。
- `cargo build --locked --offline -p cli --bin grow` 成功。`scripts/test_cli_smoke.py` 的 7 项本地检查全部通过。使用临时 Cargo 目标目录，验证后的二进制替换此前的 `target/discovery/grow`。
- 归档前 `openspec validate --all --strict --no-interactive` 通过 18 项。`git diff --check` 通过。未在外部模型或截图中的第三方服务上测量调用次数与耗时。
