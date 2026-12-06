# Backlog

这里只保留当前 Grow v3.0（Solaris Core）架构下仍然有效、已有明确边界或启动门槛的独立待办事项。已归档的 v2.6.x 历史记录与修复验证均保留在 `openspec/changes/archive/`，不再在此重复罗列。

## 进行中或已立案但尚未实施的独立提案

- **MCP 多轮 elicitation**：宿主 SDK 接点仍未通过既定门槛，保留 [提案与任务](changes/add-mcp-multi-round-elicitation/tasks.md)。
- **子会话模型池选择（`select-subagent-model-pool`）**：保留独立设计门槛，见 [提案](changes/select-subagent-model-pool/proposal.md)。

## 跨版本保留的工程边界与性能债务

| 项目 | 独立 owner / 修复边界 | 当前证据与启动门槛 |
| --- | --- | --- |
| macOS 文件监听退役抖动 · P2 | 通用 fsnotify watcher 的 native `Drop`/join 与进程退出尾部 | 历史长会话验证中曾观察到个别轮次退出尾部等待约 4.7s，源码存在同步 join；需采集动态栈后独立定位，不借机重写通用 fsnotify backend。 |
| MD-1 · 已测量性能债务 | `crates/codegen/markdown` 开放 fence 输出复用边界 | 见 [优化构建测量](changes/archive/2026-11-09-measure-open-fence-copy-costs/verification.md)：累计复制呈二次增长，实际增长帧中位 7.772ms、最大 8.638ms；待独立优化生产表示。 |
| 共享布局以外的字素边界 | `ratatui-inline/src/segment.rs`（ANSI 行按 scalar 计宽）与 `pager-render/src/render/terminal_output.rs::TermSink::put`（按字符推进） | 见 [字素布局修复](changes/archive/2026-11-03-fix-tui-grapheme-layout/design.md)；出现对应 Minimal resize、带 cursor movement 的宽字符输出或跨 span 组合符号复现后独立处理。 |
| Agent 公共实体用途核对 | `crates/codegen/agent` 中 `ToolExecConfig`/Retry 与 preset 公开接口消费者确认 | 见 [配置报告](changes/archive/2026-11-05-audit-grow-architecture-across-versions/reviews/agent-config.md)；确认无外部产品消费后再窄删除或收缩依赖。 |
| `ProcessScope` supervisor 与 leader reap 身份同步 | `crates/codegen/tty-utils/src/process_scope.rs` 全局 `kill_all` 与终结收尾交错 | 见 [命令组审查](changes/archive/2026-11-04-finish-command-groups-before-leader-reap/review.md)；待可控 PID/PGID 复用环境验证后再定最小同步机制。 |
| `pty_e2e_config_ui` 剩余 v2→v3 用例对齐 | `/plugins` 已移除、`reasoning_efforts` 取消自定义标签、`prompt_suggestion` mock probe、`verb_group_streaming_fold_pty` 节奏断言 | `pty_e2e_smoke` 已 29/29 全绿，`pty_e2e_config_ui` 11/15 通过；其余 4 项属 v2 功能移除或测试节奏漂移，需按 v3 契约单独清理或改写。 |
| `pager-pty-harness` 与剩余 v2→v3 PTY 用例迁移 | `plan_approval_resume.rs` / `prompt_history_durable_quit.rs`（仍读取已删除的 v2 `sessions/<cwd>/<sid>/timeline.jsonl`）、`resize_preserves_scroll_position`、`queued_bash_promotion_renders_output_pty`、`minimal_parked_plan_commits_to_scrollback`、`minimal_parked_plan_survives_quit`、`minimal_ctrl_d_confirms_and_quits`、`crates/codegen/cli/tests/update_notice_pty.rs`（仍等待 `"grow · Mock"`） | v3 会话已迁至 Solaris `$GROW_HOME/state/sessions/<sid>/journal.jsonl`，且 minimal 模式 parked-plan / Ctrl+C 清除确认与旧 mock 标头存在 v2→v3 漂移；上述 PTY 用例需按 v3 存储与 UI 契约单独迁写，未迁写前不纳入 `core-regression` 阻断门禁。 |
| `local-coordination` 主规范 v2 残留条文对账 | `openspec/specs/local-coordination/spec.md` 与 `docs/architecture/local-coordination.md` | 仍保留 v2 `crates/codegen/shell` 跨进程 peer IPC / ACP 协调条文与已删除的 `scripts/test_local_coordination.py` 引用；待 v3 多会话/跨会话协调边界稳定后独立清理对账。 |
| v3 宿主侧 `/skill` 斜杠展开缺失 | `crates/codegen/pager/src/app/root/effects/helpers.rs::blocks_to_content_parts` 与 `crates/grow-runtime/src/controller.rs::submit_prompt_for` | Pager 将用户 `/skill` 写入 `meta["grow/skillSelection"]` 但转换到 `ContentPart` 时丢弃，导致 `disable_model_invocation: true` 的仅用户斜杠技能在 v3 无法由宿主展开；待独立 change 补齐宿主侧显式技能展开与 `$ARGUMENTS` 传递。 |
| `render_agent_system_prompt_with_rules` 预加载技能错误处理与模板边界 | `crates/grow-runtime/src/presets.rs::render_agent_system_prompt_with_rules` | 当前以 `if let Ok(...)` 吞掉 `resolve_preloaded_skills` 失败并将预加载技能正文拼入经 minijinja 渲染的 `prompt_body`；需独立梳理预加载失败传播与正文免模板解释边界。 |
| 静态 Shell 白名单前置环境变量与 `/dev/null` 重定向边界 | `crates/grow-runtime/src/permission.rs`（`extract_shell_segments_for_allow` 与 `script_has_unsafe_file_redirect`） | 审计发现 `extract_shell_segments_for_allow` 会剥离 `LD_PRELOAD`/`PATH`/`RIPGREP_CONFIG_PATH` 等前置 `variable_assignment`，且 `script_has_unsafe_file_redirect` 以 `ends_with("/dev/null")` 判断安全重定向目标（可能匹配非 `/dev/null` 路径后缀）；待独立安全加固 change 处理。 |

## 明确暂缓的方向

- **Remote Control / Agent Host 跨设备使用（暂缓、未排期）**：保留方向，不实施、不设日期；未来启动时另建 change，明确身份、权限、执行 owner、断线和恢复边界。决策见 [上游主题评审](changes/archive/2026-10-18-record-upstream-review-2bdd1d6/review.md)。
