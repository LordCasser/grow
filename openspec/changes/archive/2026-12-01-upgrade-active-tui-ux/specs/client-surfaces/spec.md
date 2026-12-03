## ADDED Requirements

### Requirement: Active scrollback reflects virtual history paging state
主会话对话区在虚拟历史分页窗口处于初始加载或存在未加载历史页时 SHALL 明确呈现对应状态，不得在初始历史加载期间误显示空会话 Logo。

#### Scenario: Initial history page is still loading
- **WHEN** `history_latest_pending` 为 true 且当前 scrollback 尚未填充条目
- **THEN** 主对话区显示加载提示（而非空会话世界树 Logo），待首屏历史到达后切换为实际历史条目。

#### Scenario: Older history exists above the resident window
- **WHEN** 虚拟历史窗口 `has_older` 为 true（或正在拉取更早一页）
- **THEN** 主对话区顶部展示非侵入式的历史边界/加载提示，且用户点击底边居中 `▼`（当 `has_newer` 为 true 或未在底部时）可返回最新对话尾部。

### Requirement: Wrapped diff lines preserve syntax highlighting and display width
单栏与双栏 Diff 块在行内容超过可用显示宽度折行时 SHALL 保留原有语法高亮样式并按 Unicode 显示宽度折行，不得整体退化为单色纯文本或因 CJK 宽字符溢出列宽；单栏 Diff SHALL 显示显式 `+`/`-` 标记并在折行续行显示续行符。

#### Scenario: Wide syntax-highlighted diff line with CJK wraps
- **WHEN** 带 syntect/hunk 语法高亮且含中文或宽字符的 Diff 行宽度超过可用内容列宽
- **THEN** 每个折行分段均保留对应区间的语法高亮前景色，折行边界按 `UnicodeWidth` 计算不超宽，续行槽位展示续行符而非空白误导为新行。

### Requirement: Failed and halted session events carry semantic accent rails
`TurnFailed`、`RetryFailed`、`ModelUnavailable` 与 `TurnHalted` 等异常/中止会话事件 SHALL 通过错误或警告语义色的左侧彩条与图标与正常耗时事件区分。

#### Scenario: Turn failure renders in scrollback
- **WHEN** 对话流中插入 `TurnFailed`、`RetryFailed` 或 `ModelUnavailable` 事件
- **THEN** 该块带 `accent_error` 左侧彩条与错误图标，`TurnHalted` 带 `warning` 左侧彩条，不与普通 `Worked for Xs` 样式混淆。

### Requirement: Focused empty prompt shows placeholder and compact scroll marker stays visible
空输入缓冲区在聚焦态下 SHALL 保持柔和占位文案可见；紧凑模式下（`prompt_gap == 0`）底边居中 `▼` 回底指示器 SHALL 不被输入框顶边框覆盖擦除。

#### Scenario: Empty prompt receives focus
- **WHEN** 主输入框或行内评论输入框内容为空且处于聚焦状态
- **THEN** 占位文案以低饱和度样式显示在光标下方/之后，用户键入首个字符后立即消失。

#### Scenario: Scrolled up in compact viewport
- **WHEN** 终端处于紧凑模式（`prompt_gap == 0`）且对话区未处于底部
- **THEN** 居中 `▼` 回底指示器在完整帧绘制后保持可见且鼠标点击命中有效，不被输入框 `╭─╮` 顶框覆盖。

### Requirement: Leader key menu preserves core controls and exposes v3 actions
`Ctrl+X` 领航条 SHALL 保持无框克制字重层次，第一行完整保留可用核心项（`M Model`、`A Agent`、`E Effort`、`P Permission`、`B Behavior`），第二行提供 `F Fork`、`T Trajectory`、`/` `Find`（支持非 Vim 模式直达对话搜索）及会话管理项，且各热键对应执行动作可达。

#### Scenario: Invoking v3 actions from Ctrl+X leader
- **WHEN** 用户在非子 Agent 会话中按下 `Ctrl+X` 后按 `f`、`t` 或 `/`
- **THEN** 分别触发 `/fork`、`/trajectory` 或打开对话区搜索；原有 `m`/`a`/`e`/`p`/`b`/`x`/`c`/`d`/`Esc` 行为保持不变。

### Requirement: Modal backdrop dimming attenuates both foreground and background colors
统一模态窗体 SHALL 使用圆角边框并对底层内容执行同时压暗前景色与非底色背景色的遮罩，避免高饱和 Diff 或高亮条穿透弹窗干扰视觉焦点；Plan 评论态聚焦输入框时 SHALL 将上方计划预览置为失焦降亮态。

#### Scenario: Modal opens over colored diff scrollback
- **WHEN** 模态窗覆盖在包含红绿 Diff 背景的对话区之上
- **THEN** `dim_area` 将底层单元格的前景色与非 `bg_base` 背景色同步向 `bg_base` 混合收敛，模态窗自身使用圆角边框保持清晰前景。
