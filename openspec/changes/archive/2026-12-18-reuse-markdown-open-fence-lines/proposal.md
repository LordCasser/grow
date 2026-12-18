## Why

已归档测量 `2026-11-09-measure-open-fence-copy-costs`（对应 `openspec/backlog.md` 的 `MD-1 · 已测量性能债务`）证实：在模型流式输出长代码块（4,096 行、`180,224` 字节）期间，`crates/codegen/markdown` 存在三处叠加的单帧 $O(N)$、整段流式总计 $O(N^2)$ 的复制与重算瓶颈：

1. `OpenFenceHighlighter::highlight` 每次增量推进都在尾部执行 `self.committed_lines.clone()`（深拷贝 `Vec<Vec<(SyntectStyle, String)>>`），累计返回复制字节达 `369,188,864`（$44 \times N(N+1)/2$），4,096 行增量高亮累计耗时 `6,195.770 ms`，单帧输出克隆达 `3.101 ms`；闭合块 `highlight_closed` 命中缓存时同样整块深拷贝。
2. `OpenFenceHighlighter::committed_prefix_matches` 每帧逐行逐段遍历所有已提交样式切片做字符串比对以校验追加前缀（4,096 行单次 `0.167 ms`）。
3. 即便消除了语法高亮器内部的字符串克隆，`ParsedMarkdown::render_ratatui` 每帧仍把开放代码块全部 $N$ 行从 `(SyntectStyle, String)` 重新做 `SyntectStyle -> anstyle -> adapt_style -> ratatui::style::Style` 转换并重新分配 `Span<'static>` / `Line<'static>`，同时 `StreamingMarkdownRenderer`（`streaming.rs:384`）每帧对开放尾部的全部 `tail_lines` 全量重跑 `url_scan::detect_plain_urls_with_offset`——导致真实 `StreamingMarkdownRenderer` 在 4,096 行开放 fence 末段的增长帧中位耗时达 `7.772 ms`、最大 `8.638 ms`。

## What Changes

- 将代码块已提交行的中间表示从深拷贝 `Vec<Vec<(SyntectStyle, String)>>` 升级为不可变行级共享切片（如 `Arc<HighlightedCodeLine>`），使 `OpenFenceHighlighter` 增量输出与 `highlight_closed` 缓存命中均实现零字符串深拷贝（每行仅一次 `Arc::clone` 指针复制，并在前缀未变时按已提交行数增量共享）。
- 在 `OpenFenceHighlighter` 中记录已提交前缀对应的原始源文本字节长度与校验游标（或增量滚动摘要/直接切片前缀比对），将追加前缀校验收敛为无分段遍历的连续字节前缀检查。
- 在 `ParsedMarkdown` / `StreamingMarkdownRenderer` 开放代码块渲染链路中缓存已提交行的目标主题适配结果（预转换的 `Line<'static>` 与逐行 plain-URL 扫描元数据，按渲染宽度/主题键失效重建），使开放 fence 每新增一行只对新提交行和当前未换行尾行执行一次样式适配、`Line` 构造与 URL 扫描，将单帧增长复杂度从 $O(N)$ 降至平摊 $O(1)$（输出组装仅收集行引用或轻量浅克隆）。
- 本变更为纯内部数据结构与算法优化，渲染出的 `Line<'static>` 文本、样式及裸链接检测结果与优化前逐帧完全一致，因此 `.openspec.yaml` 设置 `skip_specs: true`。

## Impact

- 仅修改 `crates/codegen/markdown`（`open_fence_highlighter.rs`、`parse.rs`、`render.rs`、`streaming.rs` 及对应测试/基准），不改变公开渲染行为或上游 Pager 调用契约；验证达标后关闭 `openspec/backlog.md` 中的 `MD-1` 条目。
