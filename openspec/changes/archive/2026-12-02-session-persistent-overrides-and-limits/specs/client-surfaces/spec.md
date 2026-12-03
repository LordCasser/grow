## ADDED Requirements

### Requirement: Runtime session hard limits control
`RuntimeController` 与 Pager SHALL 提供运行期会话硬上限检查与调整入口（`update_session_limits_for`、`session_limits_for` 与 `/limits`），封装 Solaris `Session::update_limits` 支持的 8 项正整数（`>= 1`）上限字段（`max_session_tokens`、`max_turn_steps`、`max_turn_model_calls`、`max_turn_tool_calls`、`turn_duration_ms`、`max_queued_inputs`、`stream_idle_timeout_ms`、`tool_execution_timeout_ms`）。该接口 SHALL 拒绝非正整数或未知键名，持久化生效于会话并在 `/fork` 与 `/rewind` 间保留，且 SHALL 与可重置的软性 Goal 预算保持严格解耦。

#### Scenario: 在会话中查询并调高硬上限
- **WHEN** 用户在活跃会话中执行 `/limits max_turn_steps=60 max_session_tokens=500000`，随后执行 `/limits`
- **THEN** 运行时校验各值 `>= 1` 并调用 Solaris `Session::update_limits` 持久生效，并将更新后的上限映射镜像于会话元数据；查询 `/limits` 展示当前生效的硬上限列表。

#### Scenario: 拒绝零值或未知上限字段
- **WHEN** 用户执行 `/limits max_turn_steps=0` 或 `/limits unknown_limit=10`
- **THEN** 解析或校验立即拒绝并返回清晰错误说明（提示 `Session::update_limits` 仅接受正整数且不支持清空键），不写入会话日志。
