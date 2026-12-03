## ADDED Requirements

### Requirement: Slash command dropdown aligns triggers left and displays restrained right-side taxonomy
斜杠指令补全下拉列表 SHALL 将 `/command` 触发词作为第一主列严格左对齐，选中态仅通过行底色与文字字重区分且不插入造成文字位移的前置符号；命令分类 SHALL 收敛为 `session`、`config`、`inspect`、`action` 四类（非内置来源直接展示 `skill`、`workflow`、`plugin` 而不重复打标），并以低对比淡灰文字置于右侧副列，在窄屏下优先隐藏右侧分类以保全 `/command` 完整可读。

#### Scenario: Standard width slash dropdown alignment
- **WHEN** 用户在输入框键入 `/` 打开补全下拉列表且可用宽度充足（≥ 56 列）
- **THEN** 所有行的 `/command` 起始列完全对齐，右侧显示淡灰小写分类或外部来源标签（无全大写亮蓝前缀、无 `❯` 选中前缀），`/docs` 描述文案使用 Grow 品牌名称。

#### Scenario: Narrow width slash dropdown degradation
- **WHEN** 斜杠下拉列表可用宽度收窄至 `< 56` 列或 `< 34` 列
- **THEN** 优先隐藏右侧分类标签、其次折叠描述列，确保 `/command` 触发词保持完整可见且不溢出边界。

### Requirement: Scrollback notices and transient toasts share a unified semantic presentation grammar
滚动区 `NoticeBlock` 与瞬态 Toast SHALL 遵循克制单色与语义色彩分离原则，废弃 `CONTROL`/`LIFECYCLE`/`NOTICE`/`COMMAND`/`COORDINATION`/`SUBAGENT` 等全大写技术日志前缀，并与 `SessionEventBlock` 统一严重度视觉语法。

#### Scenario: Routine control or lifecycle milestone renders quietly
- **WHEN** 对话流中写入普通状态变更、命令回执或回合完成里程碑（`NoticeTone::Info` / `Success`）
- **THEN** 不显示 `CONTROL`、`LIFECYCLE`、`NOTICE`、`COMMAND` 等全大写前缀，也不在回合完成提示中暴露内部 `prompt_id`，改以克制中性微标（`·` / `✓`）呈现。

#### Scenario: Notice errors and warnings share semantic accent rails with session events
- **WHEN** 对话流中写入 `NoticeTone::Error` 或 `NoticeTone::Warning` 的 `NoticeBlock`（含配置切换失败、命令拒绝、子代理协同失败或限流中止）
- **THEN** 错误块显示 `accent_error` 左侧彩条与粗体 `✗ ` 图标，警告块显示 `warning` 左侧彩条与粗体 `! ` 图标，正文使用主色可读样式，带详情时保持可折叠展开。

#### Scenario: Transient toasts use neutral info and accurate semantic tones
- **WHEN** 界面触发瞬态 Toast（常规提示、复制成功、等待确认警告或保存/渲染失败错误）
- **THEN** `NoticeTone::Info` 使用中性次级灰白而非高饱和蓝色，失败/警告/成功类 Toast 分别映射到 `Error`/`Warning`/`Success` 语义色与前缀图标。
