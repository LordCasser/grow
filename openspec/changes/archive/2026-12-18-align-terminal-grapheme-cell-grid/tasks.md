## 1. `ratatui-inline` 扩展字素簇 ANSI 分段器

- [x] 1.1 在 `crates/codegen/ratatui-inline/Cargo.toml` 引入工作区 `unicode-segmentation`，重构 `src/segment.rs` 以锚定零宽 ANSI 转义并按扩展字素簇计宽与断行（覆盖跨 SGR 组合符与超窄 1 列视口保护）。
- [x] 1.2 为 `ratatui-inline` 补充 VS16 emoji（`⚠️`）、ZWJ 家庭 emoji、国旗区域码、组合音标、跨 SGR 组合簇及跨行 SGR 状态继承的单元测试。

## 2. `pager-render` 列寻址字素网格 `TermSink` 与回归验证

- [x] 2.1 重构 `crates/codegen/pager-render/src/render/terminal_output.rs::TermSink` 为列寻址 `GridCell`（`Blank` / `Grapheme { width: 1|2 }` / `WideSpacer`），实现宽字符双列推进、多码点字素合并（含 `U+FE0F` `1 -> 2` 升宽）、宽字符半格覆写清理与 `CSI K` 边界清理。
- [x] 2.2 新增中文/emoji `\r` 进度条覆写、半格光标截断、`CSI 0/1/2 K` 宽字符擦除及多码点流式组合输入的单元测试，运行 `cargo test -p ratatui-inline -p pager-render -p pager` 全绿后移除 `openspec/backlog.md` 对应条目。
