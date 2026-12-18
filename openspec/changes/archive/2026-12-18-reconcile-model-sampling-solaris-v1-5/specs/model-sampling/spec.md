## MODIFIED Requirements

### Requirement: Tool call arguments integrity and context-aware output budgets via Solaris v0.15.0
Grow v3 运行时 SHALL 链接 `solaris-agent` `>= 1.5.0` 并沿用自 Solaris `v0.15.0` 起提供的默认 `ContextOptions` 自适应工具输出配额与 per-model `contextTokens` 声明。单次不超过 `256 KiB` 序列化字节的工具调用参数（含大文件 `write`/`edit`）SHALL 在会话历史与多轮 `anthropic-messages` 回放中保持完整合法 JSON 而不被截断或静默退化为 `{}`；常规工具输出 SHALL 按生效模型 `contextTokens` 的 10%（默认封顶 `256 KiB`、缺省兜底 `64 KiB`）动态内联交付，避免对大窗口模型在 `8 KiB` 处过早触发 `artifactRef` 外置。

#### Scenario: Large write tool call persists and replays without corruption
- **WHEN** 模型在 `anthropic-messages` 会话中发起参数超过 4 KiB（如 16 KiB 文件内容）的 `write` 工具调用并进入下一轮采样
- **THEN** 持久化记录的 `toolCalls[].arguments`、下一轮回放给模型的 `tool_use.input` 与 `read_messages_page` 回读结果均保留完整合法 JSON 参数，不发生 4,096 字符截断或 `{}` 静默降级。

#### Scenario: Modest tool output stays inline on 200K-context models
- **WHEN** 生效模型声明 `contextTokens = 200_000` 且工具返回大于 `8 KiB` 且小于 `80_000 B`（如 16 KiB）的文本结果
- **THEN** 工具回执直接完整内联交付给下一轮模型采样，不触发 `artifactRef` 外置截断。

### Requirement: Grow uses the public Solaris SDK and surfaces sanitized bounded upstream error diagnostics
Grow v3 SHALL link `solaris-agent` `>= 1.5.0` from the public crates.io registry with `default-features = false, features = ["rustls-no-provider"]` (zero `aws-lc-sys`/`aws-lc-rs` crates) so embedded SDK version metadata reflects the linked `solaris-agent` version and upstream `invalid_request` context-overflow errors participate in Solaris's automatic blocking compaction recovery. When formatting Solaris model error `details` for `RuntimeEvent::TurnFailed`, `RuntimeEvent::AttemptRetry`, Goal pause reasons, and persisted-turn watchdog recovery (`query_prompt_status_for`), `grow-runtime` SHALL include `details.status`, `details.upstream.type`, deduplicated `details.upstream.code`, and non-redundant `details.upstream.message` (separated from structured metadata by `" — "`, suppressing `upstream.message` when structured metadata is present and `upstream.message` matches `upstream.type`, `upstream.code`, or top-level `code` ASCII case-insensitively). Before emission or persistence, `grow-runtime` SHALL sanitize `upstream.message` and `/error/message` by normalizing `\r`, `\t`, `\x0B`, and `\x0C` to line breaks prior to stripping ANSI/VT escape sequences, removing remaining control characters and Unicode bidi overrides, and collapsing whitespace to safe single-line display text. `grow-runtime` SHALL own the canonical `format_turn_failed_detail` formatter (including a fallback explanation for `model-auth`) shared by both live `TurnFailed` handling in Pager and persisted-turn recovery in `query_prompt_status_for`. Pager's single-line retry activity indicator (`format_attempt_retry_reason`) SHALL strip any `" — <upstream.message>"` suffix before selecting the compact transport reason, Pager's `AgentError` terminal notification body SHALL be clamped to a compact single-line preview (`<= 200` chars with `"…"`) while keeping the full sanitized error in scrollback, `emit_notification` SHALL strip control characters (`\x07`, `\x1b`, and other C0/DEL/C1 controls) from notification `title` and `body` before constructing OSC/DCS sequences, and headless mode SHALL map `"context-overflow"` to `stop_reason = "context_window_exceeded"` across both cancel-drain and main-loop `TurnFailed` paths.

#### Scenario: Upstream SSE and HTTP 400 error messages pass through to TurnFailed and watchdog recovery safely
- **WHEN** an upstream provider returns an SSE error frame (`type: "invalid_request"`, `message: "This content was flagged for possible cybersecurity risk..."`) or an HTTP 400 error (`type: "invalid_request_error"`, `code: "invalid_schema"`, `message: "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m"`)
- **THEN** `grow-runtime` emits `RuntimeEvent::TurnFailed` and reports `query_prompt_status_for` with identical formatted detail containing structured metadata (`HTTP 400`, `upstream.type`, deduplicated `upstream.code`) followed by `" — "` and the ANSI/control-stripped single-line upstream message (preserving spaces across tabs and carriage returns) so TUI, minimal, and headless surfaces display the actual upstream reason without terminal escape injection.

#### Scenario: Compact retry indicator ignores verbose upstream message tail
- **WHEN** a retryable `transport` attempt fails with `details` containing `transport.source = "http-response-5xx"`, `transport.status = 502`, and a multi-hundred-character `upstream.message`
- **THEN** `RuntimeEvent::AttemptRetry.detail` preserves the full sanitized diagnostic while Pager's `format_attempt_retry_reason` trims at `" — "` and renders `"http-response-5xx, HTTP 502"` in the single-line status bar.

#### Scenario: Terminal notifications clamp verbose errors and strip OSC/DCS control bytes
- **WHEN** a turn fails with a sanitized multi-hundred-character upstream error (up to 4096 bytes) or a notification `title`/`body` contains embedded BEL (`\x07`) or ESC (`\x1b`) characters
- **THEN** Pager's scrollback `SessionEvent::TurnFailed` block retains the full sanitized error, `terminal_notification` clamps the `AgentError` notification body to at most 200 characters ending in `"…"`, and `emit_notification` strips embedded control characters before writing OSC 9 / OSC 99 / OSC 777 / tmux DCS passthrough sequences.

#### Scenario: Upstream invalid_request context overflow triggers automatic blocking compaction
- **WHEN** a Grow session using crates.io `solaris-agent` `>= 1.5.0` receives an HTTP 400 response with `{"error":{"type":"invalid_request","message":"prompt is too long: 150000 tokens > 128000 maximum"}}` on a turn with compactable history
- **THEN** Solaris classifies the error as `context-overflow`, executes blocking compaction, retries the turn on the compacted history, and completes without failing as `invalid-request`; if a `context-overflow` still reaches `TurnFailed` in either the cancel-drain or main loop, headless mode maps it to `stop_reason = "context_window_exceeded"`.

#### Scenario: Deferred tools use the published discovery contract
- **WHEN** a Grow session discovers a connected deferred MCP tool by description and then selects its canonical name with `search_tools({names})`
- **THEN** the initial request exposes the SDK catalog, the fuzzy receipt reports the matching tool and no admissions, and the tool schema appears only in the request after successful selection. An unavailable name in a batch admits nothing.

#### Scenario: Search a large Skill catalog
- **WHEN** the active profile's Skill catalog exceeds its inline budget and a Skill ID also occurs in other descriptions
- **THEN** Grow uses the SDK's native `search_skills` ranking and receives the exact ID first with the total before limiting. Loading a Skill body remains a separate action.
