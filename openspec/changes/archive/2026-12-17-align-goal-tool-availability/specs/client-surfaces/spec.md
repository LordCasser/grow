## ADDED Requirements

### Requirement: Live tool failures retain the host explanation

Grow SHALL 在实时失败事件中保留同一调用的工具错误说明，即使 SDK 只返回通用错误码。

#### Scenario: 本地工具执行失败
- **WHEN** 主会话或子会话工具返回具体失败说明，Solaris 实时事件只保留通用执行错误码
- **THEN** Pager 的工具块显示这次调用的说明，状态仍为失败，不以其他调用的输出填补。

#### Scenario: 失败后再打开子会话
- **WHEN** 打开活跃会话的历史页或完整记录，同一调用的错误说明仍在宿主的调用缓存中
- **THEN** 该调用的通用错误说明补为对应的具体原因，保留回执错误码，缓存缺失时原样读取持久回执。不同步骤复用模型的 callId 时，按 Solaris 的 callRef 区分回执。

#### Scenario: 调用取消或缺少具体说明
- **WHEN** 运行时裁定调用取消或超时，或宿主没有对应错误说明
- **THEN** 保留运行时给出的终态与错误信息。
