# Verification: `sync-process-group-disarm-before-reap`

## 验证概览

1. **`ProcessGroup` 持锁状态机与解除武装协议（`crates/codegen/tty-utils`）**：
   - Unix `ProcessGroup` 以 `std::sync::Mutex<UnixGroupState>`（`Unattached | Active(ProcessGroupId) | Disarmed`）保护信号发送与状态跃迁，持锁执行 `killpg` 并在收到 `ESRCH` 或调用 `disarm()` / `kill_and_disarm()` 时原子跃迁至 `Disarmed`；Windows `JobObject` 同步维护 `disarmed` 互斥状态。
   - `ProcessScope::reap_groups` 与 `live_count` 跳过已 `is_disarmed()` 的进程组，且在 `HANGUP_GRACE` 轮询期间一旦全部进程组均已 `Disarmed` 立即提前结束等待。
   - 新增 Unix `tty_utils::peek_child_exited_nowait(pid)`（基于 `libc::waitid(P_PID, pid, ..., WEXITED | WNOHANG | WNOWAIT)`），在不消费僵尸态组长进程（从而保留内核 PID/PGID 占位）的前提下探测退出事件，兼容 Linux 与 macOS。

2. **终端与 LSP 拥有者“清组 → `disarm()` → `wait()`”全路径闭合（`crates/codegen/tools`）**：
   - `crates/codegen/tools/src/computer/local/terminal.rs`：`try_wait_and_finish_group` 先通过 `peek_child_exited_nowait` 观察组长退出、完成进程组清理并 `disarm()` 后再调用 `child.try_wait()` 消费组长；所有强杀路径（`send_sigkill_to_group`、`kill_foreground_commands`、`suspend_owned_commands`、`graceful_kill_and_wait`）均在 `child.wait()` 前完成 `kill_and_disarm()`。
   - `crates/codegen/tools/src/implementations/lsp/client.rs`：`reap_children` 在 `child.wait()` 前执行 `group.kill_and_disarm()`，`abort_transport` 在 `c.kill()` 后补齐 `c.wait()` 防止残留僵尸进程；`lsp/tests.rs::scope_reaps_enrolled_language_server_child` 在全 Unix 平台启用 `peek_child_exited_nowait` 强断言。

## 测试执行记录

- `cargo test -p tty-utils`：32 个单元测试 + 2 个文档测试全部通过（含双线程 `Barrier` 确定性交错测试 `upgraded_supervisor_arc_emits_zero_signals_after_owner_disarm_and_reap`、`owner_disarm_waits_for_in_flight_supervisor_signal_before_reap` 与 `peek_child_exited_nowait_keeps_zombie_unreaped_until_wait`）。
- `cargo test -p tools --lib computer::local::terminal::tests`：57 个非忽略终端测试全部通过（含 `command_cleanup_finishes_term_ignoring_descendants_before_leader_reap`、`background_child_is_reaped_via_process_scope`、`reaped_background_child_leaves_scope_empty`）。
- `cargo test -p tools --lib implementations::lsp::tests::scope_reaps_enrolled_language_server_child` 与 `drop_reaps_server_child_without_shutdown`：全部通过。
