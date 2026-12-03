## ADDED Requirements

### Requirement: Off-thread paged transcript projection and multi-view session synchronization
终端交互界面在收到 `SessionLoaded` 控制快照后 SHALL 立即结束加载态并允许用户输入，同时将 `Latest` 历史页与时间线目录的获取、以及 `TranscriptProjection` 构建与 `prepare_source_line_widths` 字素行宽计算全部放在后台工作线程完成，再通过保位前缀合并写入 `ScrollbackState`；滚动接近视窗边界或点击右侧时间线未加载节点时 SHALL 异步按需拉取 `Before`/`After`/`Around` 历史页并保持当前滚动锚点与并发到达的实时尾部消息不丢失；切换多会话视图时界面 SHALL 同步运行时焦点并按精确 `session_id` 派发控制/提示词与消费实时事件。

#### Scenario: 会话加载完成即刻可交互且正文离主线程按需补页
- **WHEN** 用户打开包含超出单页上限历史消息的会话，并在加载完成后向上滚动至视窗顶部附近或点击右侧时间线中的较早轮次
- **THEN** 控制栏与输入框在控制快照到达时即刻就绪，最新一页正文在后台线程完成投影与行宽预计算后无缝合入且不丢弃期间到达的实时消息；触顶触发 `Before` 补页并保持当前视觉锚点稳定，点击未加载时间线节点触发 `Around` 跳转并显示完整目录总数与悬停预览。

#### Scenario: 多会话视图间切换保持事件与输入严格隔离
- **WHEN** 用户同时打开父会话与 `/fork` 子会话并在视图间来回切换
- **THEN** 每次切换同步运行时焦点，每个视图发出的提示词、取消、模型/行为切换与扩展覆盖均携带精确 `session_id`，且两个会话并发产生的流式输出与状态更新仅更新各自的 `AgentView`。
