## Context

在 Unix 上，子进程通过 `setpgid(0, 0)` 成为自身进程组组长（`pgid == leader_pid`）。只要组长进程尚未被父进程 `waitpid`（即即便组长已退出但仍处于 zombie 态），操作系统内核就不会将该 `pid` / `pgid` 回收再分配给新进程组；一旦父进程调用 `wait()` / `try_wait()` 成功回收组长，该数值 ID 立即回到内核可分配池。

此前 `2026-11-04-finish-command-groups-before-leader-reap` 修正了单拥有者内部“先杀组、后 `wait`”的顺序，但在审查中发现跨线程交错缺口（记录于 `openspec/backlog.md`）：
1. `ProcessScope` 全局注册表保存 `Vec<Weak<ProcessGroup>>`。
2. `reap_groups` 从全局列表中 `Weak::upgrade()` 得到局部强引用 `Vec<Arc<ProcessGroup>>`，随后在无锁状态下依次执行 `SIGHUP` -> `100ms` 宽限 -> `SIGTERM` -> `200ms` 宽限 -> `SIGKILL`。
3. 在这 `300ms` 窗口（或任意线程调度抢占窗口）内，拥有者线程可能正好观察到命令结束、丢弃自己的 `Arc<ProcessGroup>` 并调用 `child.wait()` 回收组长——由于 `reap_groups` 手里仍握着升级出来的强引用 `Arc<ProcessGroup>`，`ProcessGroup` 并未销毁，其内部裸 `pgid: ProcessGroupId` 仍会被后续的 `SIGTERM` / `SIGKILL` 直接传给 `killpg`！
4. 此外，`LspClient`（`crates/codegen/tools/src/implementations/lsp/client.rs`）同样向 `ProcessScope::global()` 注册了 `Arc<ProcessGroup>`，其关闭与 `wait` 路径必须遵守同一 pre-reap disarm 不变量。

## Architectural Design

### 1. 将生命周期权威内聚至 `ProcessGroup` 内部互斥状态（奥卡姆剃刀）

不引入跨 crate 的全局进程表锁或复杂租约协议，直接在唯一代表进程组身份的实体 `ProcessGroup` 内维护受同步 `parking_lot::Mutex`（或 `std::sync::Mutex`）保护的目标状态：

- **Unix 内部状态**：
  - `enum GroupState { Active(ProcessGroupId), Disarmed }`
  - `hangup(&self)` / `terminate(&self)` / `kill(&self)`：获取锁；若为 `Active(pgid)`，**在持锁期间**发起 `kill_process_group(pgid, sig)`；若进程组已不存在（`ESRCH`），可原位转为 `Disarmed`；若已为 `Disarmed`，直接返回 `Ok(())`，绝不发起系统调用。
  - `disarm(&self)`：获取锁并将状态置为 `Disarmed`（幂等）。
  - `kill_and_disarm(&self) -> io::Result<()>`：获取锁；若为 `Active(pgid)`，发出 `SIGKILL` 后立即在同一临界区内转换为 `Disarmed`。
- **Windows 内部状态**：
  - 将 `JobHandle` 置于同一互斥状态 `Option<JobHandle>` 下：`terminate()` / `kill()` 在 `Some(ref job)` 时执行 `TerminateJobObject`；`disarm()` 在确认无需再经全局 supervisor 干预或完成终止后安全释放/封存句柄状态，保持跨平台接口完全一致。

### 2. 严格因果序证明（Happens-Before）

设拥有者线程执行序列为：
1. （如需清组）完成组终止信号；
2. 调用 `group.disarm()`（获取并释放 `ProcessGroup` 互斥锁 $M$）；
3. 调用 `child.wait()` / `child.try_wait()`（触发内核 `waitpid` 释放 PID）。

对任意并发运行的 `ProcessScope::reap_groups` 线程：
- 若 `reap_groups` 在步骤 2 **之前**获得锁 $M$：由于 `killpg` 在持锁期间完成，信号必然在步骤 2 返回前送达内核，从而严格发生在步骤 3 `waitpid` 之前，此时组长 PID 尚未被回收，内核保证 PGID 绝无复用可能；
- 若 `reap_groups` 在步骤 2 **之后**获得锁 $M$：此时状态已为 `Disarmed`，`hangup`/`terminate`/`kill` 均为纯内存空操作，零 `killpg` 调用；
- `ProcessScope::prune` / `reap_groups` 同时可利用 `group.is_disarmed()` 跳过已解武条目的 `100ms + 200ms` 无谓睡眠等待，消除退出尾部的无效延迟！

### 3. 调用方闭合边界

- **`LocalTerminalBackend`（`crates/codegen/tools/src/computer/local/terminal.rs`）**：
  - 梳理所有持有 `Child` 与 `Option<Arc<ProcessGroup>>` 的结构体（前台运行句柄、后台运行命令条目、超时清理与退出回收辅助函数）；
  - 注意：`try_wait()` 一旦返回 `Ok(Some(status))` 同样会立即在内核中 reap 组长 zombie！因此对于启用了独立进程组的受管子进程，若需在不回收组长的前提下探测或收尾，或一旦准备调用 `wait()` / `try_wait()`，必须确保：
    - 取消 / 超时 / 强杀路径：先完成组终止序列并 `kill_and_disarm()`，再 `wait()` 回收组长；
    - 后台/前台自然退出轮询路径：注意 `try_wait()` 本身即执行 `waitpid(WNOHANG)`——若直接裸调 `try_wait()`，组长退出瞬间就会在清组前被 reap！因此应核查并在 Unix 上优先通过非回收探测（如 `kill(leader_pid, 0)` / 管道 EOF / 或在回收前无条件对同组残留成员执行组终止并 `disarm`？不：若子进程仍在正常运行时不能误杀它，只有确认进程组任务结束或显式终止时才杀组；而对于自然运行中的 `try_wait`，若组长退出而同组后代仍存活，或者组长退出瞬间，`try_wait` 返回 `Some(status)` 后组长已被内核 reap——必须在架构上审视：`waitid(P_PID, pid, WEXITED | WNOWAIT)`！）。
  - **关键根源洞察（`WNOWAIT` 零回收探测）**：
    - 在 Unix（Linux & macOS 均完整支持 POSIX `waitid(P_PID, pid, &info, WEXITED | WNOHANG | WNOWAIT)`）上，`std::process::Child::try_wait()` 会直接消费 zombie 状态并释放 PID，导致任何“先 `try_wait()` 发现退出、再 `killpg` 清残留同组后代”的代码在 `try_wait()` 返回与 `killpg` 之间都存在真实 PID 释放窗口！
    - 使用 `tty_utils` 封装的 POSIX `peek_child_exited_nowait(pid)`（基于 `libc::waitid(..., WEXITED | WNOHANG | WNOWAIT)`）：当探测到组长已进入可回收终态时，组长 zombie **仍保留在内核中**（PID/PGID 100% 被内核钉住不可复用），此时安全执行同组残留清理 + `group.disarm()`，最后调用一次 `child.wait()` 正式消费退出码并释放 PID！这一设计从操作系统内核原语层面彻底消灭了自然完成路径与并发 `kill_all` 路径的全部 PID/PGID 复用窗口。
- **`LspClient`（`crates/codegen/tools/src/implementations/lsp/client.rs`）**：
  - 在 LSP 子进程关闭/回收路径调用 `child.wait()` / `kill()` 前统一执行 `group.kill_and_disarm()`（或 `peek_child_exited_nowait` + `disarm` + `wait`），确保无遗漏消费者。

## Risks & Trade-offs

- **跨平台 `waitid(WNOWAIT)` 可用性**：macOS 与 Linux（glibc / musl）均支持 `libc::waitid` 的 `WEXITED | WNOHANG | WNOWAIT`；需在 `tty-utils` 单元测试中直接验证 macOS/Linux 下 `peek_child_exited_nowait` 返回退出态后 `child.wait()` 仍能无损读取真实 `ExitStatus`。Windows 走 Job Object 句柄内核引用计数，不受 Unix PID 复用影响，仅需对齐 `disarm()` 锁语义。
- **`reap_groups` 退出耗时**：在 `reap_groups` 每阶段等待前过滤 `!g.is_disarmed()`，当所有已升级组在 `SIGHUP`/`SIGTERM` 后已被各自拥有者回收解武时立即结束睡眠，既根除竞态又缩短退出延迟。
