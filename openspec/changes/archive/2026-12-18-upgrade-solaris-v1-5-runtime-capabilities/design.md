## Context

Solaris Agent SDK `v1.4.0` 与 `v1.5.0` 在不改变 `SESSION_SCHEMA_VERSION = 7` 的前提下补齐了三块核心运行时原语：
1. `TurnPartialOutput`（`text`、`blocks: Vec<PartialOutputBlock>`、`requestRef`、`attempt`、`afterMessageIndex: Option<u64>`、`truncated`）：仅在活跃 `Sampling` 轮次收到至少 1 字节可见 `text` 或 `reasoning` 后被取消时持久化于 `conv:<cid>:turn:<turnId>.partialOutput`。
2. `ModelErrorPolicy::Custom` 与正交内存态 `UpstreamRawError`（`http_status`、`retry_after`、`request_id`、`body`、`json`）：在所有锁外同步裁决 `Default | Retry | CompactAndRetry | Fail`。
3. `ToolPoolConfig::with_discovery(ToolDiscoveryMode::Always)` 与 `WatchServerOptions`。

## Goals / Non-Goals

- **Goals**:
  - 零影子存储、零额外写 I/O 实现流式中断后的主会话与子代理历史回放（同时支持在线分页加载、离线 `SessionInspector` 导出/检索、以及 `--resume` 恢复）。
  - 在配置声明了 MCP Server 时保持 Turn 1、会话级 `/mcp` 启用覆盖与 `--resume` 之间的工具前缀及 `implementationHash` 稳定，避免击穿云端 KV Cache。
  - 利用 `ModelErrorPolicy` 捕获第三方兼容网关的非标准上下文溢出并原地压缩重试，同时严格按 `(conversation_id, turn_id)` / `(conversation_id, request_ref)` 隔离暴露上游 `request_id` 排障标识。
  - 提升多子代理高并发事件流下的 `WatchStream` 抗突发容量。
- **Non-Goals**:
  - 不将 `partialOutput` 写入 Solaris `StoredMessage` 或暴露给任何模型上下文、Token 估算、上下文压缩与 `/copy` 剪贴板动作。
  - 不改变完全未配置 MCP Server（`cfg.mcp_servers.is_empty()`）时的 `ToolDiscoveryMode::Auto` 行为。

## Decisions

### 1. 基于 `afterMessageIndex` 的只读流式中断分页归并与 UI 语义对齐

- **机制**：`IndexedHistoryReader` 新增 `turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>>`，分别委托 `Session::turns(Some(cid))` 与 `SessionInspector::turns(Some(cid), None)`。
- **锚点排序、预算裁剪与空会话游标契约**：
  - 提取 `status == "cancelled"` 且含合法 `partialOutput`（`TurnPartialOutput::from_json`）的轮次记录；若 `po.truncated == true`，在末尾块追加显式截断提示 `"\n\n… [partial output truncated]"`。
  - 合成回放消息标记 `role = "assistant"` 且 `synthetic = true`，`index` 继承锚点物理序号（`after_message_index.unwrap_or(0)`）。
  - 当会话尚无任何非工具 `StoredMessage`（`non_tool.is_empty()`）但存在取消轮次 `partialOutput` 时，严格遵循分页方向契约：`Before { before_index: 0, .. }` 与 `After { .. }` 返回空切片（`has_older = false` / `has_newer = false`），杜绝向上无限滚动死循环；`Latest` 与 `Around` 正常应用 `limit` 与 `max_bytes` 裁剪。
  - 当 `non_tool` 非空时，**先**将窗口内的 `partials` 按 `afterMessageIndex` 插入已水合消息序列，**再**统一执行 `trim_window_for_budget`（防止高达 `96 KiB` 的 `partialOutput` 击穿 `max_bytes` 预算），并仅从裁剪后保留的真实消息（`!(m.role == "assistant" && m.synthetic)`）提取 `oldest_index` / `newest_index` 游标。
  - Pager `TranscriptProjection::from_messages` 对 `synthetic == true` 的已取消部分助手消息追加 `ProjectedUpdate::TurnCompleted { stop_reason: "cancelled", .. }`，将对应 `AgentMessageBlock` 标记为 `partial_cancelled` 并渲染 `"Turn cancelled"` 提示行，同时在 `assistant_message_text`（`/copy`）中自动跳过未完成的取消残片。

### 2. 无锁 `ModelErrorPolicy` 与严格 Turn/Request 作用域隔离的 `request_id` 诊断

- **上下文溢出兜底压缩**：仅在 `ctx.default_decision` 未触发 `CompactAndRetry`、且 `ctx.purpose == ModelErrorPurpose::Turn && ctx.compaction_available && !ctx.overflow_compacted && !ctx.had_delta` 时，检查 `ctx.error`（含 `upstream_code()`、`upstream_message()` 与 `raw.body`）是否命中第三方网关非标准上下文溢出特征（HTTP 400/413），命中则返回 `ModelErrorDecision::CompactAndRetry`。
- **双键严格隔离诊断缓存**：
  - `attempt_retry` 事件携带 `requestRef`，通过有界表 `error_diags_by_request: IndexMap<(String, String), CachedModelErrorDiag>`（键为 `(conversation_id, request_ref)`）精确匹配；
  - `turn_failed` 事件不携带 `requestRef` 但携带 `turnId`，通过有界表 `turn_error_diags: IndexMap<(String, String), CachedModelErrorDiag>`（键为 `(conversation_id, turn_id)`）记录——**仅当** `ctx.purpose == ModelErrorPurpose::Turn` 时写入（彻底隔离 `Probe` / `Compaction` 旁路请求错误），在 `turn_started`、`turn_completed`、`turn_cancelled` 时调用 `clear_turn_error_diag` 主动清理，并在 `turn_failed` 中排除本地配额/步数上限错误码（`turn-step-limit`、`turn-model-limit`、`turn-tool-limit`、`turn-duration-exceeded`），彻底根除跨轮次和旁路 `request_id` 串味。

### 3. 基于 `!cfg.mcp_servers.is_empty()` 的 `ToolDiscoveryMode::Always` 与热重载同步

- **前缀与 `implementationHash` 稳定性**：只要 `config.toml` 声明了至少一个 MCP Server（`!cfg.mcp_servers.is_empty()`，无论磁盘初始 `enabled` 为何），动态 `mcp:*` `ToolPoolConfig` 统一启用 `.with_discovery(ToolDiscoveryMode::Always)`；这样用户在会话内通过 `/mcp`（`OverrideScope::Session`）临时开启磁盘禁用态 MCP Server 或执行 `--resume` 时，Turn 1 KV Cache 前缀与 Solaris `implementationHash` 均保持恒定。完全未配置 MCP Server 时仍保持 `ToolDiscoveryMode::Auto`。
- **配置热重载联动**：`reconcile_from_disk_with_hint` 检测 `prev_cfg.mcp_servers.is_empty() != next_cfg.mcp_servers.is_empty()` 跨越时，自动触发 `UpdateSurfacePatch::with_profiles` 同步 `ToolDiscoveryMode`。
- **观察者队列容量**：`AgentServerOptions::with_watch` 设为 `WatchServerOptions::new().with_max_queue_items(4096).with_max_queue_bytes(8 * 1024 * 1024).with_coalesce_deltas(true)`。
