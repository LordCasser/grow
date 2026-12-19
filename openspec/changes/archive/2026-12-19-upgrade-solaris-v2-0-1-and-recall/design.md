## Context

Solaris Agent SDK `v2.0.1` 完成了两项关键演进：
1. **确定性压缩锚点与三模式纯本地 `recall_context`（`v2.0.0`，`SESSION_SCHEMA_VERSION = 8`）**：彻底移除 `recall_context` 内部辅助 LLM 采样、`recall_synthesis` 与 `ModelErrorPurpose::Recall`；在 `<compacted_context>` 投影期按净节省 30% 比例上限生成 `<unit_spine>` 目录；将 `recall_context` 统一为 `Search`（纯整数定点 BM25F + 抗并发压缩水位游标 `rc1.*`）、`Range`（叶单元/摘要展开 + 活单元 `in_active_context` 桩 + 4 级防爆窗阶梯）与 `MessageSlice`（跨 `p1.` 截断产物与外置 `rawArguments` 的统一原始 UTF-8 字节坐标系无损切片）三种互斥模式，并将配置面收敛为 `RecallOptions { max_page_bytes, spine_max_bytes }`。
2. **POSIX `VolumeLock` 显式解锁修复（`v2.0.1`）**：在关闭锁描述符及过期 inode 回滚前显式解除 OS `flock`，消除同进程并发 `fork/exec`（如拉起 `bash` 或 `stdio` MCP 子进程）短暂继承 fd 引用计数导致的虚假 `409 session-already-open`。

## Goals / Non-Goals

- **Goals**:
  - 升级至 `solaris-agent = "2.0.1"`，对齐 `SESSION_SCHEMA_VERSION = 8` 动态错误诊断与容错枚举。
  - 提供简洁、强校验的用户级 `[recall]` 配置并透传至全部主/子对话 `Profile` 的 `ContextOptions.recall`，支持配置热重载。
  - 在 Pager（含实时 `WatchStream` 与历史分页/`TranscriptProjection` 回放）中完整呈现 `recall_context` 三模式的语义标题、分页/计数/字节区间状态与 `message_slice` 正文详情。
- **Non-Goals**:
  - 不为旧 Schema v7 会话编写宿主侧离线重写迁移器（遵循 `AGENTS.md` 第一性原理与 Solaris `v2.0.0` 干净主版本边界，旧卷由 `list_session_summaries` 容错跳过并在显式打开时清晰报错）。

## Decisions

### 1. 基于 `SESSION_SCHEMA_VERSION` 的动态存储版本诊断

- `map_runtime_storage_error` 处理 `"session-schema-unsupported"` 时读取 `err.details` 中的 `found` 与 `supported`（回退 `solaris_agent::SESSION_SCHEMA_VERSION`），格式化为：
  - 含 `found` 时：`session-schema-unsupported: session '<id>' uses unsupported storage schema v<found> (v<supported> required)`
  - 无 `found` 时：`session-schema-unsupported: session '<id>' uses an unsupported storage schema version (v<supported> required)`
- 保留 `"session-schema-unsupported"` 前缀以兼容 `TranscriptProjection` 测试夹具守卫。

### 2. 用户级 `[recall]` 配置与轻量 Profile 热更新

- 在 `crates/grow-runtime/src/config.rs` 定义 `RecallConfig { max_page_bytes: usize, spine_max_bytes: usize }`：
  - 默认值直接引用 `solaris_agent::DEFAULT_RECALL_MAX_PAGE_BYTES`（`16_384`）与 `solaris_agent::DEFAULT_RECALL_SPINE_MAX_BYTES`（`2_048`）；
  - `validate()` 引用 `MIN_RECALL_MAX_PAGE_BYTES..=MAX_RECALL_MAX_PAGE_BYTES`（`2_048..=65_536`）与 `0..=MAX_RECALL_SPINE_MAX_BYTES`（`0..=8_192`），未知键或类型错误立即 fail-closed 返回可读配置错误；
  - 在 `merge_trusted_project_config` 中将 `"recall"` 列入 `USER_ONLY_TOP_LEVEL`（与 `"retry"` 对齐，避免外部仓库配置篡改本地上下文召回预算）。
- 在 `build_runtime_profiles` 中通过 `ContextOptions { compaction: ..., recall: Some(cfg.recall.to_solaris_options()), ..ContextOptions::default() }` 同时注入根 Profile 与全部子代理 Profile。
- 在 `ConfigDomainHashes::from_config` 中将 `"recall": cfg.recall` 纳入 `retry` 域哈希：修改 `[recall]` 时仅触发 `UpdateSurfacePatch::new().with_profiles(profiles)`，不触发冗余的 `ModelsUpdated` 事件或 `PromptCatalog` 重建，且因 Solaris `Profile.context` 排除在 `implementationHash` v8 之外，在线会话热更新零 `409` 兼容漂移。

### 3. 三模式 `recall_context` 统一解析与 Pager 系统动作渲染

- 在 `crates/grow-runtime/src/events.rs` 提供纯数据结构 `RecallContextSummary` 与解析函数 `summarize_recall_context(raw_input: Option<&Value>, raw_output: Option<&Value>)`，使实时流与回放流共享同一套零猜测契约映射：
  - **输入模式识别**（优先依据 `raw_output.mode`，未完成或失败时依据 `raw_input` 主键）：
    1. `Search`（存在非空 `query`，或回退旧历史记录中的 `prompt`/`question`）：标题为 `"Recall context: <clamped_query>"`；完成态读取 `status`、`hits.len()` 与 `totalMatched`，当 `status == "no_compacted_history"` 时输出 `"No compacted history"`，否则复用 `search_count(returned, total)`（如 `"3 of 10 results"`、`"0 results"`）。
    2. `Range`（存在非空 `startUnitId`）：当 `endUnitId` 缺省或与 `startUnitId` 相同时标题为 `"Recall context · <startUnitId>"`，不同时为 `"Recall context · <startUnitId>..<endUnitId>"`；完成态读取 `units.len()` 与 `remainingUnits`（或 `hasMore`），当 `remainingUnits > 0` 时输出 `"{returned} of {returned + remaining} units"`，当 `remainingUnits == 0` 时输出 `"1 unit"` 或 `"{returned} units"`。
    3. `MessageSlice`（存在 `messageIndex: u64`）：标题为 `"Recall context · msg #<idx>"`（若携带非空 `callId` 则为 `"Recall context · msg #<idx> (<callId>)"`）；进行态若 `offset > 0` 输出 `"Recalling from <bytes>"`，完成态若 `oversized == true` 输出 `"Oversized arguments"`，否则按与 `read_artifact` 一致的字节格式化器输出区间进度（`"<total> · done"`、`"<start>–<next> · done"` 或 `"<start>–<next> / <total>"`）。
  - **详情正文提取**：当 `recall_context` 处于 `message_slice` 模式且 `raw_output.text` 非空时，`system_control_tool_call_to_block` 直接提取未转义 `text` 作为 `OtherToolCallBlock` 可展开详情正文（与 `read_artifact` 一致，避免用户在详情视图阅读转义 JSON 字符串）；`Search` 与 `Range` 模式保持结构化 JSON 输出展示。
  - **状态栏与子代理活动文案**：`system_tool_activity_description` 与 `format_child_tool_activity` 根据输入主键区分 `"Searching compacted context"`、`"Reading compacted units"` 与 `"Reading compacted message"`（未知参数回退 `"Recalling context"`）。
