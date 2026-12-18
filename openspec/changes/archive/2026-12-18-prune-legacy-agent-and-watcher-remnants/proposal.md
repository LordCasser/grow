## Why

遵循 `AGENTS.md`“如非必要，勿增实体，不考虑后向兼容”原则，对 `openspec/backlog.md` 中的两项历史核查债务及 `openspec/changes/` 中残留的 v2 提案进行全仓代码审计后确认：

1. **Agent 公共实体用途核对（`crates/codegen/agent/src/config.rs`）**：
   - `ToolExecConfig` 与 `ToolRetryConfig` 在整个 37-crate 工作区中 **0 消费者**（v3 工具调度与模型重试已完全由 `grow-runtime` + Solaris `ToolSchedulingOptions` / `ModelRetryOptions` 接管）；
   - 全局可变预设注册表 `TOOLSET_PRESETS`（`OnceLock<Mutex<HashMap<...>>>`）及 `register_toolset_preset`、`register_internal_toolset_preset`、`ToolsetPresetBuilder`、`PresetVisibility` 在全仓 **0 消费者**（`agent/src/lib.rs` 甚至未导出上述注册函数，所有预设均来自静态确定的 `native_toolset_presets()`）。保留全局可变 `Mutex` 注册表既违背奥卡姆剃刀，也模糊了预设集合的编译期确定性。
2. **macOS 文件监听退役抖动 · P2（通用 `fsnotify` watcher 的 native `Drop`/join）**：
   - v2 的 `crates/codegen/fsnotify`（基于 OS 原生 FSEvents / `RecommendedWatcher` 后台线程及同步 `Drop` `join`）已在 v3 Solaris Core 架构重构中**彻底删除**；
   - 现行 `grow-runtime`（`live_config.rs::WatchedDiskFingerprint` + `controller.rs::spawn_config_watcher`）采用基于 `CancellationToken` 即时取消的有界非递归元数据/blake3 轮询（500ms 周期），进程退出时 `bg_cancel.cancel()` 零原生 watcher `Drop`、零同步线程 `join`，根源问题已在架构层彻底消除；
   - 但 `crates/codegen/pager-render/Cargo.toml`（`notify = { workspace = true, optional = true }`）与根 `Cargo.toml`（`notify = "8"`）仍残留完全未使用的 `notify` 依赖声明（全仓 `crates/` 零引用）。
3. **v2 已退役 crate 的悬空活跃立项（`openspec/changes/measure-acp-gateway-backlog`）**：
   - 该活跃 change 面向已在 v3 删除的 `acp-transport` crate（且其 `tasks.md` 自 2026-11-07 起标注停止），留在活跃 `openspec/changes/` 中构成过期噪音。

## What Changes

- 从 `crates/codegen/agent/src/config.rs`（及 `lib.rs` 重导出，若有）删除零消费者的 `ToolExecConfig`、`ToolRetryConfig` 以及全局可变 `TOOLSET_PRESETS` 注册机制（`register_toolset_preset`、`register_internal_toolset_preset`、`ToolsetPresetBuilder`、`PresetVisibility`），将 `preset_names()` 与 `toolset_for_preset()` 收敛为对静态内置预设的直接纯函数查询，同步更新 `crates/codegen/agent/README.md`（若提及）。
- 从 `crates/codegen/pager-render/Cargo.toml` 与根 `Cargo.toml` 移除零引用的 `notify` 依赖项并同步 `Cargo.lock`。
- 清理已随 `acp-transport` 退役而失效的历史未实施立项目录 `openspec/changes/measure-acp-gateway-backlog/`，并在 `openspec/backlog.md` 中同步核销「macOS 文件监听退役抖动 · P2」与「Agent 公共实体用途核对」两项条目。
- 本变更仅删除无消费者的死代码、未使用依赖与失效的 v2 实验草稿，不改变任何运行时行为或规格契约，因此设置 `skip_specs: true`。

## Impact

- 影响 `crates/codegen/agent`、`crates/codegen/pager-render/Cargo.toml`、根 `Cargo.toml` / `Cargo.lock`、`openspec/changes/measure-acp-gateway-backlog/` 与 `openspec/backlog.md`。
