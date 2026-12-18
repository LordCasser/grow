## Context

Grow TUI 与 Minimal 模式下共有三条文本显示列计算路径：
1. `pager-render::wrapping` / `line_utils`（纯文本/Span 软折行与截断）——已在 `2026-11-03-fix-tui-grapheme-layout` 中对齐扩展字素簇宽度；
2. `ratatui-inline::segment::split_into_line_segments`（Minimal 模式将含 ANSI 转义序列的渲染行按终端列宽切分为原生滚动提交段）——仍按单 `char` 计宽切分；
3. `pager-render::terminal_output::TermSink`（将 Bash / 外部命令的含光标控制 ANSI/VT 流仿真合成为静态 Ratatui `Line`）——仍按 `1 char = 1 cell` 寻址。

只要路径 2 和路径 3 与路径 1（及 Ratatui 底层 `Buffer`）的列宽模型不一致，任何包含中文进度条（`\r` 覆写）、`⚠️`/`✅`/ZWJ emoji 或组合重音符号的输出就会在这两处出现折行错位或覆写错列。

## Architectural Design

### 1. `ratatui-inline/src/segment.rs`：锚定零宽转义的扩展字素簇分段器

对每个以 `\n` 分隔的源输入行：
1. 使用现有 `anstyle_parse::Parser` 解析字节流，但不再逐 `char` 立即推进列宽，而是构建单行结构：
   - `plain: String`：拼接该行所有 `Print(char)` 的可见 UTF-8 文本；
   - `escapes: Vec<AnchoredEscape>`：记录每个零宽控制事件（`Sgr(Range<usize>)` 或 `ZeroWidth(Range<usize>)`）在 `plain.len()` 处的锚定偏移 `plain_offset` 及原始源字节切片范围。
2. 对 `plain` 调用 `UnicodeSegmentation::grapheme_indices(true)` 遍历完整扩展字素簇 `(g_start, grapheme)`：
   - 每个字素簇具有范围 `[g_start, g_end)`（`g_end = g_start + grapheme.len()`）与权威显示宽度 `g_width = UnicodeWidthStr::width(grapheme)`；
   - 锚定在 `plain_offset == g_start` 的转义序列归属该字素簇前序边界；若存在罕见的**簇内转义**（`g_start < plain_offset < g_end`，如 `e\x1b[31m\u{0301}`），该字素簇仍作为**不可拆分的单一宽度单元**参与换行判定，输出该簇时按精确 `plain_offset` 原样交错写回可见子切片与内联转义字节（保证源字节与 SGR 样式 100% 保真，且绝不在基础字符与组合符之间断行）。
3. 折行判定：
   - 当 `col > 0 && col + g_width > width` 时，在 `g_start` 处闭合当前段（先输出 `plain_offset <= g_start` 且尚未消费的转义，再闭合行并携带活跃 `active_sgr` 前缀开启下一段）；
   - 当单字素簇自身宽度 `g_width > width`（如 `width == 1` 时的 2 列宽字符）且 `col == 0` 时，保持该完整字素簇不拆分单独成段（与 `pager-render::wrapping` 单字素超宽契约严格一致）。

### 2. `pager-render/src/render/terminal_output.rs`：列寻址字素网格 `TermSink`

将 `TermSink` 的行缓冲从 `Vec<Cell>`（单 `char`）重构为真正的终端列网格 `Vec<GridCell>`：

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
enum GridCell {
    /// 未写入或已擦除的空白列（渲染为空格 `' '` 并携带擦除/当前背景样式）。
    Blank(Style),
    /// 占据 1 列或 2 列的完整字素簇起始列。
    Grapheme {
        text: String, // 或紧凑内联字符串
        style: Style,
        width: u8,    // 1 或 2
    },
    /// 宽度为 2 的字素簇在 col + 1 处的右半占位列。
    WideSpacer(Style),
}
```

核心状态不变量与操作规则：
1. **宽字符半格劈开清理（Split-Wide Sanitization）**：
   - 任何向列 `c` 的独立写入或擦除，若 `line[c]` 原为 `WideSpacer(_)`（说明 `c - 1` 处有一个宽字符右半格被覆盖），MUST 先将 `line[c - 1]` 退化为同样式的 `Blank(prev_style)`；
   - 若 `line[c]` 原为 `Grapheme { width: 2, style: s, .. }`（说明左半格被覆盖），MUST 先将 `line[c + 1]` 退化为 `Blank(s)`；
   - 若新写入字符宽度为 `2`（将占用 `c` 与 `c + 1`），还 MUST 对 `c + 1` 执行同样的前序宽字符左半格检查（若 `line[c + 1]` 原为 `Grapheme { width: 2, style: s2, .. }`，将 `line[c + 2]` 退化为 `Blank(s2)`）。
2. **多码点字素簇延续合并（Grapheme Cluster Continuation）**：
   - `TermSink` 记录 `last_Cluster_col: Option<(usize, usize)>`（最近一次写入主字素单元所在的 `(row, base_col)`）；任何显式光标移动（`\r`、`\n`、`\x08`、`\t`、`CSI A/B/C/D/G/H/K`）均清空 `last_cluster_col = None`。
   - 当 `put(ch)` 到达且 `last_cluster_col == Some((self.row, base_col))` 时，尝试将 `ch` 拼入 `line[base_col]` 的 `text` 后检查 `UnicodeSegmentation::graphemes(&candidate, true).count() == 1`：
     - 若确属同一扩展字素簇（如基础字母后的组合音标、`U+26A0` 后的 `U+FE0F`、ZWJ `U+200D` 及紧随其后的 ZWJ 成员 emoji、肤色修饰符、第二个区域国旗码点）：原地更新 `line[base_col].text = candidate`，重新计算 `new_w = UnicodeWidthStr::width(&text).clamp(1, 2) as u8`；若宽度由 `1` 升为 `2`，清理 `base_col + 1` 可能存在的旧宽字符左半格，写入 `line[base_col + 1] = WideSpacer(base_style)`，并将 `self.col` 更新为 `base_col + 2`；
     - 若不构成单一字素簇，则作为新单元写入当前 `self.col`。
   - 孤立到达且无可附着前序主单元的零宽字符（`UnicodeWidthChar::width(ch).unwrap_or(0) == 0`）不推进 `self.col`，不覆盖当前列已有字符。
3. **行擦除（`CSI K`）与最终 `Line<'static>` 投影**：
   - `erase_in_line` 在擦除区间起点若落在 `WideSpacer` 上，连带将前一列左半格置为 `Blank`；在擦除区间终点（如 `CSI 1 K` 从行首擦到 `self.col`）若落在宽字符左半格上，连带将 `self.col + 1` 的 `WideSpacer` 置为 `Blank`；
   - 行转 `Line<'static>` 时跳过 `WideSpacer` 占位格（因为前序 `Grapheme { width: 2 }` 的字符串在 Ratatui 中本身即渲染为 2 列宽），裁剪行尾纯默认样式的 `Blank`，使产出的 `Span` 列宽之和与 `TermSink` 游标坐标 100% 严格相等。
