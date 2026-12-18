# Verification: `migrate-v3-pty-regression-suites`

## 1. 已完成的 v2 → v3 PTY 契约迁移

1. **`crates/codegen/pager/tests/pty_e2e/extensions_modal_copy_hints_pty.rs`**：从已删除的 `/plugins` 迁至 v3 `/skills` 扩展弹窗（`$GROW_HOME/skills/{copy-enabled,copy-disabled}/SKILL.md` + `[skills] disabled`），验证启用项、禁用项与空筛选结果下 `space disable` / `space enable` / `space enable/disable` 上下文底部提示（不含旧 `space toggle`）。
2. **`crates/codegen/pager/tests/pty_e2e/reasoning_efforts_from_config_toml_menu.rs`**：从已废弃的 `[{ value, label }]` 自定义标签格式迁至 v3 标准枚举 `reasoning_efforts = ["low", "high"]`，断言 `/effort ` 仅展示已配置的 `High` 与 `Low` 而不凭空合成未声明档位。
3. **`crates/codegen/pager/tests/pty_e2e/prompt_suggestion_ghost_tab_accepts.rs`**：移除旧 `grow-build-0.1` 目录守卫假设，对齐 v3 `ContentController::start()` 默认模型与轮末 Solaris `conv.probe()` 建议探测链路。
4. **`crates/codegen/pager/tests/pty_e2e/verb_group_streaming_fold_pty.rs`**：对齐 Solaris 1.3.0 `WatchStream` 因果屏障流式事件节奏，兼顾进行中/完成态单数与双数折叠标题（`Reading 2 files` / `Read 2 files`）断言。
5. **`crates/codegen/pager-pty-harness/tests/prompt_history_durable_quit.rs` & `crates/codegen/pager-pty-harness/src/scenarios/plan_approval_resume.rs`**：从已删除的 `<home>/.grow/sessions/<cwd>/<sid>/timeline.jsonl` 迁至 v3 `$GROW_HOME/state/sessions/<sid>/journal.jsonl`。
6. **`crates/codegen/cli/tests/update_notice_pty.rs`**：会话就绪锚点从旧 `"grow · Mock"` 更新为 v3 `seed_llm_config()` 默认模型 `"test-model"` + `"Starting session"` 消失校验。
7. **其余 5 项视口/队列/Minimal 用例核查**：确认 `resize_preserves_scroll_position`、`queued_bash_promotion_renders_output_pty`、`minimal_parked_plan_commits_to_scrollback`、`minimal_parked_plan_survives_quit`、`minimal_ctrl_d_confirms_and_quits` 均已使用 v3 `seed_llm_config()`、v3 `plan_control(submit)` 参数及现行 `pager::app::root::dispatch::task_result` 的 `prompt_history_applied` 日志靶标。

## 2. 宿主 PTY 实跑验收与 CI 门禁

- 在本机终端（允许回环端口绑定，`NO_COLOR` 未设置）执行：
  - `cargo test --locked -p pager --test pty_e2e_minimal -- --ignored --exact minimal::minimal_parked_plan_commits_to_scrollback::minimal_parked_plan_commits_to_scrollback minimal::minimal_parked_plan_survives_quit::minimal_parked_plan_survives_quit minimal::minimal_ctrl_d_confirms_and_quits::minimal_ctrl_d_confirms_and_quits` → 3 passed。
  - `cargo test --locked -p pager --test pty_e2e_config_ui -- --ignored --exact extensions_modal_copy_hints_pty::extensions_modal_copy_hints_pty reasoning_efforts_from_config_toml_menu::reasoning_efforts_from_config_toml_menu prompt_suggestion_ghost_tab_accepts::prompt_suggestion_ghost_tab_accepts verb_group_streaming_fold_pty::verb_group_streaming_fold_pty` → 4 passed。
  - `cargo test --locked -p pager --test pty_e2e_scroll_selection -- --ignored --exact resize_preserves_scroll_position::resize_preserves_scroll_position` → 1 passed。
  - `cargo test --locked -p pager --test pty_e2e_queue -- --ignored --exact queued_bash_promotion_renders_output_pty::queued_bash_promotion_renders_output_pty` → 1 passed。
  - `cargo test --locked -p pager-pty-harness --test prompt_history_durable_quit -- --ignored --test-threads=1` → 2 passed。
  - `cargo test --locked -p pager-pty-harness --test plan_approval_resume -- --test-threads=1` → 3 passed。
  - `cargo test --locked -p cli --test update_notice_pty -- --ignored --exact update_notices_render_in_real_terminal` → 1 passed。
- 上述迁移用例已加入 `.github/workflows/core-regression.yml` 的 `Run selected Pager PTY regressions` 门禁（使用 `scripts/run_exact_cargo_test.py` 按精确测试名执行，共 35 条门禁条目）。`python3 -m unittest discover -s scripts/tests` → 43 tests OK（1 skipped），严格校验与 CLI 冒烟测试通过。
