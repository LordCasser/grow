## 1. Solaris SDK v1.5.0 依赖升级与基础适配

- [x] 1.1 将根 `Cargo.toml` 中的 `solaris-agent` 升级至 `"1.5.0"`（保留 `default-features = false, features = ["rustls-no-provider"]`），同步更新 `Cargo.lock` 并确认全工作区编译通过。
- [x] 1.2 在 `crates/grow-runtime/src/controller.rs` 为 `AgentServerOptions` 配置 `WatchServerOptions`（`max_queue_items = 4096`、`max_queue_bytes = 8 MiB`、`coalesce_deltas = true`），并在声明了任意 MCP Server（`!cfg.mcp_servers.is_empty()`）时启用 `ToolDiscoveryMode::Always` 及空/非空热重载 Profile 同步。

## 2. `TurnRecord.partialOutput` 流式中断历史回放与 `ModelErrorPolicy` 落地

- [x] 2.1 在 `crates/grow-runtime/src/controller.rs` 与 `crates/codegen/pager/src/{transcript_projection.rs,scrollback/blocks/agent.rs}` 中接入 `TurnPartialOutput`：按 `afterMessageIndex` 原地归并只读 `reasoning` / `text` 消息，在归并后执行 `max_bytes` 预算裁剪并保持真实消息游标单调，处理空会话 `Before(0)`/`After` 终止边界与 `truncated` 截断标记，回放 `"Turn cancelled"` 状态行且将未完成残片排除出 `/copy`。
- [x] 2.2 在 `crates/grow-runtime/src/{tools.rs,controller.rs}` 挂载 `ModelErrorPolicy::custom`，支持第三方网关非标准上下文溢出 `CompactAndRetry`、永久鉴权/配额错误 `Fail` 快速止损，以及按 `(conversation_id, request_ref)` 与 `(conversation_id, turn_id)`（仅限 `ModelErrorPurpose::Turn`）严格隔离的 `UpstreamRawError.request_id` 诊断透传与生命周期清理。
- [x] 2.3 编写单元与对抗性回归测试（覆盖流式取消回放与 LLM 上下文隔离、空会话 `Before(0)`/`After` 边界与 `max_bytes` 归并后裁剪、回放 `"Turn cancelled"` 提示与 `/copy` 排除、`ModelErrorPolicy` 旁路/跨轮次 `request_id` 零串味、无 MCP/磁盘禁用 MCP/磁盘启用 MCP 三态 `ToolDiscoveryMode`），并更新 `openspec/backlog.md` 关闭“流式中断后的历史回放”条目。
