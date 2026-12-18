## ADDED Requirements

### Requirement: Clean turn completion schedules next-prompt suggestion once

Pager SHALL 在每个干净完成的前台轮次后仅调度一次下一提示建议获取：建议功能启用、输入框为空、本地与服务端均无排队提示且会话空闲时，由胜出的终态通道（持久化 `TurnCompleted` 或 `PromptResponse`）触发 `FetchPromptSuggestion`。取消、失败、bash 轮次、仍忙碌或已有待执行排队提示的完成 SHALL NOT 调度获取。

#### Scenario: 持久化终态通道先胜

- **WHEN** 持久化 `TurnCompleted` 通知先于提示 RPC 响应完成一个干净轮次，且会话保持空闲、输入框为空且无排队工作
- **THEN** Pager 为该代理调度一次 `FetchPromptSuggestion` 效果；随后到达的 `PromptResponse` 只合并元数据，不再重复调度。

#### Scenario: RPC 终态通道先胜

- **WHEN** 提示 RPC 响应先于持久化通知完成一个干净轮次，且会话保持空闲、输入框为空且无排队工作
- **THEN** Pager 为该代理调度一次 `FetchPromptSuggestion` 效果；随后到达的持久化通知被忽略，不再重复调度。

#### Scenario: 不满足条件的完成

- **WHEN** 轮次以取消或失败结束、为 bash 轮次、输入框已有草稿，或排队工作已启动下一轮
- **THEN** Pager 不调度下一提示建议获取。

### Requirement: Mid-turn local bash commands queue until foreground completion

While a foreground model turn is active, submitting a `!` shell command SHALL enqueue it as a local bash-mode FIFO entry and SHALL NOT execute it immediately, synthesize a server queue echo, send command text to the model, or finalize the running turn. When the foreground turn reaches its terminal and no earlier queued entry remains, Pager SHALL drain the bash entry through the local runtime with user-bash presentation (`Run (user)` chrome and full output) exactly once. An idle submission SHALL drain immediately.

#### Scenario: Mid-turn bash waits locally

- **WHEN** 用户在模型轮次运行中提交 `! <command>`
- **THEN** the command appears as a local bash queue row, does not run, does not enter the shared server queue, and the running turn continues to completion.

#### Scenario: Terminal promotion executes and renders user bash

- **WHEN** 当前前景轮次结束且队首是排队的 bash 行
- **THEN** Pager 通过本地运行时执行该命令，以 `Run (user)` 样式展开并显示完整输出，模型不会收到命令文本，且该轮次只执行一次。

#### Scenario: Idle bash drains immediately

- **WHEN** 会话空闲且无其他排队项时用户提交 `! <command>`
- **THEN** 本地队列立即排出并执行该命令，不发起模型请求。

### Requirement: Minimal parked plan commits the full plan before a decision

In Minimal mode, while a Plan approval is parked, Pager SHALL commit the complete plan body into native scrollback as its own block anchored above the pending `plan_control` tool row, using the tool call ref carried by the interaction to locate that anchor. The plan or revision SHALL print exactly once and SHALL remain readable in the terminal after quitting without a decision. Interaction settlement SHALL correlate by the Solaris interaction ID, separate from the tool call ref used for anchoring.

#### Scenario: Parked plan is committed before approval

- **WHEN** Minimal displays a parked Plan approval for `plan_control(submit)` or `amend`
- **THEN** the complete plan body appears once in native scrollback above the decision controls before the user answers.

#### Scenario: Quit while parked preserves the plan

- **WHEN** the user quits Minimal without answering a parked Plan approval
- **THEN** the complete plan remains in the terminal's native scrollback.

#### Scenario: Revision prints as its own block

- **WHEN** a revised plan is submitted with a new tool call ref
- **THEN** the revision commits once as its own block without reprinting the prior plan.

#### Scenario: Interaction settlement matches the interaction ID

- **WHEN** the runtime settles the plan approval interaction while the view is open
- **THEN** Pager closes the approval view by matching the interaction ID, not the tool call ref.

### Requirement: Full TUI Plan approval uses authoritative preview and decision receipts

When `RuntimeEvent::InteractionRequested(PlanApproval)` arrives, Pager SHALL open the canonical Plan preview in the full TUI and route approval/review shortcuts through that view. The interaction prompt SHALL carry the runtime's authoritative `submission_id`, `artifact_revision` and `artifact_hash`, and Pager SHALL preserve those identities instead of deriving a new submission from its local preview counter.

Runtime Plan approval resolution SHALL preserve the typed outcome (`Approved`/`Cancelled`/`Abandoned`/`Deferred`), feedback, submission identity and decision identity. After durable interaction settlement runtime SHALL publish `RuntimeEvent::PlanDecisionAccepted` with the accepted receipt; Pager SHALL verify session/binding, submission, decision, action and feedback before clearing the confirmation view and submission comments. Status-query results SHALL report `accepted` with the matching receipt or `unconfirmed`, and SHALL NOT leave a later confirmation permanently blocked by an early query or stale `approved`/`rejected` shape.

#### Scenario: Full TUI approval opens the Plan preview

- **WHEN** a live `plan_control(submit)` interaction reaches the full TUI with plan content
- **THEN** Pager opens `plan.md` in the line viewer with `s request changes`, `q abandon` and the complete plan body visible before any user decision.

#### Scenario: Accepted decision releases confirmation and admits the next revision

- **WHEN** the user submits approve, revise, abandon or defer and the runtime durably resolves the interaction
- **THEN** the matching accepted receipt clears the pending confirmation and comments, and a subsequent Plan submission opens normally without being blocked by the previous decision.

#### Scenario: Defer ends the live turn without resampling implementation

- **WHEN** the user chooses defer on a live Plan approval
- **THEN** Pager shows the accepted confirmation, the Plan candidate remains retained and unapproved, the live turn ends with normal completion presentation without issuing an implementation model request, and the deferred decision is durable in the session journal.

#### Scenario: Retained Plan survives restart and reopens the same submission

- **WHEN** a deferred Plan session is suspended and resumed in a new process, or a live approval is suspended before any decision
- **THEN** the runtime reconstructs the retained Plan and re-emits a live approval for an undecided waiter; `/plan view` resolves the retained artifact and `r review` opens approval bound to the exact same submission/revision/hash. Approving the retained review transitions to Normal and starts exactly one implementation turn.

#### Scenario: Completion projects complete Plan status

- **WHEN** an approved Plan's `plan_control(complete)` tool call succeeds
- **THEN** Pager projects `[Plan: Complete]` and retains the completion report for Plan details without replaying the plan submission.
