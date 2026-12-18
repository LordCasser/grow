## MODIFIED Requirements

### Requirement: Terminal ownership ends after command group cleanup

On Unix, a command or subprocess process-group owner (including terminal commands and managed LSP subprocesses) SHALL finish signalling its still-owned process group and atomically disarm the shared `ProcessGroup` handle before reaping its leader, across explicit cancellation, timeout, global `ProcessScope` teardown, and normal leader completion. Neither the owner nor a concurrent `ProcessScope` supervisor that previously upgraded a `Weak<ProcessGroup>` reference SHALL issue a signal to a remembered PGID after disarming and leader reap. Non-blocking leader exit polling SHALL observe leader termination without consuming the kernel zombie entry prior to group cleanup and disarming. Explicit cancellation SHALL allow the existing TERM grace before final group KILL; leader exit alone SHALL NOT waive group cleanup. This guarantee covers members that remain in the command process group, not descendants that deliberately detach from it. Windows SHALL retain Job Object based tree cleanup with matching disarm synchronization.

#### Scenario: Leader exits before a TERM-ignoring descendant
- **WHEN** cancellation sends TERM and the leader exits while a same-group descendant ignores TERM
- **THEN** final group KILL and `ProcessGroup` disarm precede leader reap and the descendant does not survive command cleanup.

#### Scenario: Naturally completed leader leaves a same-group descendant
- **WHEN** non-blocking polling observes that the leader has exited while keeping its zombie entry un-reaped and a same-group descendant still holds output pipes or remains in the group
- **THEN** the group is terminated and disarmed before `wait` consumes the leader zombie, and command completion drains the closed output without abandoning the descendant or signalling a reaped PGID.

#### Scenario: Timeout leader exits during asynchronous cleanup
- **WHEN** timeout reports its existing terminal result and the leader exits before the next cleanup poll
- **THEN** the owner completes group cleanup and disarm before reaping that leader, preserving the timeout result.

#### Scenario: Concurrent global scope teardown interleaves with owner leader reap
- **WHEN** `ProcessScope::kill_all` upgrades a `Weak<ProcessGroup>` reference concurrently while the group owner finishes group cleanup, disarms the `ProcessGroup`, and reaps the leader PID
- **THEN** synchronization inside `ProcessGroup` guarantees any `killpg` from `ProcessScope` either completes strictly before `disarm` returns (prior to leader reap) or observes the disarmed state and emits zero OS signals after leader reap.
