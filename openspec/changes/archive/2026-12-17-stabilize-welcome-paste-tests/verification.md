## 场景验证

在原测试中重现目录问答尚未创建时取值失败。此前在未修改的 HEAD 上也已[独立复现](../2026-12-17-align-thinking-activity-interactions/verification.md)。

- `welcome_typing_and_paste_stay_in_composer_until_submission` 用无图片快照走同步路径，提交前保留输入框文本。
- `welcome_submission_waits_for_paste_probe` 用不可用快照触发真实探测请求。发送时目录问答保持关闭，派发无图片的完成事件后才进入问答。
- 两个测试均验证问答中的草稿保持为 hello，选择目录前队列为空，提交后只有一项。未改动生产代码。

单独运行以上两项均通过。`env -u NO_COLOR cargo test --locked --offline -p pager --lib -- --test-threads=1 --quiet` 全量通过 6,647 项，忽略 7 项，失败 0 项。
