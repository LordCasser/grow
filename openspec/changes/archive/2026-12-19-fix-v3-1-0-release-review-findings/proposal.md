## Why

在 Grow v3.1.0 正式推送与触发 GitHub Actions 发布流水线前的终审中，发现三项必须提前闭合的问题：

1. **Linux CI `Core regression` 必败测试**：`crates/codegen/pager/src/app/root/dispatch/tests/session/lifecycle.rs` 中的 `welcome_submission_waits_for_paste_probe` 使用了 bracketed `Event::Paste`，而生产代码仅在 `#[cfg(any(target_os = "macos", target_os = "windows"))]` 下对 bracketed paste 探测系统剪贴板附件；在 Linux 上 `paste_probe_in_flight` 恒为 `0`，导致上一版 `v3.0.9` 在 Ubuntu `Core regression` 失败并阻塞发布。
2. **实时 `WatchStream` 下 `recall_context` `MessageSlice` 结构化输出丢失**：Solaris `2.0.1` 在切片 `"tool"` 消息或 `"assistant"` 工具参数（`callId`）时返回的 JSON 对象包含被切片消息的 `"callRef"` 字段，而 `crates/grow-runtime/src/controller.rs` 的 `extract_tool_call_output` 以 `!obj.contains_key("callRef")` 过滤导致返回 `None`，违背既有 `client-surfaces` 三模式实时展示契约。
3. **文档与发行说明同步缺口**：`docs/architecture/{README,dependency-workarounds,local-coordination}.md` 仍残留 `solaris-agent v1.5.0` / `Schema v7`，`docs/development.md` 误写 `usage-statistics@2.0.0`，且 `changelogs/3.1.0.md` 缺少标准底部对比链接与对未公开发布的 `3.0.9` 变更说明索引。

## What Changes

- 精确化 `crates/grow-runtime/src/controller.rs` 的 `extract_tool_call_output` 调用信封判定，保留含 `"callRef"` 的 `recall_context` `MessageSlice` 结构化 JSON 输出，并补充单元与实时 E2E 测试。
- 将 `welcome_submission_waits_for_paste_probe` 切换为三端一致的 `Ctrl+V` 剪贴板键延迟探测路径，同时在 `#[cfg(any(target_os = "macos", target_os = "windows"))]` 下保留 bracketed `Event::Paste` 延迟探测测试。
- 同步 `docs/development.md`、`docs/architecture/{README,dependency-workarounds,local-coordination}.md` 与 `changelogs/3.1.0.md`。
