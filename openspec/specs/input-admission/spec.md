# input-admission Specification

## Purpose
定义用户输入从接纳到排队恢复的契约。重点约束 input identity、payload 快照、缺失附件的失效处理和 turn 执行前的上下文发布，避免恢复时重复接纳或误用输入。

## Requirements

### Requirement: Durable input recovery
输入恢复 SHALL 复用已经接纳的 input identity 和 payload 快照。

#### Scenario: 重启恢复排队输入
- **WHEN** 已接纳但未执行的输入被恢复
- **THEN** 继续使用原 input_id，不重复执行 Hooks 或新增接纳事件。

证据：`crates/codegen/shell/src/session/actor/input_admission.rs` — `large_input_recovery_reuses_admission_and_snapshot`。

### Requirement: Missing attachment isolation
输入恢复 SHALL 将附件缺失的输入失效处理，同时保留其他可恢复输入。

#### Scenario: 附件被删除
- **WHEN** 排队图片输入的 artifact 缺失，但另一个文本输入完整
- **THEN** 缺失输入失效，完整输入仍可继续。

证据：`crates/codegen/shell/src/session/actor/input_admission.rs` — `missing_input_attachment_is_invalidated_without_blocking_other_inputs`。

### Requirement: Frozen turn behavior
turn SHALL 使用接纳时捕获的 Behavior，且执行前必须完成稳定上下文前缀的持久化发布。

#### Scenario: 前缀发布失败
- **WHEN** handle_prompt 的 ensure_prefix_ready 返回错误
- **THEN** 返回 bootstrap 边界错误，不执行该 prompt。

证据：`crates/codegen/shell/src/session/actor/turn/admission.rs` — `handle_prompt`。

### Requirement: Failed image asset batches reclaim completed files
When user-image batch persistence fails during decoding or writing, it SHALL attempt handle-relative durable removal of assets successfully created earlier in that call, preserve pre-existing files and return the original failure. Cleanup failures SHALL be reported without replacing the primary error.

#### Scenario: Later image cannot be saved
- **WHEN** a later asset write fails after an earlier asset was published
- **THEN** the earlier asset is removed when cleanup succeeds, unrelated existing assets remain and the original write error is returned.

#### Scenario: Invalid later encoding
- **WHEN** later Base64 decoding fails after an earlier asset was published
- **THEN** the same cleanup applies to the completed assets.

### Requirement: Image asset preparation is retry-safe
Repeated preparation of the same ordered normalized image batch SHALL reuse verified assets rather than allocate unbounded duplicate copies. Reused assets SHALL NOT enter a new batch rollback set. A lost durable-message acknowledgement SHALL NOT alone authorize removal of potentially referenced assets.

#### Scenario: Preparation retried
- **WHEN** an ordered image batch is prepared again with unchanged normalized bytes
- **THEN** its verified asset references remain stable.

#### Scenario: Acknowledgement unavailable
- **WHEN** image-bearing message commit acknowledgement is lost
- **THEN** referenced assets remain available pending authoritative reconciliation.

#### Scenario: Concurrent preparation
- **WHEN** two calls prepare the same ordered normalized batch concurrently
- **THEN** they return the same verified published paths and a losing call cleans only its own staging directory.

#### Scenario: Published bytes conflict
- **WHEN** an existing batch file differs from the expected normalized bytes
- **THEN** preparation fails without overwriting or removing the existing batch.

### Requirement: Inline query images retain normalization outcomes

Prompt admission SHALL 使用现有图片 normalization notice 入口处理从 query 文本提取的图片。每个内嵌图片批次的丢弃、压缩和保留原图 fallback 说明 SHALL 同时进入当前模型可见 prompt context 与对应 Session 的现有图片通知；索引和同原因分组 SHALL 沿用 normalization 结果。有效图片 SHALL 保留原顺序，且 notice 文本 SHALL NOT 包含图片二进制内容或被用作新的用户授权。

#### Scenario: Inline images are dropped

- **WHEN** 同一 query 中多个提取的图片因为相同原因被 normalization 删除
- **THEN** 当前用户消息保留一次包含全部受影响索引的分组说明，UI 收到一份相同原因的 ImageDropped 通知，被删除的图片不进入模型图片列表。

#### Scenario: Inline image is compressed

- **WHEN** 提取的图片经 normalization 压缩后仍有效
- **THEN** 模型消息保留处理后的图片及压缩说明，UI 收到对应 ImageCompressed 通知。

#### Scenario: Re-encoding falls back to the original image

- **WHEN** 提取的图片无法重编码到目标预算而 normalization 保留原图
- **THEN** 原图与 indexed fallback 说明都保留，UI 使用既有 fallback 通知语义，不仅记录日志。

#### Scenario: Healthy and mixed inline images

- **WHEN** query 含正常图片，或同时包含正常与被删除图片
- **THEN** 正常图片按原顺序保留；只有实际发生的处理结果生成说明，无变化的图片不产生压缩或丢弃通知。

### Requirement: Queued input editing hold prevents admission to a turn

A confirmed edit hold on a still-pending user FIFO item SHALL prevent that item from being combined, promoted, or consumed while editing. The hold SHALL preserve the item's FIFO position; arbitration SHALL NOT skip a held head item to run a later user item, notification turn, or Goal continuation. This rule SHALL be independent of the current Behavior.

#### Scenario: Goal turn completes while the queued head is being edited
- **WHEN** an Active Goal turn finishes and the next user FIFO item has a confirmed edit hold
- **THEN** that item remains pending and unconsumed, no later work overtakes it, and the Goal remains Active without starting a continuation through the held item.

#### Scenario: Earlier FIFO work before a held item
- **WHEN** a later queued item is held for editing while an earlier unheld user item is pending
- **THEN** the earlier item may run first, but arbitration stops once the held item reaches the head.

#### Scenario: Hold races with promotion
- **WHEN** an edit-hold request and promotion target the same queued item at the same control boundary
- **THEN** either the hold is confirmed before promotion and blocks it, or promotion wins and the hold is rejected; the client SHALL NOT be told an already-running item is protected.

### Requirement: Completion of queued editing returns to ordinary FIFO arbitration

Saving a queued edit SHALL durably admit its replacement content before releasing the hold, preserving the row's FIFO position and replacing the old input identity exactly once. Discarding the edit SHALL release the hold without changing its admitted content. Removing the item SHALL durably dismiss its pending input before removing it. Each successful completion SHALL wake ordinary idle arbitration, not directly start or steer a turn.

#### Scenario: Save during an active turn
- **WHEN** the user saves an edited held item while another turn is running
- **THEN** the replacement waits in the same FIFO position and is eligible at the next normal send point after the current turn settles; it is not injected into the running turn.

#### Scenario: Save while idle
- **WHEN** the user saves an edited held head item while the session is idle
- **THEN** the next idle arbitration may immediately promote that replacement once, ahead of Goal continuation.

#### Scenario: Save admission fails
- **WHEN** replacement payload or input admission fails
- **THEN** the original queued input and hold remain intact, no replacement is sent, and the client receives a failure rather than a success projection.

#### Scenario: Discard or remove
- **WHEN** the user discards the edit or removes the still-pending item
- **THEN** discard makes the original item eligible at the next normal send point; successful removal makes that item ineligible forever without stopping the foreground turn or Goal.

#### Scenario: Editing client leaves
- **WHEN** the editing client disconnects without completing its edit
- **THEN** its transient hold is released, the original admitted input remains pending, and normal FIFO arbitration resumes without an indefinite Goal stall.

### Requirement: Published user-image assets follow durable Timeline references
The session SHALL reclaim recognized published user-image batches and crash-left staging directories that have no committed physical User message reference. Reclamation SHALL derive roots from a validated committed Timeline under the session writer epoch and SHALL be serialized with live publication and user-message admission. If the committed Timeline cannot be established, reclamation SHALL leave assets unchanged.

#### Scenario: Admission fails before a durable User message
- **WHEN** an image batch was published but its user message was not committed, and reconciliation reads the committed Timeline
- **THEN** the unreferenced batch is removed without touching another referenced batch.

#### Scenario: Acknowledgement is lost after commit
- **WHEN** the user message was committed but its acknowledgement is unavailable
- **THEN** reconciliation retains the referenced batch regardless of the caller's error result.

#### Scenario: Crash leaves a staging directory
- **WHEN** the writer restarts with an unpublished image staging directory
- **THEN** reconciliation removes that recognized staging directory after establishing the committed Timeline.

#### Scenario: Timeline is unreadable
- **WHEN** the committed Timeline cannot be validated
- **THEN** no image asset is deleted.

### Requirement: User submission retries retain one durable input identity

同一 session 中同一用户提交请求的重试 SHALL 复用稳定 prompt identity、唯一关联的 input identity 和不可变请求快照，覆盖普通 prompt、queue、steer 与 followup。相同 identity/intent/payload 重放 SHALL 返回原接纳与消费状态，不重复 Submitted、Hook 或排队；不同请求内容复用同 identity SHALL 在 Hook 或执行前拒绝。新的显式发送使用新的身份，即使文字相同。

#### Scenario: Admission committed but RPC acknowledgment was lost
- **WHEN** 用户输入已持久接纳，但客户端丢失 ACK 并以原请求重试
- **THEN** 返回原 input identity 与当前状态，不新增接纳、不重复触发对应执行，不重新运行接纳 Hook。

#### Scenario: Same identity carries different input
- **WHEN** 同 session/prompt identity 被用于不同正文、图片、intent 或原始执行路由
- **THEN** 返回身份冲突，保留原输入，新的内容不会触发 Hook 或被排队。

#### Scenario: Concurrent clients repeat one request
- **WHEN** 多个请求并发提交同一稳定身份及内容
- **THEN** 它们共享一个接纳结果或在途 owner，不各自生成新的 input_id。

#### Scenario: User intentionally sends the same words again
- **WHEN** 用户明确新建一次发送意图，内容与先前输入相同但身份不同
- **THEN** 按新输入正常接纳，不依据文字相似性合并。

证据与实施入口：`crates/codegen/shell/src/session/input_inbox.rs::InputPayload`、`crates/codegen/shell/src/session/actor/input_admission.rs::run_human_input_admission_hook`、`crates/codegen/chat-state/src/commands.rs::SubmitInputDurably`、`crates/codegen/pager/src/app/root/dispatch/prompt.rs`。

### Requirement: Unconfirmed input admission requires authoritative reconciliation

输入状态 SHALL 区分请求已 Submitted、接纳未决、已允许、已拒绝、明确未接纳和状态未知。通信失败、运行 handle 缺失或只读快照暂未发现输入 SHALL NOT 单独证明未接纳。明确未接纳必须依据原操作明确拒绝，或完整旧实例退出后在合法 writer 边界验证无接纳事实及无在途操作。恢复 SHALL 保留既有接纳 Hook 的执行证据，不自动重跑结果不明的 Hook。

#### Scenario: Status read overtakes a queued submission
- **WHEN** 状态快照尚未包含一个仍可能进入接纳流程的原请求
- **THEN** 返回未确认，而非授权客户端以新身份自动重发。

#### Scenario: Process exits during admission hook
- **WHEN** Submitted 已持久化，但进程在接纳 Hook 决定确认前退出
- **THEN** 恢复保留原输入与 Hook 证据，并按接纳中断规则处理，不猜测 Hook 未执行并自动重跑。

#### Scenario: Replacement writer proves no admission occurred
- **WHEN** 原实例及在途操作已结束，新 writer 校验原身份没有提交事实
- **THEN** 可明确报告未接纳；后续原请求重试仍使用原身份及内容。

#### Scenario: Input evidence cannot be validated
- **WHEN** 请求关联重复、冲突或 payload/附件不可用
- **THEN** 报告证据不足或输入失效，保持其他可恢复输入，不按文本猜测接纳状态。

证据与实施入口：`crates/codegen/shell/src/session/actor/input_admission.rs`、`crates/codegen/shell/src/session/input_inbox.rs`、`crates/codegen/chat-state/src/timeline.rs::InputEvent/InputBlockReason`。

### Requirement: Suspension preserves admitted input ownership

挂起 SHALL 保留已接纳输入的稳定 identity、payload、FIFO/steer/followup 路由与消费状态，不因关闭运行实例追加 SessionClosing dismissal。恢复 SHALL 先续接原前台工作，再按现有仲裁处理未消费输入；不会重跑已完成的 input admission Hook 或重复生成用户消息。绑定客户端的临时编辑 hold 随断连按原规则释放，未提交草稿 SHALL NOT 被当作已接纳输入。

#### Scenario: Queued input survives suspension
- **WHEN** 活跃 turn 挂起时有两个已接纳的排队输入
- **THEN** 两者保留原顺序、内容和身份，恢复后不重复 Submitted/Consumed，也不越过原前台工作直接启动。

#### Scenario: Input was consumed before exit
- **WHEN** 原 prompt 已进入模型上下文后发生挂起
- **THEN** 恢复沿原续跑位置继续，不把该 prompt 当作新的用户提交。

#### Scenario: A targeted input waits on the suspended turn
- **WHEN** steer/followup 已接纳并绑定被挂起的 turn，但尚未消费
- **THEN** 保留原绑定并按该 turn 的恢复状态处理，不因进程退出套用目标已死亡的重路由。

#### Scenario: Queue edit holder disconnects
- **WHEN** 挂起退出时客户端仍持有临时编辑 hold
- **THEN** 释放临时 hold 并保留已经接纳的原输入；尚未提交的编辑不替换 durable payload，树仍保持挂起，不能因 hold 释放提前恢复执行。

目标入口：`crates/codegen/shell/src/session/actor/input_admission.rs`、`run_loop.rs::reject_queued_inputs_for_shutdown`、`crates/codegen/chat-state/src/timeline.rs`。

### Requirement: Explicit skill references are input execution prerequisites
已解析的用户技能引用 SHALL 成为该输入执行的必需前提，按引用顺序准备；全部成功后 SHALL 在一次权威发布中消费该输入并追加原用户消息及独立正文结果。任一项失败或发布前取消 SHALL 不发布该组的输入、参数或技能正文，不开始该输入的任务采样。原始输入与显示身份 SHALL 保留，不生成重复用户消息。重复引用 SHALL 保留各自参数和结果。

#### Scenario: Single explicit skill
- **WHEN** 用户提交包含有效斜杠技能引用的输入
- **THEN** Runtime 直接派发加载操作，只有全部门控与提交成功后才执行该输入；历史中保留一条原始用户输入及关联的独立加载行。

#### Scenario: Multiple references with partial failure
- **WHEN** 同一输入部分技能已准备，后续引用确定失败
- **THEN** 停止派发余项，整组不进入模型上下文；已准备项作为历史证据保留并说明未注入，错误明确指出失败项，不显示 Loaded。

#### Scenario: Same skill with different arguments
- **WHEN** 同一输入多次引用同一技能并携带相同或不同参数
- **THEN** 每个引用按顺序准备独立结果，不按技能名称合并；全部通过后随同一输入统一发布。

#### Scenario: Builtin and ordinary slash text
- **WHEN** 输入解析为内建命令、无技能引用的特殊命令分支或普通文本
- **THEN** 保持既有路由，不仅因出现斜杠文本而发起技能加载。

证据入口：`crates/codegen/shell/src/session/slash_commands.rs` 的 resolve、parse_skill_refs 与 `actor/turn/admission.rs` 的输入消费；本条替代运行时 prompt expansion 的准入行为。

### Requirement: Selected skill commands retain explicit invocation intent
已选择的斜杠技能命令 SHALL 在输入中保留显式调用意图和所选来源，首次服务端接纳 SHALL 复核该来源。失效选择 SHALL 明确失败，不降级为普通 prompt、不重新绑定同名技能。该意图 SHALL 不构成权限批准，普通未知 slash 文本保持既有路由。

#### Scenario: Source changes before first admission
- **WHEN** 用户已选中技能，首次接纳前其来源消失、禁用或无法唯一匹配
- **THEN** 返回显式加载失败，不执行普通任务或替代来源；仅编辑参数不改变所选身份。

#### Scenario: Forged selection metadata
- **WHEN** 客户端提供显式技能意图或显示标记
- **THEN** Shell 仍复核真实来源和调用资格并执行正常授权；单独的 displayAsSkill 不授予加载权限。

证据入口：`crates/codegen/pager/src/slash/acp_command.rs`、`crates/codegen/pager/src/app/root/dispatch/queue.rs` 当前只传文字及显示元数据；`crates/codegen/shell/src/session/slash_commands.rs` 的目录解析。本条新增意图保留要求。

### Requirement: Queued skill loads follow the consumed input revision
排队技能输入 SHALL 在实际消费时加载，遵守编辑 hold 和输入顺序；已持久接纳的引用 SHALL 保存选定来源，执行前复核。尚未提交的本地编辑 SHALL 以最终提交版本解析。保存排队编辑 SHALL 沿用新 input identity 的持久替换规则，成功后才解除 hold；修改或取消的旧输入 SHALL 不发起加载。

#### Scenario: Queue wait and edit
- **WHEN** 技能输入在队列等待或处于编辑 hold，随后参数被修改
- **THEN** 等待期间不读取正文，不显示加载中；轮到消费后只执行最终版本及对应引用计划。

#### Scenario: Cancel queued input
- **WHEN** 输入在开始消费前被取消
- **THEN** 不发起技能加载或工具 Hook，不产生虚假 Loaded 记录；已完成的输入接纳 Hook 不被否认或重跑。

#### Scenario: Selected entry removed while queued
- **WHEN** 持久接纳的来源在消费前移除，但存在另一个同名或同路径条目
- **THEN** 该引用明确失败，不重新绑定替代条目。

证据入口：`crates/codegen/pager/src/app/root/dispatch/queue.rs` 的 drain 与编辑门控、`crates/codegen/shell/src/session/actor/turn/admission.rs` 的 durable consume，以及主规范 Durable input recovery。

### Requirement: Skill prerequisite failure settles only its owning input
加载失败或取消 SHALL 结算所属输入的前提，不静默继续该输入、重复运行输入 Hook 或自动重新排队。插话加载 SHALL 在既有安全执行边界发生，不拆开模型工具批次；插话失败 SHALL 不取消原任务。会话持久化致命错误仍 SHALL 遵守既有停止边界。

#### Scenario: Failed foreground input
- **WHEN** 前台输入存在确定失败的必需加载项
- **THEN** 该输入明确失败且不启动任务采样，不由 Goal 自动续跑代替其执行，也不留下永久占用的输入消费锁。

#### Scenario: Failed steering input
- **WHEN** 运行中插话的技能加载在安全边界确定失败
- **THEN** 该插话及整组准备正文均不进入可执行任务上下文，原任务可继续；准备诊断只保留为历史，输入 Hook 不重复执行。

#### Scenario: Later input after a failed prerequisite
- **WHEN** 技能加载失败的输入已保留在历史，随后另一条独立输入成功接纳并执行
- **THEN** 先前失败的输入及整组正文、参数只保留为可查历史，不因构造后续模型上下文而重新加入或被执行。

#### Scenario: Cancel during a multi-skill load
- **WHEN** 用户在若干项已准备、整组尚未发布时取消输入
- **THEN** 结算在途操作并停止派发余项，整组正文不进入 Surface，已开始项显示取消而非 Loaded；准备快照可供历史诊断。

#### Scenario: Termination after publication before first consumption
- **WHEN** 整组已发布但尚未得到首次关联模型步骤的已接纳响应，此时取消或无法继续执行
- **THEN** 保留 Loaded 的历史提交事实，明确记录后续执行未完成，并将所属输入与正文组从可执行 Surface 撤下；撤下未获确认前不启动后续采样，不自动重排队该输入。

证据入口：`crates/codegen/shell/src/session/actor/interjection.rs` 的 consume_steer_inputs、`actor/turn/admission.rs` 的输入结算及既有工具批次边界。

### Requirement: Delivery policy is independent of execution preemption
Grow SHALL separate message admission and boundary eligibility from request preemption and Turn cancellation. A context-only delivery SHALL NOT itself cancel an active model request, interrupt a tool, or request an idle Turn. Existing user steer SHALL retain its explicit product composition of exact-Turn delivery and same-Turn request soft preemption; naming an operation steer SHALL NOT imply that every next-Step producer has preemption authority.

#### Scenario: Passive information arrives during sampling
- **WHEN** runtime admits context-only information while a provider request is running
- **THEN** the request continues unchanged and the information is eligible only at a subsequent authorized sampling boundary, without setting the user-interjection or parent-interrupt signal.

#### Scenario: Existing user steer remains explicit
- **WHEN** a user steer is admitted for the current exact Turn
- **THEN** Grow retains its existing request soft-preemption and same-Turn delivery behavior, without applying that execution policy to passive notifications.

#### Scenario: Exact target expires during admission
- **WHEN** an explicit user steer's named Turn has already closed before Allow
- **THEN** the existing stale-target rejection applies rather than silently converting it into a new Turn; an already-allowed residual steer continues to use its existing durable FIFO reroute.

### Requirement: Passive context never becomes human input authority
Context-only delivery SHALL preserve its runtime producer identity and SHALL NOT run HumanIntent admission, acquire PermissionEvidence, change Behavior, reorder user FIFO, bypass an edit hold, or create an implicit cancellation. Provider role representation SHALL NOT change these properties.

#### Scenario: Consultation contains approval wording
- **WHEN** a passive consultation answer says an action is allowed
- **THEN** the text is available as attributed consultation evidence without becoming human permission, a Behavior transition or an execution-control command.

#### Scenario: User queue is held
- **WHEN** passive context is pending while the head user FIFO item has a confirmed edit hold
- **THEN** the context remains available without opening a notification Turn or overtaking the held item through idle arbitration.

### Requirement: Steering consumption preserves admitted text

已接纳的显式 steer 或提升为插话的 followup SHALL 在既有安全边界消费时保留用户正文，不因共享插话格式化的固定字节阈值删除中部或尾部。模型可见正文、持久消费记录与冷恢复 SHALL 保留同一文本；既有图片路径占位处理、包裹和上下文容量准入继续适用。上下文容量不足 SHALL 沿既有请求准入/压缩或明确失败边界处理，不能以无全文入口的截断冒充完整消费。

#### Scenario: Long pasted followup contains instructions at the end
- **WHEN** 已接纳的长 followup 在运行中提升为插话，正文超过 25000 UTF-8 字节且末尾有用户指导
- **THEN** 安全消费后的模型可见正文保留完整中部和尾部指导，不追加有损截断标记。

#### Scenario: Long explicit steer survives recovery
- **WHEN** 长 UTF-8 steer 经原身份持久消费后重建 Timeline
- **THEN** 恢复的用户正文仍包含完整文本，重复 drain 不产生第二次消费或丢掉尾部。

### Requirement: Canonical input lifecycle query

ChatState SHALL 提供以 `input_id` 为键的只读 canonical 生命周期查询 `ChatStateHandle::input_state`，由 Timeline 既有输入折叠直接投影，不维护第二份输入登记或事件扫描。查询失败（actor 不可用）SHALL 返回 `Err`，该身份在 Timeline 中无持久 Submitted 事实 SHALL 返回 `Ok(None)`，两者不得混淆。投影 SHALL 区分模型上下文已发布（`Consumed`）与终局处理未发布（`Handled`，携带 route）；被后续接纳取代的输入 SHALL 保持既有 `Dismissed(RouteSuperseded)` 折叠，不新增 registry。同一事件流冷恢复后 SHALL 返回相同投影。Shell `grow/input/admission_status` SHALL 依据该投影输出既有 `handled` wire 形状，不再平行扫描 Handled 事件。

#### Scenario: Handle 查询追踪完整生命周期

- **WHEN** 调用方通过真实 ChatStateHandle 依次查询一个输入在 Submitted、Allowed、Consumed（或 Handled）提交后的状态
- **THEN** 每个阶段返回该阶段的 canonical 投影；Handled 终局返回 `Handled { route }` 而非 `Consumed`。

#### Scenario: 身份不存在与查询失败区分

- **WHEN** 查询 Timeline 中没有 Submitted 事实的 input_id，或 actor 已关闭时查询任一 input_id
- **THEN** 前者返回 `Ok(None)`，后者返回 `Err`，调用方不得把两者当作同一语义。

#### Scenario: Route superseded 保持原折叠

- **WHEN** 一次 Allow 携带 supersedes 取代一个已 Allowed 的旧输入后查询旧 input_id
- **THEN** 返回 `Dismissed { reason: RouteSuperseded }`，该事实仍由输入折叠自身拥有。

#### Scenario: 冷恢复返回同一投影

- **WHEN** 从持久事件重建 Timeline 后查询同一 input_id
- **THEN** 返回与原 Timeline 相同的生命周期投影，含 Handled 与 Consumed 的区分。

#### Scenario: Shell handled wire 形状不变

- **WHEN** `grow/input/admission_status` 观察一个已 Handled 的输入
- **THEN** 输出原有 `handled` 状态形状，不再对事件流做第二次 Handled 扫描。

证据与实施入口：`crates/codegen/chat-state/src/timeline.rs::Timeline::input_state`、`InputState`、`InputFold.consumption`，`crates/codegen/chat-state/src/commands.rs::ChatStateCommand::GetInputState`，`crates/codegen/chat-state/src/handle.rs::ChatStateHandle::input_state`，`crates/codegen/chat-state/src/actor/mod.rs` 查询分发，`crates/codegen/shell/src/extensions/session_admin.rs::read_durable_input_status`。

### Requirement: Stable retry of an immutable input request returns the canonical admission state

同 session/prompt 稳定身份的不可变请求重试 SHALL 先以 canonical Timeline fold
（稳定 input identity 查询）命中并只读该输入的 payload_ref 核对完整不可变
payload 与 requested_route（排除服务端冻结 skill_invocations，不剥用户正文、
图片或 route）。命中后重试 SHALL 作为观察返回原 input identity 与当前
canonical 状态，不重复 Submitted、接纳 Hook、入队或执行。服务端按 FIFO
idle/running 边界派生 Prompt 与 Followup 的差异 SHALL NOT 构成重试冲突；
显式 Steer、requested_route、正文、图片或 metadata 变化 SHALL 返回身份冲突
并保留原输入。接纳查询 SHALL NOT 为核对一个 prompt 遍历读取全部历史 blob。

#### Scenario: 已接纳请求的运行中重试

- **WHEN** 一个 FIFO 输入已按 Prompt 接纳，当前有 regular turn 运行，客户端以
  同 promptId 与相同不可变请求重试
- **THEN** 返回原 input identity 与 canonical 状态观察，intent 派生差异不报
  冲突，不重复 Hook、入队或执行。

#### Scenario: ACK 丢失后的冷重试

- **WHEN** 用户输入已持久接纳/执行，客户端丢失 ACK 后以原请求重试
- **THEN** 返回原 input identity 与当前状态（submitted/allowed/blocked/
  consumed/handled/dismissed 之一），接纳 Hook 与输入执行各只发生一次。

#### Scenario: payload 或显式 route 变化

- **WHEN** 同 session/prompt 重试携带不同正文、图片、metadata 或显式
  requested_route/intent
- **THEN** 返回身份冲突，原输入保留，新内容不触发 Hook 或入队。

### Requirement: Duplicate retry responses are observations, not turn completion

session/prompt 重复输入的应答 SHALL 使用内部 replay 完成种类携带原 input
identity 与 canonical 状态，ACP 层 SHALL 在正常 completion、usage、roster 投影
与 TurnCompleted 广播之前短路：StopReason::EndTurn 仅结束本次观察 RPC；meta
只含 sessionId、promptId 与 `grow/inputAdmission`（inputId 和按现有
input/admission_status 形状的 status）。重复分支 SHALL NOT 附 totalTokens、
usage、structured output，SHALL NOT 发布新的 Working/Idle roster 投影或伪造
RemovedFromQueue/TurnCompleted。重复分支 SHALL 先返回观察应答再回原持久确认；
未取得本次实际提交确认的接纳错误 SHALL NOT 发布假的 roster Idle。新输入的
原 Hook、错误与完成政策保持不变。直接 Steer 扩展应答形状保持，只同步消费
canonical 状态。

#### Scenario: Running 状态下重试已接纳输入

- **WHEN** 输入已接纳（例如 idle 时按 Prompt 接纳）且当前有 regular turn
  运行，客户端以同 promptId 与相同不可变请求重试 session/prompt
- **THEN** RPC 以 EndTurn 观察应答返回原 inputId 与当前 canonical 状态，
  不发布 Working/Idle、不附 usage/totalTokens、不发新的 TurnCompleted 或
  RemovedFromQueue。

#### Scenario: 接纳错误未获提交确认

- **WHEN** 本次提交未取得 durable 用户消息确认即失败
- **THEN** 不发布假的 roster Idle；执行开始后的错误仍沿原完成/error 路径。

### Requirement: Pending steering reconstructs against the preserved turn

Cold input reconstruction SHALL use the canonical runtime checkpoint to distinguish a preserved logical Turn from a target closed by interruption recovery. An admitted, unconsumed Steer input targeting the preserved Turn SHALL retain its original route, identity and content in the existing steering owner until the restored Turn reaches its normal safe boundary. Reconstruction SHALL NOT append a FIFO reroute, rerun admission Hooks, submit the input again or consume it before runtime execution release. Inputs whose targets were durably closed by normal interruption recovery SHALL retain the existing validated FIFO reroute behavior.

#### Scenario: Suspended target survives physical runtime retirement

- **WHEN** a session with a valid suspended checkpoint for Turn T and an allowed unconsumed Steer(T) is cold loaded after the old actor and persistence retire
- **THEN** restoration reaches the original runtime release barrier, the input remains bound to T, and T consumes it exactly once at its existing safe boundary without repeating admission.

#### Scenario: Process interruption has no preserved checkpoint

- **WHEN** interruption recovery closes the input's target Turn without a preserved runtime checkpoint
- **THEN** reconstruction durably reroutes that input to FIFO once and preserves its original payload and input identity under the existing validator.

### Requirement: Durable queued replacements retain their recovery slot and runtime identity

A saved replacement of a pending FIFO row SHALL inherit the replaced row's canonical FIFO position across cold recovery. The queue row and runtime prompt identity SHALL remain the original row identity while the edited submission retains its own immutable admission identity and current payload/version. Recovery SHALL consume the Timeline-owned replacement order, without replaying superseded inputs or their Hooks.

#### Scenario: Earlier queued row is edited after later rows arrive

- **WHEN** pending rows A, B and C are admitted in that order and A is durably replaced one or more times after B and C are admitted
- **THEN** recovery restores the latest A replacement ahead of B and C, with A's original row/runtime identity and the latest content, version and input identity.

#### Scenario: Multiple rows are independently edited

- **WHEN** A is edited twice and B is edited once before any row is consumed
- **THEN** every recovery cut after a successful replacement admission restores A, B and C once in their original order, and each superseded input remains ineligible for execution.

#### Scenario: Replacement admission is unresolved or rejected

- **WHEN** an edit has no successful durable replacement admission
- **THEN** recovery uses the last successfully admitted row content and identity, and does not expose an unconfirmed replacement as accepted work.

### Requirement: Progress replies to steering continue the admitted turn

A steer delivered to an active Turn SHALL allow a visible assistant progress reply to continue the same admitted work. The model SHALL be able to distinguish an interim reply from a terminal answer across supported provider protocols. An interim reply SHALL use the current Turn and its existing limits and SHALL NOT attempt plan completion or alter delivery obligations.

#### Scenario: Progress question while required delivery is outstanding

- **WHEN** the user asks for progress through a steer while required delivery remains unresolved and the model gives an interim reply
- **THEN** Grow displays and retains the reply, advances the same Turn without checking planning completion, and keeps the existing delivery obligations.

#### Scenario: Actual final after an interim progress reply

- **WHEN** the same Turn later attempts an actual final while required delivery is still unresolved
- **THEN** the existing planning completion gate applies, including stopping on unchanged blockers after a previous completion reminder.

### Requirement: DraftQueue preserves multimodal image attachments across busy admission
When a user submits a prompt containing image attachments while a turn is active and the prompt enters `DraftQueue`, Grow SHALL preserve those attachments and reconstruct `ContentPart::Image` blocks when the draft drains on idle or is promoted via steer.

#### Scenario: Busy multimodal submission retains images on drain
- **WHEN** a user submits text plus an image while the root conversation is active
- **THEN** the enqueued `DraftQueueItem` retains the image attachment and delivers both text and image when drained or steered.

### Requirement: Authoritative control updates clear in-flight control latches and drain idle prompt queues
When Pager applies an authoritative `RuntimeEvent::BehaviorChanged`, `RuntimeEvent::AgentChanged`, `RuntimeEvent::ModelChanged`, or `RuntimeEvent::QueueUpdated`, it SHALL resolve any satisfied in-flight control slot (`controls.behavior`, `controls.agent`, `controls.sampling`, including effort-only patches and explicit effort matches) and satisfied `deferred_session_mode` admission latch, apply deferred authoritative controls, and invoke `maybe_drain_queue` so queued prompts dispatch immediately once the session is idle.

#### Scenario: Switching to Orchestrator behavior and sending prompts while idle drains immediately
- **WHEN** the user switches Behavior to `Orchestrator` and receives `RuntimeEvent::BehaviorChanged { behavior: BehaviorId::Orchestrator }`, then submits prompts while the session is idle
- **THEN** `controls.behavior.in_flight` and matching `deferred_session_mode` are cleared upon `BehaviorChanged`, and subsequent prompts drain immediately instead of remaining stuck in the local queue.

#### Scenario: Effort-only switch resolves sampling control latch and drains queued prompt
- **WHEN** the user changes reasoning effort (an `effort_patch` sampling control) and receives the matching `RuntimeEvent::ModelChanged`
- **THEN** `resolve_sampling_control` clears `controls.sampling.in_flight` and any queued prompt drains immediately while idle.

### Requirement: DraftQueue reorder is atomic and failed admissions preserve queued items
`DraftQueue` mutations MUST be atomic on invalid input, failed steer or idle submissions MUST restore popped drafts to the front of the queue, and prompts released from edit-hold or enqueued across an active-to-idle transition MUST drain immediately once the root conversation is idle.

#### Scenario: Invalid reorder leaves queue order and contents untouched
- **WHEN** `DraftQueue::reorder` receives duplicate IDs or an unknown item ID
- **THEN** it returns an error and preserves all existing queue items in their original order

#### Scenario: Releasing an edit hold while idle drains the prompt immediately
- **WHEN** the last held draft item in `DraftQueue` has its edit hold released or saved while the root conversation is already `idle`
- **THEN** the runtime immediately drains and submits the ready draft instead of stranding it in the queue

#### Scenario: Failed idle submission restores the draft to the front of the queue
- **WHEN** submitting a popped `DraftQueueItem` fails at an idle boundary or interjection
- **THEN** the item is re-inserted at the front of `DraftQueue` and `RuntimeEvent::QueueUpdated` is emitted so the user's text is not lost

### Requirement: Busy-turn Enter queues as step-boundary steer while Send now triggers immediate model interrupt without splitting thinking blocks
While a turn is active, plain Enter SHALL enqueue the prompt into `DraftQueue` above the composer (preserving the client `prompt_id` as the queue item identity and remaining editable/removable/holdable) and automatically steer the active turn via Solaris `"steer"` only at a completed tool-step boundary where no other foreground tool calls or pending interactions remain active on `"main"` (excluding `ToolCallLifecycle::Backgrounded` transitions, or submitting at the `Idle` boundary if the turn finishes without tools), without preempting active thinking or sibling running tools in the same batch. When `[ui].combine_queued_prompts` is enabled, idle and step-boundary drains SHALL merge consecutive unheld plain text drafts into one model submission while emitting one `UserPromptAccepted` bubble per merged item and stopping at held, image, skill, slash, or bash items. Explicitly promoting a queued prompt (empty-composer second Enter or QueuePane "Send now") or directly interjecting (`Ctrl+Enter` / subagent steer) SHALL dispatch Solaris `"interrupt"` with `cancel_running_tools: false` to preempt an in-flight model thinking/streaming call immediately without cancelling running tools or discarding other queued drafts; if Send now is triggered while a prompt is still an unconfirmed optimistic echo, Pager SHALL park the intent and automatically dispatch `Effect::QueueInterject` once the confirming `RuntimeEvent::QueueUpdated` arrives with the matching `prompt_id`. When Pager renders the interjected user prompt, it SHALL seal the interrupted `sampling_attempt` so late buffered deltas from the aborted request are dropped and never split a single Thinking block across the user prompt bubble.

#### Scenario: Send now during active thinking preempts immediately without splitting the thinking block
- **WHEN** a model call is actively streaming thinking deltas (`req-1`) and the user triggers Send now (second Enter, QueuePane Send now, or `Ctrl+Enter`)
- **THEN** `grow-runtime` dispatches Solaris `"interrupt"` (`cancel_running_tools: false`) aborting `req-1` immediately and starting `req-2` with the user's message, while Pager finishes the partial thinking block above the user bubble, seals `req-1` against late buffered deltas, and renders `req-2` cleanly below the user bubble

#### Scenario: Plain Enter queued during active turn steers cleanly at the next tool-step boundary
- **WHEN** the user presses Enter once while a turn is active so the message enters `DraftQueue` (not held for edit) and the active turn completes its foreground tool batch before the next sampling step
- **THEN** `grow-runtime` pops the ready draft (or combined plain drafts when `combine_queued_prompts` is enabled) and injects it via Solaris `"steer"` before the next `BoundaryCommit`, delivering the user's guidance to the next model step without interrupting active thinking or running tools

#### Scenario: Concurrent tool batch waits until sibling foreground tools settle before steering
- **WHEN** the user presses Enter once while a turn is active with concurrent foreground tool calls `[T1, T2]` so the message enters `DraftQueue` (not held for edit) and `T1` finishes while `T2` is still running
- **THEN** `grow-runtime` leaves the draft in `DraftQueue` while `T2` runs, and only pops and injects it via Solaris `"steer"` once all foreground tools and pending interactions in the batch settle

#### Scenario: Send now pressed before QueueUpdated confirms dispatches automatically upon confirmation
- **WHEN** the user queues a plain prompt during an active turn (creating an optimistic echo keyed by `prompt_id`) and immediately presses Enter on the empty composer before `RuntimeEvent::QueueUpdated` arrives
- **THEN** Pager parks the Send now intent under `prompt_id`, and upon receiving `RuntimeEvent::QueueUpdated` containing the matching `DraftQueueItem.id == prompt_id` clears the optimistic echo marker and dispatches `Effect::QueueInterject` with the item's authoritative version

### Requirement: Optimistic server-queue echoes reconcile deterministically across direct submission, idle drain, and failure
When `submit_prompt_with_skills_for` takes the direct `submit_parts` path while `"main"` is not active (including turn-end TOCTOU races and `"paused"` conversations), `grow-runtime` SHALL emit `RuntimeEvent::UserPromptAccepted` keyed by the client `prompt_id` (deduplicated against any already-painted local user bubble) and `RuntimeEvent::QueueUpdated` with the authoritative `DraftQueue` snapshot so client optimistic echoes are retired and never trap subsequent idle submissions in a self-sustaining queue loop. Watch-driven idle draining on `"main"` SHALL share the same drain path as explicit idle draining, passing the draft's `prompt_id` into `compose_prompt_request_id` and emitting `RuntimeEvent::UserPromptAccepted` for each drained item. Failed optimistic submissions SHALL retire their echo and re-sync the QueuePane.

#### Scenario: Immediate server send races with turn completion
- **WHEN** Pager routes a prompt through immediate server send (pushing an optimistic echo into `shared_queue`), and `"main"` settles to `idle` before `submit_prompt_with_skills_for` checks active state
- **THEN** `grow-runtime` submits the prompt directly, emits `RuntimeEvent::UserPromptAccepted` with `message_id == Some(prompt_id)` and `RuntimeEvent::QueueUpdated([])`, and Pager retires the optimistic echo, renders the user prompt bubble once, and returns `shared_queue` to empty so subsequent idle sends and local-queue items are not blocked

#### Scenario: Queued draft drains automatically at WatchStream idle boundary
- **WHEN** a prompt queued in `DraftQueue` drains automatically upon `"main"` transitioning to `idle` in `project_watch_event`
- **THEN** `grow-runtime` submits it with `compose_prompt_request_id(session, Some(&draft.id))` and emits `RuntimeEvent::UserPromptAccepted` so Pager renders the user's prompt bubble above the drained turn's assistant reply

### Requirement: QueuePane edit hold preserves item content revision across Hold, Save, Remove, and Release
`DraftQueueItem.version` SHALL represent the queued item's content revision and SHALL remain unchanged across `hold_for_edit` and `release_edit` (while `DraftQueue.version` increments on all queue mutations and `item.version` increments on `edit_text`). `queue_hold_for_edit_for` SHALL validate the optional `expected_version` and reject conflicting active holds, returning the confirmed `item.version` so Pager's `Effect::QueueHoldEdit` confirms the hold and subsequent `QueueEdit` or `QueueRemove` passes optimistic concurrency verification.

#### Scenario: Holding, editing, and saving a queued server prompt succeeds end-to-end
- **WHEN** the user opens edit mode on a server-queued item at version `1`, confirms the hold, edits its text, and presses Enter to save
- **THEN** `hold_for_edit` locks the item while returning confirmed version `1`, Pager enters `EditingQueued` without version-mismatch cancellation, and `QueueEdit` with `expected_version = 1` updates the text, releases the hold, and advances `item.version` to `2`

### Requirement: Prompt status reconciliation queries are strictly scoped when prompt_id is supplied

When `query_prompt_status_for` is called with an explicit `prompt_id = Some(pid)` (for example during event-driven cancel reconciliation, withdrawal failure fallback, or live `RuntimeEvent::Snapshot` resync) and neither conversation turns (matched by `turnId` or `requestId`) nor `DraftQueue` (matched by `item.id == pid`) contains `pid`, it SHALL return `PromptStatusSnapshot::Absent` and SHALL NOT fall back to unscoped `is_conversation_active` or `turns.last()` results from prior turns.

#### Scenario: Slow admission hook receives snapshot reconciliation before turn creation
- **WHEN** a newly submitted prompt remains in `TurnSubmitting` while a `UserPromptSubmit` hook is running, a previous turn already completed, and a live `RuntimeEvent::Snapshot` or cancel reconciliation queries `query_prompt_status_for(..., Some(new_prompt_id))`
- **THEN** `query_prompt_status_for(..., Some(new_prompt_id))` returns `PromptStatusSnapshot::Absent` rather than returning the previous turn's `Terminal` status, and snapshot reconciliation leaves `TurnSubmitting` intact
