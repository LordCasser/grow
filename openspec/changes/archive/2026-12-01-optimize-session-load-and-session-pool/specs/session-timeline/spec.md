## ADDED Requirements

### Requirement: Multi-active-session pool with exact session_id routing and in-place fork
`RuntimeController` SHALL 维护进程内多活跃会话池（按 `session_id` 索引）与当前焦点会话标识，允许在同一进程中并行保持多个已打开的会话（包括 `/fork` 后的父会话与子会话）；所有面向具体会话的操作（提示词提交、取消、切换模型/行为/Agent、`/rewind`、会话级扩展覆盖）与广播事件（`RuntimeEventEnvelope`）SHALL 严格绑定显式 `session_id`，禁止静默回落或误路由到其他活跃会话。

#### Scenario: Fork 后切回父视图发送提示词精准写入父会话
- **WHEN** 父会话处于空闲打开状态并执行 `/fork` 创建子会话，随后用户在界面切回父会话视图并发送提示词
- **THEN** `/fork` 在不关闭父会话的前提下原地克隆出子会话并保留父会话的内存状态与覆盖；切回父视图发送的提示词精准写入父会话的 Solaris `journal.jsonl`，子会话日志不包含该提示词，且两个会话的流式事件互不串扰。

#### Scenario: 已打开会话重复 load 直接热切换焦点
- **WHEN** 客户端对已存在于会话池且 Solaris 内核仍存活的 `session_id` 执行 `load_session` 或切换焦点
- **THEN** 运行时以 O(1) 更新焦点并返回轻量控制快照，不重新读取磁盘、不关闭其他活跃会话、且完整保留该会话的易失内存覆盖。

### Requirement: Decoupled control snapshot, unified history paging, and incremental startup hydration
`SessionRuntimeSnapshot` SHALL 仅携带轻量权威控制态与历史元信息（`HistoryMeta { total_messages, total_turns, latest_index }`），经由 Solaris `v0.10.0` 零正文 `pread` 摘要接口（`message_summaries`）生成，SHALL NOT 在控制快照与广播事件中全量复制或物化历史消息正文；历史正文与时间线大纲 SHALL 统一通过 `RuntimeController::read_messages_page`（支持 `Latest`、`Before`、`After`、`Around` 与字节预算）和 `read_timeline_catalog` 按需读取，在线会话直调 `Session::{messages_page, message_summaries}`、离线/未打开会话通过无锁只读 `AgentServer::inspect_session` 读取，主对话与子代理对话共用同一读口；会话打开路径 SHALL 复用未失效的 `PromptCatalog` 缓存、经 Solaris 纯数据 Skills 接口注册（零 `_skills/` 磁盘写入），并异步派发 `SessionStart` Hooks 而不阻塞会话就绪。

#### Scenario: 冷加载长会话先返回轻量控制态并按页读取正文
- **WHEN** 用户加载包含多轮历史消息与工具输出的会话
- **THEN** `load_session` 立即返回包含权威模型/行为/用量/任务板与 `HistoryMeta` 的轻量快照（零历史消息正文 `pread`），随后按 `Latest`、`Before`、`After`、`Around` 分页查询准确返回对应区间消息及本页关联的工具结果，且时间线目录经零正文 `pread` 的 `message_summaries` 返回完整用户提示序号与截断预览。

#### Scenario: 查看活跃会话与离线会话的历史不触发整目录扫描或抢占写锁
- **WHEN** 用户在已打开会话中切入某个子代理对话查看其历史，或对未打开/已被另一进程持锁的会话执行只读历史与摘要查询
- **THEN** 活跃会话直接调用 Solaris `Session::{messages_page, message_summaries}` 读取目标 `conversation_id`；离线或他进程持锁会话通过无锁 `AgentServer::inspect_session` / `list_session_summaries` 完成查询，不抢占会话写锁且不递归扫描 `<session_id>/` 目录。
