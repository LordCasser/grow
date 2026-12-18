# Verification — `prune-legacy-agent-and-watcher-remnants`

## Summary

1. **`crates/codegen/agent/src/config.rs`**：
   - 删除全仓零消费者的 `ToolExecConfig`、`ToolRetryConfig` 结构体；
   - 删除全仓零消费者的进程级可变全局注册表 `TOOLSET_PRESETS`（`OnceLock<Mutex<HashMap<...>>>`）及 `register_toolset_preset`、`register_internal_toolset_preset`、`ToolsetPresetBuilder`、`PresetVisibility`，将 `preset_names()` 与 `toolset_for_preset()` 收敛为基于 `NATIVE_TOOLSET_PRESET_NAMES` 与 `match` 的无锁按需构造映射（每次 `toolset_for_preset` 仅构造目标预设而非全部 4 套预设）。
2. **`notify` 未使用依赖剥离与 `fsnotify` 架构退役核对**：
   - 从 `crates/codegen/pager-render/Cargo.toml` 与根 `Cargo.toml` 移除全仓零引用的 `notify = "8"` 依赖并同步 `Cargo.lock`；确认 `grow-runtime` 的配置监听完全由 `WatchedDiskFingerprint` + `CancellationToken` 承担，无原生 watcher `Drop`/同步 `join` 退出尾部阻塞。
3. **v2 失效立项清理**：
   - 移除针对已删除 `acp-transport` crate 的失效未启动立项目录 `openspec/changes/measure-acp-gateway-backlog/`。

## Test Evidence

- `cargo test -p agent --lib`：通过。
- `cargo check -p pager-render`：通过。
