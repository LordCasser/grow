## ADDED Requirements

### Requirement: Extensions modal inline scope chooser and live status refresh
终端交互界面的 `/mcps`、`/skills` 与 `/hooks` 弹窗在切换条目启用状态时 SHALL 弹出轻量级内联作用域选择提示，展示完整快捷提示（`s this session only`、`g global (save to config)`、存在会话覆盖时追加 `r reset to global`、以及 `Esc cancel`，窄屏时在多行页脚自动折行避免截断），并在列表行明确区分会话级与全局级来源徽标；同时界面 SHALL 响应运行时后台 MCP 进度和热重载推送事件自动刷新顶部状态芯片与已打开弹窗。

#### Scenario: 切换 MCP server 时选择仅当前会话或全局生效
- **WHEN** 用户在 `/mcps` 弹窗中选中某个 MCP server 并按 `Space`
- **THEN** 弹窗展示完整作用域选择提示（`s this session only`、`g global (save to config)`、`Esc cancel`，存在会话覆盖时含 `r reset to global`），按下 `s` 仅修改当前会话内存覆盖并显示会话来源徽标，按下 `g` 落盘到配置文件并清除会话覆盖徽标。

#### Scenario: Hooks 分组头在折叠与展开状态下提供一致的分组操作
- **WHEN** 用户在 `/hooks` 弹窗中选中任意 hook 来源分组头行（无论当前处于折叠或展开状态）
- **THEN** 按 `Space` 打开该分组全部 hooks 的作用域选择提示，按 `x` 触发该 hook 来源目录的移除确认，按 `Enter`/`e` 切换该分组的展开与折叠状态。

#### Scenario: 后台 MCP 连接与热重载自动更新界面
- **WHEN** 后台 MCP server 完成连接或外部配置文件热重载完成
- **THEN** 顶部状态栏实时更新 `MCP (connected/total)` 并在全部定型后自动隐藏，已打开的扩展弹窗与模型目录自动同步最新状态而无需手动关闭重开。
