## ADDED Requirements

### Requirement: Goal settle policy enforces real budgets, stall detection, and single-count bounce bounds
`build_root_goal_settle_policy` SHALL 在 `ctx.bounce_count >= ctx.max_settle_bounces` 时直接返回 `SettleDecision::Settle` 且不修改 `GoalState`（禁止与后续空闲续跑处理器重复计数 `continuation_turns_used`）。轮内结算与空闲续跑 SHALL 读取真实累计会话 token 用量（经 `session.usage(None, None)`）并依据根对话真实工具推进信号判定进展，而非使用硬编码 `0` 用量或恒真进展标志；连续 3 轮无真实工具推进时 SHALL 进入 `Blocked`。

#### Scenario: 达到最大 bounce 上限时不再重复消耗续跑轮次
- **WHEN** `Goal` 处于 `Active` 且 `build_root_goal_settle_policy` 收到 `ctx.bounce_count >= ctx.max_settle_bounces`
- **THEN** 直接返回 `SettleDecision::Settle`，`continuation_turns_used` 与 `consecutive_stalls` 保持不变。

#### Scenario: 轮内结算读取真实累计 token 并触发预算暂停
- **WHEN** `Goal` 配置了 `token_budget` 且会话真实累计用量已达到或超过预算
- **THEN** 轮内结算将 `Goal` 转为 `Paused` 并返回 `SettleDecision::Pause`。

#### Scenario: 连续三轮无真实工具进展触发阻塞
- **WHEN** 活跃 `Goal` 连续 3 次结算前根对话未执行任何工具或推进活动
- **THEN** `consecutive_stalls` 递增至 3，将 `Goal` 转为 `Blocked` 并暂停续跑。

### Requirement: Optional fail-open Goal completion critic via sideband probe
当配置显式启用 `[goal].verify_completion = true`（默认关闭）且活跃会话的 `Goal` 标记为 `Completed`、草稿队列为空、未取消且 `ctx.bounce_count == 0`（小于 `max_settle_bounces`）时，`build_root_goal_settle_policy` SHALL 在有界超时（12 秒）内调用同模型（`model = None` 以保持前缀 KV Cache 复用）的只读 `ctx.probe()` 审计完成证据。任何超时、传输/模型错误、不可解析响应或 `verified == true` SHALL 严格 fail-open 返回 `SettleDecision::Settle`（绝不导致本轮失败）；仅当返回合法 JSON 且 `verified == false` 并给出具体缺失证据时，重新打开 `Goal` 为 `Active` 并最多弹回一次（`SettleDecision::Continue`）。该机制 SHALL NOT 写入 `SidebandCommit` 或合成对话记忆。

#### Scenario: Critic 超时或返回错误时严格 fail-open
- **WHEN** `[goal].verify_completion = true` 且 `ctx.probe()` 超时或返回错误
- **THEN** `build_root_goal_settle_policy` 保持 `Goal` 为 `Completed` 并返回 `SettleDecision::Settle`，不失败本轮对话。

#### Scenario: Critic 发现缺失验证证据时单次弹回并防止二次探针
- **WHEN** `[goal].verify_completion = true`、首次结算（`bounce_count == 0`）时 `ctx.probe()` 返回 `{"verified": false, "missing_evidence": "unit tests were not run"}`
- **THEN** `Goal` 重新置为 `Active` 并返回 `SettleDecision::Continue` 携带缺失证据反馈；下一轮结算（`bounce_count >= 1`）不再触发 Critic 探针。
