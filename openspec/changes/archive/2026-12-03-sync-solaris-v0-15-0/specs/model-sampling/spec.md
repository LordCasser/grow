## ADDED Requirements

### Requirement: Tool call arguments integrity and context-aware output budgets via Solaris v0.15.0
Grow v3 运行时 SHALL 链接 `solaris-agent` `v0.15.0` 并沿用其默认 `ContextOptions` 自适应工具输出配额与 per-model `contextTokens` 声明。单次不超过 `256 KiB` 序列化字节的工具调用参数（含大文件 `write`/`edit`）SHALL 在会话历史与多轮 `anthropic-messages` 回放中保持完整合法 JSON 而不被截断或静默退化为 `{}`；常规工具输出 SHALL 按生效模型 `contextTokens` 的 10%（默认封顶 `256 KiB`、缺省兜底 `64 KiB`）动态内联交付，避免对大窗口模型在 `8 KiB` 处过早触发 `artifactRef` 外置。

#### Scenario: Large write tool call persists and replays without corruption
- **WHEN** 模型在 `anthropic-messages` 会话中发起参数超过 4 KiB（如 16 KiB 文件内容）的 `write` 工具调用并进入下一轮采样
- **THEN** 持久化记录的 `toolCalls[].arguments`、下一轮回放给模型的 `tool_use.input` 与 `read_messages_page` 回读结果均保留完整合法 JSON 参数，不发生 4,096 字符截断或 `{}` 静默降级。

#### Scenario: Modest tool output stays inline on 200K-context models
- **WHEN** 生效模型声明 `contextTokens = 200_000` 且工具返回大于 `8 KiB` 且小于 `80_000 B`（如 16 KiB）的文本结果
- **THEN** 工具回执直接完整内联交付给下一轮模型采样，不触发 `artifactRef` 外置截断。
