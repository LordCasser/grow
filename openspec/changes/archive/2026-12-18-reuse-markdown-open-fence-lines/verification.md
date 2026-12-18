# Verification: `reuse-markdown-open-fence-lines`

## 1. 架构修复总结

1. **紧凑不可变行级表示（`syntax.rs` & `buffers.rs`）**：
   - 引入 `HighlightedLine { text: Box<str>, spans: Box<[(SyntectStyle, u32, u32)]> }`（每行单块源字符串与连续字节区间）及 `HighlightedLines`（`Shared(Arc<[Arc<HighlightedLine>]>)` / `Owned(Vec<Arc<HighlightedLine>>)`），彻底消除每 token 独立 `String` 堆分配与每帧深拷贝。
2. **`OpenFenceHighlighter` 连续前缀校验与闭合缓存共享（`open_fence_highlighter.rs`）**：
   - 用连续 `committed_source: String` + `text.as_bytes().starts_with(self.committed_source.as_bytes())` 替代逐行逐 segment 拼接遍历；
   - `closed_memo` 值类型升级为 `Arc<[Arc<HighlightedLine>]>`，闭合代码块缓存命中降为 $O(1)$ 引用计数递增；
   - 按 `CodeRenderThemeKey`（代码块背景色、终端 `ColorLevel`、`polarity_safe_syntax`）缓存每个已提交行的 `CachedRenderedCodeLine`（预转换 `Line<'static>` + 预扫描 `Box<[PrecomputedPlainUrl]>`）。
3. **流式开放围栏 $O(\Delta\text{lines})$ 尾部增量拼接（`render.rs`、`url_scan.rs`、`streaming.rs`）**：
   - `StreamingMarkdownRenderer` 通过 `OpenFenceRenderBookmark` 追踪 `self.output` 中已落盘的开放围栏前缀，流式追加帧原地保留前 $K$ 条已提交行的 `Line<'static>`、`line_source_map` 与 `hyperlinks`，仅对新增提交行与最多 1 条未换行尾行执行渲染与 URL 匹配。

## 2. 同机 `--release` 基准前后对比（`measure_open_fence_parse_and_copy_costs`）

执行命令：
```bash
cargo test -p markdown --release -- --ignored measure_open_fence_parse_and_copy_costs --nocapture
```

| 指标（4,096 行 YAML，`180,224` 字节） | 修改前（同机实测） | 修改后（同机实测） | 改善幅度 |
| --- | ---: | ---: | ---: |
| 已提交行累计深拷贝文本字节（`returned_text_bytes`） | `369,188,864 B` | `0 B` | 100% 消除 |
| 4,096 步逐行增量高亮总耗时（`incremental_total_us`） | `2,616,667 µs` | `295,886 µs` | `8.84x` 提速 |
| 预热克隆耗时（`warmed_clone_us`） | `949 µs` | `11 µs` | `86.3x` 提速 |
| 前缀一致性校验耗时（`prefix_check_us`） | `190 µs` | `3 µs` | `63.3x` 提速 |
| 尾帧流式增长中位耗时（`growth_frame_median_us`） | `3,851 µs`（历史基线 `7,772 µs`） | `140 µs` | `27.5x` 提速（较历史基线 `55.5x`） |
| 尾帧流式增长最大耗时（`growth_frame_max_us`） | `3,952 µs`（历史基线 `8,638 µs`） | `183 µs` | `21.6x` 提速 |

跨规模尾帧延迟扩展性（修改后）：
- `256` 行：`growth_frame_median_us = 84 µs`（修改前 `308 µs`）
- `1,024` 行：`growth_frame_median_us = 103 µs`（修改前 `958 µs`）
- `4,096` 行：`growth_frame_median_us = 140 µs`（修改前 `3,851 µs`）

## 3. 回归与等价性测试验证

- `cargo test -p markdown`：**510 passed, 0 failed**。
- 新增测试：
  - `open_fence_highlighter::tests::non_append_edit_rebuilds_cleanly`
  - `open_fence_highlighter::tests::closed_memo_matches_batch_and_shares_arc_slice_on_hit`
  - `streaming::tests::open_fence_splice_matches_fresh_full_render_at_every_step`（覆盖 Rust / Python / Mermaid、pretty 与 raw 模式、`1/3/7/19/41` 字节分块、围栏内裸 URL 与 CJK/Emoji、围栏闭合切换及 `finish()` 收敛）
  - `streaming::tests::open_fence_splice_handles_style_and_pretty_switches_with_urls`（覆盖开放围栏中途 `set_style` 主题切换与连续 `render()` 幂等性）
