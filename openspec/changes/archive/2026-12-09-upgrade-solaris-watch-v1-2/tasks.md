- [x] 更新 Solaris SDK、锁文件和宿主文档。
- [x] 将 Grow 会话订阅切换至 watch_with，配置过滤与合并，保留根会话及子代理的状态恢复。
- [x] 验证文本完整性、生命周期顺序、过滤与重连，执行严格规范校验并归档。

验证使用 crates.io 发布的 Solaris Agent 1.2.0，锁文件校验和与实际下载包一致。`cargo test --locked -p grow-runtime` 通过 125 项单元测试、22 项端到端测试。新增的 `e2e_watch_reconnect_preserves_streamed_text_and_terminal_order` 强制观察者超出字节限额并重连，再验证 400 个文本及推理片段在完成事件之前完整到达且发生合并。核对 `spawn_watch_driver` 的订阅过滤与独立审批投递路径。发布脚本测试运行 43 项，跳过 1 项，其他通过。
