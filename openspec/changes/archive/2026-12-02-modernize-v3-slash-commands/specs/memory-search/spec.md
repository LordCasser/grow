## REMOVED Requirements

### Requirement: Scoped memory storage
**Reason**: Cross-session Markdown and vector memory is retired from Grow v3 and not planned in the foreseeable roadmap.
**Migration**: Remove `crates/codegen/memory` and all workspace memory storage references.

### Requirement: Search degradation
**Reason**: Cross-session memory retrieval is retired from Grow v3.
**Migration**: Remove `memory_search` and `memory_get` tool implementations and registrations.

### Requirement: Bounded ranked search
**Reason**: Cross-session memory retrieval is retired from Grow v3.
**Migration**: Remove ranked hybrid memory search crate and tests.

### Requirement: Memory flush retains bounded completed tool evidence
**Reason**: Memory flush sidebands are retired from Grow v3.
**Migration**: Remove `flush_memory` / `dream_memory` sideband pathways.

### Requirement: Native vector dispatch rejects inconsistent state
**Reason**: Vendored memory vector backend is retired with `crates/codegen/memory`.
**Migration**: Remove `crates/codegen/memory`.

### Requirement: Native vector metadata names follow virtual table ownership
**Reason**: Vendored memory vector backend is retired with `crates/codegen/memory`.
**Migration**: Remove `crates/codegen/memory`.

### Requirement: Native float vector errors have initialized ownership
**Reason**: Vendored memory vector backend is retired with `crates/codegen/memory`.
**Migration**: Remove `crates/codegen/memory`.

### Requirement: Idle memory flush waits for inactivity and checkpoints only success
**Reason**: Automatic idle memory flush is retired from Grow v3.
**Migration**: Remove memory flush configuration and runtime hooks.

### Requirement: Explicit memory flush models resolve their complete transport
**Reason**: Memory flush sidebands are retired from Grow v3.
**Migration**: Remove flush model config and sideband handlers.

### Requirement: Runtime-disabled memory does not admit flush work
**Reason**: Runtime memory toggle and flush admission are retired from Grow v3.
**Migration**: Remove `memory_enabled` / `GROW_MEMORY` / `--experimental-memory`.

### Requirement: Manual memory flush admission is independent of foreground turns
**Reason**: `/flush` and `grow/memory/flush` are retired from Grow v3.
**Migration**: Remove manual memory flush command dispatch.

### Requirement: Memory daily-log writes report actual persistence
**Reason**: Daily-log memory persistence is retired from Grow v3.
**Migration**: Remove memory daily-log writers and session-end memory hooks.
