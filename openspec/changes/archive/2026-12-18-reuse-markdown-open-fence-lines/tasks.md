## 1. 行级不可变高亮表示与前缀校验优化

- [x] 1.1 重构 `crates/codegen/markdown/src/open_fence_highlighter.rs`，以单行紧凑不可变结构 `Arc<HighlightedLine>` 替代嵌套 `Vec<(SyntectStyle, String)>` 深拷贝，同步更新 `highlight_closed` 缓存值类型为共享切片，并用连续源字节 `starts_with` 替代逐 segment 前缀遍历。
- [x] 1.2 更新 `crates/codegen/markdown/src/{parse,render}.rs` 适配 `HighlightedLine`，消除开放代码块渲染时对已提交行的重复字符串分配。

## 2. 流式渲染与 URL 扫描增量复用及基准验证

- [x] 2.1 在 `crates/codegen/markdown/src/{render,streaming}.rs` 为开放代码块已提交行引入与主题参数绑定的 `Line<'static>` 及单行 plain-URL 扫描增量缓存，使流式尾部每帧仅计算新增行与当前未闭合尾行。
- [x] 2.2 编写多语言分块流式等价性回归测试（含非追加回退、fence 闭合过渡、主题切换、裸 URL 偏移一致性），并在 `--release` 下复测 4,096 行开放 fence 基准，记录前后对比数据后移除 `openspec/backlog.md` 中的 `MD-1` 条目。
