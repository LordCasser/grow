## Why

上游 Solaris Agent SDK 已正式发布 `v2.0.1`（包含 `v2.0.0` 纯本地确定性三模式 `recall_context`、压缩锚点投影期 `<unit_spine>` 索引、`SESSION_SCHEMA_VERSION = 8` 统一存储结构，以及 `v2.0.1` POSIX `VolumeLock` 在并发 `fork/exec` 窗口显式解锁的竞态修复）。`grow` 当前仍锁定在 `solaris-agent = "1.5.0"`，存在四项差距：

1. **尚未升级至 Solaris `v2.0.1` 与 Schema v8**：无法获得纯本地零 LLM 调用的三模式确定性历史召回、压缩锚点比例封顶 `<unit_spine>` 目录，以及工具/MCP 子进程并发 `fork/exec` 期间关闭会话时的 `VolumeLock` 显式解锁保护；且 `storage.rs` 对 `session-schema-unsupported` 仍硬编码 `(v7 required)` 提示。
2. **宿主未暴露 `RecallOptions`（`maxPageBytes` / `spineMaxBytes`）配置与热更新**：Solaris `v2.0.1` 将 `Profile.context.recall` 收敛为 `RecallOptions { max_page_bytes, spine_max_bytes }`（默认 `16_384` 与 `2_048`），而 `grow-runtime` 尚未支持用户通过 `config.toml` `[recall]` 调节单页召回字节上限或压缩锚点目录预算。
3. **Pager `recall_context` 系统动作行仅兼容旧 `query` 且完成态空白**：`crates/codegen/pager/src/stream/tracker.rs` 仅解析 `query`/`prompt` 且在完成态渲染空字符串 `""`、缺失取消态 `"Cancelled"` 分支。面对 Solaris `v2.0.1` 的 `Search`（`{ query, cursor?, limit? }`）、`Range`（`{ startUnitId, endUnitId?, detail?, limit? }`）和 `MessageSlice`（`{ messageIndex, callId?, offset?, limit? }`）三种模式，Range 与 MessageSlice 在终端仅显示无上下文的裸 `"Recall context"`，也无法展示命中计数、单元分页进度或字节切片区间。
4. **文档滞后**：`crates/codegen/pager/docs/user-guide/17-sessions.md`、`crates/grow-runtime/README.md` 与 `docs/development.md` 仍残留旧版 `context_recall` 旁路采样描述或 `v1.5.0` / Schema v7 版本说明。

## What Changes

- 将工作区依赖 `solaris-agent` 从 `"1.5.0"` 升级至 `"2.0.1"`（保持 `default-features = false, features = ["rustls-no-provider"]`），同步更新 `Cargo.lock`，自动对齐 `SESSION_SCHEMA_VERSION = 8`、`implementationHash` v8 与 POSIX `VolumeLock` 显式解锁修复。
- 更新 `crates/grow-runtime/src/storage.rs` 的 `map_runtime_storage_error`，从 `err.details` 与 `solaris_agent::SESSION_SCHEMA_VERSION` 动态生成 `session-schema-unsupported` 错误诊断（如发现旧版 Schema v7 会话时明确提示 `uses unsupported storage schema v7 (v8 required)`），同时保持 `list_sessions_via_server` 对 `SessionSummaryStatus::UnsupportedSchema` 的容错跳过。
- 在 `crates/grow-runtime/src/config.rs` 新增用户级可选 `[recall]` 配置段（`RecallConfig { max_page_bytes, spine_max_bytes }`，默认对齐 `DEFAULT_RECALL_MAX_PAGE_BYTES = 16_384` 与 `DEFAULT_RECALL_SPINE_MAX_BYTES = 2_048`，严格按 Solaris 公开常量校验 `[2_048, 65_536]` 与 `[0, 8_192]` 边界，并在受信任项目配置合并中归入用户独占顶层键），注入根与全部子代理 `Profile` 的 `ContextOptions.recall`，纳入 `ConfigDomain::Retry` 热更新指纹实现无 Provider 重建的轻量表面刷新。
- 升级 `crates/grow-runtime/src/events.rs` 与 `crates/codegen/pager/src/{stream/tracker.rs, app/runtime_handler.rs}` 的 `recall_context` 三模式可视化投影：
  - **Search 模式**：标题展示查询词（如 `Recall context: <query>`），状态摘要展示 `search_count(hits, totalMatched)`（无压缩历史显示 `"No compacted history"`）；
  - **Range 模式**：标题展示单元范围（单单元 `Recall context · u_3` 或区间 `Recall context · u_3..u_8`），状态摘要展示已返回单元数与剩余分页进度（如 `"2 of 5 units"`、`"1 unit"`）；
  - **MessageSlice 模式**：标题展示物理消息序号与可选工具调用 ID（`Recall context · msg #12` 或 `Recall context · msg #12 (call_1)`），进行态支持字节偏移提示（`Recalling from 8.0 KB`），完成态展示精确 UTF-8 字节区间与完成标记（如 `0 B–8.0 KB / 24.0 KB`、`16.0 KB · done`，超限参数显示 `Oversized arguments`），并在展开详情中直接呈现切片原文 `text`；
  - 统一补齐 `Cancelled` / `Failed` 终态与活跃状态栏提示。
- 同步更新 `crates/codegen/pager/docs/user-guide/17-sessions.md`、`crates/grow-runtime/README.md` 与 `docs/development.md`。

## Impact

- 影响 `Cargo.toml`、`Cargo.lock`、`crates/grow-runtime/src/{config.rs,controller.rs,events.rs,lib.rs,live_config.rs,storage.rs}`、`crates/codegen/pager/src/{app/runtime_handler.rs,stream/tracker.rs}` 及配套文档与测试。
- **存储边界（Schema v8）**：遵循 Solaris `v2.0.0+` `SESSION_SCHEMA_VERSION = 8` 规范，升级前遗留的 Schema v7 会话在会话列表中自动容错过滤，显式打开或检视时返回清晰的 `v7 (v8 required)` 诊断提示。
