## Why

Grow v3 核心迁移完成后，`pty_e2e_smoke` 已 29/29 全绿，但 `openspec/backlog.md` 第 7、8 两项记录的 12 个跨套件 PTY 端到端用例仍停留在 v2 存储路径（`.grow/sessions/<cwd>/<sid>/timeline.jsonl`）、v2 配置语法（`reasoning_efforts = [{ value, label }]`）、已移除功能（`/plugins`）或 v2 UI 标头/事件时序假设（`"grow · Mock"`、旧流式折叠节奏）上，导致这部分真实终端回归长期处于 `#[ignore]` 或未纳入 `core-regression` 阻断门禁状态，削弱了对配置弹窗、Plan 审批持久化、Minimal 原生滚动及终端 resize 锚点的自动化防线。

## What Changes

- **对齐 `pty_e2e_config_ui` 剩余 4 项用例（Backlog 第 7 项）**：
  1. `extensions_modal_copy_hints_pty.rs`：v3 已移除 `/plugins`，改写为覆盖 v3 现行扩展管理弹窗（`/mcp`、`/skills`、`/hooks`）的复制提示与键盘交互；
  2. `reasoning_efforts_from_config_toml_menu.rs`：从 v2 自定义标签对象数组 `[{ value = "high", label = "ConfigHigh" }]` 迁至 v3 标准等级字符串数组 `reasoning_efforts = ["low", "high"]` 并断言菜单展示对应标准强度项；
  3. `prompt_suggestion_ghost_tab_accepts.rs`：将 v2 硬编码模型 `grow-build-0.1` 与旧 mock 响应对齐至 v3 `RuntimeController::suggest_next_prompt`（基于 Solaris `conv.probe()` 旁路探测）与现行 ghost suggestion 触发链路，验证 `Tab` 采纳建议上屏；同时修复 Pager 仅在 `PromptResponse` 通道获胜时调度下一提示获取、持久化 `TurnCompleted` 先胜时丢失建议且可能重复调度的生产缺陷；
  4. `verb_group_streaming_fold_pty.rs`：对齐 Solaris `WatchStream` 因果屏障 `delta` 合并与工具生命周期事件时序，按 v3 既有契约验证孤立首工具保留自身动作行、连续同类只读工具在流式过程中原地折叠为 `Reading 2 files` / `Read 2 files`，完成后收敛为 `Read 3 files`。
- **迁移 `pager-pty-harness`、`cli` 与 Minimal/Scroll 剩余 8 项 PTY 用例（Backlog 第 8 项）**：
  5. `crates/codegen/pager-pty-harness/src/scenarios/plan_approval_resume.rs` 与 `tests/prompt_history_durable_quit.rs`：移除对已删除 v2 `.grow/sessions/<cwd>/<sid>/timeline.jsonl` 的磁盘扫描，迁至 v3 Solaris `$GROW_HOME/state/sessions/<sid>/journal.jsonl` 卷结构及持久化历史校验；
  6. `crates/codegen/cli/tests/update_notice_pty.rs`：将欢迎页回车后等待旧 `"grow · Mock"` 标头的断言更新为 v3 会话视图就绪契约；
  7. 核查并恢复 `resize_preserves_scroll_position`、`queued_bash_promotion_renders_output_pty`、`minimal_parked_plan_commits_to_scrollback`、`minimal_parked_plan_survives_quit`、`minimal_ctrl_d_confirms_and_quits` 在 v3 运行时下的确定性通过（若复现出任何生产侧 Pager 布局锚点或 Minimal parked-plan 提交回归，按实际根源修复并视契约变化补充 delta spec）。
- 补齐 `plan_approval_resume` 实跑暴露的 v3 PlanApproval / Retained Plan 全链路：Full TUI 打开 canonical 计划预览；runtime 权威提交身份、四态决定与 accepted receipt 推送；延后轮次不重采样且正常完成；优雅退出保留 live pending interaction 供 `--continue` 恢复；从 journal 重建 retained plan 支持 `/plan view` 与 `r review` 同提交复审；完成态投影 `[Plan: Complete]`；同步 PTY fixture 的 `/plan view` 与 Welcome 单次退出契约。
- 评估将已稳定收敛的 PTY 套件重新纳入 `.github/workflows/core-regression.yml` 或本地标准回归入口，并在 `openspec/backlog.md` 核销第 7、8 两项。

## Impact

- 影响 `crates/codegen/pager/tests/`、`crates/codegen/pager-pty-harness/`、`crates/codegen/cli/tests/update_notice_pty.rs`、（若存在门禁调整）`.github/workflows/core-regression.yml` 及 `openspec/backlog.md`。
- 测试夹具对齐 v3 既有契约；PTY 实跑暴露的下一提示建议触发缺陷同闭环修复生产代码，并在本 change 的 `specs/client-surfaces/spec.md` 补充 clean turn completion 仅由胜出终态通道调度一次建议获取的 delta 契约。
