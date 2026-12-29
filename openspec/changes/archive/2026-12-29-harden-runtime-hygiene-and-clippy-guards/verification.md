# Verification: Harden Runtime Hygiene and Workspace Clippy Guardrails

## 执行命令与结果

| 检查项 | 命令 | 结果 |
| --- | --- | --- |
| OpenSpec 严格校验 | `openspec validate --all --strict --no-interactive` | 通过（18 passed, 0 failed） |
| `grow-runtime` 全量单测 | `cargo test -p grow-runtime --lib` | 通过（142 passed, 0 failed） |
| `grow-runtime::tools` 定向回归 | `cargo test -p grow-runtime --lib tools::tests` | 通过（9 passed, 0 failed；含 `call_io_cache_strips_native_image_base64_while_preserving_tool_output_deserialization`、`call_io_cache_strips_mcp_image_base64_and_preserves_metadata`、`call_io_cache_enforces_byte_budget_and_take_helpers`） |
| `pager::app` 单测 | `cargo test -p pager --lib app::tests` | 通过（8 passed, 0 failed；含 `mouse_capture_enabled_is_thread_local_in_tests`） |
| `pager` 现有鼠标切换回归 | `cargo test -p pager --lib mouse_reporting_toggle` | 通过（2 passed, 0 failed） |
| `pager` MCP 图像红acted 渲染回归 | `cargo test -p pager --lib stream::tracker::tests::mcp_image_result_renders_redacted_use_tool_text` | 通过（1 passed, 0 failed） |
| 全工作区 Clippy 护栏校验 | `cargo clippy --workspace --all-targets` | 退出码 0（36 crates 全通过；`clippy::never_loop` 已清零；`clippy::large_enum_variant` 0 告警；`clippy::await_holding_lock` 仅命中已交由 `@event-reliability` 修复的 6 处并行文件告警：`controller.rs:850` 与 `e2e_runtime.rs:{863,1101,1294,1706,1928}`；本次修改的 `Cargo.toml`、`worktree.rs`、`tools.rs`、`app/mod.rs` 零新增告警） |

## 并行集成衔接清单（已完成）

1. 已合入 `@event-reliability` 对 `controller` 与 `e2e_runtime.rs` 6 处 `await_holding_lock` 的修复，并将根 `Cargo.toml` `[workspace.lints.clippy]` 中 `await_holding_lock` 升级为 `"deny"`；集成后 `cargo clippy --workspace --all-targets` 退出码 0（0 `await_holding_lock` 错误，0 `large_enum_variant` 告警）。
2. 已将以下 4 处全部切换为 `crate::app::mouse_capture_enabled()` / `set_mouse_capture_enabled(...)` / `clear_mouse_capture_enabled_for_test()`，收敛 `MOUSE_CAPTURE_ENABLED` 为私有静态量，并移除 `#[serial_test::serial(MOUSE_CAPTURE_ENABLED)]` 及 `app/mod.rs` 上的临时 `allow(dead_code)`：
   - `crates/codegen/pager/src/app/root/dispatch/settings/ui.rs`
   - `crates/codegen/pager/src/app/root/dispatch/tests/mod.rs`
   - `crates/codegen/pager/src/app/root/dispatch/tests/settings.rs`
   - `crates/codegen/pager/src/app/root/dispatch/tests/turn.rs`
3. 集成全量验证：`openspec validate --all --strict --no-interactive`（22/22）、`cargo clippy --workspace --all-targets`（exit 0，`await_holding_lock = "deny"`）、`cargo test -p grow-runtime --lib`（148/148）、`cargo test -p grow-runtime --test e2e_runtime`（36/36）、`cargo test -p pager --lib`（6650/6650，7 ignored）、`cargo test -p pager --test runtime_contract_e2e`（12/12 × 3 连续通过）、`cargo test -p pager --test settings_e2e`（236/236）、`cargo test -p pager-minimal`（107/107）、`cargo test -p cli --bin grow`（2/2）。
