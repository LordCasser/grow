## Context

逐一审计 Backlog 第 7、8 项所列全部 12 个 PTY 测试文件后，可将其失效根因精确归为三类：

### 类型 A：测试自身仍硬编码已退役的 v2 存储路径、配置 Schema 或已移除入口（6 项）

| 用例文件 | 当前 v2 硬编码点 | v3 真实契约与迁移方案 |
| --- | --- | --- |
| `pager/tests/pty_e2e/extensions_modal_copy_hints_pty.rs` | 输入 `/plugins` 并等待插件页复制提示 | `/plugins` 已在 v3 移除；改为打开现行扩展弹窗（`/mcp` / `/skills` / `/hooks`）验证底部复制/操作提示渲染 |
| `pager/tests/pty_e2e/reasoning_efforts_from_config_toml_menu.rs` | 写入 `reasoning_efforts = [{ value = "high", label = "ConfigHigh" }]` 并查找 `"ConfigHigh"` | v3 `ModelConfig.reasoning_efforts` 仅接受标准枚举字符串 `["low", "medium", "high", "xhigh"]`；改为配置子集（如 `["low", "high"]`）并在推理强度菜单中断言仅渲染已配置项且切换生效 |
| `pager/tests/pty_e2e/prompt_suggestion_ghost_tab_accepts.rs` | 配置 v2 默认模型名 `grow-build-0.1` 与旧单轮 mock | 对齐 `ContentController::seed_llm_config()` 的 v3 provider/model 配置，为轮末触发的 Solaris `conv.probe()` 提供确定性短建议响应，验证幽灵建议文本渲染与 `Tab` 键采纳 |
| `pager-pty-harness/tests/prompt_history_durable_quit.rs` | 第 195 行扫描 `<home>/.grow/sessions/<cwd>/<sid>/timeline.jsonl` | 改为校验 `$GROW_HOME/state/sessions/<sid>/journal.jsonl` 存在且持久记录了已提交的用户输入，重开后 `Up` 键历史召回一致 |
| `pager-pty-harness/src/scenarios/plan_approval_resume.rs` | 第 364、487 行扫描 v2 `timeline.jsonl` 与旧恢复状态 | 改为读取 `$GROW_HOME/state/sessions/<sid>/journal.jsonl`（含 Solaris `interaction:*` / `GrowSessionMeta` 保留的 Plan 状态）并按 v3 `--resume` 契约验证重开后的 Plan 衔接 |
| `cli/tests/update_notice_pty.rs` | 第 64 行按回车后等待 `"grow · Mock"` | 更新为 v3 `seed_llm_config` 下的真实会话栏模型显示或输入区提示符锚点 |

### 类型 B：流式事件与后台初始化节奏受 Solaris 1.3.0 影响需确定性门控（3 项）

- `verb_group_streaming_fold_pty.rs`：利用受控 `set_chunk_delay` SSE 节奏卡住连续只读工具在途态，验证孤立首工具保留自身 `Read s1.txt` 动作行、第二个工具到达后在途折叠为 `Reading 2 files` / `Read 2 files`，再释放等待断言终态收敛为 `Read 3 files`（v3 不把孤立单工具折叠为匿名聚合头）。
- PTY 实跑暴露的 `prompt_suggestion_ghost_tab_accepts.rs` 生产缺陷：下一提示建议获取原先只挂在 `PromptResponse` 通道成功后，若持久化 `TurnCompleted` 先赢得首次终态 finalizer，后到的 `PromptResponse` 仅合并元数据并提前返回，导致 `FetchPromptSuggestion` 永不调度；反之若 RPC 先胜则正常调度。修复为在 `TerminalOutcome` 上记录 `suggestion_eligible`，由两终态通道共享的 `AppView::maybe_prompt_suggestion_effect` 按同一条件（干净、非 bash、非取消、启用、空输入、无队列且空闲）在胜出通道恰好调度一次。
- `queued_bash_promotion_renders_output_pty.rs`：核查 v3 下运行中排队 `! <cmd>` 本地命令在主轮完成后的提拔路径（`execute_local_bash_turn_for` / Pager 队列排空）确保输出块完整上屏。
  - 实跑发现 v2 遗留的 `bash_immediate` 分支在轮次运行中把本地 `!` 命令直接送到 `Effect::SendBashCommand`，同时合成永不确认的 server queue echo；这会提前执行命令并让本地 `local-bash-*` 的 `TurnCompleted` 误终结仍在流式输出的主轮次。v3 的本地 bash 不受 Solaris server queue 管理，因此移除该分支，统一进入 `AgentSession` 本地 FIFO，空闲时立即 drain，运行中等待当前前景终态后由共享 drain 提拔；`RuntimeEvent::ToolCallState` 对本地用户 bash 补上顶层 `_meta.bash_mode = true` 标记，使工具块以 `Run (user)` 展开显示输出；`stream/tracker.rs` 的 Execute completed 分支在无 structured `ToolOutput::Bash` 时回退读取 ACP `content_text`，避免本地 bash 的 plain-string `output_text` 被静默丢弃。
- `minimal_parked_plan_*` 实跑暴露 PlanApproval 身份混用：事件把 Solaris `interactionId` 填入 Pager 的 `tool_call_id`，而 tracker pending tool row keyed by `callRef`，导致 Minimal 的 plan block 无法锚定到 pending `plan_control` 行、追加在该不可提交行之后而永不进入原生 scrollback。修复为 `InteractionPrompt::PlanApproval` 携带 `tool_call_id = callRef`，`PlanApprovalViewState` 分离 `interaction_id`（`InteractionSettled` 结算）与 `tool_call_id`（pending anchor 与按修订去重）；同时为无 `line_viewer` 的 Minimal 审批条补上 Preview `s` 聚焦反馈快捷键，并在 Ctrl+C 清除 `PendingAction` 却得到 `Unchanged` 时返回 `Changed` 以保证 Minimal 提示重绘消失。
- `minimal_ctrl_d_confirms_and_quits.rs`：核对 v3 下 `GROW_LOG_FILE` 中 `prompt_history_applied` 日志目标路径（模块重命名或 tracing target 变化）与 `Ctrl+D` 二次确认退出时序，优先用可观察 UI/进程状态或精确匹配的当前模块靶标替代脆弱的内部模块路径字符串硬编码。

### 类型 D：v3 内置 runtime 下的 PlanApproval / Retained Plan 全链路

`plan_approval_resume` 三项实跑连续暴露 v2 Shell 迁移到 v3 内置 `grow-runtime` 后未接齐的审批链路：

- Full TUI 只在 `PromptResponse` 侧展示审批，`RuntimeEvent::InteractionRequested(PlanApproval)` 到达时没有调用 `show_plan_preview_if_available()`，导致计划正文与 `s request changes` / `q abandon` 不可见；在 approval 构造后打开同一个 canonical preview，并在 `InteractionSettled` 清理 viewer。
- Pager 原先自行用本地 preview 计数 +1 和 SHA-256 构造 `submissionId`/revision/hash，与 runtime `RetainedPlanState` 的递增 submission/revision 和 blake3 hash 不一致；`InteractionPrompt::PlanApproval` 改为携带 runtime 权威 `submission_id`/`artifact_revision`/`artifact_hash`，Pager 原样保存并回传响应身份。
- `InteractionResolution::PlanApproval` 原先只有 `approved: bool`，把 `Approved/Cancelled/Abandoned/Deferred` 四种决定压成二元值，且 `QueryPlanDecisionStatus` 返回旧的 `approved/rejected` 字段；Pager 期待 `accepted + receipt`，于是决定永远停留在 check confirmation 并阻塞下一次提交。现在 runtime 保留 typed `PlanApprovalOutcome` 与 `PlanDecisionReceipt`，durable `interactions().resolve` 后发布 `RuntimeEvent::PlanDecisionAccepted`；Pager 精确核对 session/binding/submission/decision/action/feedback 并释放确认界面，查询只返回匹配 `accepted` 或 `unconfirmed`。
- Defer 需要结束当前 live turn 且不采样实现步骤：runtime 以 `plan_outcome: deferred` 结算 interaction、保留候选未批准（`approved: None`）、记录 durable decision，并用带 `plan-defer-<iid>` 的 cancel directive 结束该轮；watch 只把这次 defer 结算投影为正常 `TurnCompleted`（其他用户取消仍是 `TurnCancelled`），Pager 因而显示正常耗时而不是遗留实现 turn。
- 优雅退出原先调用 `close_active_session("suspend_for_exit")`，Solaris close 会取消活动 turn 与 pending HITL，导致 `--continue` 后无法恢复 live approval。现在 `SuspendForExit` 调用 `RuntimeController::prepare_suspend_for_exit()`，退出 `shutdown()` 释放后台资源但跳过 `session.close()`/`server.close()`，让 pending interaction 与 turn 以 pending 状态留盘；新进程 `load_session` 的 `recover()` 与 interaction replay 重新挂起 waiter。
- `RetainedPlanState` 原先只在内存且 `ReviewRetainedPlan` effect 仅回传旧 `approved/pending` 状态，defer/重启后无法 `/plan view` 或 `r review`。现在 `open_or_create_volume` 从 main messages 的 `plan_control(submit|amend|complete)` 与已结算 interaction 重建 retained plan 与决定回执；`ReviewRetainedPlan` 调用 `review_retained_plan_for` 为同一 submission/revision/hash 创建 runtime-owned review approval，批准后切 Normal 并只提交一次实现 turn。
- `plan_control(complete)` 成功投影为 `[Plan: Complete]`，并把 report 写入 `PlanArtifactPreview.completion_report`；同时 PTY fixture 把已按 v3 契约移除的 `/view-plan` 迁移为 `/plan view`，`update_notice_pty` 适配 Welcome 首次 Ctrl+Q 立即退出与活动会话二次确认的差异。

### 类型 C：核心视口布局与 Minimal 原生滚动契约验证（3 项）

- `resize_preserves_scroll_position.rs`（水平缩窄终端时非跟随态逻辑锚点不跳行）；
- `minimal_parked_plan_commits_to_scrollback.rs` 与 `minimal_parked_plan_survives_quit.rs`（Minimal 模式下 `plan_control` 进入待审批挂起时，完整长计划正文已提交至终端原生 scrollback 而非仅截断在底部临时活动区）。
- 执行策略：在 v3 `ContentController`（Solaris `InteractionChannel` 承载 `plan_control` HITL 挂起）下直接实跑这 3 项测试；若因测试夹具中 `plan_control` 工具入参或 mock 交互挂载方式与 v3 差异导致失败则更新夹具；若暴露 Pager `ScrollbackState` 宽度重排锚点或 Minimal parked-plan 提交时机回归，则在 Pager 对应状态机内根源修复。
