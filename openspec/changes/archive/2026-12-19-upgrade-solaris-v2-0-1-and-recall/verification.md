# 验证记录

- **依赖与存储契约验证**：
  - `Cargo.toml` 与 `Cargo.lock` 已锁定 crates.io 正式版 `solaris-agent = 2.0.1`（`SESSION_SCHEMA_VERSION = 8`、`implementationHash` v8）。
  - `storage::tests::schema_v8_skips_legacy_v7_in_listings_reports_v8_diagnostic_and_survives_fork_exec_reopen` 通过：验证会话列表自动跳过遗留 Schema v7 会话，直接读取遗留 v7 会话返回 `session-schema-unsupported` 含 `v7` 与 `(v8 required)` 动态诊断，且在并发子进程 `fork/exec` 窗口内反复关闭并重开同一会话零虚假 `VolumeLocked`。
- **`[recall]` 配置、Profile 透传与热重载验证**：
  - `config::tests::recall_config_defaults_bounds_and_project_isolation` 通过：验证默认值（`16_384` / `2_048`）、边界闭锁校验（`2_048..=65_536` 与 `0..=8_192`，含 `0` 禁用 `<unit_spine>` 及拒绝未知键 `synthesis`）与受信任项目 `.grow/config.toml` 用户独占隔离。
  - `e2e_solaris_v2_0_1_compaction_unit_spine_three_mode_recall_and_hot_reload` 通过：验证压缩后出站请求包含 `<compacted_context>` 与 `<unit_spine>`，连续执行 `Search`、`Range`、`MessageSlice` 三种 `recall_context` 调用全程零额外模型请求，`[recall]` 热重载归入 `ConfigDomain::Retry` 且不触发冗余 `ModelsUpdated`，冷重开 Schema v8 会话分页完整保留全部召回调用。
- **Pager 三模式可视化与全仓回归验证**：
  - `cargo test --locked -p grow-runtime --lib -- --test-threads=1`：135 项全部通过。
  - `cargo test --locked -p grow-runtime --test e2e_runtime`：30 项全部通过。
  - `cargo test --locked -p pager --lib`：6,656 项通过（含三模式 `recall_context` 系统行标题、分页计数/单元数/字节区间、未转义切片正文与无压缩历史提示验证）。
  - `cargo test --locked -p pager --test settings_e2e`（236 项）、`cargo test --locked -p pager-minimal`、`cargo test --locked -p pager-render --lib`（1,037 项）、`cargo test --locked -p cli --bin grow`（2 项）全部通过。
