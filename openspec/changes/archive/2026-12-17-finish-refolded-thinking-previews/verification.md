# 验证

- 收起后开始下一段。修复前，在 Pager 终端缓冲区复现了同一组摘要下的 `Thought for 0.1s`、省略行、旧正文和下一段 `Thinking…`。最终的 `refolded_thinking_preview_yields_to_the_next_thought` 在两次读取之间操作思考块，验证运行时仍有短预览，结束后仅保留工具摘要和当前预览。重新展开组可见耗时，展开旧思考可见首行。
- 保持单项展开。`pinned_thinking_keeps_user_mode_across_finish_triggers` 和 `unified_activity_preserves_manual_bodies_and_group_across_live_updates_and_resize` 通过，覆盖工具开始、回答、流切换、回合结束及窗口变宽和变窄。
- 使用 Rust 1.93.1 和独立临时构建目录执行 `env -u NO_COLOR cargo test --locked --offline -p pager --lib -- --test-threads=1 scrollback:: stream::tracker:: thinking`。1,245 项通过，2 项手动基准测试按原标记忽略。验证使用终端渲染缓冲区，未连接外部模型。
- `git diff --check` 通过。对修改的 Rust 文件运行 rustfmt 检查，与 HEAD 对比仅有 `render.rs` 既有的 `SubagentBlock::started` 调用换行差异。
- 归档前 `openspec validate --all --strict --no-interactive` 通过 18 项。
