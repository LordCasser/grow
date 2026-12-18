## 1. `pty_e2e_config_ui` 剩余 4 项用例 v3 契约迁移

- [x] 1.1 更新 `extensions_modal_copy_hints_pty.rs` 与 `reasoning_efforts_from_config_toml_menu.rs` 至 v3 扩展弹窗（`/skills`）与标准 `reasoning_efforts` 配置格式。
- [x] 1.2 更新 `prompt_suggestion_ghost_tab_accepts.rs` 与 `verb_group_streaming_fold_pty.rs`，适配 Solaris `conv.probe()` 建议探测与流式工具折叠观测窗口。
- [x] 1.3 修复持久化 `TurnCompleted` 先胜时遗漏下一提示建议获取的 Pager 缺陷，在 `TerminalOutcome` 记录建议资格并由两终态通道共享 `maybe_prompt_suggestion_effect` 调度，补充 delta spec 与单测。

## 2. `pager-pty-harness`、`cli` 与 Minimal/Scroll 8 项 PTY 用例迁移验证

- [x] 2.1 将 `pager-pty-harness` 中的 `prompt_history_durable_quit.rs` 与 `plan_approval_resume.rs` 从已删除的 v2 `timeline.jsonl` 迁至 v3 `$GROW_HOME/state/sessions/<sid>/journal.jsonl`，并更新 `crates/codegen/cli/tests/update_notice_pty.rs` 的 v3 会话就绪锚点（`test-model`）。
- [x] 2.2 核查 `resize_preserves_scroll_position`、`queued_bash_promotion_renders_output_pty`、`minimal_parked_plan_commits_to_scrollback`、`minimal_parked_plan_survives_quit`、`minimal_ctrl_d_confirms_and_quits` 的 v3 `seed_llm_config` / `plan_control` / `prompt_history_applied` 接点一致性并通过全套测试目标编译检查。
- [x] 2.3 在允许绑定本机回环端口（`127.0.0.1:0`）的宿主环境中执行全套 `--ignored` PTY 实跑验收，并纳入 `core-regression` 门禁。
- [x] 2.4 修复 `plan_approval_resume` 暴露的 v3 PlanApproval / Retained Plan 全链路缺口：Full TUI 打开 canonical plan preview；runtime 权威 submission/revision/hash 与 typed outcome + accepted receipt 推送；defer 正常结束 live turn 且不重采样；`SuspendForExit` 保留 live session 以恢复 pending waiter；从 journal 重建 retained plan 并为 `r review` 发起同 submission 审批；`plan_control complete` 投影 `[Plan: Complete]`；fixture 的 `/view-plan` 迁至 `/plan view`。
- [x] 2.5 修正 `cli/tests/update_notice_pty.rs` 退出路径：Welcome 首次 Ctrl+Q 立即退出与活动会话二次确认均可通过（首键后等待退出或补第二次确认）。
