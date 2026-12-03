## Tasks

### Wave 1 (P0 — 对话流与输入区硬伤修复)
- [x] 1.1 (#1) 虚拟分页历史冷加载态（替代空会话 Logo）与顶部 `has_older`/加载中边界提示，并让底边居中 `▼` 在 `has_newer` 时可见且点击可返回最新页。
- [x] 1.2 (#2) `edit.rs` Diff 折行保留语法高亮 `Span`、改用 Unicode 显示宽度折行，单栏 Diff 增加 `+`/`-` 槽位与续行 `↪` 标识。
- [x] 1.3 (#3) `session_event.rs` 为 `TurnFailed`/`RetryFailed`/`ModelUnavailable` 增加 `accent_error` 左侧彩条与图标，为 `TurnHalted` 增加 `warning` 彩条。
- [x] 1.4 (#4) `prompt_widget` 恢复聚焦态空输入框占位符；修复紧凑模式（`prompt_gap == 0`）下居中 `▼` 被输入框顶框覆盖的问题并保持点击命中一致。

### Wave 2 (P1 — 空间减负、视觉统一与 v3 能力可见性)
- [x] 2.1 (#5) 消除 `turn_status` 重复一侧空行、Dashboard 覆盖层消除双顶栏冗余顶距与重复标题、顶栏右侧用量收紧为精炼遥测格式。
- [x] 2.2 (#6) 补齐默认输入框焦点下的高价值优先级底部快捷键；`Ctrl+X` 领航条升级为无框克制字重层次，保留 `M/A/E/P/B`，新增并接通 `F Fork`、`T Trajectory`、`/` `Find` 路由（非 Vim 可直达搜索）。
- [x] 2.3 (#7) `ModalWindow` 统一圆角边框 + `dim_area` 同步压暗前景色与背景色；Plan 评论聚焦输入框时将 `LineViewer` 置为失焦降亮态；列表选中态保持纯背景+文字高亮无前置三角。

### Wave 3 (P2 — 细节质感、主题对比度与微交互收口)
- [x] 3.1 (#8) Markdown 代码块显示克制语言顶标；流式助手正文末尾增加柔和光标；折叠行静止态统一淡色 `▸` 与 `+N lines` 截断计数；统一 `SubagentBlock` 大小写风格。
- [x] 3.2 (#9) 校准 `GrowDay`/`GrowNight` 暗灰与粘贴元信息对比度、拉大中性聚焦边框层次；移除输入框顶框多余会话标题；补齐 `VIM` 微标、`Oscura Midnight` 主题名、`permission_view` `← →` 粗体高亮与 `multiline` 分隔符。
- [x] 3.3 (#10) 扩展 OSC 22 手型指针至全部可点击 Chrome；将剩余硬编码字符收归 `glyphs.rs`；清理零调用遗留模块 `views/status_bar.rs`。

### Verification
- [x] 4.1 运行全量受影响单测（`pager --lib`、`pager-render`、`pager-minimal`、`settings_e2e`、`cli`）、实机 PTY 验收与 `openspec validate --all --strict --no-interactive`，记录结果至 `verification.md`。
