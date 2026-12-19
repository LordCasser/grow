## Decisions

1. **精确识别 Solaris 调用信封与内置工具输出**：
   - `crates/grow-runtime/src/controller.rs` 的 `extract_tool_call_output` 仅将携带调用信封元数据（`rawArguments` / `prepared` / `receiptContent`，或同时携带 `callRef` 与 `dispatchStarted` / `turnId` / `requestId` / `conversationId`）的对象判定为未解包调用信封；像 `recall_context` `mode == "message_slice"` 这类携带被切片消息 `callRef` 的结构化工具输出对象直接保留为 `Some(tool_val.clone())`。
   - 配套更新 `controller.rs` 单元测试、`pager` `tracker.rs` 真实载荷夹具及 `e2e_runtime.rs` 实时 `WatchStream` 工具消息切片断言，确保实时流与离线回放一致呈现字节进度与超限状态。

2. **跨平台覆盖欢迎页延迟粘贴探测**：
   - `welcome_submission_waits_for_paste_probe` 在全平台（Linux / macOS / Windows）通过 `Ctrl+V`（`handle_paste_key_deferred`）验证 `snapshot_unavailable()` 触发异步附件探测、挂起提交并在探测返回 `NoRaster` 后补齐文本并打开项目选择器。
   - 在 `#[cfg(any(target_os = "macos", target_os = "windows"))]` 下新增 `welcome_bracketed_paste_submission_waits_for_paste_probe`，与 `agent_view/input.rs` 和 `agent_view/paste.rs` 的平台条件严格对齐。

3. **文档与发行说明对齐**：
   - 同步 `docs/architecture/{README,dependency-workarounds,local-coordination}.md` 至 `solaris-agent v2.0.1`、`Schema v8` 与 `[recall]`；修正 `docs/development.md` 的 `usage-statistics@0.4.0`；在 `changelogs/3.1.0.md` 末尾补齐使用绝对 HTTPS URL 的 `3.0.9` 索引及 `v3.0.8...v3.1.0` 变更对比链接。
