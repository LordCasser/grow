# solaris-runtime-host Specification

## Purpose
定义 `crates/grow-runtime` 装配 Solaris Agent SDK 的宿主运行时契约，覆盖流式中断部分输出的只读回放、模型错误策略与上游诊断透传、MCP 工具发现模式及 WatchStream 队列边界。

## Requirements

### Requirement: Display-only cancelled-turn partial output replay

`grow-runtime` SHALL upgrade to `solaris-agent` `>= 1.5.0` and project persisted `TurnRecord.partialOutput` (`TurnPartialOutput` anchored by `afterMessageIndex`) during both live `Session` history pagination (`read_messages_page`) and lock-free `SessionInspector` transcript inspection (`inspect_session_transcript_via_server`), interleaving cancelled partial `reasoning` and `text` blocks at their exact causal position without writing synthetic `StoredMessage` records or polluting future LLM projections, enforcing `max_bytes` page budgets after interleaving while keeping real `StoredMessage` pagination cursors monotonic, surfacing an explicit truncation marker when `TurnPartialOutput.truncated` is `true`, and projecting a `"Turn cancelled"` notice in Pager while excluding cancelled partial blocks from `/copy`.

#### Scenario: Resuming or paging a session replays partial output from a cancelled turn

- **WHEN** an active streaming turn emits visible reasoning or text bytes, is cancelled before completion, and the session is subsequently resumed, switched back to, or inspected offline
- **THEN** `grow-runtime` reads `TurnRecord.partialOutput` from Solaris `turns()`, interleaves a display-only partial assistant transcript entry immediately after `afterMessageIndex` (or at the start of the conversation when `afterMessageIndex` is `null`), enforces `max_bytes` pagination budgets and empty-conversation `Before`/`After` cursor termination cleanly, renders a `"Turn cancelled"` notice without polluting `/copy`, and excludes that partial output from subsequent model request projections and token compaction views.

### Requirement: Host ModelErrorPolicy overflow recovery, KV-stable MCP discovery, and bounded multi-agent watch queues

`grow-runtime` SHALL configure `AgentServerOptions` with a synchronous, lock-free `ModelErrorPolicy` (triggering `ModelErrorDecision::CompactAndRetry` on recoverable vendor-specific context-limit errors when compaction is available and surfacing turn-isolated in-memory `UpstreamRawError.request_id` diagnostics on model-originated failures without cross-turn or sideband leakage), SHALL set `ToolDiscoveryMode::Always` on dynamic `mcp:*` tool pools whenever at least one MCP server is declared in configuration (`!cfg.mcp_servers.is_empty()`, including disk-disabled servers toggled per-session via `/mcp`) and refresh profile surfaces on empty/non-empty MCP hot-reload transitions so background or session-scoped MCP readiness never invalidates the Turn-1 prompt prefix KV cache or `implementationHash`, and SHALL configure bounded `WatchServerOptions` (`max_queue_items >= 4096`, `coalesce_deltas = true`) to absorb concurrent subagent event bursts without spurious `slow-observer` snapshot resets.

#### Scenario: Vendor-specific context overflow triggers in-place compaction and retry

- **WHEN** an upstream gateway returns an HTTP 400/413 context-length error with non-standard error codes on a `turn` request before emitting any streaming deltas and compaction has not yet run for that attempt
- **THEN** `grow-runtime`'s `ModelErrorPolicy` returns `ModelErrorDecision::CompactAndRetry` so Solaris compacts the conversation and retries the turn automatically.

#### Scenario: Declared MCP server preserves Turn-1 prompt prefix and session override compatibility

- **WHEN** `config.toml` declares one or more MCP servers (enabled on disk or enabled per-session via `OverrideScope::Session`) and the user submits Turn 1 before MCP `tools/list` finishes
- **THEN** the root profile mounts `search_tools` and `<deferred_tools>` guidance from Turn 1 via `ToolDiscoveryMode::Always`, keeping both the prompt prefix KV cache and `implementationHash` invariant across MCP connection readiness and `--resume`.
