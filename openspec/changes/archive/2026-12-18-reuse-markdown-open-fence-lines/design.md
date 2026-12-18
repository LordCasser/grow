## Context

流式 Markdown 渲染器（`StreamingMarkdownRenderer`）按块切分已闭合前缀与仍在生长的尾部块（tail）。普通段落一旦遇到空行即闭合冻结，尾部只剩几行；唯独**未闭合的 fenced code block（```` ```lang ````）**在模型生成数百至数千行代码期间始终属于同一个未闭合尾部块，每收到一个流式 chunk 都会触发尾部重解析与重渲染。

对代码高亮与渲染数据流做全链路剖析，可见当前每收到一个 chunk 时的三层重复工作：

```text
raw tail code (&str, N lines)
  ├─ [瓶颈 1] OpenFenceHighlighter::committed_prefix_matches: 逐行逐 segment 拼接比对前 N-1 行
  ├─ [瓶颈 2] OpenFenceHighlighter::highlight: 对前 N-1 行执行 Vec<Vec<(SyntectStyle, String)>> 深拷贝
  ├─ [瓶颈 3a] ParsedMarkdown::render_ratatui: 对全部 N 行重新执行 SyntectStyle -> ratatui::Style + String 分配
  └─ [瓶颈 3b] StreamingMarkdownRenderer::push/render: 对全部 N 行 tail_lines 重跑 detect_plain_urls_with_offset
```

若只修复瓶颈 2（仅把 `String` 换成 `Arc<str>`），瓶颈 3a 和 3b 仍会在每帧分配 $N$ 个 `Vec<Span<'static>>` 并扫描 $N$ 行 URL，帧延迟仍随行数线性增长。必须从行级不可变值对象的设计根源一次性打通整条流水线。

## Architectural Design

### 1. 不可变行级高亮单元 `HighlightedLine`

定义紧凑的不可变已高亮行表示（消除嵌套 `Vec<String>` 堆碎片）：
- 单行存储一块连续源字符串切片或紧凑段数组 `Arc<[(SyntectStyle, Box<str>)]>`（或单块 `text: Box<str>` + `ranges: Box<[(SyntectStyle, u32, u32)]>`，整行仅 2 次堆分配而非每 token 一次 `String` 分配！），外层由 `Arc<HighlightedLine>` 共享。
- **内存分配对比**：原来一行 12 个语法 token 需要 1 个内层 `Vec` + 12 个独立 `String` = 13 次堆分配，且每帧全量深拷贝；改为单块 `text: Box<str>` + `spans: Box<[(SyntectStyle, u32, u32)]>` 并由 `Arc<HighlightedLine>` 包裹后，每行在首次换行提交时仅分配 **1 次**，后续数千帧流式推进对该行 **0 字节字符串分配**。

### 2. `OpenFenceHighlighter` 连续前缀游标与闭合缓存复用

- 在 `OpenFenceHighlighter` 内维护 `committed_source: String`（仅追加已提交完整行文本，总大小严格等于代码块源字节数，最多 180 KB）与 `committed_Byte_len: usize`：
  - 前缀匹配只需一次连续内存块比较 `code.as_bytes().starts_with(self.committed_source.as_bytes())`（底层 `memcmp`，180 KB 仅微秒级，且无需遍历嵌套 segment `Vec`）；
  - 当新 chunk 仅扩展未换行的最后一行或追加新完整行时，仅对 `code[self.committed_source.len()..]` 新增完整行推进 `HighlightLines` 状态机并追加 `Arc<HighlightedLine>`。
- `highlight_closed` LRU/容量缓存值类型同步改为 `Arc<[Arc<HighlightedLine>]>`，缓存命中变为 $O(1)$ 引用计数递增。

### 3. 已提交代码行 `Line<'static>` 与裸 URL 扫描增量复用

- **主题适配行缓存**：在 `OpenFenceHighlighter`（或紧邻的流式代码块渲染缓存）中，针对当前生效的样式适配配置（暗色/亮色主题参数与缩进前缀），为每个已提交的 `Arc<HighlightedLine>` 惰性缓存转换好的 `Line<'static>`（或共享 `Vec<Span<'static>>`）及其单行 plain-URL 匹配偏移：
  - 代码块渲染本身不折行改写 token 文本（或在固定代码块缩进下每行生成的 `Line<'static>` 与后续新增行完全独立，仅块级围栏边框与首尾装饰独立）；
  - 每帧 `StreamingMarkdownRenderer` 处理开放 fence 尾部时，前 $K$ 条已提交行直接复用已缓存的 `Line<'static>` 与已扫描的 URL 元数据，仅对当帧新闭合的 $\Delta K$ 行及最多 1 行未闭合尾行执行 `adapt_style` 与 `detect_plain_urls`！

### 4. 等价性验证与性能验收门禁

- **Oracle 差分测试**：保留一个测试专用的逐帧全量重渲染对照测试（覆盖多语言代码块、ANSI/特殊 Unicode 字符、中途回退/替换非前缀输入、fence 最终闭合切换、主题切换与代码块内裸 URL 检测），断言任意分块粒度下增量渲染与全量渲染产出的 `Vec<Line>` 及 URL 集合 100% 相等。
- **Release 基准复测**：在 `--release` 下复跑 `2026-11-09-measure-open-fence-copy-costs` 同款 4,096 行（`180,224` 字节）基准，验证累计字符串深拷贝消除、4,096 行末段单帧增长耗时从 `~7.8 ms` 显著回落至亚毫秒/低毫秒区间并保持随行数近似平坦。
