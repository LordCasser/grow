# Change: Upgrade active session TUI visuals and interaction UX

## Why

进入会话后的主工作区 TUI 在 Grow v3 演进中累积了若干影响可读性、信息密度与功能可发现性的问题：
1. 虚拟分页历史窗口（`HistoryWindow`）缺少冷加载态与历史边界提示，冷加载期间误渲染空会话 Logo；
2. Diff 超宽折行会整体丢弃语法高亮且按字符数而非显示宽度计算，单栏缺 `+`/`-` 与续行 `↪`；失败/中止系统事件与正常 `Worked for Xs` 同为暗灰；
3. 聚焦态空输入框隐藏占位符，紧凑模式下回底 `▼` 会被输入框顶框覆盖；
4. 运行态 `turn_status` 存在重复空行、Dashboard 覆盖层存在双顶栏与重复标题、顶栏用量文案过长挤压左侧分支/路径；
5. 输入框聚焦时底部快捷键栏几乎仅剩 `Ctrl+X commands`，`Ctrl+X` 领航条全暗灰且缺少 `Fork`/`Trajectory`/`Find` 入口；弹窗边框与背景压暗不统一、Plan 评论态双焦点混淆；
6. 代码块隐藏语言标、流式正文无光标、亮色 `GrowDay` 暗灰对比度偏低、输入框顶框多余会话标题、鼠标悬停可点 Chrome 缺 OSC 22 手型指针，且存在少量绕过 `glyphs.rs` 的硬编码符号与无调用遗留 `views/status_bar.rs`。

## What Changes

按三阶段（Wave 1 / Wave 2 / Wave 3）系统升级，遵循 Grow 克制中性灰阶美学与“如非必要，勿增实体”原则：

- **Wave 1 (P0)**：
  1. 主对话区展示虚拟分页冷加载态（`Loading session history…` 替代误导性空 Logo）与顶部历史边界提示（复用现有极简居中 `▼` 回底）。
  2. Diff 跨折行保留 syntect 语法高亮、改用 Unicode 显示宽度折行，并补齐 `+`/`-` 与续行 `↪` 标记。
  3. `TurnFailed`/`RetryFailed`/`TurnHalted`/`ModelUnavailable` 使用错误/警告左侧彩条与图标。
  4. 空输入框聚焦态恢复柔和占位符；修复紧凑屏（`prompt_gap == 0`）下 `▼` 被输入框顶框覆盖的问题，并复用 `▼` 点击回底/返回最新页。
- **Wave 2 (P1)**：
  5. 去掉 `turn_status` 重复一侧空行、Dashboard 覆盖层消除双顶栏多余顶距、顶栏用量收紧为精炼指标（如 `1.5M tok · 90% cache`）。
  6. 底部快捷键栏按优先级展示高价值入口；`Ctrl+X` 领航条升级为无框克制字重层次，第一行完整保留 `M Model / A Agent / E Effort / P Permission / B Behavior`，第二行新增 `F Fork / T Trajectory / / Find`（非 Vim 可直达搜索）及会话管理。
  7. 统一 `ModalWindow` 圆角边框与 `dim_area` 前/背景双压暗；Plan 评论态向 `LineViewer` 传递失焦降亮态。
- **Wave 3 (P2)**：
  8. Markdown 代码块顶部增加克制语言标；流式助手正文末尾增加柔和光标；折叠行静止态统一淡色 `▸` 与 `+N lines` 计数；统一 `SubagentBlock` 命名风格。
  9. 校准 `GrowDay`/`GrowNight` 暗灰与粘贴元信息对比度、拉大中性聚焦边框层次、补齐 `VIM` 状态微标与 `Oscura Midnight` 显示名、移除输入框顶框多余会话标题、修复 `permission_view` `← →` 高亮与 `multiline` 分隔符。
  10. 全可点击 Chrome 接通 OSC 22 手型指针；硬编码符号收归 `glyphs.rs`；清理零调用遗留模块 `views/status_bar.rs`。

## Impact

- 影响 `crates/codegen/pager` 与 `crates/codegen/pager-render` 的渲染、主题、快捷键与交互路由；不改变持久化存储格式、RPC/SDK 协议或沙箱安全边界。
- 涉及少量新增交互行为契约（分页历史可见态、Diff 折行高亮与宽字符宽度、`Ctrl+X` 新增 `F`/`T`/`/` 路由、聚焦占位符与紧凑屏 `▼` 可见性、双通道背景压暗），写入本 change 的 `specs/client-surfaces/spec.md` delta。
