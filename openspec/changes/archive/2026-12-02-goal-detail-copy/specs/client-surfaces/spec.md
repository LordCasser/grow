## ADDED Requirements

### Requirement: Goal detail overlay supports click-to-copy for the current objective and completion report
Pager 的顶栏 Goal 详情窗口 SHALL 提供可点击的复制入口与对应键盘快捷键，允许用户在所有 Goal 状态（含 Active、Paused、Blocked、BudgetLimited 及 Complete）一键复制当前 Goal 的原始目标文本，并在 Complete 且存在归档完成报告时支持一键复制完成报告原文。复制触发后 SHALL 通过共享剪贴板通路写入，并在详情窗口内可见展示复制反馈 toast，不被弹窗背景遮挡。

#### Scenario: Click copy on a completed Goal detail overlay
- **WHEN** 用户在 `Complete` 状态下展开顶栏 Goal 详情窗口并点击 `[Copy goal]` 或 `[Copy report]`
- **THEN** 分别将未引入折行噪声的当前 Goal 目标原文或归档完成报告原文写入共享剪贴板，并在详情窗口内展示复制结果 toast。

#### Scenario: Click copy on an active or stopped Goal detail overlay
- **WHEN** 用户在 `Active`、`Paused`、`Blocked` 或 `BudgetLimited` 状态下展开顶栏 Goal 详情窗口并点击 `[Copy goal]`（窄屏下为 `[Copy]`）或按 `c` / `y`
- **THEN** 将当前 Goal 的原始目标文本写入共享剪贴板并展示复制反馈，窗口保持打开且既有滚动与关闭交互不受影响。

#### Scenario: Keyboard copy shortcut for completed report
- **WHEN** 用户在包含归档完成报告的 `Complete` Goal 详情窗口按下 `r`
- **THEN** 将归档完成报告原文写入共享剪贴板并展示复制反馈；在未完成或无归档报告时按 `r` 不覆盖剪贴板。
