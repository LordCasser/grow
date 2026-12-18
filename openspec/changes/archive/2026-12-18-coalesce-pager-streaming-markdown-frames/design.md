## Context

`MarkdownContent` 内部已经为历史回放实现了 `deferred_stream` / `final_render_pending`（`push_chunk_deferred` + `ensure_rendered`），证明 `RefCell<RenderState>` 在所有只读视图访问入口（`ensure_wrapped`、`rendered_plain_text`、`line_source_map`、`pre_wrap_lines`、`with_hyperlinks`、`with_link_content`、`mermaid_block_ranges`、`mermaid_content`）按需触发渲染在架构上是自洽且完备的。唯一缺口在于实时流式路径 `push_chunk` 仍采用急切 `push_and_render`，以及离屏折行缓存驱逐（`evict_wrap_cache`）回滚到视口时在未变宽度下无条件重复执行完整 `renderer.render(Some(get_syntect()))`。

## Goals / Non-Goals

- **Goals**:
  - 将 `MarkdownContent::push_chunk` 的单次调用成本收敛为纯源文本追加 $O(|\Delta|)$，把 `StreamingMarkdownRenderer::render(Some(get_syntect()))` 推迟到实际视图消费（每帧至多 1 次）。
  - 确保后台未聚焦的 `subagent_views` 在流式接收 `TextDelta` / `ReasoningDelta` 及 `finish` 期间执行 **0 次** Markdown 解析与 `syntect` 高亮。
  - 跟踪 `rendered_table_width: Option<usize>`，使 `evict_wrap_cache()` 驱逐后的历史消息块在相同终端宽度与主题下回滚进入视口时仅重新执行轻量折行（跳过重复 Markdown 解析与代码块语法高亮），而在终端宽度或主题变化时仍精确重排表格。
  - 严格保持 `frozen_pre_wrap_count` / `frozen_wrapped_count` 增量折行缓存及开放代码块 `OpenFenceRenderBookmark` 增量高亮复用完全有效。
- **Non-Goals**:
  - 不改变 `StreamingMarkdownRenderer` 的解析语法或 `AgentMessageBlock` 对媒体占位符、Mermaid 围栏的状态机语义。

## Decisions

### 1. 统一 `ensure_rendered` 读屏障与增量折行保持

- 在 `RenderState` 中新增 `stream_render_pending: bool` 与 `rendered_table_width: Option<usize>`：
  - `push_chunk(&mut self, chunk: &str)`：若 `final_render_pending` 为真先完成 `ensure_rendered()`；随后设 `deferred_stream = false`、调用 `state.renderer.push(&expanded)`、置 `state.stream_render_pending = true`、`state.rendered_table_width = None` 并递增 `self.generation += 1`。此处不清空 `frozen_pre_wrap_count` / `frozen_wrapped_count`，以便下次 `ensure_wrapped` 依然只对新增未冻结尾部行执行折行。
  - `finish(&mut self)`：若此前尚未物化当前流（`state.deferred_stream || state.stream_render_pending`），仅调用 `state.renderer.finish_source()` 并标记 `state.final_render_pending = true`、`state.stream_render_pending = false`、`state.rendered_table_width = None`（后台子代理流式结束亦不在 UI 线程跑 `syntect`）；若已处于可见物化态，则直接执行 `state.renderer.finish(Some(get_syntect()))`。
  - `ensure_wrapped(&self, width: usize)`：
    - 当 `state.final_render_pending || state.stream_render_pending` 时，设置 `set_max_table_width(Some(width))`，调用 `state.ensure_rendered()` 并记录 `state.rendered_table_width = Some(width)`；
    - 否则仅当 `state.rendered_table_width != Some(width)`（例如首次带表宽约束渲染、终端 resize 或主题切换重置 `rendered_table_width = None`）时才调用 `state.renderer.render(Some(get_syntect()))`；`evict_wrap_cache()` 仅清空 `cache_lines` / `cache_joiners` 而保留 `rendered_table_width`，回滚同宽重排直接复用 `renderer.view().lines`。
