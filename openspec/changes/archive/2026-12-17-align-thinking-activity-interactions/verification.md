## 走查与复现

在上一轮思考预览修复之上，用 Rust 1.93.1、独立临时构建目录和 Pager 的 Ratatui 缓冲区、按键派发及点击处理入口复现。下列 8 项测试在本次修复前全部失败，修复后通过。

| 场景 | 观察与验证 |
| --- | --- |
| 组首思考被设置隐藏 | `hidden_leading_thought_leaves_enter_on_the_activity_summary` 原先第二次 Enter 会打开隐藏思考的查看器。现在提示收起，按键只收起组。 |
| 运行中的思考已处于短预览 | `collapse_from_live_thinking_preview_closes_the_activity` 验证连续两次按左方向键先收回正文、再收起活动组，当前预览仍可见。 |
| 跳到底部和手动收回 | `activity_selection_follows_visible_rows_after_jump_and_refold` 原先选到隐藏成员。现在保留显式展开项，收回后选中摘要。 |
| 隐藏选中的思考 | `hiding_selected_thinking_skips_invisible_rows` 验证隐藏唯一条目时取消选择，有回答时跳到首个可见条目。 |
| 快速分别点击摘要与首成员 | `activity_summary_and_first_member_do_not_share_a_double_click` 验证间隔 100 ms 的两种点击顺序。已有 `folded_running_activity_preview_keeps_header_and_member_click_routes_distinct` 验证同一目标的双击。 |
| 顶部裁剪了思考标题 | `selected_thinking_caret_never_replaces_clipped_body_text` 中“正文开头”的“正”原被箭头覆盖。单条和组首都验证标题可见时显示箭头，正文滚到首行时不改写。 |
| 隐藏组尾思考 | `verb_group_trailing_thought_claims_and_keeps_boundary_gap` 增加关闭思考显示的路径，折叠组之后的回答原先上移一行。现在组展开或收起均保留一行间隔。 |
| 阅读思考正文时改变终端宽度 | `resize_keeps_the_last_thinking_line_at_the_top` 验证 80 列变为 79 列时，单项和带组摘要的思考末行仍在视口顶部。 |

## 回归与基线

- `env -u NO_COLOR cargo test --locked --offline -p pager --lib -- --test-threads=1 scrollback:: app::agent_view::selection:: app::root::dispatch::tests::transcript:: replay_cmd::browser:: thinking` 通过 1,183 项，忽略 2 项手动基准测试。包含上述 8 项、上一轮旧预览回归及原有同目标双击、回放和窗口重排测试。
- `env -u NO_COLOR cargo test --locked --offline -p pager --lib -- --test-threads=1 --quiet` 通过 6,645 项，忽略 7 项，失败 1 项。测试使用终端内存缓冲区，未手动操作真实终端。
- 唯一失败项为 `welcome_typing_and_paste_stay_in_composer_until_submission`。用 `git archive HEAD` 在临时目录导出未修改的 `b6cc4b968`，单独运行同样在 `session/lifecycle.rs:1948` 失败。随后仅在临时副本记录测试状态，发现附件检测还有 1 项未完成，发送已延后。用已有剪贴板测试钩子提供无图片快照时，待处理数为 0，同一断言通过。已在 backlog 单独登记。
- `git diff --check` 通过。对修改的 Rust 文件逐一比对 HEAD，rustfmt 报告的差异均为既有格式。
- 归档前 `openspec validate --all --strict --no-interactive` 通过 18 项。
