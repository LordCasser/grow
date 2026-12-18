## Why

已归档变更 `2026-11-03-fix-tui-grapheme-layout` 统一了 Pager 与 Minimal 共享纯文本换行（`pager-render/src/render/{wrapping,line_utils}.rs`）的字素簇计宽，但在 `openspec/backlog.md` 记录的两条相邻终端文本管线上仍残留按单个 Unicode 标量（`char`）计宽与推进的架构缺口：

1. **内联 ANSI 行分段（`crates/codegen/ratatui-inline/src/segment.rs`）**：`split_into_line_segments` 按 `SegmentEvent::Print(char)` 逐个 `char` 计算 `ch.width()` 并切分折行。遇到多码点扩展字素簇——如变体选择符 emoji `⚠️`（`U+26A0` 宽 1 + `U+FE0F` 宽 0，逐码点计宽为 1 而实际终端/Ratatui 字素宽为 2）、ZWJ 组合 emoji `👨‍👩‍👧‍👦`（逐码点累加宽 8 而实际字素宽为 2）、国旗区域指示符、肤色修饰符、组合音标（`e\u{0301}`）乃至跨内联 SGR 转义的组合簇（`e\x1b[31m\u{0301}`）——会产生列宽失配或从字素簇中间硬切折行，导致 Minimal 原生滚动区在窄窗口与 resize 时残留学孤立的 `FE0F`/ZWJ 或右边界溢出。
2. **终端输出虚拟网格（`crates/codegen/pager-render/src/render/terminal_output.rs::TermSink`）**：`TermSink` 将网格建模为 `Cell { ch: char, style: Style }`，每次 `put(ch)` 无条件写入单格并 `self.col += 1`。遇到中文/全角符号/宽 emoji（显示宽度 2）时游标仅前进 1 列，导致后续所有 `\r` 回车覆写（如进度条刷新）、`\x08` 退格、`\t` 制表位、`CSI C/D/G` 光标定位与 `CSI K` 行擦除整体错位；同时零宽组合符、`U+FE0F` 与 ZWJ 会覆盖或独占独立网格单元，破坏组合字素渲染。

## What Changes

- 重构 `crates/codegen/ratatui-inline/src/segment.rs`：将每一物理行内的零宽 ANSI 转义序列按可见文本字节偏移锚定分离，基于 `unicode-segmentation`（扩展字素簇 `grapheme_indices(true)`）与 `unicode-width`（`UnicodeWidthStr::width`）计算完整字素簇宽度，严格仅在扩展字素簇边界折行，同时无损保留内联 SGR/OSC 字节相对顺序与跨折行 SGR 样式续接。
- 重构 `crates/codegen/pager-render/src/render/terminal_output.rs` 的 `TermSink`：从“单 `char` 占 1 格”升级为真正的**按终端显示列寻址的字素网格**（区分空单元、宽度 1 或 2 的完整字素簇主单元、以及宽字符占用的右侧 `Continuation` 占位单元）：
  - 宽字符推进 2 列并写入右侧占位格；
  - 紧随前序主单元到达的零宽组合码点 / `U+FE0F` / ZWJ 自动并入该字素簇并重算显示宽度（如 `U+26A0` 追加 `U+FE0F` 时自动从 1 列升级为 2 列）；
  - 光标覆写或 `CSI K` 擦除命中宽字符任意半格时，自动清空被劈开的配对半格为空格，杜绝残影与列偏移错位。
- 在 `openspec/specs/client-surfaces/spec.md` 增补内联 ANSI 分段与终端输出仿真网格的字素边界契约，通过完整回归验证后移除 `openspec/backlog.md` 对应条目。

## Impact

- 影响 `crates/codegen/ratatui-inline`、`crates/codegen/pager-render`、`openspec/specs/client-surfaces/spec.md` 与 `openspec/backlog.md`。
- `ratatui-inline` 增引工作区已有的 `unicode-segmentation`（零新增第三方外部依赖树）。
