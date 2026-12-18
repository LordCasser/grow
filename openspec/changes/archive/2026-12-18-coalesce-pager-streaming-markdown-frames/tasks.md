## 1. `MarkdownContent` 流式帧级懒物化与离屏回滚免重渲染实现

- [x] 1.1 在 `crates/codegen/pager/src/scrollback/blocks/markdown_content.rs` 中引入 `stream_render_pending`、`rendered_table_width` 与统一的 `ensure_rendered` 读屏障，使 `push_chunk` 仅执行 `renderer.push` 源文本追加，并在所有 `renderer.view()` 消费入口与 `ensure_wrapped` 中按需每帧物化一次，同时消除 `evict_wrap_cache()` 后同宽同主题回滚时的冗余 `renderer.render()`。
- [x] 1.2 优化 `MarkdownContent::finish`：当块处于未物化流式态（如后台隐藏子代理完成一轮输出但从未被渲染）时仅执行 `finish_source()` 并置 `final_render_pending = true`，推迟完整语法高亮至首次查看。

## 2. 等价性、物化频次与离屏回滚回归验证

- [x] 2.1 在 `crates/codegen/pager` 中新增回归测试 `push_chunk_defers_render_until_view_consumed_and_skips_hidden_subagents` 与 `evict_wrap_cache_rebuilds_same_width_without_clearing_rendered_table_width_and_reflows_on_resize`：验证帧内多 delta 合并、后台子代理零渲染物化、`evict_wrap_cache` 同宽免重解析回滚以及终端变宽表格重排，并跑通 `pager` 相关测试套件（40/40 passed）。
