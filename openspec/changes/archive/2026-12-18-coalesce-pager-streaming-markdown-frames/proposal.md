## Why

审计 `crates/codegen/pager` 流式事件与渲染热路径发现两处显著的 UI 主线程 CPU 浪费：

1. **同一渲染帧内的多 `Delta` 重复 Markdown 解析**：在实时流式输出期间，`StreamUpdateTracker`（`crates/codegen/pager/src/stream/tracker.rs:1659, 1698`）对每一个到达的 `RuntimeEvent::TextDelta` / `ReasoningDelta` 都立即调用 `MarkdownContent::push_chunk`（`crates/codegen/pager/src/scrollback/blocks/markdown_content.rs:176-185`），在主线程同步执行 `renderer.push_and_render(&expanded, Some(get_syntect()))`。当事件循环在一次帧绘制（16–33ms）前连续排空多个增量块时，中间态的 Markdown 语法解析、样式转换与链接扫描结果在进入 `terminal.draw()` 前即被覆盖丢弃。
2. **后台不可见子代理流式输出的同步高亮放大**：在 Orchestrator 或多代理并行场景下（最多 16 个活跃子代理），`runtime_handler.rs:1642-1653, 1688-1699` 将所有后台 `conversation_id != "main"` 的 `TextDelta` 与 `ReasoningDelta` 路由至隐藏的 `root.subagent_views`，同样同步触发 `push_and_render(..., Some(get_syntect()))`。用户即使从未点开子代理详情视图，主 UI 线程也必须承担全部后台子代理逐 delta 的 Markdown 解析与语法高亮成本。

## What Changes

- 在 `MarkdownContent`（`crates/codegen/pager/src/scrollback/blocks/markdown_content.rs`）中引入流式脏位懒物化机制（`stream_render_pending: bool`）：`push_chunk` 仅对输入执行 `expand_tabs` 并调用 `renderer.push(&expanded)` 追加源文本、递增 `generation` 并置位 `stream_render_pending = true`，不在每次 `push_chunk` 时立即执行 `renderer.render(Some(get_syntect()))`；当视图真正读取渲染结果（`ensure_wrapped`、`pre_wrap_lines`、`rendered_plain_text`、`line_source_map`、`with_hyperlinks`、`with_link_content`、`mermaid_block_ranges` 等读取入口）时才按需执行一次 `renderer.render(Some(get_syntect()))` 并清除脏位；`finish()` 在未物化时保持惰性按需最终渲染。
- 由此同时根治上述两个问题：
  1. **当前可见活跃视图**：同一帧周期内无论排空多少个 `TextDelta` / `ReasoningDelta`，`renderer.push` 仅做 $O(|\Delta|)$ 字节追加，帧绘制调用 `ensure_wrapped` 时每帧至多执行 **1 次** `renderer.render(Some(get_syntect()))`。
  2. **后台不可见子代理视图与后台根会话视图**：因未处于当前屏幕绘制路径，整个后台流式生命周期内的 Markdown 解析与 `syntect` 高亮次数从 $O(N_{\text{deltas}})$ 降至 **$0$**（仅当用户切换到该子代理视图时按需物化一次）。
- 本变更为纯内部按需惰性求值优化，对外读取方法返回的 `Line<'static>`、折行缓存、超链接及 `finish()` 终态输出与原急切求值逐帧逐字符完全一致，`.openspec.yaml` 设置 `skip_specs: true`。

## Impact

- 仅修改 `crates/codegen/pager/src/scrollback/blocks/markdown_content.rs` 及对应流式等价性与物化次数回归测试。
