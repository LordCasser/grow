# Verification: `coalesce-pager-streaming-markdown-frames`

## 1. Algorithmic & Frame Coalescing Verification

- `MarkdownContent::push_chunk` appends tab-expanded bytes via `renderer.push(&expanded)` and marks `stream_render_pending = true` without running eager `StreamingMarkdownRenderer::render(Some(get_syntect()))` on every delta.
- Eliminates:
  1. Double rendering on 1-delta frames and $N+1$ redundant parses on multi-delta intra-frame bursts.
  2. Synchronous UI-thread Markdown parsing and `syntect` syntax highlighting across up to 16 hidden background `subagent_views` (`finish()` while unmaterialized calls `finish_source()` and keeps `final_render_pending = true` until first view read).
  3. Redundant full Markdown re-parse + `syntect` highlighting on scroll-back after `evict_wrap_cache()` when terminal width and theme are unchanged (`rendered_table_width == Some(width)` fast-path re-wraps `renderer.view().lines` directly while still reflowing tables on resize or theme switch).

## 2. Regression Test Suite Evidence

- `cargo test -p pager --lib -- markdown_content:: transcript_projection::tests:: history_window:: app::root::effects::helpers::`: **40 passed, 0 failed** (`0.19s`), including `push_chunk_defers_render_until_view_consumed_and_skips_hidden_subagents`, `evict_wrap_cache_rebuilds_same_width_without_clearing_rendered_table_width_and_reflows_on_resize`, `frozen_cache_is_reused`, `incremental_wrap_matches_full_wrap`, `table_rows_fill_content_width_with_emoji`, and all `replay_tests`.
