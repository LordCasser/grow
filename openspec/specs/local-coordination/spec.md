# local-coordination Specification

## Purpose
定义本机会话协调协议中可以识别和追踪的交互。覆盖 peer 握手字段、询问与取消的稳定标识，以及进度、结果、取消回执和错误的区分，不把协调通道等同于任意会话输入。

## Requirements

### Requirement: Coordination guidance preserves audience ownership

Grow SHALL 为 primary 和 subagent 提供英文协作指引，分别保留整体交付责任与有界任务责任。指引 SHALL 服从现有用户约束、工具资格、active Behavior 和权限边界，不因委派或询问创建新的授权或会话所有权。

本组要求规范模型可见的协作指引及其可评估目标，不宣称 prompt 是确定性的依赖调度器、文件锁或强制行为执行器。

#### Scenario: Primary retains overall responsibility
- **WHEN** 为 primary session 生成协作指引
- **THEN** 指引要求其掌握任务级理解、核对影响全局的证据、协调委派成果并负责最终验收，不把整体问题与交付责任全部转交子任务。

#### Scenario: Child retains bounded responsibility
- **WHEN** 为 subagent session 生成协作指引
- **THEN** 指引允许其在范围和能力内自主调查、实现和验证，同时要求报告父级决策边界，不接管父会话或扩大权限。

#### Scenario: Role composition varies
- **WHEN** 同一 audience 使用 Extend 或 Full role composition，或切换具体 Agent role
- **THEN** 协作责任仍来自对应 audience，父级专属调度指引不作为所有 child 都必须遵循的共享 role 正文，动态任务状态不进入稳定 System head。

证据与实施入口：`crates/codegen/agent/prompts/audience/{primary,subagent}.md`；`crates/codegen/agent/src/prompt/context.rs` 的 `render_with_renderer` / `render_role_with_renderer` 与现有装配测试。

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

### Requirement: Coordination guidance distinguishes exploration execution and acceptance

Grow SHALL 指导 Agent 区分已确认事实、工作假设、候选产物和已接受成果，并分别判断是否可以探索、实现或验收采用。未知条件 SHALL 只阻塞真正依赖它的工作；基于假设的准备 SHALL 有界且可放弃，不将该假设用于修改正式共享状态或产生相应外部副作用。

#### Scenario: Design input is unresolved
- **WHEN** 实现依赖的接口或决策尚未确定，但相关机制可以独立调查
- **THEN** 指引允许限定范围的调查或验收准备，并要求实现等待所需输入，不把预测当作已确认契约。

#### Scenario: Candidate result has returned
- **WHEN** 子任务返回代码或结论
- **THEN** 指引要求核对适用前提和必要验证后才采用，不将 runtime completed 自动等同于语义验收。

证据与实施入口：`crates/codegen/agent/prompts/audience/{primary,subagent}.md`；验收采用是任务上下文判断，不新增 task status。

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

### Requirement: Delegated results carry evidence and bounded conclusions

Grow SHALL 指导 subagent 返回自然语言的完成程度、可定位产物、关键输入前提、实际执行的验证及结果、未验证部分和待决问题。primary 指引 SHALL 要求按风险验收实际产物，并完成必要的跨模块验证，不无差别重做所有局部工作。

#### Scenario: Local tests pass but integration remains
- **WHEN** child 完成局部实现和相关测试
- **THEN** 指引要求区分局部验证与整体集成，返回剩余集成条件，不宣称整个父任务已完成。

#### Scenario: Exploration reaches sufficient evidence
- **WHEN** explore child 已取得足以回答委派问题的证据
- **THEN** role 指引要求停止扩展调查，返回事实、路径、不确定性和覆盖边界，负面结论限定在实际检查范围。

#### Scenario: Returned assumptions become stale
- **WHEN** parent 在验收时发现影响结论的输入已经变化
- **THEN** 指引要求重新检查受影响结论和产物，不以旧报告的成功措辞替代当前验证。

证据与实施入口：`crates/codegen/agent/prompts/audience/{primary,subagent}.md`；`crates/codegen/agent/prompts/agents/{general-purpose,explore}.md`。模型实际遵循程度另按 change 的场景评估记录，不由字符串测试推导。

### Requirement: System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools
Grow's layered system prompts (`primary.md`, `subagent.md`, `extensions/session.md`, `mandatory-core.md`, and `presets.rs`) SHALL describe multi-agent delegation using Solaris `v0.20.0` Conversation primitives (`conversation_spawn`, `conversation_configure`, `conversation_delegate`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_terminate`, `task_board`, and `worktree_land`) and SHALL NOT instruct models to call deleted Grow v2 tools (`ask_subagent`, `send_subagent_message`, `ask_parent`, `list_subagent`, `get_subagent_status`, `wait_subagent`) or renamed pre-v0.20 Solaris primitives (`conversation_close`, `wakeMode`, `initialMessage`, `max_active_children`).

#### Scenario: Rendered primary and child prompts reference only live Solaris conversation primitives
- **WHEN** Grow renders system prompts for a primary agent or a child conversation profile
- **THEN** primary prompts guide non-blocking delegation with `conversation_spawn` (`prompt`, `model`, `effort`), safe-boundary mid-flight updates with `conversation_configure`, formal tracked delegation with `conversation_delegate`, convergence via `conversation_observe(wait: true)`, consultation via `conversation_ask`, inbox messaging via `conversation_send` (`autoWake`), cancellation via `conversation_cancel`, and permanent retirement via `conversation_terminate`, child prompts instruct returning verified results and blockers without referencing `ask_parent` or `send_subagent_message`, and no rendered prompt references deleted v2 subagent tools or pre-v0.20 names.

### Requirement: Closed conversation delivery returns actionable recovery guidance and explicit child closure frees slots
When `conversation_send` targets a `closed` conversation, Solaris `v0.20.0` preserves the `409 target-closed` error code with structured recovery metadata (`conversationId`, `retention`, optional `closedAt`, `canAsk: true`, and capability-aware error message directing follow-up without retrying `conversation_send`). `conversation_observe` snapshots expose `acceptsSend` (`lifecycle != "closed"`) and `closedAt`. Grow's root profile SHALL configure `DelegationOptions { max_open_children, allow_configure: Some(true), .. }` so delegating conversations mount `conversation_terminate` (releasing `maxOpenChildren` slots, never mounted on leaf profiles without `delegation`), `conversation_configure`, and `conversation_delegate`. Grow prompts SHALL disclose default profile retention, `worktree_land` + `conversation_terminate` ordering, and `conversation_terminate` lifecycle rules, and Pager SHALL render failed `conversation_send` outputs exclusively as errors without duplicating them as an `Answer` section while formatting `conversation_terminate`, `conversation_configure`, and `conversation_delegate` in scrollback, dashboard peek, and foreground/child activity indicators.

#### Scenario: Sending to a closed ephemeral child returns actionable hint without duplicate Answer UI
- **WHEN** a parent calls `conversation_send` targeting an `ephemeral` child that auto-closed on turn completion
- **THEN** the tool fails with `code = "target-closed"` whose receipt includes `retention = "ephemeral"` and `canAsk = true`, and Pager renders the failure solely under Error without an `A:` answer line on both live watch and history replay.

#### Scenario: Parent explicitly closes an idle, paused, or running persistent child subtree to reclaim active child slots
- **WHEN** a parent calls `conversation_terminate(targetId)` on a strict descendant
- **THEN** Solaris converges and transitions non-closed nodes in the subtree to `lifecycle = "closed"`, releasing the parent's `maxOpenChildren` slot so a new child can be spawned, repeating `conversation_terminate` on that already-closed strict descendant succeeds idempotently (`alreadyClosed = true`, `closedSubtreeCount = 0`), and Pager renders the tool call as `Terminate conversation → <target>`.

#### Scenario: Primary and Orchestrator prompts disclose retention defaults, worktree landing, and close semantics
- **WHEN** Grow renders system prompts for the primary agent (`Normal`/`Plan`/`Goal`) or Orchestrator
- **THEN** the rendered prompts explain that read-only (`ephemeral`-default) profiles auto-close on turn completion unless spawned with `retention: "persistent"`, that `closed` conversations reject `conversation_send` (use `conversation_ask` or `conversation_spawn`), that finished `persistent` children can be retired with `conversation_terminate` to free `maxOpenChildren` slots, and that worktree-isolated children should be landed or discarded with `worktree_land` before/alongside `conversation_terminate`.

### Requirement: Spawn-time and mid-flight safe-boundary child model and effort control
Grow SHALL enable Solaris `v0.20.0` spawn-time `model`/`effort` control and mid-flight safe-boundary `conversation_configure(targetId, model?, effort?)` (`DelegationOptions.allow_configure = Some(true)` on delegating profiles, never mounted on leaf profiles). Grow's `resolve_spawn` callback SHALL resolve effective child `(model, effort)` before creating any isolated git worktree: honoring explicit `requested_model` and `requested_effort` (`EffortOverride::Set` validated upfront against the target model's `reasoning_efforts`, failing fast with `400 effort-not-allowed` + `supportedEfforts`; `EffortOverride::Clear` explicitly clearing effort), and when omitted inheriting live `cfg.subagent_model` → `ctx.parent_model` and authored agent `effort` → compatible `ctx.parent_effort` → `EffortOverride::Clear`. Grow SHALL disclose configured `cfg.models` (`provider/model` keys and supported `reasoningEfforts`) across primary and Orchestrator prompts (refreshing on `ConfigDomain::Models` reload). Grow `SubagentEntry` SHALL carry `effort: Option<String>`, refresh on Solaris `conversation_binding` watch events, and Pager SHALL sync `SubagentInfo.reasoning_effort` and `child_view.session.models.reasoning_effort` live (including clearing to `None`) while rendering `conversation_configure` (`immediate` / `queued`, and explicit `effort: null` as `effort: off`).

#### Scenario: Parent spawns a child inheriting live parent model/effort or overriding them explicitly
- **WHEN** a parent switches its own model/effort via `/model` and calls `conversation_spawn` omitting `model`/`effort`, OR calls `conversation_spawn` with explicit `model` and `effort` (including `effort: null`)
- **THEN** omitted `model`/`effort` inherits live `subagent_model` or parent model and authored/parent compatible effort (clearing incompatible effort to `null` rather than failing at sampling), explicit valid `(model, effort)` binds directly on the child, explicit unsupported effort fails fast before creating any worktree with `400 effort-not-allowed`, and `SubagentEntry` / Pager display the child's resolved `model` and `effort`.

#### Scenario: Parent reconfigures a child mid-flight via `conversation_configure` and UI syncs live
- **WHEN** a parent calls `conversation_configure(targetId, model?, effort?)` targeting an active, idle, or paused strict descendant
- **THEN** Solaris queues a non-interrupting safe-boundary update (`applied: "queued"`) on active children or applies in-place (`applied: "immediate"`) on idle/paused children without launching/resuming turns, Solaris emits a `conversation_binding` watch event, `grow-runtime` emits `RuntimeEvent::SubagentUpdated` carrying the updated `model` and `effort`, Pager updates `SubagentInfo.reasoning_effort` and `child_view.session.models.reasoning_effort` (including clearing to `None`), and scrollback/peek/activity indicators render `Configure conversation → <target>`.

#### Scenario: Prompts disclose available models, reasoning efforts, and configuration controls
- **WHEN** Grow renders system prompts for the primary agent or Orchestrator (or reloads `ConfigDomain::Models`)
- **THEN** the rendered prompts include a deterministic `## Available Models & Reasoning Efforts` section derived strictly from `cfg.models` alongside guidance for `conversation_spawn(model, effort)` and `conversation_configure(targetId, model?, effort?)`.

### Requirement: Delegated conversation turns and Schema v7 runtime event projection
Grow SHALL support Solaris `v0.20.0` `conversation_delegate(targetId, prompt, artifactRefs?)` and Schema v7 `role: "event"` records across runtime inspection, transcript pagination, offline export, and Pager UI. Internal runtime events (`strict_mode_nudge`, `route_handoff`, `delegation_settled`, `task_board_settle_reminder`, `completion_settle_feedback`, etc.) SHALL NOT leak raw JSON into user/assistant history pages, timeline catalogs, prompt history, or exported transcripts. For child conversations (`conversation_id != "main"`), Grow SHALL extract the delegated `prompt` from `role: "event", event: "delegation_assigned"` records for `SubagentEntry.initial_prompt`, automatic child title generation, child history views, and transcript export.

#### Scenario: Idle-spawned child delegated a task displays its prompt and renders `conversation_delegate` cleanly
- **WHEN** a parent spawns a child with `conversation_spawn(profileId)` omitting `prompt` and then assigns work via `conversation_delegate(targetId, prompt)`
- **THEN** Pager renders the parent tool call as `Delegate to conversation → <target>` with activity label `"Delegating to conversation"`, `grow-runtime` extracts the delegated prompt from `delegation_assigned` for `SubagentEntry.initial_prompt`, child title generation, child transcript history, and `grow export`, while excluding non-delegation internal `role: "event"` records from transcripts.
