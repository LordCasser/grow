# Proposal: Fix Grow v3 Queue, Turn Lifecycle, Watchdog, Rewind, Background Wake, and Headless Contracts

## Why

独立逐项代码核验（`grow` v3.1.1 × `solaris-agent` v2.0.1）确认了一组跨层协议与状态机缺陷，直接导致 TUI 中消息永久滞留在队列区（随后触发自维持队列污染循环并死锁本地队列）、会话/回合结束后重复或无提问气泡地连续打印 `"Worked for ..."`、QueuePane 编辑必败、并发工具批次提前抽走排队消息、`/rewind` 宿主状态残留、后台命令正常完成不唤醒主会话，以及 `grow -p --wait-for-background` 截断汇总回合。

### 独立核验结论（批判性筛选）

| 编号 | 原报告主张 | 独立核验结论 | 实证与修正 |
| --- | --- | --- | --- |
| P0-1 | 发送与队列对账断裂导致乐观回显永久滞留并形成自维持循环 | **确认（致命）** | `dispatch/prompt.rs` 推入乐观回显后发 `Effect::SendPrompt`（成功返回空操作）；`controller.rs::submit_prompt_with_skills_for` 在 `!is_root_conversation_active`（收尾 TOCTOU 或 Solaris `paused`）直发 `submit_parts` 时既不发 `QueueUpdated` 也不发 `UserPromptAccepted`（普通发送）。此外 `handle_prompt_response` 失败退休乐观回显时缺少 `sync_queue_pane()`。 |
| P0-2 | WatchStream 空闲排空漏发 `UserPromptAccepted` | **确认（致命）** | `controller.rs::project_watch_event("conversation_state", idle)` 重复实现了排空逻辑却漏发 `RuntimeEvent::UserPromptAccepted`，且 `submit_queued_prompt` 传 `None` 丢失队列项身份。 |
| P0-3 | `runtime_handler.rs` 终态强行调 `ensure_streaming_turn_active` 并自比对 `current_prompt_id` | **确认（高危）** | `TurnCompleted` / `TurnFailed` / `TurnCancelled` 强行把 `Idle` 拉起为 `TurnRunning` 并用自身 `current_prompt_id` 结算，制造虚假 `"Worked for 0.0s"` 或在 `TurnSubmitting` 期提前误杀新回合。 |
| P0-4 | `query_prompt_status_for` 未命中客户端 `prompt_id` 穿透回退到 `turns.last()` | **确认（高危）** | `controller.rs:3806-3853` 在明确传入 `prompt_id = Some(pid)` 未命中时未返回 `Absent`，穿透读取上一轮 `turns.last()` 触发提前误结算与双倍 `"Worked for ..."`。 |
| P1-1 | QueuePane Hold 编辑 100% 必败 | **确认（高危），且根因比原报告更深** | 原报告误称 `hold_for_edit` 不递增 `item.version`；实查 `queue.rs:107` 确实递增了 `item.version`（`release_edit` 亦然），同时 `effects/mod.rs:1388` 硬编码返回 `expected_version + 1`。若仅改 `effects/mod.rs` 会令 Hold 通过但随后 Save/Remove 因 `expected_version` 不匹配而 100% 失败。`item.version` 应只代表内容修订号（仅 `edit_text` 递增），`DraftQueue.version` 代表快照版本号。 |
| P1-2 | 乐观队列 ID 失配 + Enter Send-Now 被永久吞没 | **确认（高危）** | `DraftQueue` 丢弃客户端 `prompt_id` 改发 `"q-N"`；`resolve_send_now_awaiting_confirm` 被标为 `#[cfg(test)]` 生产永不调用；`RuntimeEvent::QueueUpdated` 不清理 `optimistic_prompt_echoes` / `optimistic_queue_ids`。 |
| P1-3 | Minimal 提交前沿被 Thinking/Backgrounded 阻塞 + 多唤醒链连续 `Worked for ...` | **驳回（大部分非缺陷/按契约设计）** | 实查 `tracker.rs`：`handle_agent_chunk`、`handle_tool_call`、`prepare_sampling_preview`、`handle_sampling_attempt`、`finish_streaming_for_interjection`、`finish_turn` 均已调用 `finish_thinking`；Grow 所有工具均设 `opts.background = None` 且进行中工具块原地更新不可提前打印提交；独立唤醒回合各自输出 `"Worked for ..."` 是 `endline_wakeups_close_with_markers.rs` 明确契约。不引入无根据改动。 |
| P1-4 | 并发工具批次提前误抽 Steer、`Backgrounded` 误判步边界、`combine_queued_prompts` 对服务端队列失效 | **确认（中高）** | 并发批次首个快工具完成即抽走 `DraftQueue` 并发送 Solaris `"steer"`，提前剥夺用户编辑权且可能在 Solaris 侧唤醒同批次 `ask_user` / `conversation_observe(wait=true)`；`Backgrounded` 不应作为步边界；`[ui].combine_queued_prompts` 在 `DraftQueue` 排空路径完全未接线。 |
| P2-1 | `/rewind` 状态残留；后台命令 `exit_code == 0` 漏唤醒；Headless `--wait-for-background` 截断汇总回合 | **确认（中等），且发现附加遗漏** | (a) `rewind_session_for_at_head` 漏重建 `retained_plan`/`plan_approved`/`pending_plan_review`、漏同步 `activeBinding` 中的 `behavior`/`agent`，显式 `/rewind` 应清理过期 `draft_queue`（但 `withdraw_prompt_for` 仅撤回当前提交，须保留队列中其他草稿）；(b) `tools.rs::TaskCompleted` 漏唤醒 `exit_code == 0` / 信号退出 / monitor 自然退出，且漏检 `snap.block_waited` 与 `snap.explicitly_killed` 抑制条件；(c) `headless.rs` 首轮 `TurnCompleted` 即退出循环且 `wait_for_background_work` 未检查 `"main"` 活跃状态。 |

## What Changes

1. **统一客户端 `prompt_id` 身份与队列对账闭环（P0-1 / P0-2 / P1-2）**
   - `DraftQueue` 保留客户端传入的 `prompt_id` 作为队列项 `id`（缺省或冲突时回退生成 `"q-N"`）；`submit_queued_prompt` 将 `Some(&draft.id)` 透传至 `compose_prompt_request_id`。
   - `submit_prompt_with_skills_for` 直发 `submit_parts` 后广播 `UserPromptAccepted { message_id: Some(prompt_id), is_interjection: false }` 与 `QueueUpdated(snapshot.items)`；`project_watch_event` 空闲排空统一复用共享排空逻辑补发 `UserPromptAccepted`。
   - `RuntimeEvent::QueueUpdated`、`UserPromptAccepted`、`TurnStarted` 及 `handle_prompt_response` 闭环清理 `optimistic_prompt_echoes` 与 `optimistic_queue_ids`；启用非测试态 `resolve_send_now_awaiting_confirm` 在队列确认后自动派发挂起的 `Effect::QueueInterject`。
2. **修复终态结算身份门控与看门狗作用域（P0-3 / P0-4）**
   - 为 `RuntimeEvent::{TurnStarted, TurnCompleted, TurnFailed, TurnCancelled}` 增加 `prompt_id: Option<String>`（由 Solaris `requestId` 或本地 `! <cmd>` 提交身份提取）。
   - `runtime_handler.rs` 终态分支移除 `ensure_streaming_turn_active`，禁止从 `Idle` 复活打出 `"Worked for 0.0s"`，改用事件自身身份进入 `finalize_turn_from_durable_terminal` 的 First-Wins 门控。
   - `query_prompt_status_for` 在显式提供 `prompt_id = Some(pid)` 且未命中 `turns` 或 `draft_queue` 时直接返回 `PromptStatusSnapshot::Absent`，绝不穿透回退到 `turns.last()`。
3. **修复 QueuePane Hold 版本号语义与并发工具步边界 Steer（P1-1 / P1-4）**
   - `DraftQueue::hold_for_edit` 与 `release_edit` 仅递增队列快照 `self.version`，保持条目内容修订 `item.version` 不变并返回真实确认版本号；`queue_hold_for_edit_for` 校验 `expected_version` 与锁归属；`Effect::QueueHoldEdit` 回传真实版本号。
   - 从 `is_main_tool_step_boundary` 移除 `ToolCallLifecycle::Backgrounded`；在工具尾部与 Watch 步边界检查 `session.tool_facts` 与待决 `interactions`，仅在 `"main"` 当前批次再无其他在途前台工具或交互时才抽取 `DraftQueue` 为 `"steer"`。
   - 在 `RuntimeConfig` 与 `DraftQueue` 接线 `[ui].combine_queued_prompts`，按设定合并连续未锁定纯文本草稿并逐条发送 `UserPromptAccepted` 气泡。
4. **修复 `/rewind` 状态重建、后台任务自动唤醒与 Headless 后台等待循环（P2-1）**
   - `rewind_session_for_at_head` 重建 `retained_plan`/`plan_approved`、清空 `pending_plan_review`、从 `main` 的 `activeBinding` 同步 `behavior`/`agent`，并在显式 `/rewind`（非 `withdraw_prompt_for`）时清空 `draft_queue` 并广播 `QueueUpdated`。
   - `spawn_tool_notification_pump` 处理 `ToolNotification::TaskCompleted(snap)` 时遵守 `!snap.block_waited && !snap.explicitly_killed` 守卫，对正常退出（`exit_code == 0`）、失败/信号退出及 monitor 自然退出统一通过 `post_to_inbox(wake: "always")` 唤醒 `"main"`。
   - `wait_for_background_work` 与 `headless.rs` 在 `opts.wait_for_background` 开启时持续消费 `"main"` 事件流，直到后台任务、子会话及主会话唤醒汇总回合全部结算或达到超时。

## Impact

- 涉及 crate：`crates/grow-runtime`、`crates/codegen/pager`。
- 涉及 OpenSpec 规范：`input-admission`、`solaris-runtime-host`、`client-surfaces`。
- 无需修改 `solaris-agent` 外部依赖。
