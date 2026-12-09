Grow 的主订阅同时为 Pager、headless 和子代理视图提供实时数据。使用 Session::watch_with 订阅整个会话树，保留 delta、turn 生命周期、conversation_state、conversation_binding、tool、tool_progress、interaction、task_board、usage、attempt_retry、compaction_started、compaction_settled 与 tools_changed。投影不读取 SDK 的 snapshot、activity、skills_changed。Grow 自行生成 SessionRuntimeSnapshot，并通过独立的 interactions().subscribe(true) 投递待答请求。

通过单订阅 WatchOptions 开启 Solaris 的因果合并，沿用 SDK 默认队列容量。同一未读流可以跨其他对话的输出合并；本对话的生命周期事件和会话级事件构成顺序边界。客户端继续逐帧追加 SDK 交付的文本。单个文本块仍可能耗尽字节限额，slow-observer 后重连应沿用同一策略并推送 Grow 快照。此次变更无需用户配置、持久化格式迁移或客户端缓冲器。
