## Why

`crates/codegen/tty-utils/src/process_scope.rs` 当前仅依赖 `Weak<ProcessGroup>` 表达命令组所有权（预期“调用方先丢弃 `Arc<ProcessGroup>` 再执行 `wait()`，即可阻止后续信号发送”），但全局 `ProcessScope::kill_all` / `reap_groups` 在锁外调用 `Weak::upgrade()` 后到实际执行 `killpg(-pgid, SIGKILL)` 之间与拥有者线程的 `child.wait()` / `try_wait()` 没有任何互斥同步。一旦线程 A（全局清理）已完成 `Weak -> Arc` 升级并被抢占，线程 B（`LocalTerminalBackend` 或 `LspClient`）丢弃自身 `Arc` 并完成 `waitpid` 回收组长 PID，内核即可将该 PID/PGID 分配给全新无关进程，随后线程 A 恢复执行便会向已复用的 PGID 误发 `SIGHUP`/`SIGTERM`/`SIGKILL`（经典 TOCTOU 身份复用竞态）。

## What Changes

- 将进程组信号有效性与组长回收（leader reap）的同步权威收敛到 `tty_utils::ProcessGroup` 内部状态机（受互斥锁保护的 `Active` / `Disarmed` 目标态），提供幂等的 `ProcessGroup::disarm(&self)` 与 `ProcessGroup::kill_and_disarm(&self)` 原语。
- 保证 `ProcessGroup::hangup`、`terminate`、`kill` 与 `disarm` 在同一互斥锁内串行执行：信号系统调用仅在 `Active` 状态下持锁发出；一旦 `disarm()` 返回，任何已提前通过 `Weak::upgrade()` 拿到 `Arc<ProcessGroup>` 的并发线程在获取该锁后均确定性观察到 `Disarmed` 并零系统调用返回。
- 统一收口所有 `ProcessGroup` 拥有者（`crates/codegen/tools/src/computer/local/terminal.rs` 的前台完成/取消/超时/轮询回收路径，以及 `crates/codegen/tools/src/implementations/lsp/client.rs` 的 LSP 子进程退出/关闭回收路径），强制在调用 `wait()` / `try_wait()` 回收组长 PID **之前**完成组信号清理与 `disarm()`。
- 增加确定性双线程栅栏测试，验证 `reap_groups` 已完成 `Weak::upgrade()` 后若拥有者先完成 `disarm()` 与 leader reap，滞后的全局清理绝不触发底层 `killpg`；验证通过后从 `openspec/backlog.md` 移除对应条目。

## Impact

- 影响 `crates/codegen/tty-utils`、`crates/codegen/tools`（本地终端与 LSP 客户端进程生命周期）、`openspec/specs/tool-authorization/spec.md` 与 `openspec/backlog.md`。
- 不改变外部 CLI 参数、工具 JSON Schema 或持久会话格式；不引入后台轮询线程或平台兼容垫片。
