## ADDED Requirements

### Requirement: Background task detail viewer renders live command and output without scrollback entries
TUI `Tasks` 面板与滚动历史打开后台任务详情（双击、点击查看按钮、`Enter` 或 `Ctrl-F`）SHALL 直接以会话任务状态（`bg_tasks`）为事实源打开并持续显示 `BlockViewerPane`，不得因 v3 后台任务不存在独立 `RenderBlock::BgTask` 滚动条条目而在首帧关闭弹窗。详情弹窗 SHALL 展示任务描述、完整语法高亮 `$ command`、实时运行/完成/失败状态（含耗时与 `exit_code`/`signal`）以及受 `BG_TASK_MAX_STDOUT` 尾截断约束的执行输出，并支持 `Y` 复制完整命令。

#### Scenario: Double-clicking a running task without a scrollback entry
- **WHEN** 用户在 `Tasks` 面板双击、点击查看按钮或按 `Enter`/`Ctrl-F` 打开一个 `scrollback_entry_id` 为 `None` 的后台任务
- **THEN** 详情弹窗保持打开并渲染任务描述、完整 `$ command`、运行状态及从 `output_file` 读取的最新输出；若尚无输出则显示清晰的空状态提示，而非空白或首帧自动关闭。

#### Scenario: Live output streaming and terminal failure status
- **WHEN** 后台任务在详情弹窗打开期间持续向 `output_file` 追加日志，随后以非零退出码或信号结束
- **THEN** 弹窗在运行期间按文件变更增量刷新输出（超过 `BG_TASK_MAX_STDOUT` 时保留尾部），任务结束时同步最终输出并将状态切换为失败/已终止并展示对应的 `exit_code` 或 `signal`。

#### Scenario: Copying command from a scrollback-less task viewer
- **WHEN** 用户在由 `Tasks` 面板打开且无滚动条条目的后台任务详情弹窗中按下 `Y`
- **THEN** 完整任务命令通过 `RenderBlock::BgTask` 元数据复制到剪贴板。
