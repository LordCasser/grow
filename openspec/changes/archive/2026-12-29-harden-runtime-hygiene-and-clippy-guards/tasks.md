# Tasks

- [x] 审计全工作区 `clippy::await_holding_lock` 与 `clippy::large_enum_variant`，将并行分支文件（`controller.rs`、`e2e_runtime.rs`）的 6 处问题准确通告对应负责人
- [x] 修复 `crates/grow-runtime/src/worktree.rs` 中阻断全工作区 Clippy 的 `clippy::never_loop` 错误，并在根目录 `Cargo.toml` `[workspace.lints.clippy]` 启用 `await_holding_lock = "warn"`（注明合入后升级 `"deny"`）与 `large_enum_variant = "warn"`
- [x] 在 `crates/grow-runtime/src/tools.rs` 为原生与 MCP 工具输出接入零 Base64 缓存投影、字节/条目有界 FIFO 淘汰及 `take_call_output` / `take_call_io` 辅助接口，补充单元回归测试，并记录 `build_session_toolset` 保留 `AgentBuilder` 单一权威的审计注释
- [x] 在 `crates/codegen/pager/src/app/mod.rs` 为 `MOUSE_CAPTURE_ENABLED` 实现 `#[cfg(test)] thread_local!` 隔离与 `mouse_capture_enabled` / `set_mouse_capture_enabled` / `clear_mouse_capture_enabled_for_test` 辅助函数，补充跨线程隔离单元测试
- [x] 集成阶段完成：在根 `Cargo.toml` 将 `await_holding_lock` 升级为 `"deny"`，将 `dispatch/settings/ui.rs` 及 `dispatch/tests/{mod.rs,settings.rs,turn.rs}` 4 处切换为线程局部隔离辅助函数，收敛 `MOUSE_CAPTURE_ENABLED` 为私有静态量并移除 `#[serial(MOUSE_CAPTURE_ENABLED)]` 与临时 `allow(dead_code)`
- [x] 运行全工作区集成验证（`cargo clippy --workspace --all-targets`、`cargo test -p grow-runtime`、`cargo test -p pager --lib`、`cargo test -p pager --test runtime_contract_e2e`、`cargo test -p pager --test settings_e2e`、`cargo test -p pager-minimal`、`cargo test -p cli --bin grow` 及 `openspec validate --all --strict --no-interactive`），记录 `verification.md`
