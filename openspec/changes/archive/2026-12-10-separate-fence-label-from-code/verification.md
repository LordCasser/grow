会话原文的起始围栏为 ```` ```bash ````，下一行是 `gemini-proxy`。在未修改的解析器上运行 `visible_fence_label_precedes_code_during_streaming_and_replay`，首个断言得到单行 `bashgemini-proxy`。

该回归比较流式输出、流结束和完整回放，并分别开启和关闭语法高亮。断言同时检查显示的两行、正文对应的行、以及原文中可复制的命令。隐藏标签、无标签、标签尾随空格和 CRLF 也有覆盖。

- `cargo test --locked --offline -p markdown` 通过 506 项，忽略 1 项单测和 3 项文档示例。
- `env -u NO_COLOR cargo test --locked --offline -p pager --lib scrollback::blocks:: -- --test-threads=1` 通过 333 项，忽略 1 项。首次运行时环境的 `NO_COLOR=1` 使编辑 diff 的颜色断言失败。启用颜色并行运行时另有后台任务主题颜色断言失败，启用颜色串行运行后全部通过。
- `git diff --check` 通过。对比 HEAD 后确认 `cargo fmt -p markdown -- --check` 报告的差异均为已有格式。
