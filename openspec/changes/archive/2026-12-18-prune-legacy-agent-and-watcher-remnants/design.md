## Context

Grow v3 迁移至 Solaris Core 后，工具执行并发、重试策略与配置热重载均已完成架构换代，但外围 crate 与依赖清单中仍留有若干 v2 过渡期的空壳结构与记录：

| 遗留项 | 所在位置 | 全仓审计事实 | 处理决策 |
| --- | --- | --- | --- |
| `ToolExecConfig` / `ToolRetryConfig` | `crates/codegen/agent/src/config.rs:579-605` | 除自身 `Default` 定义与文件内注释外，全仓 0 引用 | 直接删除 |
| `TOOLSET_PRESETS` 全局可变表及 `register_*_toolset_preset` | `crates/codegen/agent/src/config.rs:30-115` | 全仓无任何外部/内部插件调用动态注册；仅内置 6 个固定预设使用 | 删除全局 `OnceLock<Mutex<HashMap>>` 与动态注册 API，改为纯静态匹配 |
| `fsnotify` 退出 `Drop`/join 抖动（Backlog P2）与 `notify = "8"` 依赖 | `openspec/backlog.md`、`Cargo.toml:141`、`crates/codegen/pager-render/Cargo.toml:86` | `crates/codegen/fsnotify` 已在 v3 删除；`grow-runtime` 使用 `WatchedDiskFingerprint` + `CancellationToken`（无 OS watcher 线程 `join`）；`notify` crate 在全仓源码 0 使用 | 移除 `Cargo.toml` 与 `pager-render/Cargo.toml` 中未使用的 `notify` 依赖，核销 backlog 条目 |
| `measure-acp-gateway-backlog` 活跃 change | `openspec/changes/measure-acp-gateway-backlog/` | 目标 crate `acp-transport` 已随 v3 移除 ACP 进程网关而彻底删除 | 移除失效的未启动 v2 change 目录 |

## Architectural Design

1. **纯函数化 `agent` 预设查找**：
   - 取消进程级 `static TOOLSET_PRESETS: OnceLock<Mutex<HashMap<String, RegisteredPreset>>>`；
   - `preset_names()` 直接返回内置公开预设的静态有序名称列表（如 `["concise", "default", "explore", "grow-computer", "hashline"]`，严格保持原有公开可见性与顺序，继续排除仅内部使用的 `"workspace"` 等内部项或按原有 `Public` 集合精确输出）；
   - `toolset_for_preset(name)` 直接通过 `match name` 构造对应 `Toolset`，零全局锁、零堆哈希表初始化开销。
2. **依赖图瘦身**：
   - 删除 `pager-render/Cargo.toml` 的可选 `notify` 依赖及根 `Cargo.toml` `[workspace.dependencies]` 中的 `notify = "8"`，使 `Cargo.lock` 彻底剥离 `notify` / `fsevent-sys` / `inotify` / `kqueue` 传递依赖树，从编译产物层面杜绝任何原生文件监听器被误引入的可能。
