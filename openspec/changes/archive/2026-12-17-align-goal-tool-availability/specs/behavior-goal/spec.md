## ADDED Requirements

### Requirement: Goal read availability follows session state

Grow SHALL 仅在会话存在可读的 Goal 时向模型提供 get_goal。该条件作用于主会话以及新建、已打开和恢复的子会话，且不扩大任何会话的原有权限。

#### Scenario: 主会话和子会话没有目标
- **WHEN** 当前会话没有 Goal，或用户清除了 Goal
- **THEN** 接下来的模型请求不提供 get_goal，主会话原有的目标创建入口保持可用。

#### Scenario: 目标在会话中出现或恢复
- **WHEN** 用户设置目标、首次 Goal 提示自动创建目标、create_goal 成功，或重新打开有目标的会话
- **THEN** 允许读取目标的主会话与子会话都能查询，暂停或完成不影响读取。

#### Scenario: 用户限制目标工具
- **WHEN** 无目标时用户启用 get_goal，或设置了禁用后创建目标
- **THEN** 前者在目标出现前仍不可用，后者保持禁用，子会话不获得创建或修改权限。
