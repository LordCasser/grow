# Verification: `align-terminal-grapheme-cell-grid`

## 验证概览

1. **`ratatui-inline` 零拷贝扩展字素簇分段器（`crates/codegen/ratatui-inline`）**：
   - 在 `Cargo.toml` 引入工作区 `unicode-segmentation`，将 `split_into_line_segments` 升级为基于 `UnicodeSegmentation::grapheme_indices(true)` 与 `UnicodeWidthStr::width` 的扩展字素簇计宽与断行，同时保持 `LineSegment<'a>` 零拷贝源字节切片契约与软换行跨段 SGR 状态延续。
   - 显式区分内联 `SegmentEvent::Sgr`（对字素簇透明，使 `e\x1b[31m\u{0301}` 等跨 SGR 组合簇原子折行且零拷贝保留内联 SGR 字节）与其他控制/转义事件，保留超窄 1 列视口下单字素簇不拆分保护。
   - 同步升级 `tests/segment_differential.rs` 的 `termwiz` 差分参考实现，并将 VS16 emoji（`⚠️`、`✅`）、ZWJ 家庭/肤色 emoji（`👨‍👩‍👧‍👦`、`👩🏽‍💻`）、国旗区域码（`🇨🇳🇺🇸🇯🇵`）及跨 SGR 组合符纳入语料库与 2,000 轮随机差分测试。

2. **`pager-render` 列寻址字素网格 `TermSink`（`crates/codegen/pager-render/src/render/terminal_output.rs`）**：
   - 将行缓冲从 `1 char = 1 cell` 升级为终端显示列寻址的 `GridCell`（`Blank` / `Grapheme { text, style, width: 1|2 }` / `WideSpacer`）。
   - 实现宽字符双列游标推进、无光标移动间隔下的多码点字素簇延续合并（含组合音标、`U+26A0 + U+FE0F` 的 `1 -> 2` 升宽、ZWJ emoji 序列与国旗区域码配对）、孤立零宽字符防覆写、宽字符半格覆写清理（`clear_split_wide_at`）以及 `CSI 0/1/2 K` / `CSI 0 J` 边界宽字符半格清理。

## 测试执行记录

- `cargo test -p ratatui-inline`：55 个单元测试 + 2 个差分测试（含 2,000 轮伪随机 ANSI+字素簇对拍）+ 5 个文档测试全部通过。
- `cargo test -p pager-render`：1,037 个单元测试全部通过（含新增 CJK/emoji `\r` 进度条列对齐覆写、半格覆写空白填充、`CSI 0/1/2 K` 擦除边界清理、VS16/ZWJ/国旗/组合符字素合并及宽字符后 `\t` 制表位对齐测试）。
- `cargo test -p pager --lib`：全部通过。
