## Why

`grow` 当前锁定 `solaris-agent = "1.3.0"`（`Cargo.toml:191`），而上游 Solaris Agent SDK 已发布向后兼容（`SESSION_SCHEMA_VERSION = 7` 与 `implementationHash` v7 保持不变）的 `v1.4.0` 与 `v1.5.0`。停留在 `1.3.0` 且未启用关键运行时原语导致四项痛点：

1. **流式中断后的历史回放缺失（`openspec/backlog.md` 跨版本保留项）**：当用户在模型流式采样期间按 `Esc` 取消时，已流式输出的文本与推理片段未进入 `StoredMessage`（避免污染后续模型上下文），导致 `--resume`、会话切换、离线检查与历史分页回滚时取消前的半截输出全部丢失。Solaris `v1.5.0` 已原生落地有界只读 `TurnRecord.partialOutput`（携带精确 `afterMessageIndex` 物理锚点，且严格排除在 `llm/projection`、`CompactionView`、`estimateInputTokens` 与 `WatchEvent(turn_cancelled)` 之外），可在零影子存储、零流式写放大的前提下完成 $O(1)$ 原地回放。
2. **模型错误恢复与上游诊断能力受限**：`v1.3.0` 在 `openai-responses` 协议下对函数工具缺少显式 `"strict": false`，易在 `search_tools` 动态入池后触发上游 Schema 拒绝；SSE 中途 `provider_protocol_error` 未归类为可重试传输错误；且宿主未挂载 `v1.4.0` `ModelErrorPolicy`，无法对第三方网关非标准上下文超限执行原地 `CompactAndRetry` 或将 `UpstreamRawError`（`request_id`、原始 HTTP 状态与响应摘要）透传到终端错误提示。
3. **后台 MCP 异步就绪击穿云端 Prompt Prefix KV Cache**：`build_runtime_profiles` 对动态 MCP 池使用默认的 `ToolDiscoveryMode::Auto`。会话首轮启动时后台 MCP 尚未完成 `tools/list`，首轮请求不挂载 `search_tools` 与 `<deferred_tools>` 提示词；后台握手完成触发 `update_surface` 后，次轮请求突然注入 `search_tools` 与系统提示词片段，100% 击穿云端厂商的 System Prompt + Tools Prefix KV Cache。
4. **多子代理并发事件尖峰易触发 `slow-observer` 全量快照风暴**：默认 `WatchStream` 队列上限仅 `128` 条事件（`1 MiB`），在最多 16 个子代理并发输出工具进度与状态更新时易在短暂 UI 背压下触发 `slow-observer` 断流与全量 `SessionRuntimeSnapshot` 重建。

## What Changes

- 将工作区依赖 `solaris-agent` 从 `"1.3.0"` 升级至 `"1.5.0"`（保持 `default-features = false, features = ["rustls-no-provider"]`），自动获取 `openai-responses` 函数工具 `"strict": false` 修复与 SSE `provider_protocol_error` 传输层重试。
- 在 `crates/grow-runtime` 的 `IndexedHistoryReader`（覆盖在线 `Session` 与无锁 `SessionInspector`）及分页/全量历史投影（`read_messages_page_indexed`、`read_all_messages_with_last_model_indexed`）中接入 Solaris `v1.5.0` `TurnRecord.partialOutput`：按 `after_message_index` 锚点将已取消轮次的只读 `PartialOutputBlock`（`Text` / `Reasoning`）以只读展示消息形式原地归并到历史分页流与 Pager 回放视图中，绝不回写 `StoredMessage` 或进入模型上下文；同时更新 `openspec/backlog.md` 关闭“流式中断后的历史回放”条目。
- 在 `AgentServerOptions` 上挂载 `ModelErrorPolicy::custom`：
  - 对 `turn` 采样中可压缩（`compaction_available && !overflow_compacted && !had_delta`）的第三方网关非标准上下文窗口溢出（识别 `UpstreamRawError` / `upstream_message` 中的典型 token/context limit 超限特征）返回 `ModelErrorDecision::CompactAndRetry`；
  - 对明确的不可恢复配额耗尽或鉴权错误返回 `ModelErrorDecision::Fail` 快速止损；
  - 在最近一次模型错误诊断缓存中保留有界 `request_id` 与上游摘要，增强 `format_turn_failed_watch_message` 终端可观测性。
- 当配置中声明了任意 MCP Server（`!cfg.mcp_servers.is_empty()`，包括磁盘初始禁用但可在会话内通过 `/mcp` 启用的条目）时，对挂载动态 `mcp:*` 工具池的 Profile 显式设置 `ToolPoolConfig::dynamic(vec!["mcp:*".to_owned()]).with_discovery(ToolDiscoveryMode::Always)`，确保从 Turn 1 起锁定稳定的 `search_tools` 与 `<deferred_tools>` 前缀以保护云端 KV Cache。
- 为 `AgentServerOptions` 配置 `WatchServerOptions`（`max_queue_items = 4096`、`max_queue_bytes = 8 MiB`、`coalesce_deltas = true`），消除多子代理并发峰值下的虚假 `slow-observer` 重连风暴。

## Impact

- 影响 `Cargo.toml`、`Cargo.lock`、`crates/grow-runtime/src/{controller.rs,events.rs,storage.rs}`、`crates/codegen/pager/src/transcript_projection.rs`（展示只读中断回复标记）及 `openspec/backlog.md`。
- 完全兼容现有 v7 会话存储（`journal.jsonl`），无需任何磁盘迁移。
