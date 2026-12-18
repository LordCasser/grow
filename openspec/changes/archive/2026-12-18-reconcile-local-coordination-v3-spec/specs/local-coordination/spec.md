## REMOVED Requirements

### Requirement: Peer handshake identity
**Reason**: Grow v3 retired cross-process local peer IPC (`crates/codegen/shell/src/coordination/protocol.rs`); each session runs inside an isolated Solaris `Session` volume protected by `StorageLockScope::Session`.
**Migration**: Multi-agent collaboration runs as supervised child conversations inside a Solaris `Session` via `conversation_*` primitives.

### Requirement: Inquiry scoped operations
**Reason**: The v2 `ask_session` / `get_inquiry` / external ACP inquiry protocol was removed in Grow v3.
**Migration**: Read-only cross-conversation questions within a session use Solaris `conversation_ask`.

### Requirement: Parent-child inquiries use isolated Sideband execution
**Reason**: Grow v2's `crates/codegen/shell` host-managed passive consultation synchronization and upward `ask_parent` channel were replaced by Solaris SDK's native `conversation_ask` sideband contract.
**Migration**: Delegating conversations consult descendants (including closed ephemeral children) via Solaris `conversation_ask`, while children report blockers in their final response as specified in `Child guidance respects inquiry and delivery boundaries` and `System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools`.

### Requirement: Parent intervention has explicit delivery timing
**Reason**: Grow v2's `send_subagent_message` immediate/queued intervention engine in `crates/codegen/shell` was retired in favor of Solaris `conversation_send` (`postToInbox`), `conversation_configure`, `conversation_cancel`, and host `steer_conversation_for`.
**Migration**: Covered by `System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools`, `Closed conversation delivery returns actionable recovery guidance and explicit child closure frees slots`, and `Spawn-time and mid-flight safe-boundary child model and effort control`.

### Requirement: Windows peer publication coexists with manifest readers
**Reason**: Cross-process peer discovery manifests were removed alongside v2 peer IPC.
**Migration**: No cross-process peer manifest files are written in Grow v3; session enumeration uses lock-free Solaris `list_session_summaries` / `inspect_session`.

### Requirement: Inquiry presentation identifies the actual coordination participant
**Reason**: Grow v2's peer/delegation `Inquiry` audit rows were removed with `crates/codegen/shell`.
**Migration**: Pager renders Solaris `conversation_*` tool calls and child conversation titles/identities directly from Solaris `WatchStream` events and `SubagentEntry` metadata.

### Requirement: Inquiry snapshots retain completed tool evidence
**Reason**: Snapshot freezing and tool-call pairing for sideband questions are now owned natively by the Solaris SDK rather than Grow host code.
**Migration**: Governed by Solaris SDK `sideband-and-collaboration` and invoked via `conversation_ask`.

### Requirement: Valid prior Sidebands do not disable later inquiries
**Reason**: Grow v2's `Surface`-coordinate `audit_failure` inquiry gate in `crates/codegen/shell` no longer exists.
**Migration**: Solaris SDK manages sideband execution and compaction views natively.

### Requirement: Inquiry context visibility is scoped to each participant
**Reason**: Grow v2's `InquiryAnswered` durable receipt, `AgentMessage`, and `receive_agent_message` provider-specific projection adapters were removed when Solaris Core replaced `crates/codegen/shell`.
**Migration**: Solaris `conversation_ask` returns read-only answers directly as tool results to the caller without mutating target history, and `conversation_send` delivers explicit inbox events (`role: "event", event: "conversation_inbox_delivery"`).

### Requirement: Message acknowledgements retain durable receipt identity
**Reason**: Grow v2's custom cross-session message receipt store and unconfirmed-ACK verifier were removed with `crates/codegen/shell`.
**Migration**: Solaris `conversation_send` / `postToInbox` atomically commits durable inbox deliveries with idempotent `requestId` handling inside `journal.jsonl`.

### Requirement: Opinion replies use explicit message delivery
**Reason**: Bidirectional `send_subagent_message(reply_to)` opinion routing was removed in Grow v3.
**Migration**: Parent-to-child messaging uses `conversation_send` / `conversation_delegate`, and children deliver outcomes and blockers through their turn response.

### Requirement: Inquiry identity and replay are durable across session recovery
**Reason**: Cross-session `(source_session_id, inquiry_id)` `OutgoingStarted` / `TargetRestarted` / `SourceUnavailable` state machines belonged to the deleted v2 `crates/codegen/shell/src/coordination` runtime.
**Migration**: Session recovery and tool/delegation settlement are handled by Solaris `Session::recover()` over `journal.jsonl`.

### Requirement: Source inquiry startup admission is idempotent
**Reason**: `SessionActor` and `OutgoingStarted` Timeline facts were removed in Grow v3.
**Migration**: Solaris `Directive` and `postToInbox` provide native `requestId` idempotency.

### Requirement: Live source inquiry startup and queries share an admission boundary
**Reason**: `ask_session_with_admission`, `get_inquiry`, and `scripts/test_local_coordination.py` were deleted in Grow v3.
**Migration**: Replaced by in-session Solaris `conversation_*` primitives and `crates/grow-runtime/tests/e2e_runtime.rs` verification.

### Requirement: Background subagent receipts expose the existing result wait
**Reason**: Grow v2's custom background `task` startup receipt builder was replaced by Solaris `conversation_spawn` receipts and system prompt coordination guidance.
**Migration**: Waiting guidance is specified in `Primary guidance advances independently ready work` and `System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools`.

### Requirement: Inquiry snapshots reuse durable image descriptions
**Reason**: Grow v2's host-side image-description recovery gate for cross-route inquiries in `crates/codegen/shell` was removed in v3.
**Migration**: Multimodal content and cross-protocol projection are managed by Solaris `model-catalog` and `llm/projection`.

### Requirement: Peer success fits its existing result transport
**Reason**: Local peer IPC frame limits were retired when cross-process peer coordination was removed.
**Migration**: In-session tool outputs and large results use Solaris's adaptive context-aware tool output and artifact store.

### Requirement: Model session discovery lists online primary peers
**Reason**: The `list_active_sessions` model tool was removed in Grow v3 (`Grow v3 built-in toolset exposes only wired v3 native tools`).
**Migration**: Models coordinate only child conversations within their own Solaris `Session` via `conversation_observe`.

### Requirement: Coordination questions select evidence within the prepared route window
**Reason**: Host-side route-window suffix slicing for `shell` inquiries was retired in Grow v3.
**Migration**: Sideband context selection and token estimation are owned by the Solaris SDK runtime.

### Requirement: Completed children hand off through their final response
**Reason**: Grow v2's runtime rejection rule for post-completion `send_subagent_message` calls from children is superseded in v3 because leaf child profiles do not mount `conversation_send` (`DelegationOptions` is root-only) and child prompts direct handoff through the final response.
**Migration**: Covered by `Child guidance respects inquiry and delivery boundaries` and `System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools`.

## MODIFIED Requirements

### Requirement: Delegation guidance names sufficient inputs and acceptance

Grow SHALL 指导委派方在使用 `conversation_spawn` 或 `conversation_delegate` 派发子对话任务时，提供与任务规模相称的目标、必要输入、待确认假设、预期产物、写入范围和验收条件，并以真正需要的事实、接口、决策或产物表达依赖。指引 SHALL 允许简单任务保持最小闭环直接完成，不要求固定 JSON、完整 DAG 或在运行时之外另建重复的持久化任务系统。

#### Scenario: Consumer needs only a confirmed interface
- **WHEN** 一个任务实现所需的接口已确认，但接口生产方的其他工作仍在进行
- **THEN** 指引允许依据该已确认接口推进独立工作，不默认依赖生产方整个任务结束。

#### Scenario: Task is too small to benefit from delegation
- **WHEN** 一个任务可直接完成，拆分会增加协调和整合成本
- **THEN** 指引允许直接完成，不为了并发数量强制派发子对话。

#### Scenario: Task-specific context is required
- **WHEN** 委派任务依赖父对话尚未写明的决定或证据
- **THEN** 协作指引要求在委派提示中显式提供这些信息，不假定子对话自动继承父对话未写明的上下文计划。

证据与实施入口：`crates/codegen/agent/prompts/audience/primary.md`；`crates/grow-runtime/src/presets.rs`。

### Requirement: Primary guidance advances independently ready work

Grow SHALL 指导 primary 在任务启动、结果返回、出现阻塞或关键前提改变后的自然检查点重新选择工作，优先处理交付瓶颈和能解锁后续工作的成果。等待 SHALL 基于实际依赖和现有工具语义；指引不得要求忙轮询、重复已委派工作或通过扩大范围保持忙碌。独立工作结束且下一步依赖已派发子对话时，指引 SHALL 明确使用 `conversation_observe(conversationIds: [...], wait: true)` 对目标子对话发起阻塞收敛等待，不通过另起 shell `sleep` 命令、轮询循环或额外任务制造等待。等待返回 SHALL NOT 被指引视为子对话完成或成果已通过验收。

协作工具的说明与等待指引 SHALL 按当前会话角色与实际挂载的 Solaris `conversation_*` 能力渲染；未开启委派能力的叶子子对话 SHALL NOT 渲染父级专属委派指令，Full 与 Extend 提示词组合均 SHALL 保留适用的会话协作扩展。

#### Scenario: One result arrives before an unrelated task
- **WHEN** 子对话 A 的结果已返回且可以解锁下一项工作，子对话 B 仍运行但与该工作无关
- **THEN** 指引要求及时检查 A 并推进被它解锁的工作，不默认等待 B。

#### Scenario: Useful independent work remains
- **WHEN** 子对话正在后台执行，父对话还有不重复且不依赖该子对话结果的有价值工作
- **THEN** 指引要求父对话继续推进该工作，并在自然检查点处理子对话结果。

#### Scenario: No useful independent work remains
- **WHEN** 下一步所需结果尚未到达且没有值得执行的独立工作
- **THEN** 指引要求通过 `conversation_observe(conversationIds: [...], wait: true)` 等待所需目标子对话，不另起 `sleep` 命令、忙轮询循环或占位任务。

#### Scenario: Multiple task wait is selected
- **WHEN** 工具说明介绍多子对话 ID 配合 `conversation_observe(conversationIds: [...], wait: true)` 等待收敛
- **THEN** 指引要求按返回中每个子对话的实际生命周期、`acceptsSend` 与结果立即分析该目标的状态并推进其解锁的工作；仅在后续步骤仍依赖剩余目标时对剩余 ID 继续等待，不因同批尚未完成而推迟分析，也不把失败或取消当作成功验收。

#### Scenario: Wait returns without a successful child result
- **WHEN** 等待返回时子对话处于失败、取消、暂停或仍在运行状态
- **THEN** 指引要求按真实状态决定下一步，不将等待返回等同于子对话完成或成果已验收。

#### Scenario: Production prompt assembly uses resolved observation capabilities
- **WHEN** `presets.rs` 与 `PromptContext` 为 primary 或可委派子对话组装实际系统提示词，工具集受角色边界或用户配置裁剪
- **THEN** 动态提示层只引用实际挂载的 Solaris `conversation_*` 协作能力，稳定系统前缀保持不变，未开启委派能力的叶子子对话不混入父级专属派发指令。

#### Scenario: Full role composition retains observation guidance
- **WHEN** 会话使用 Full 而非 Extend 提示词组合组装系统提示词
- **THEN** 适用的 Solaris `conversation_*` 协作扩展继续渲染，不被 authored role 替代，primary 与子对话的受众边界和工具能力保持一致。

证据与实施入口：`crates/codegen/agent/prompts/audience/primary.md`；`crates/codegen/agent/src/prompt/context.rs`；`crates/grow-runtime/src/presets.rs`。

### Requirement: Coordination guidance bounds concurrency and write ownership

Grow SHALL 指导父子对话尊重明确的写入范围，并依据独立就绪工作、资源约束和验收整合能力决定并发规模。工作区隔离（含隔离 Git worktree）SHALL NOT 在指引中被描述为已经消除接口与共享假设的语义依赖；消息投递回执（如 `conversation_send`）SHALL NOT 被视为执行者已停止或已释放写入范围，隔离 worktree 子对话的产物交接 SHALL 明确配合 `worktree_land` 与 `conversation_terminate` 顺序执行。

#### Scenario: Results accumulate faster than review
- **WHEN** 待验收成果积压、共享修改冲突增加或资源竞争拖慢关键任务
- **THEN** 指引要求优先验收、整合或解除冲突，减少新子对话派发。

#### Scenario: Parent would overlap an active writer
- **WHEN** primary 想接管仍由活跃子对话负责的修改范围
- **THEN** 指引要求先确认安全交接（或取消/终结冲突写入方），不将消息投递成功回执当作写入权已释放。

#### Scenario: Shared premise changes
- **WHEN** 接口或关键输入变化使部分在途工作或已有成果的前提失效
- **THEN** 指引要求识别并停止受影响工作（如通过 `conversation_cancel` 或 `conversation_send` 传达变更）、重新核验相关产物，允许不受影响的工作继续。

证据与实施入口：`crates/codegen/agent/prompts/audience/{primary,subagent}.md`；`crates/grow-runtime/src/presets.rs`。

### Requirement: Child guidance respects inquiry and delivery boundaries

Grow SHALL 指导子对话按真实运行态能力进行澄清和成果交付：将已完成工作、可定位产物、验证证据与明确阻塞通过最终回复交付给父对话观察整合，不将只读冻结上下文咨询（`conversation_ask`）当作目标前台已采取行动、权限扩大或新验证完成，也不假设不存在的主动上行消息通道。

#### Scenario: Clarification cannot perform required parent action
- **WHEN** 子对话继续推进需要父对话重排计划、执行越权操作或协调跨模块决策，而现有只读澄清机制无法代为执行
- **THEN** 指引要求返回已完成部分、验证证据和具体阻塞原因，避免父子互相无限等待，同时不自行越过分配范围或权限边界。

#### Scenario: Intermediate evidence is queried
- **WHEN** 调用方通过 `conversation_ask` 查询对话冻结上下文中已存在的事实
- **THEN** 指引要求按只读快照范围使用该回答，不声称该咨询执行了新的工具验证或改变了目标前台状态。

证据与实施入口：`crates/codegen/agent/prompts/audience/subagent.md`；`crates/codegen/agent/prompts/audience/primary.md`。
