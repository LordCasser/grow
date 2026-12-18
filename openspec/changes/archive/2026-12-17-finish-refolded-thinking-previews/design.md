运行时 `ThinkingBlock::collapse_mode(true)` 是 `Truncated`，完成时折叠态是 `Collapsed`。当前 `ScrollbackState::finish_running_with_time` 原样保留手动固定的显示模式，`member_visible` 就会把结束后的短预览当作展开内容。

在结束时按完成态解释固定的收起操作。继续使用现有的单项展开、全局思考显示模式和分组投影，保留原文与耗时。无需新增标记或在绘制时过滤旧正文。
