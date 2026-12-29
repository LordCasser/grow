# Proposal: Harden Runtime Hygiene and Workspace Clippy Guardrails

## Summary

围绕 Grow v3.1.1 工作区工程护栏与内部运行时卫生开展最小、非侵入式加固，消除阻塞全工作区 Clippy 检查的语法错误，纳入高价值并发/内存护栏，清除工具结果缓存中的大体积 Base64 图像冗余副本，并为 Pager 的 `MOUSE_CAPTURE_ENABLED` 全局状态补齐线程局部测试隔离原语。

## Scope

1. **Workspace Clippy 护栏与 `worktree.rs` 编译修复**：
   - 扫描全部 36 个 workspace crate（`--all-targets`）的 `clippy::await_holding_lock` 与 `clippy::large_enum_variant` 现状。
   - 修复 `crates/grow-runtime/src/worktree.rs` 中阻断全工作区 `cargo clippy` 编译的默认 deny 错误（`clippy::never_loop`）。
   - 在根目录 `Cargo.toml` `[workspace.lints.clippy]` 显式启用 `await_holding_lock = "warn"`（记录 6 处位于 Wave 1 并行修改文件 `controller.rs` 与 `e2e_runtime.rs` 的待合并修复点，合入后可直接提升为 `"deny"`）与 `large_enum_variant = "warn"`。
2. **`crates/grow-runtime/src/tools.rs` 缓存卫生与 `AgentBuilder` 审计**：
   - 在写入 `LiveToolGateState::call_io_cache` 前剥离原生 `ReadFileOutput::{ImageContent, FileContent.extracted_images}` 与 MCP 返回结果中的原始 Base64 图像数据，同时保持 `ToolOutput` 的 `serde` 结构与返回给 Solaris 的 `result_json` / `val` 完整不变（不破坏 Pager 图像/Diff 渲染与模型多模态输入）。
   - 为 `call_io_cache` 增加基于估算字节数与最近保留窗口的有界 FIFO 淘汰，并提供 `take_call_output` / `take_call_io` 兼容辅助接口（保留 `get_call_io` 签名供 `controller.rs` 复用）。
   - 审计 `build_session_toolset` 对 `AgentBuilder` / `agent::Agent` 的薄封装，确认 `AgentBuilder` 是内置工具注册、参数合并、`gate_background_bash_without_lifecycle` 与 `.gitignore`/工作树根注入的单一权威，不复制其逻辑，并在代码中明确记录该边界。
3. **`MOUSE_CAPTURE_ENABLED` 线程局部测试隔离（`crates/codegen/pager/src/app/mod.rs`）**：
   - 仿照 `MINIMAL_MODE_ACTIVE_TEST`，为 `MOUSE_CAPTURE_ENABLED` 增加 `#[cfg(test)] thread_local!` 隔离与 `mouse_capture_enabled()` / `set_mouse_capture_enabled(bool)` / `clear_mouse_capture_enabled_for_test()` 辅助接口，同时保持生产路径（`init_terminal`、`bounded_teardown` 跨线程 `emit_terminal_teardown_sequences`、panic/signal hook）继续直接使用进程级 `AtomicBool`，并保留 `MOUSE_CAPTURE_ENABLED` 兼容符号以避免与并行 Wave 1 对 `dispatch/` 的改动冲突。

## Non-Goals

- 不修改 Wave 1 并行分支拥有的文件：`crates/grow-runtime/src/controller.rs`、`crates/grow-runtime/src/events.rs`、`crates/grow-runtime/tests/e2e_runtime.rs`、`crates/codegen/pager/src/headless.rs`、`crates/codegen/pager/src/app/root/{mod.rs,event_loop.rs,effects/mod.rs,dispatch/*}`、`crates/codegen/pager/src/app/{runtime_handler.rs,session/mod.rs,agent_view/*}`。
- 不删除或拆分 `crates/codegen/agent`，不在 `grow-runtime` 中复制 `AgentBuilder` 的工具注册与发现逻辑。
- 不顺带清理与本提案无关的历史 Clippy 警告（如 `unused_dependencies`、`result_large_err`、`disallowed_methods`）。

## Why `skip_specs: true`

本次变更仅涉及编译期 Clippy 护栏配置、内部缓存数据瘦身与淘汰策略、审计结论留档及测试线程隔离原语；不改变任何对外用户可见行为、Solaris 工具回执协议、Pager 渲染契约或 OpenSpec 规范要求。
