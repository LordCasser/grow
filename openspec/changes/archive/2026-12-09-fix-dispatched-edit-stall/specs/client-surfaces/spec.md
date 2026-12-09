## ADDED Requirements

### Requirement: Dispatched edits leave the approval waiting state
Grow SHALL 根据派发进度显示普通工具的审批状态。Solaris 在调用记录上保留审批 ID 时，已经开始派发的调用 SHALL 显示为运行中。

实现入口见 `crates/grow-runtime/src/controller.rs` 的 `classify_tool_call_lifecycle`。

#### Scenario: 批准受保护的编辑
- **WHEN** 携带审批 ID 的编辑从等待授权转为已派发，即使调度记录仍带有早先的 queued 标记
- **THEN** 客户端将同一编辑的活动状态切换为运行中。

#### Scenario: 原生问答在派发后等待答复
- **WHEN** 内置 ask_user 在派发后打开交互并等待答复
- **THEN** 客户端继续显示等待交互。
