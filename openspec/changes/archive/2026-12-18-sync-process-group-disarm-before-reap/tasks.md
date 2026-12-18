## 1. `tty-utils` 进程组同步原语与内核零回收探测

- [x] 1.1 在 `crates/codegen/tty-utils/src/process_scope.rs` 为 `ProcessGroup` 引入内部互斥状态（`Active` / `Disarmed`），实现持锁信号发送、`disarm()`、`kill_and_disarm()` 与 `is_disarmed()`，并在 `reap_groups` 各阶段跳过已 `Disarmed` 条目避免无谓宽限睡眠。
- [x] 1.2 在 `crates/codegen/tty-utils` 提供 Unix `waitid(..., WEXITED | WNOHANG | WNOWAIT)` 零回收退出探测辅助函数，确保探测到组长退出时不提前释放内核 PID/PGID，后续 `Child::wait()` 仍可无损取得真实 `ExitStatus`。

## 2. 终端与 LSP 拥有者回收路径闭合及验证

- [x] 2.1 更新 `crates/codegen/tools/src/computer/local/terminal.rs` 与 `crates/codegen/tools/src/implementations/lsp/client.rs` 的全部子进程轮询、完成、超时与强杀路径，强制遵守“清组 → `disarm()` → `wait()` 消费组长”的严格先后序。
- [x] 2.2 新增确定性多线程交错回归测试（模拟 `reap_groups` 已完成 `Weak::upgrade` 后拥有者执行 `disarm` + `wait`，断言底层信号钩子零误发）及 `WNOWAIT` 后代清理测试，运行 `cargo test -p tty-utils -p tools` 验证通过后更新 `openspec/backlog.md`。
