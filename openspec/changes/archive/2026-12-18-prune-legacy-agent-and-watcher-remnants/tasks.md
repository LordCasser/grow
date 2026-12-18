## 1. 清理 `agent` 死实体与全局可变预设表

- [x] 1.1 在 `crates/codegen/agent/src/config.rs`（及 `lib.rs` 导出检查）删除零消费者的 `ToolExecConfig`、`ToolRetryConfig`、`ToolsetPresetBuilder`、`PresetVisibility`、`TOOLSET_PRESETS` 与 `register_*_toolset_preset`，将 `preset_names()` 与 `toolset_for_preset()` 简化为无锁静态映射并保持现有预设单元测试全绿。

## 2. 剥离未使用的 `notify` 依赖与退役 v2 遗留记录

- [x] 2.1 从 `crates/codegen/pager-render/Cargo.toml` 与根 `Cargo.toml` 移除未使用的 `notify` 依赖，运行 `cargo check --workspace` 与 `cargo test -p agent -p pager-render -p grow-runtime` 验证构建与测试通过。
- [x] 2.2 移除指向已删除 `acp-transport` 的失效立项 `openspec/changes/measure-acp-gateway-backlog/`，并从 `openspec/backlog.md` 核销「macOS 文件监听退役抖动 · P2」与「Agent 公共实体用途核对」条目。
