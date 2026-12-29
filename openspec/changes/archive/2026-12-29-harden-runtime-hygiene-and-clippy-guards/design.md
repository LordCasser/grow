# Design: Harden Runtime Hygiene and Workspace Clippy Guardrails

## 1. Workspace Clippy Guardrails & Audit Findings

### 审计覆盖与阻塞修复

执行 `cargo clippy --workspace --all-targets -- -W clippy::await_holding_lock -W clippy::large_enum_variant` 时，发现 `crates/grow-runtime/src/worktree.rs:227` 存在默认 `deny` 的 `clippy::never_loop`（`for item in iter { ... return Ok(true); }`），阻断了 `grow-runtime` 及下游 `pager`、`pager-minimal`、`cli` 的 Clippy 编译。改为 `if let Some(item) = iter.next()` 保持语义严格等价并恢复全工作区可检查状态。

### 全工作区目标 Lint 审计结论（36 crates, `--all-targets`）

- **`clippy::await_holding_lock`：共 6 处，全部位于并行任务 `@event-reliability` 拥有的文件**：
  1. 生产死锁隐患：`crates/grow-runtime/src/controller.rs:850`（`let mut ov = state.overlay.write();` 持有 `parking_lot::RwLockWriteGuard` 跨越 `controller.rs:865` 的 `self.all_open_sessions().await`）。
  2. 测试目标 5 处：`crates/grow-runtime/tests/e2e_runtime.rs` 第 `863`（跨 `870`）、`1101`（跨 `1123`）、`1294`（跨 `1317`）、`1706`（跨 `1823`）、`1928`（跨 `1935`）行，均在持有 `proto.requests.lock().unwrap()` 期间调用 `ctrl.shutdown().await`。
  3. 其余 35 个 crate 为 0 处未豁免告警（仅 `crates/codegen/pager-render/src/theme/system_appearance.rs:350,373,395` 有显式注释的测试锁 `#[allow(clippy::await_holding_lock)]`）。
- **`clippy::large_enum_variant`：全工作区 0 处活跃告警**。`RuntimeEvent::Snapshot` 已采用 `Box<SessionRuntimeSnapshot>`；其余 6 处显式 `#[allow]`/`#[expect]` 位于 `Action`、`TaskResult`、`InputOutcome`、`SettingsKeyOutcome`、`CommandResult`、`DraftCapture`、`GrepStep`，均有明确架构原因或归属并行任务范围。

### `Cargo.toml` 配置策略

在根目录 `[workspace.lints.clippy]` 中配置：
- `await_holding_lock = "warn"`：在并行分支修复 `controller.rs:850` 与 `e2e_runtime.rs` 5 处测试锁之前保证本工作区 `cargo clippy --workspace --all-targets` 通过，并在注释中记录全部 6 处行号以便集成合入后一键提升为 `"deny"`。
- `large_enum_variant = "warn"`：显式固化工作区防回退护栏。

## 2. `crates/grow-runtime/src/tools.rs` 缓存卫生与 `AgentBuilder` 审计

### 2.1 `LiveToolGateState::call_io_cache` 数据流与去重策略

**现状问题**：
- `wrap_native_tool` 直接将 `serde_json::to_value(&run_res.output)` 写入 `call_io_cache`。当 `run_res.output` 为 `ToolOutput::ReadFile(ReadFileOutput::ImageContent(img))` 或包含 `extracted_images` 的 `ReadFileOutput::FileContent(fc)` 时，会复制并序列化多 MB Base64 图像到内存缓存与实时事件。
- `wrap_mcp_tool` 直接将包含 `images[*].data`（原始 Base64）的 `val.clone()` 写入 `call_io_cache`，既膨胀内存，又在 Pager `extract_use_tool_output` 回退格式化时暴露巨型 Base64 JSON。
- `call_io_cache` 仅按 128 条目上限淘汰，未限制总缓存字节占用。

**设计边界与调用方约束**：
- **Solaris 返回值不变**：`wrap_native_tool` 的 `result_json` 与 `wrap_mcp_tool` 的 `val`（含完整 Base64 `images` 供 `to_model_parts` 投影给模型及 `hooks.notify_post_tool_use`）保持原样。
- **Pager `ToolOutput` 反序列化兼容**：`crates/codegen/pager/src/stream/tracker.rs:3644-3672` 对 `raw_output` 执行 `serde_json::from_value::<ToolOutput>(raw.clone())`，其中 `ReadFileOutput::ImageContent(ImageContent)` 的 `data: String` 无 `#[serde(default)]`，且 Pager 匹配 `ReadFileOutput::ImageContent(_)` 后仅从 `path` 构造 `ScrollbackImageRef` 而不读取 `data`；`FileContent.extracted_images` 有 `#[serde(default, skip_serializing_if = "Vec::is_empty")]` 且 Pager 不读取它。
- 因此引入零 Base64 拷贝的投影辅助函数：
  - `project_tool_output_for_cache(output: &ToolOutput) -> Option<Value>`：
    - `ToolOutput::ReadFile(ReadFileOutput::ImageContent(img))`：构造 `data: String::new()` 的同名变体再序列化（不克隆原 Base64，保持 `ToolOutput` 反序列化 100% 兼容）。
    - `ToolOutput::ReadFile(ReadFileOutput::FileContent(fc))` 且 `!fc.extracted_images.is_empty()`：构造 `extracted_images: Vec::new()` 的 `FileContent` 再序列化（保留 `content`、`raw_output`、`total_lines`、`offset`、`limit`、`absolute_path`）。
    - 其他变体（`SearchReplace`、`Bash`、`GrepSearch`、`ListDir`、`WebFetch`、`MCP` 等）保持原样序列化（注：`MCPOutput.extracted_images` 已有 `#[serde(skip)]`）。
  - `project_mcp_output_for_cache(mcp_out: &mcp::McpCallResult) -> Value`：保留 `promptText`、`isError`，并将 `images` 投影为仅含 `mediaType` 与 `bytes`（`data_base64.len()`）的轻量摘要数组，不缓存原始 Base64 `data`。

**淘汰与读取接口**：
- 保持 `pub call_io_cache: Mutex<IndexMap<String, CachedToolCallIo>>` 与 `get_call_io(&self, call_ref: &str) -> CachedToolCallIo` 签名完全兼容（因 `controller.rs:7199` 的 `resolve_artifact_source_label` 需事后读取 `raw_input`，`controller.rs:10271` 的 `transcript_tool_result` 需事后读取 `error`）。
- 新增 `pub fn take_call_output(&self, call_ref: &str) -> Option<Value>`（供后续 `controller.rs` 在终态 `ToolCallState` 消费后立即释放 `raw_output`，仅在 `raw_input` 与 `error` 均为空时整条移除）与 `pub fn take_call_io(&self, call_ref: &str) -> CachedToolCallIo`。
- 在 `update_call_io` 中增加有界字节淘汰（`MAX_CACHED_TOOL_CALL_IO = 128`、`MAX_CACHED_TOOL_CALL_IO_BYTES = 8 MiB`、`MIN_RETAINED_TOOL_CALL_IO = 8`）：估算字节数对数值数组（如 `BashOutput.output: Vec<u8>`）使用 O(1) 快速估算避免遍历十万级 JSON 节点，且按最老条目顺序淘汰非当前 `call_ref` 条目，保证并发工具批次与当前写入条目不被误逐。

### 2.2 `build_session_toolset` 与 `_local_agent: agent::Agent` 审计结论

核查 `crates/codegen/agent/src/agent.rs` 与 `crates/codegen/agent/src/builder.rs:424-620`：
- `agent::Agent` 无自定义 `Drop`，仅持有 `Arc<ToolBridge>` 与提示词元数据。
- 但 `AgentBuilder::build()` 承担全部内置工具装配单一权威职责：`AgentDefinition` 预设工具集、`WebFetchTool` + `merge_tool_params`、`LspTool`、`WriteTool`、`ensure_plan_tools`、`gate_background_bash_without_lifecycle`、`SessionContext` + `ToolBridge::finalize_builder`、以及基于 `discover_worktree_root` 的 `.gitignore` 过滤器和 `AGENTS.md` / Skill 种子注入，且 `agent.tool_definitions()` 负责 provider 工具名合法性过滤。
- 若在 `tools.rs` 绕过 `AgentBuilder` 直调 `ToolBridge::finalize_builder`，将把上百行工具装配与安全门控逻辑复制到 `grow-runtime`，违背“如非必要，勿增实体”原则。因此保留 `AgentBuilder` 构造链路与 `BuiltSessionToolset.agent`（同时保持 `controller.rs:372,5708` 兼容），并在 `build_session_toolset` 文档注释中显式说明保留依据。

## 3. `MOUSE_CAPTURE_ENABLED` 线程局部测试隔离

**状态所有者与并发边界（`crates/codegen/pager/src/app/mod.rs`）**：
- `init_terminal`、`emit_terminal_teardown_sequences`（经 `bounded_teardown` 在独立 `terminal-teardown` 线程执行，被 `restore_terminal`、`signal_handler` 与 `set_panic_hook` 调用）必须在生产环境访问进程级 `MOUSE_CAPTURE_ENABLED: AtomicBool`。
- 参照 `MINIMAL_MODE_ACTIVE_TEST` 增加：
  - `#[cfg(test)] thread_local! { static MOUSE_CAPTURE_ENABLED_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) }; }`
  - `pub(crate) fn mouse_capture_enabled() -> bool`（测试下优先读取 TLS，未设置时回落 `MOUSE_CAPTURE_ENABLED`；非测试下直读 `AtomicBool`）
  - `pub(crate) fn set_mouse_capture_enabled(on: bool)`（测试下仅写入当前线程 TLS，不污染全局 `AtomicBool`；非测试下直写 `AtomicBool`）
  - `#[cfg(test)] pub(crate) fn clear_mouse_capture_enabled_for_test()`（测试 `Drop` 守卫用于重置 TLS 为 `None`，防止线程复用串味）
- 按与 `@pager-queue-cleanup` 的协调（#13），本变更保持 `pub(crate) static MOUSE_CAPTURE_ENABLED` 兼容且不触碰 `crates/codegen/pager/src/app/root/dispatch/`；集成阶段将以下 4 处切换为新辅助函数后即可移除 `#[serial_test::serial(MOUSE_CAPTURE_ENABLED)]` 与 `#[cfg_attr(not(test), allow(dead_code))]`：
  1. `crates/codegen/pager/src/app/root/dispatch/settings/ui.rs:563,589`
  2. `crates/codegen/pager/src/app/root/dispatch/tests/mod.rs:566,685-690`
  3. `crates/codegen/pager/src/app/root/dispatch/tests/settings.rs:3941`
  4. `crates/codegen/pager/src/app/root/dispatch/tests/turn.rs:2555`
