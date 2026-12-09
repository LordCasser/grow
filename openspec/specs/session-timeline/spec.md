# session-timeline Specification

## Purpose
定义会话事实如何持久化、恢复并投影为模型上下文。覆盖完整消息写入的确认边界、事件序号延续及工具协议修复时的证据保留，供修改 ChatStateActor 与恢复路径时核对。

## Requirements

### Requirement: Durable timeline authority
会话 SHALL 将完整消息与生命周期边界追加到 Timeline，并从这些事实派生上下文；流式 delta 只用于传输。

#### Scenario: 持久化后发布消息
- **WHEN** 用户消息被提交
- **THEN** 写入等待 Timeline 的持久化确认后才完成。

证据：`crates/codegen/chat-state/src/actor/tests.rs` — `push_user_message_durably_waits_for_timeline_commit`。

### Requirement: Replayable model surface
恢复 SHALL 重放模型 Surface 并继续既有事件序号。

#### Scenario: 恢复已有会话
- **WHEN** 从已保存 Timeline 重建 ChatStateActor
- **THEN** 恢复的 Surface 与事实一致，后续事件延续序号。

证据：`crates/codegen/chat-state/src/actor/tests.rs` — `restored_actor_replays_surface_and_continues_event_sequence`。

### Requirement: Integrity repair preserves evidence
工具响应完整性修复 SHALL 保留原始事实，并将修复后的 Surface 用于后续模型请求。

#### Scenario: 响应配对损坏
- **WHEN** 接收包含无效工具协议的聚合响应
- **THEN** 保留原始响应与修复事实，下一次请求使用可接受的投影。

证据：`crates/codegen/chat-state/src/actor/tests.rs` — `response_repair_retains_raw_fact_and_allows_the_next_request`。

#### Scenario: Completed results surround model skill metadata
- **WHEN** 同批工具结果被其匹配的 Model SkillLoad 元数据隔开
- **THEN** 当前 repair 仅稳定归整元数据与结果，不删除真实成功正文或将它替换为取消/未执行；归整本身持久化且重放一致，再次修复幂等。

#### Scenario: Missing results and real message boundaries remain distinct
- **WHEN** 结果确实缺失、重复，或被真实用户消息/不匹配元数据隔开
- **THEN** 仍执行原配对规则，不跨真实边界伪造完整交换；已有已提交 IntegrityRepair 精确证明保持可验证，不重写旧事件。

### Requirement: Control context identity survives activation and replay
Timeline SHALL 为一次控制事件中的每条模型上下文保留独立且稳定的身份，立即投影、延迟激活与恢复重放一致。

#### Scenario: 空会话恢复时重建上下文
- **WHEN** 会话包含一次控制事件的多条上下文，恢复需要补入项目指令
- **THEN** 完整上下文替换可持久化，保留的事实可再次重放，不能因重复身份报 shadow set 不完整。

#### Scenario: 延迟激活只保留部分上下文
- **WHEN** 同一事件不同层的上下文在 step 或 turn 边界激活，或同层被后续控制取代
- **THEN** 每个激活项保留原事件内身份，模型 Surface 与 branch 投影保持一致。

证据范围：`crates/codegen/chat-state/src/timeline.rs`。

### Requirement: Fallback session titles fit canonical title bounds
Fallback session titles SHALL be non-empty and at most 160 Unicode scalar values after whitespace normalization. They SHALL retain the existing first-ten-word selection and use the default title for empty source text.

#### Scenario: Long unbroken user text
- **WHEN** title generation fails and the user text contains a long URL, CJK paragraph or other long word
- **THEN** the fallback is truncated safely to fit the canonical title character limit

#### Scenario: Ordinary or empty source text
- **WHEN** fallback source text is short or empty
- **THEN** existing first-ten-word or default-title behavior is retained

### Requirement: Automatic title provenance identifies admitted user input
Automatic session-title Sidebands SHALL identify the durable user input whose text generated the title. Later notification or control events SHALL NOT replace that source identity merely by becoming the Timeline tail.

#### Scenario: Notifications arrive before title scheduling
- **WHEN** a user input commits and notification events append before title generation is scheduled
- **THEN** the title Sideband source identifies the admitted user input rather than the notification event

#### Scenario: Input identity cannot be proven
- **WHEN** title scheduling cannot establish the admitted user input identity
- **THEN** it does not start title generation with an unrelated Timeline tail reference

#### Scenario: Direct terminal command input
- **WHEN** a direct command input commits without a prompt index
- **THEN** its title scheduling uses the event returned by the durable user-message commit, which is acknowledged only after persistence succeeds

### Requirement: Manual title route revocation survives background failure
Revoking automatic title generation for a manual title command SHALL remain effective when an already-running title worker later fails. Such a worker SHALL NOT re-enable automatic generation for subsequent input. Ordinary transient failures without revocation SHALL retain retry eligibility.

#### Scenario: Manual rename during an in-flight title attempt
- **WHEN** a title worker owns the route, a manual title command revokes it, and the worker later encounters a retryable setup or persistence failure
- **THEN** subsequent input cannot claim the old automatic title route

#### Scenario: Transient failure without manual revocation
- **WHEN** title setup fails while its ownership remains valid
- **THEN** the route can be restored for a later eligible input without creating simultaneous owners

### Requirement: Hydrate reasoning effort before actor publication
Cold session load SHALL initialize the actor sampling effort from the persisted selection before publishing the actor or admitting model controls. Reopening an unchanged selection SHALL NOT append a model transition from a configuration default that differs from the durable selection.

#### Scenario: Saved effort differs from model default
- **WHEN** a valid session ends with effort high and the configured model default is max
- **THEN** cold load initializes the actor with high, does not record max → high for hydration, and a later resume preserves continuity.

#### Scenario: User switches after loading
- **WHEN** a loaded session accepts an actual effort or model change
- **THEN** the new model observation starts from the preceding durable selection and a subsequent resume succeeds.

#### Scenario: Existing discontinuity
- **WHEN** a stored model observation does not continue the preceding durable selection
- **THEN** load continues to reject the invalid history rather than silently rewriting or skipping it.

#### Scenario: Persisted unset effort
- **WHEN** the saved effort is unset and the model configuration now has a default effort
- **THEN** cold load preserves the unset value rather than substituting the default.

#### Scenario: Unsupported historical effort
- **WHEN** the configured model no longer admits a saved explicit effort
- **THEN** cold load reports that incompatibility before publishing an actor, without inventing a replacement selection.

#### Scenario: Resident reconnect
- **WHEN** a client reconnects to a resident session
- **THEN** load retains the live actor sampling selection, including unset effort, without submitting a model-control request for hydration.

### Requirement: Drain the complete session writer incarnation
Session lifecycle drain SHALL include termination of the persistence task and release of its storage writer ownership as well as termination of the dedicated actor thread. A flush acknowledgement alone SHALL NOT establish writer termination. 进程退出前的会话 flush（`AgentActivity::flush_all_sessions`）SHALL 以完整 incarnation（actor 线程与 persistence task 双终结，即 `SessionThread::is_finished`）作为每个会话的完成条件；命令通道入口关闭（`cmd_rx.close()` / `cmd_tx.is_closed()`）SHALL NOT 被解释为该会话 actor 或 persistence 已退役。flush SHALL 保留既有 quiesce 语义：按命令通道身份区分同 session 的不同 incarnation、周期性重 snapshot 并对晚注册会话补发 `Shutdown`、单一总 grace 到期记日志后退出而不无限等待。生产注册路径 SHALL 携带真实 `SessionThread`，不得在生产回退到 closed-channel 判定。

Storage writer ownership SHALL release its OS lock when its final legitimate shared owner retires or explicitly relinquishes that lease. A descriptor inherited by an unrelated Unix subprocess SHALL NOT prolong that ownership; a still-live shared storage owner SHALL continue excluding replacement writers.

#### Scenario: Actor exits before persistence owner
- **WHEN** the actor thread has terminated but its persistence task still owns the writer lease
- **THEN** close/replacement drain remains pending and does not admit a replacement writer.

#### Scenario: Complete writer exit
- **WHEN** both the actor thread and the persistence owner have terminated
- **THEN** lifecycle drain may finish and a subsequent cold load can acquire the writer lease.

#### Scenario: Drain timeout
- **WHEN** the persistence owner does not terminate before the existing drain deadline
- **THEN** drain reports the outstanding shutdown and preserves the old incarnation's ownership record for a later retry.

#### Scenario: Retained handle after actor exit
- **WHEN** an external resource retains a persistence sender after the actor thread exits
- **THEN** lifecycle drain explicitly closes persistence admission, drains already accepted messages, and waits for owner exit without requiring that handle to be dropped.

#### Scenario: Command entry closed while owners still run

- **WHEN** 会话 actor 已执行 `cmd_rx.close()`（graceful shutdown 早期）但其 actor 线程或 persistence task 仍在执行 SessionEnd 生命周期与最终 flush，进程退出调用 `flush_all_sessions`
- **THEN** flush 对该会话保持 pending，不因命令入口关闭而提前返回；进程退出路径不得在 owner 退役前截断其收尾。

#### Scenario: Actor thread finished but persistence task alive

- **WHEN** 某 entry 的 actor 线程已终结但其 persistence task 仍在运行
- **THEN** `flush_all_sessions` 不返回，并可通过既有 `request_persistence_stop` 促使 persistence 收敛；仅在两者都终结后该会话完成。

#### Scenario: Grace expiry and late registration unchanged

- **WHEN** grace 到期仍有 incarnation 未退役，或 flush 期间新注册/同 id 重生新 incarnation
- **THEN** 到期时记 warn 日志后退出（不无限等待）；新 incarnation 按通道身份单独收到 `Shutdown` 并被独立等待，语义与既有 quiesce 循环一致。

证据与实施入口：`crates/codegen/shell/src/agent/activity.rs`（entry 携带 `SessionThread`、`is_live`/flush 完成条件）、`crates/codegen/shell/src/agent/mvp_agent/agent_ops.rs`（生产注册传入 thread clone）、`crates/codegen/shell/src/session/actor/run_loop.rs::begin_graceful_shutdown`（`cmd_rx.close()` 早于 `finish_graceful_shutdown` 的顺序证据）、`crates/codegen/shell/src/session/actor/spawn.rs::SessionThread::is_finished`（双 owner 观察口径）、`crates/codegen/shell/tests/test_session_end_hook_e2e.rs`（ordinary `--no-leader` 真实链路回归）。

#### Scenario: Unrelated child retains an inherited descriptor
- **WHEN** an unrelated Unix subprocess still has an inherited writer-lock descriptor after the final legitimate storage owner retires or explicitly releases the lease
- **THEN** a replacement owner can acquire the lease without waiting for that subprocess to exec or exit, and closing its stale inherited descriptor does not release the replacement owner's lock.

#### Scenario: Shared storage owner remains live
- **WHEN** one adapter is dropped while another clone still retains the shared writer ownership
- **THEN** replacement acquisition remains refused until the final legitimate owner retires or explicitly releases that lease.

### Requirement: Request persistence stop during final thread-owner cleanup
When the last SessionThread owner is dropped, fallback cleanup SHALL request persistence stop after its dedicated actor thread has exited, including an already-joined thread. This destructor path SHALL NOT claim that persistence has finished or that replacement admission is safe before its task completion.

#### Scenario: Live thread enters reaper
- **WHEN** the final thread owner is dropped while the dedicated thread is still running
- **THEN** the reaper joins the thread before requesting persistence stop.

#### Scenario: Joined owner is dropped
- **WHEN** the last owner is dropped after its OS thread has already been joined
- **THEN** cleanup requests persistence stop through the retained weak route.

#### Scenario: Another owner remains
- **WHEN** a SessionThread clone is dropped while another logical owner remains
- **THEN** that drop does not request persistence stop.

### Requirement: Completed session cleanup is independent of live predecessors
The session thread reaper SHALL process completed session threads without waiting for earlier still-running sessions. It SHALL request each persistence stop only after joining that session's actor thread and SHALL wait without busy polling when there is no work.

#### Scenario: Earlier session remains alive
- **WHEN** a live actor is queued for final-owner cleanup before another actor that has already exited
- **THEN** the reaper joins and requests persistence stop for the exited actor without waiting for the live actor to exit.

#### Scenario: Live actor later exits
- **WHEN** the pending actor eventually exits
- **THEN** the same worker joins it and requests its persistence stop without creating another cleanup worker.

### Requirement: Local resource publication syncs a usable directory handle
Acknowledged local resource persistence SHALL synchronize the published parent directory using a sync-capable descriptor relative to its pinned directory capability. Failures after publication SHALL remain distinguishable from pre-publication failures.

#### Scenario: Persist resources on Linux
- **WHEN** resource state is atomically published and durable acknowledgement is requested
- **THEN** directory synchronization succeeds for a valid writable store even if its original capability descriptor uses O_PATH.

### Requirement: Image descriptions retain their original image evidence

An acknowledged `ImageProjection` SHALL retain original image payloads in immutable Timeline message evidence while advancing the affected current-branch Surface identities. Each image shadow SHALL carry an exact source fingerprint/count and a typed disposition: provider description and local OCR dispositions SHALL retain the image with a nonempty reusable description, while unsupported-model disposition SHALL remove the image from the materialized Surface and insert the canonical replacement `当前模型不支持多模态，图片已经被删除`. Live apply and bulk replay SHALL validate and produce identical Surface, compaction-reference and image-tool-path redaction results. Local OCR SHALL identify its engine, provider descriptions SHALL reference a valid ImageDescription Sideband, and unsupported-model replacement SHALL require the exact canonical text rather than arbitrary unproven content.

#### Scenario: Resume a described image

- **WHEN** a session with a completed provider description or local OCR projection is replayed
- **THEN** the current Surface contains the image and its description with consistent causal Surface identities, and immutable Timeline evidence remains available.

#### Scenario: Resume a removed unsupported image

- **WHEN** a session with an acknowledged unsupported-model image projection is replayed
- **THEN** the original message event still contains the raw image as evidence, while the current Surface contains one canonical replacement at that image group's causal position and no raw image from the group.

#### Scenario: Select request representation

- **WHEN** a known unsupported canonical provider/model pair prepares a request after successful description or OCR projection
- **THEN** the request uses available descriptions without mutating the retained image.

#### Scenario: Unresolved group is removed atomically

- **WHEN** an exact-revision projection contains both description-backed groups and unsupported-model groups
- **THEN** Timeline validates every source, fingerprint, count and disposition before accepting one event, then atomically attaches descriptions and removes unresolved Surface images.

#### Scenario: Image-bearing tool result is removed

- **WHEN** unsupported-model projection targets an image-bearing tool result
- **THEN** replay removes the result images, retains one canonical replacement in the same causal item and applies the validated tool-call, response-carrier and compaction-reference redactions so no model-visible path can re-inject the image.

#### Scenario: Projection persistence is not acknowledged

- **WHEN** a prepared image projection is invalid, cannot be durably written or has an unconfirmed acknowledgement
- **THEN** the accepted Surface remains unchanged and sampling cannot claim removal or resubmit from a temporary request copy.

#### Scenario: Switch to an unknown pair

- **WHEN** another canonical provider/model pair prepares its first request after a description-backed projection
- **THEN** original image parameters remain available even if another pair previously selected descriptions.

#### Scenario: Removed evidence is not implicitly resurrected

- **WHEN** another model prepares a request after an unsupported-model projection removed an image from the current Surface
- **THEN** request assembly reads the projected Surface and does not recover raw media from historical Timeline evidence without an explicit branch operation.

### Requirement: Bulk replay avoids cumulative lifecycle copying
Full Timeline replay SHALL validate all read events and expose only a fully validated fold, without copying all accumulated lifecycle history for every replayed event. Live prepare and accept SHALL retain failed-write atomicity.

#### Scenario: Long valid history
- **WHEN** a long Timeline is restored in bulk
- **THEN** Surface, event sequence, lifecycle ownership and pending Control activation match transactional event acceptance.

#### Scenario: Invalid history
- **WHEN** an event violates content or lifecycle constraints during bulk replay
- **THEN** restoration fails without exposing a partially restored Timeline or modifying persisted session data.

#### Scenario: Invalid live append
- **WHEN** live prepare or accept rejects an event
- **THEN** the previously accepted Timeline remains unchanged.

### Requirement: Attempt evidence and accepted response have distinct authority

废弃 attempt 的证据、用量及恢复决定 SHALL 保留，但不授予模型上下文、native continuation 或工具执行权。每个 canonical response admission SHALL 在同一 Timeline 事实中持久化 request/attempt identity、canonical payload、确定性 admission result 及闭合的展示来源/anchor 引用；必要 artifact 与 anchor 先完成原 durable publication，该 admission 的 file/directory barrier 确认后才允许 Accepted 和依赖动作。Replay projection SHALL 从已验证事实派生并共享正文，不再单独持久提交。相同身份相同 payload SHALL 返回原结果，不同 payload SHALL fail closed；无法准备必要展示依据时不得提交 admission。

#### Scenario: Failed generation is followed by a valid attempt
- **WHEN** 较早 attempt 被拒收，较后 attempt 获得 durable admission
- **THEN** 两者证据可追溯，只有后者进入 accepted history、Surface 或可执行工具。

#### Scenario: Admission write acknowledgment is lost
- **WHEN** Timeline 记录可能已写入但 durable ACK 不明
- **THEN** 只核对原 identity 和 payload 并完成原同步；确认前不发布 Accepted、不继续工具/provider/成功 terminal，不重新采样。

#### Scenario: Exact admission submission is repeated
- **WHEN** 同一身份及 canonical payload 再次提交
- **THEN** 返回同一 admission，不重复事实或展示，不重复安装或从历史恢复 native continuation。

#### Scenario: Admission identity is reused with a different payload
- **WHEN** 已占用身份收到不同 payload
- **THEN** 拒绝冲突，已有 Timeline、Surface 与历史不变，不执行新 payload。

#### Scenario: Replay projection cannot be confirmed
- **WHEN** response 的 anchor、正文或必要展示引用不能验证或尚未持久确认
- **THEN** admission 失败或保持未确认，不写入一个需另补 cache 才成立的成功事实。

#### Scenario: Delivery fails after admission
- **WHEN** admission 已确认，但通知编码或客户端交付失败
- **THEN** 保留唯一 canonical admission，报告交付问题；恢复只派生同一历史，不改写 admission、不重采样或重发工具。

#### Scenario: Projection is reconciled during recovery
- **WHEN** cold/replacement load 发现已确认 response 尚未交付展示
- **THEN** 从同一 Timeline 来源派生历史，不写第二份投影、不恢复 native continuation、不执行 provider/工具，不复活被排除内容。

#### Scenario: Process stops before attempt closure
- **WHEN** 进程在采样证据、结算或 admission 闭合前停止
- **THEN** 保留未确认状态和原身份，不把 candidate 当作成功；已确认 admission 的历史可直接重建，不依赖第二份 projection 提交。

#### Scenario: Large response projection and independent replay
- **WHEN** 大正文被冷恢复、resident delta 或 fork 展示
- **THEN** 内存投影共享 canonical 正文，最终 ACP 输出保持顺序，fork 不继承父 admission/candidate 权威。

### Requirement: Turn terminals identify their actual authority

新 Turn terminal SHALL 明确区分 provider 响应驱动、宿主控制/错误、用户取消和中断恢复。provider 驱动终态 SHALL 关联相同 Turn 的已完成 request，其原始 provider terminal 由 request/attempt 证据保存。宿主 stop_reason/completion_kind SHALL 仅是本地分类。历史未记录来源的终态 SHALL 保持未知，不据旧字符串猜测或回写。存在未消费的有效挂起意图或 checkpoint 时 SHALL 先核对挂起边界；有效挂起保留原逻辑 Turn，不生成 Recovery terminal。物理 request/工具仍按事实记录中断和结算，不能据此终结所属逻辑 Turn；挂起证据不足时保持恢复受阻。

#### Scenario: Natural response closes the turn
- **WHEN** 完整正常 provider 响应使普通 Turn 收尾
- **THEN** Turn terminal 标识 Provider 来源并关联其 request，可追溯到对应 attempt 的原生终止。

#### Scenario: Host stops after a provider response
- **WHEN** provider 已结束，但宿主因预算、控制、持久化错误或用户取消收尾
- **THEN** 保留原始响应证据，同时追加宿主或用户来源的 Turn terminal，不覆盖原始原因。

#### Scenario: Process recovery closes an open turn
- **WHEN** 重启时发现未闭合生命周期，且没有尚可消费的挂起续跑依据
- **THEN** 追加 Recovery 来源的 interrupted 终态；不伪造 provider 事件或正常成功。

#### Scenario: Suspended logical turn continues under its original identity
- **WHEN** root 或 child 的原 Turn 具有可验证的挂起续跑位置，且恢复获得合法执行所有权
- **THEN** 保留该 Turn 和既有已提交前缀，在原位置继续，不重复 TurnStarted 或接纳原 prompt；只有后续真实完成、取消或失败才按实际来源生成一次 Turn terminal。

#### Scenario: Historical source is absent
- **WHEN** 读取没有记录来源的旧终态
- **THEN** 来源保持 Unknown，不把 end_turn 推断为 provider 返回。

### Requirement: Independent Windows session loads coexist with live writers

Independent Windows session loads, including child history streams and replay preparation, SHALL use contained observation handles that coexist with the live writer's publication capability. Observation handles SHALL preserve identity and no-reparse validation and SHALL NOT enter the adapter's writer capability cache. Sideband crash reconciliation SHALL remain exclusive to an admitted replacement writer. Reading history SHALL NOT restore execution, acquire writer ownership or mutate canonical history.

#### Scenario: Observe active sideband then replace its writer
- **WHEN** an independent adapter loads a session with a running Sideband and current projections while its writer is alive
- **THEN** ordinary full and light loads succeed without modifying the Sideband, replacement-writer admission remains rejected, and only after the old writer exits can a new writer append one recovery terminal.

#### Scenario: Loaded entity retains its authority
- **WHEN** a session load includes Workflow state or an adapter already has a pinned writer capability
- **THEN** dependent reads reuse the validated entity and do not reopen it through an incompatible or redirected ambient path.

#### Scenario: Child history is opened while publication capability remains live
- **WHEN** a Windows child view prepares or streams its persisted history while the exact session entity has a retained DELETE-capable publication handle
- **THEN** public history/replay reads use existing contained shared observation, validate and emit the same ordered canonical history without a sharing violation or history mutation, and do not gain writer or execution authority.

#### Scenario: History source is invalid
- **WHEN** a history read resolves a reparse point, inconsistent identity, duplicate canonical id or corrupt committed history
- **THEN** it retains existing failure semantics rather than bypassing containment or returning partial success to avoid a sharing error.

### Requirement: Windows session storage preserves long-path publication and scan exclusions
Windows contained storage SHALL publish immutable artifacts and session entities under valid paths exceeding MAX_PATH while retaining source identity and no-replace semantics. A regular file encountered where a session or cwd directory is expected SHALL be excluded as an invalid entity; operational I/O failures SHALL still fail the scan.

#### Scenario: Publish and restore input artifacts beneath a long profile
- **WHEN** a text/image input payload is stored under a session path exceeding 260 UTF-16 units and then read or stored again
- **THEN** the complete payload round-trips, its reference remains stable, and conflicting pre-existing bytes are preserved and rejected.

#### Scenario: Scan contains ordinary files and valid sessions
- **WHEN** session enumeration encounters ordinary files at cwd and session directory levels alongside a valid session
- **THEN** it skips those files and invalid summaries while returning the valid session.

#### Scenario: Publication target has any legal filename alignment
- **WHEN** a file or session directory is published with a legal name of any UTF-16 alignment
- **THEN** the exact intended name is committed, no extra suffix appears, and existing targets remain unchanged on collision.

#### Scenario: Coordination reads a live source's durable inquiry history
- **WHEN** coordination resolves its source Timeline by session id while that session's publication handle remains live
- **THEN** the read uses the existing independent observation capability, validates the same identity and Timeline, and does not acquire or cache writer authority.

#### Scenario: List sessions while a publication handle is alive
- **WHEN** an independent adapter enumerates summaries while a session writer retains its publication handle
- **THEN** the live session remains visible through observation handles, which do not enter the writer cache; later mutations still acquire their normal writer capability and lease.

### Requirement: Tool preflight failures retain their actual category

Tool preflight SHALL distinguish an unregistered tool name from arguments that cannot be parsed for a registered tool. An unregistered name SHALL NOT be dispatched and SHALL produce exactly one failed tool result that states the tool was unavailable and not executed. Invalid arguments for a registered tool SHALL retain the argument-parse diagnostic and original-argument recovery context.

#### Scenario: Unknown name with valid JSON
- **WHEN** an admitted model response calls an unregistered tool name with syntactically valid JSON
- **THEN** preflight records the call as a non-existing invalid tool, emits one failed result, and performs no tool dispatch.

#### Scenario: Registered tool has invalid arguments
- **WHEN** an admitted model response calls a registered tool with arguments its parser rejects
- **THEN** the existing argument-parse result remains available and is not relabeled as an unknown tool.

### Requirement: Session usage is a durable lifetime projection

Session Timeline SHALL 持久记录每个主模型 attempt 的已知/未知 Usage、每个子 Agent 的最终 Usage 结算，以及 session-level incomplete 事实。缓存读写可用性、已知桶累计和覆盖分母 SHALL 作为原结算事实的一部分保留；总量已知但分类未知 SHALL NOT 被改为整个总消费不完整。冷恢复 SHALL 按结算身份去重重建 lifetime aggregate、provider/model 分项和 Agent 归属；不得把已有消费重置为零或重复计费。已知用量事件 SHALL 在 actor 发布及恢复事件持久化前完成载荷校验；格式损坏或同身份冲突 SHALL 使恢复失败并保留原始记录。

#### Scenario: Restore settled main attempts
- **WHEN** Timeline 含多个已持久化主模型 attempt 结算并创建新的 actor incarnation
- **THEN** 新 actor 在接受后续调用前恢复这些 attempt 的累计 token、model、cost、duration、incomplete 状态及缓存桶可用性和覆盖分母，每个 attempt 至多计入一次。

#### Scenario: Restore settled child usage
- **WHEN** 父 session 已持久结算一个子 Agent 的多模型 Usage 后冷恢复
- **THEN** lifetime 总计、provider/model 分项与该 `subagent_id` 的 Agent 分项均恢复；相同结算重放不重复累计，冲突结算失败关闭而非覆盖。

#### Scenario: Restore incomplete accounting
- **WHEN** session-level incomplete 事实已持久化
- **THEN** 后续 resume 仍将 lifetime Usage 表示为已知下界并隐藏不可信 cost，不因进程重启恢复为精确账本。

#### Scenario: Exact duplicates and conflicting attempt payloads
- **WHEN** 同一主模型 attempt 或子 Agent 身份有多份用量结算
- **THEN** 完全相同载荷只计一次；任一载荷冲突使恢复失败，不选择第一份、不覆盖，并采用与实时结算相同的冲突规则。

#### Scenario: Malformed known usage facts fail before publication
- **WHEN** 已知 attempt/child 结算无法按既有 typed schema 解码，或 incomplete/resume 标记包含不属于其格式的 data
- **THEN** 恢复返回带事件位置的错误，不发布可用 actor、不写入恢复事件，原持久化记录保持不变。

#### Scenario: Unrelated diagnostic observations remain extensible
- **WHEN** Timeline 包含不属于已知用量 scope/name 的合法 Observation
- **THEN** 用量恢复忽略该诊断事实，不将其当成损坏的结算；其他 Timeline 校验仍执行。

#### Scenario: Child cache details are partially available
- **WHEN** 子 Agent 的最终账单包含总消费已知但部分 attempt 缓存明细缺失的多模型汇总
- **THEN** 父 session 保留已知桶、未知状态与覆盖分母，各聚合维度只折叠一次，不能将分类未知归零或把精确总消费降为未知。

#### Scenario: Conflicting cache availability
- **WHEN** 相同结算身份的重复载荷在缓存可用性或覆盖计数上冲突
- **THEN** 实时和恢复均沿既有冲突规则失败，不按重复成功忽略，也不覆盖先前事实。

### Requirement: Cold resume creates a durable usage segment boundary

成功发布新的冷恢复 actor incarnation 前，session SHALL 持久提交一个 Usage resume boundary。恢复投影 SHALL 以初始运行和这些边界切分结算，aggregate SHALL 等于所有 segment 的累计结果，包括各缓存桶已知累计、未知标记和覆盖分母；命中率 SHALL 由累计计数重新计算而非平均 segment 百分比；resident client reconnect 不创建新的 actor segment。

#### Scenario: First cold resume
- **WHEN** 已有 session 在新 actor incarnation 中成功恢复
- **THEN** 后续结算进入 Resume #1 segment，此前结算保留在 Initial run，lifetime aggregate 同时包含两段。

#### Scenario: Repeated cold resumes
- **WHEN** session 多次关闭并冷恢复
- **THEN** 每个成功发布的 incarnation 形成有序的新 segment，后续结算只进入当前段，历史段保持不可变。

#### Scenario: Resident reconnect
- **WHEN** 客户端重新连接仍存活的同一 actor incarnation
- **THEN** 不创建新的 Usage segment，既有当前段继续累计。

证据入口：`crates/codegen/chat-state/src/usage.rs`、`actor/mutations.rs`、`actor/state.rs` 与 `crates/codegen/shell/src/agent/mvp_agent/acp_agent.rs`。

### Requirement: Session observation does not repair durable projections
普通会话 full/light observation SHALL 从有效 Timeline 派生 title/model 的内存投影，不写 Summary、不获取 writer lease，也不执行 sideband crash repair。显式 replacement-writer load SHALL 在取得独占 lease 后修复滞后的持久投影。观察 SHALL 保留 canonical 数据校验和投影冲突拒绝。

#### Scenario: Observe lagging projections beside a live writer
- **WHEN** 当前 writer 仍存活而 Summary 的 title/model 落后于有效 Timeline
- **THEN** 独立 full/light observation 成功返回 canonical 内存值，Summary 和 sideband 文件不变，观察 adapter 不获得 writer capability。

#### Scenario: Replacement writer repairs the lag
- **WHEN** 原 writer 退出后新 writer 获得 lease 并加载相同会话
- **THEN** 落后的 Summary 被修复为 Timeline 的 canonical title/model。

#### Scenario: Conflicting or malformed canonical data
- **WHEN** Summary title 在相同或更高序号与 canonical title 冲突，或 model change 数据损坏
- **THEN** 观察与 writer load 都拒绝恢复，不以只读模式绕过校验。

证据：crates/codegen/shell/src/session/storage/jsonl/mod.rs 与 tests.rs。

### Requirement: Parent message receipts retain replayable presentation evidence

持久接收的父消息 SHALL 在所属会话保留期间保留可重建接收 UI 的来源、身份、投递模式和原始正文。正文的展示证据 SHALL 在消息消费后继续有效，UI 投影丢失不得删除收件事实。UI 恢复 SHALL 不重新接纳或消费消息，并保留现有模型输入的 agent guidance 来源语义。

#### Scenario: Consume then restore without UI cache
- **WHEN** 父消息已消费且会话的可丢失 UI 投影不可用，随后加载会话
- **THEN** 从持久收件事实恢复唯一的来源明确、正文完整的接收展示，同时该消息仍保持已消费。

#### Scenario: Cleanup and shared payloads
- **WHEN** 即时 payload 清理或启动 sweep 处理已消费通知，且其正文仍被父消息历史引用
- **THEN** 保留该正文引用及可读内容，包括与其他通知共享的内容；无引用 orphan 继续沿原规则清理。

#### Scenario: Durable commit and presentation publication are separated
- **WHEN** 持久接收完成而 UI 发布失败，或者同一父消息重试
- **THEN** 保留原接收身份和投递结果，后续恢复补全 UI；不写第二个接收事实或生成第二份模型输入。

#### Scenario: Historical body is unavailable
- **WHEN** 历史父消息正文缺失或校验失败
- **THEN** 展示保留可验证的收件身份并明确正文不可恢复，不伪造原文；未消费通知的模型上下文恢复仍执行原有严格校验。

#### Scenario: Retry changes delivery mode
- **WHEN** 同一父消息身份和正文被重试，但 interrupt 模式发生变化
- **THEN** 拒绝冲突请求，保留原接收事实与投递模式，不让 UI 或执行路径把重试参数当成已接收状态。

#### Scenario: Unsupported parent message representation
- **WHEN** 父消息使用不支持的 payload 表示版本
- **THEN** 明确拒绝该格式，不从自然语言包装猜测原始正文或静默改变模型输入。

### Requirement: Repeated rewind preserves retained response provenance

Timeline SHALL 在一次或多次 rewind 后继续把保留的历史响应关联到原 admission；compaction 或 Surface replacement SHALL NOT 将该归属重置为最近一次 rewind。切出当前 branch 的响应 SHALL 不再成为 replay authority。

#### Scenario: Rewind twice after replacing a later prompt

- **WHEN** 会话保留早期 response，rewind 较晚 prompt，生成替代分支后再次 rewind
- **THEN** 早期 response 的 admission 和重载回放保持一次，两个被切走的 response 均不复活。

#### Scenario: Repeated rewind crosses compacted history

- **WHEN** 保留前缀经过 compaction，随后发生重复 rewind 和冷 fold
- **THEN** 保留 response 的 provenance 与未压缩前缀一致，回放不遗漏也不复制历史响应。

### Requirement: Exact replay commits acknowledge durable barriers

响应与独立持久展示事实的 exact commit SHALL 由其唯一 Timeline 记录及必要引用承担；所需 file/directory sync 完成后才返回成功。读取到相同 key/payload 不得代替同步确认，也不得通过派生 UI 数据建立第二个 durable gate。

#### Scenario: Complete record remains readable after sync failure
- **WHEN** 完整记录可读但 file 或 directory sync 失败
- **THEN** exact reconcile 仍失败，依赖该确认的 Accepted、provider 或工具不放行。

#### Scenario: Exact retry after storage recovers
- **WHEN** 同一身份/payload 在同步恢复后重试
- **THEN** 同步原记录后成功，不重复追加；不同 payload 仍拒绝。

### Requirement: Sampling recovery stop evidence survives session storage

会话存储 SHALL 接受采样器持久记录的 `sampling_evidence/recovery_stop`，在恢复及导入导出中保留原始恢复决定，并继续校验记录名称、类型及 artifact 引用完整性；停止恢复记录 SHALL NOT 被当作已接纳的模型响应或重发请求的指令。

#### Scenario: Load a session after recovery stops
- **WHEN** 会话 Timeline 包含格式有效的 recovery_stop 证据
- **THEN** 观察加载和写者恢复均能读取该会话，证据保持原值，不因该记录启动 provider 请求或增加模型上下文。

#### Scenario: Transfer mixed sampling evidence
- **WHEN** 导入导出的 Timeline 同时包含 recovery_stop 和带 body 的 response 证据
- **THEN** 保留停止决定并完整校验二进制 artifact；缺失或篡改 body 仍被拒绝。

#### Scenario: Invalid evidence remains invalid
- **WHEN** 证据类型未知、名称与类型不一致或分块引用不合法
- **THEN** 读取失败并保留原始记录，不以支持 recovery_stop 为由跳过校验。

证据入口：`crates/codegen/shell/src/session/sampling_evidence.rs::decode_record`、`crates/codegen/shell/src/session/storage/jsonl/tests.rs`、`crates/codegen/shell/src/extensions/session_state.rs::sampling_blob_tests`。

### Requirement: Sideband coordinates follow canonical Timeline Surface producers

Sideband parent validation SHALL accept a historical Surface coordinate exactly when the referenced parent Timeline event canonically produced that item, including consumed user input and consumed notification input. It SHALL continue to reject non-Surface lifecycle facts, wrong event identity, out-of-range items and coordinates outside the frozen source/input ranges. Strict reload SHALL apply the same rule as live Timeline materialization.

#### Scenario: Reload a compaction selected from consumed inputs

- **WHEN** a completed compaction Sideband selected valid coordinates produced by `Input::Consumed` or `Notification::Consumed` with model input
- **THEN** strict session reload accepts the Sideband ledger and reconstructs the same Surface without migration or ledger rewrite.

#### Scenario: Reject a non-Surface coordinate

- **WHEN** a Sideband manifest names an Observation, lifecycle-only Input/Notification event, or an item outside a producing event's cardinality
- **THEN** parent validation rejects the ledger as an invalid Surface selection.

### Requirement: Canonical cancelled subagent lifecycles are resumable

A cancelled subagent SHALL be a valid durable resume source when its parent Timeline contains matching Spawned and Ended facts, its child identity and seed match that spawn, and the terminal result reference resolves to an exactly matching validated child SubagentResult. Resume eligibility SHALL be based on this canonical linkage and the existing security/workspace checks, not on requiring a successful or completed outcome. Resuming SHALL preserve the source agent, context and worktree semantics and SHALL NOT relabel the cancelled source as successful. Model route and reasoning effort SHALL retain the source's actual selection unless independently overridden by explicit ordinary resume parameters under the current model-selection constraints. The derived Spawn and child route baseline SHALL record the final effective selection while the source lifecycle remains immutable. Original-identity checkpoint restoration SHALL retain its existing route constraints.

#### Scenario: Goal stop cancels a child using another model

- **WHEN** a root Goal stop cancels a child whose model route differs from the root, and Spawned, Ended(cancelled), SubagentSeed and SubagentResult(cancelled) form a valid canonical link
- **THEN** a later explicit resume accepts that child as its source and, without a model override, pins the original child route instead of rejecting it because its outcome is cancelled or silently replacing it with a fresh spawn.

#### Scenario: Cancelled result has an exact canonical link

- **WHEN** parent and child identities, spawn/seed coordinates, outcome, duration, tool/turn counts, usage, error and result reference all match and both Timelines validate
- **THEN** resume uses the child as a durable source under the existing security and workspace constraints.

#### Scenario: Cancelled lifecycle is incomplete or inconsistent

- **WHEN** the source lacks a spawn or terminal, the child identity/seed does not match, the result reference is missing or invalid, or either Timeline fails validation
- **THEN** resume fails closed without starting a child, provider request or worktree mutation and without treating the source as a valid canonical lifecycle.

#### Scenario: Override records only the derived selection

- **WHEN** a valid ordinary resume supplies an admitted model or effort override
- **THEN** the derived Spawn and child baseline record the final choice, its context retains source facts, and the cancelled source Spawn/result/outcome remain unchanged.

### Requirement: Subagent resume rejection preserves its cause

Durable subagent resume resolution SHALL preserve a typed cause for parent or child storage failure, lifecycle incompleteness, identity or security rejection, Timeline validation failure and invalid result linkage. Live activity SHALL remain a separate observation. User-visible errors SHALL distinguish actionable authorized-source categories and SHALL NOT describe every rejection as a missing completed lifecycle. Security rejection SHALL NOT reveal whether an unauthorized source session exists.

#### Scenario: Source is still settling

- **WHEN** the durable lifecycle has no terminal and the live coordinator still owns the source child
- **THEN** resume reports that the source is still running or settling and does not claim that a completed-only outcome is required.

#### Scenario: Authorized source has invalid durable linkage

- **WHEN** the requester is authorized for the source lineage but child loading, Timeline validation or exact result-link validation fails
- **THEN** resume reports the corresponding durable source category, records the internal typed cause and starts no replacement child.

#### Scenario: Requester is outside the security lineage

- **WHEN** the requester is neither the lifecycle root nor the recorded security parent
- **THEN** resume rejects the request without exposing whether storage, lifecycle or result facts exist for that source.

### Requirement: Subagent resume admission is fail-closed and retry-safe

Subagent resume SHALL reject a source while its original runtime remains live, even if terminal facts are already visible. After durable source validation, agent/model/transport/effort, workspace, context and derived-child admission failures SHALL stop only the requested resume epoch, preserve the immutable source lifecycle and return the failing stage. Explicit ordinary resume overrides SHALL be validated against their final selected model and current authority; omitted selections SHALL retain the source constraints. No valid resume request SHALL silently become a fresh child. A later retry SHALL revalidate the source and current environment.

#### Scenario: Durable terminal is visible while the source remains live

- **WHEN** the parent and child contain an exact terminal link but the coordinator still owns the source as pending, active or settling
- **THEN** resume reports that the source is still running or settling and does not start an overlapping child epoch.

#### Scenario: Historical non-worktree cwd is missing

- **WHEN** a validated non-worktree source names a cwd that no longer exists and the current parent workspace is valid
- **THEN** resume uses the current parent workspace and preserves the source transcript and selected route; an existing non-directory, unverifiable path or canonical path outside the parent workspace remains rejected.

#### Scenario: Source route or context is incompatible

- **WHEN** the source agent type, retained model/effort/transport or explicit replacement is unavailable or invalid, its transcript cannot be validated or fit safely, or required prompt artifacts cannot be loaded
- **THEN** resume identifies the incompatible stage, starts no fresh replacement and does not change the source lifecycle or guess a substitute route, effort, context or artifact.

#### Scenario: Current child System head cannot be rendered

- **WHEN** a validated resume source already contains its stable System head but the current child-audience head renderer is unavailable or invalid
- **THEN** resume preserves the inherited head and does not invoke the current renderer; a new or normalized child without a renderable head still fails before persistence.

#### Scenario: Historical completion output artifact is missing

- **WHEN** a validated source has an exact terminal/result link and materializable Timeline Surface but its optional completion output artifact is absent
- **THEN** resume remains eligible because the display artifact is not context authority; any immutable prompt blob directly referenced by the Surface remains required.

#### Scenario: Workflow route authority no longer exists

- **WHEN** a workflow-owned resume source is canonical but its owning Workflow Run or frozen runtime route is no longer registered
- **THEN** resume rejects the derived epoch and does not replace the route with the current global agent definition.

#### Scenario: Isolated source workspace cannot be restored

- **WHEN** a source worktree is absent without a snapshot or snapshot rehydration cannot produce the exact recorded target
- **THEN** the derived resume epoch fails without discarding the snapshot reference or claiming an empty workspace continuation.

#### Scenario: Derived child admission fails after source validation

- **WHEN** parent spawn persistence, child storage, session startup, catalog convergence, promotion or first-prompt admission fails
- **THEN** the requested derived epoch is failed or left for existing canonical recovery as appropriate, while the original source remains unchanged and eligible for a later fully revalidated retry.

#### Scenario: First prompt is not durably admitted

- **WHEN** child control publication, Goal snapshot mailbox delivery, QueuePrompt delivery or the durable prompt persistence acknowledgment fails
- **THEN** the derived epoch reports the exact launch stage, admits no further provider work, settles any prompt that may already have started before committing its child result, and leaves the original resume source unchanged.

证据与验证入口：`crates/codegen/shell/src/agent/subagent/{mod.rs,handle_request.rs,resolution.rs}`、既有 canonical resume 与 checkpoint restore 测试。

### Requirement: Agent opinion consumption preserves source and exact context

正式 agent 消息 SHALL 复用 durable Received/Consumed 生命周期。消费与准确的 runtime agent-message context item SHALL 在同一持久事实中提交，保留 receipt、双方身份、reply 关联和正文；不得拆成先确认消费后另写模型输入。发送方既有调用正文 SHALL NOT 再作为自己的接收消息重复注入。

#### Scenario: Consume an opinion
- **WHEN** 目标在安全步骤消费已接收意见
- **THEN** 该 receipt 与有来源的准确正文一起进入 Surface，回复内容不带人类权限证据。

#### Scenario: Restore after consumption
- **WHEN** 消费后崩溃并重建 Session
- **THEN** 同一消息只恢复一次，保留 reply 关系，不重新投递、重新唤醒或伪造新输入。

#### Scenario: Send and receive on the same agent
- **WHEN** agent 发出意见后收到另一方回复
- **THEN** 自己的意见保留在原发送调用/回执中，对方意见作为接收 item；不会为自己的发送增加重复入站正文。

### Requirement: MCP image evidence survives text-output truncation

主工具结果中的 MCP 图片 SHALL 先与会被截断的文本分离，再按现有图片验证、正规化与预算进入模型可见附件；已接纳的附件顺序和省略说明 SHALL 可由 Timeline 恢复的 Surface 重建。工具结果本体与附件 SHALL 不因 direct extension 调用而混入另一条会话。

#### Scenario: Long mixed result is restored
- **WHEN** MCP 结果含超长文本、结构化内容和多张有效图片，文本预览被截断后会话恢复或切换模型
- **THEN** 截断正文、完整输出指针和预算内图片各保留一次且顺序一致；恢复/portable 请求不把图片退化为 base64 字符串。

#### Scenario: Rejected image is explicit
- **WHEN** 一个图片附件因类型、解码或预算被拒收
- **THEN** Surface 有明确替代说明，后续有效附件仍按原序处理，不产生损坏的图片 part。

### Requirement: Auxiliary provider attempts enter the owning session usage projection

Session Timeline SHALL durably record known or unknown usage for each admitted main and Sideband provider attempt, each child's final usage bill and session-level incomplete facts. Sideband attempt identity SHALL be `(sideband_id, attempt_no)` in its owning session; each attempt SHALL be counted at most once, including failed and retried requests. A cold recovery with an admitted Sideband attempt lacking terminal usage SHALL retain an incomplete lower-bound ledger. Recovery SHALL reject malformed or conflicting known billing facts before publishing an actor. A child Sideband SHALL be charged to its child ledger and reach the parent only through the child's final bill.

#### Scenario: Failed attempt followed by a successful retry

- **WHEN** one Sideband issues two provider requests under successive attempt numbers, the first fails with known usage and the second succeeds
- **THEN** the owning session records both usages once under the selected route model, while the Sideband Result is not billed again

#### Scenario: Cancellation or crash after admission

- **WHEN** a Sideband provider request has been admitted but usage cannot be confirmed before owner cancellation or cold recovery
- **THEN** the owning session retains an incomplete usage lower bound rather than an exact zero, without fabricating token counts

#### Scenario: Duplicate and conflicting Sideband bills

- **WHEN** a Sideband attempt settlement is repeated with an identical payload or with a different payload
- **THEN** the identical payload is a no-op and the conflicting payload fails closed in live and restored projections

#### Scenario: Child Sideband final bill

- **WHEN** a child consumes tokens in its main loop and a Sideband, then settles its final bill to its parent
- **THEN** the child ledger includes both attempts and the parent includes their aggregate once under that child identity

#### Scenario: Known auxiliary totals with missing cache fields
- **WHEN** Sideband 的 full input/output 已知但缓存读写字段部分缺失
- **THEN** 原 Sideband attempt 结算保留缓存可用性与覆盖数据，总消费保持精确；经过 child final bill、冷恢复和报表分段后仍保持同义。

### Requirement: Resident reconnect preserves live turn ownership

A viewer reconnecting to a resident session SHALL NOT run interrupted-scope recovery against that session's live turn. Such recovery SHALL occur only after a replacement writer claims a new incarnation. Subagent fact reconciliation MAY continue during resident reconnect without closing unrelated active work.

#### Scenario: Viewer attaches during a live turn

- **WHEN** a leader viewer loads a resident session while its original writer still has an active turn
- **THEN** the viewer receives replay/live updates without an interrupted Recovery terminal for that turn, and the original actor records its matching real terminal before later prompts run.

### Requirement: Cold model route changes continue durable selection
Fresh sessions SHALL durably record a secret-free baseline for the selected catalog model, reasoning effort, provider-facing model, and backend/endpoint transport identity before admitting prompts. Ordinary cold load without a suspended execution continuation SHALL compare the last durable model route with the currently resolved catalog route and, when they differ, durably append an exact from/to transition before publishing the actor or admitting sampling. Suspended execution restore SHALL instead retain the checkpoint frontier's actual model destination and effort; it MAY rebind a catalog alias only to that exact destination. A failed append SHALL prevent publication. A historical Timeline without a route observation SHALL receive an explicit current-route baseline only for ordinary cold load, without inventing an earlier route. Resident reconnect SHALL retain its live route. Stored discontinuous transitions SHALL still be rejected.

#### Scenario: Catalog route changes across restart
- **WHEN** an ordinary cold load without suspended execution resolves the same catalog model ID to a different backend, endpoint, query route, or wire model
- **THEN** the replacement writer records a transition from the last durable route to the selected current route before the resumed actor can sample, and a later reload validates the continuous chain.

#### Scenario: Catalog route is unchanged
- **WHEN** a cold load resolves the same model, effort, provider model, and transport identity as the latest durable observation
- **THEN** it does not append a redundant transition.

#### Scenario: Stored history is already discontinuous
- **WHEN** two existing model observations disagree on the exact preceding route
- **THEN** load rejects the invalid history rather than bridging or rewriting it.

#### Scenario: The original key is repointed while an exact alias remains
- **WHEN** a suspended checkpoint's catalog key now names another destination but a current selectable alias retains its exact original transport and effort
- **THEN** restore selects the exact alias, records that alias rebind, and never executes the repointed destination.

### Requirement: Candidate preview uses a durable payload-free anchor

Transient session persistence SHALL retain neither candidate notification payloads nor an unbounded window of independent notifications. The first candidate SHALL create one durable, payload-free Timeline ordering anchor before canonical response admission; the response SHALL reference that anchor. Independent durable presentation SHALL be backed by typed Timeline facts or references to their existing canonical source, not a separate updates ledger. During an active attempt, independent untagged ACP and one-shot Grow notifications emitted by the session actor SHALL be appended in arrival order with acknowledgement before another notification from that actor is delivered; previously buffered notifications SHALL be flushed first. A failed anchor or independent append SHALL prevent canonical admission. Live preview notifications from the session actor, including Grow notifications emitted during the attempt, SHALL have a per-session byte budget through gateway completion; exhaustion or an oversized single item SHALL fail the attempt's preview boundary before canonical admission. Replay SHALL suppress an anchor for a discarded attempt and SHALL insert admitted canonical content at that anchor before later independent updates. Live delivery MAY carry candidate notifications independently of persistence.

#### Scenario: Long interleaved attempt

- **WHEN** an attempt emits many candidate chunks interleaved with independent untagged ACP or one-shot Grow notifications
- **THEN** only one payload-free candidate anchor is persisted, earlier buffered updates are flushed first, independent facts stream to Timeline storage with acknowledgement rather than accumulating in the sender, and admitted replay places canonical content at the first candidate position.

#### Scenario: Preview persistence fails

- **WHEN** an anchor or independent append cannot be confirmed before response admission
- **THEN** the response is not admitted to the canonical Timeline, no candidate body enters replay, and the turn reports a projection-boundary failure.

#### Scenario: Discarded or interrupted attempt

- **WHEN** an attempt is discarded or stops without canonical admission
- **THEN** its anchor is suppressed in replay, while independently committed untagged notifications remain in their arrival order.

#### Scenario: Slow live gateway exhausts preview credits

- **WHEN** client completion stalls until the per-session preview byte budget is full, or one preview notification exceeds that budget
- **THEN** no additional candidate or Grow preview payload is enqueued to the gateway, the attempt records a preview-boundary failure, and canonical admission is refused without persisting candidate body text.

#### Scenario: Buffered update precedes an independent Grow notification

- **WHEN** a persistence writer holds an earlier merged ACP update while an active-attempt Grow notification arrives
- **THEN** it writes the earlier update first, confirms the Grow append before the actor can deliver another independent notification, and rejects canonical admission if either write fails.

### Requirement: Auxiliary Grow delivery shares the session preview budget

Goal and Workflow Grow presentation snapshots SHALL reserve the session's shared byte credits before entering persistence or gateway queues; their credits SHALL remain held through the respective consumer completion. A failed auxiliary reservation or append during an active attempt SHALL prevent canonical admission. A subagent progress publisher SHALL retain no more than one outstanding transient gateway delivery and SHALL remain cancellable while it waits. Canonical Goal control and Workflow run state persistence SHALL remain independent of optional presentation snapshots.

#### Scenario: Auxiliary Grow sender meets a slow consumer

- **WHEN** Goal or Workflow snapshots are produced faster than persistence or gateway delivery completes
- **THEN** retained snapshot payloads stay within the shared session byte credits, and an exhausted sender skips the optional presentation snapshot instead of growing either queue without bound.

#### Scenario: Auxiliary Grow delivery fails during an attempt

- **WHEN** a Goal or Workflow snapshot cannot reserve credits or its durable append fails during an active attempt
- **THEN** the attempt's admission barrier or projection commit fails, and no candidate body becomes durable replay content.

#### Scenario: Transient child progress meets a slow client

- **WHEN** a subagent progress notification is awaiting gateway completion while further progress ticks occur
- **THEN** its publisher does not enqueue another progress notification and remains cancellable.

### Requirement: Subagent lifecycle projections are bounded metadata

Subagent lifecycle Grow notifications SHALL carry status and identity metadata without duplicating the child final output. The canonical child result and admitted completion receipt SHALL remain the source of that output. The parent actor SHALL persist and forward one stamped event under the existing independent-update and active-attempt gateway budget boundaries. It SHALL forward a spawned lifecycle projection before emitting a later-stamped Goal status refresh caused by that spawn, so live clients can retain the running child. If an independent live update overtakes a lifecycle projection, the client SHALL reconcile missing spawn/finish facts by child identity without regressing its Grow highwater or reconnect cursor or reviving an already terminal child. A failed preview gateway reservation SHALL reject that exact attempt's canonical admission. Client-origin Grow notifications SHALL remain persist-only.

#### Scenario: Child finishes with a large answer during parent sampling

- **WHEN** a child result contains a large final answer and its parent has an active sampling attempt
- **THEN** the lifecycle Grow projection contains only metadata, its forwarded event uses the same event ID as its durable record, and the completion receipt continues to reference the full answer.

#### Scenario: Lifecycle preview gateway budget is exhausted

- **WHEN** the parent actor cannot reserve preview gateway credits for a child lifecycle projection
- **THEN** no uncredited lifecycle payload enters the gateway queue, that attempt fails preview admission, and canonical child lifecycle facts remain available for reconnect projection.

#### Scenario: Goal-owned child spawn refreshes Goal status

- **WHEN** a Goal-owned child spawn reaches the parent actor and triggers a Goal status refresh
- **THEN** the stamped SubagentSpawned projection is persisted and forwarded before the later-stamped GoalUpdated projection, and the live Tasks pane retains the running child.

#### Scenario: Independent live update overtakes a child lifecycle projection

- **WHEN** a higher-ID Grow update reaches a live client before a child spawn or finish whose durable projection is still pending
- **THEN** the client applies the missing child lifecycle fact once by child identity, retains its higher Grow highwater and reconnect cursor, and does not resurrect a child with an already visible terminal row.

### Requirement: Tool bridge Grow projections share preview credits

Background task completion Grow projections SHALL omit copied task output while preserving full output through the task file and model-facing notification. The tool bridge SHALL reserve session preview credits for queued TaskBackgrounded, TaskCompleted, and ScheduledTaskCreated Grow persistence and live gateway copies, and for ScheduledTaskFired and MonitorEvent live copies, holding each reservation until its consumer completes. A failed reservation or append during an active sampling attempt SHALL prevent canonical response admission. Durable task-completion acknowledgement SHALL remain a prerequisite for acknowledged UI projection publication. Monitor events SHALL retain their model notification.

#### Scenario: Completed task has a large output file

- **WHEN** a background task completes with a large retained output file during an active attempt
- **THEN** the Grow completion snapshot contains status metadata but no copied output, the model notification retains its existing truncated text and output-file pointer, and queued Grow copies stay within preview credits.

#### Scenario: Monitor events outrun a slow client

- **WHEN** monitor events arrive while the gateway has not completed prior Grow delivery
- **THEN** additional live Grow events cannot exceed the session preview budget, while model notification commands retain their normal admission path.

### Requirement: Subagent spawn projections retain effective reasoning effort

The subagent spawn Grow projection SHALL carry the effective reasoning effort selected for the child when one exists. Live publication and reconnect projection SHALL derive it from the same durable spawn fact, without substituting the model catalog's default effort.

#### Scenario: Child overrides its model's default effort

- **WHEN** a child is launched with an effective effort different from the catalog default
- **THEN** both its live spawn notification and a later projection from the durable spawn fact identify that effective effort.

#### Scenario: Model has no effort

- **WHEN** a child has no effective reasoning effort
- **THEN** the spawn projection omits the optional effort field.

### Requirement: Runtime observations preserve query uncertainty and ownership

会话与子任务状态查询 SHALL 区分已确认观察、已确认不存在、不可达、超时及证据无效，并明确不存在所指的 runtime、prompt 或持久记录范围。观察 SHALL 保留 session、适用的 child/prompt identity 及运行实例身份；不得把通信错误、注册表缺项或取消发送失败解释为持久任务已结束。查询 SHALL 在既有授权边界内处理。

#### Scenario: Runtime registration is absent but history exists
- **WHEN** 运行实例已移除，但授权会话仍有可验证持久记录
- **THEN** 查询区分实例不存在和记录存在，返回可确认的持久状态，不报告整个 session 不存在。

#### Scenario: Coordinator cannot answer
- **WHEN** 查询发送失败、响应丢失或超过期限
- **THEN** 返回对应的不可达或超时，保持执行 outcome 未确认，不据此生成 interrupted 或 cancelled 终态。

#### Scenario: Caller lacks source access
- **WHEN** 调用者无权查询目标来源
- **THEN** 返回授权拒绝，不通过状态分类泄漏目标是否存在。

证据与实施入口：`crates/codegen/tools/src/implementations/grow_build/task/backend.rs::inspect/query/cancel`、`crates/codegen/shell/src/extensions/session_admin.rs::handle_prompt_status`。上述区分为本 change 新增契约。

### Requirement: Session health observation remains bounded and read only

状态观察 SHALL 分别报告可确认的执行、持久提交、交付和观察新鲜度。控制查询 SHALL 在总计不超过五秒或调用方更早期限内结束等待，包含排队与加载等待；其完成不得依赖被观察的模型、工具、hook 或写入操作结束。查询并发与快照积压 SHALL 有界。读取持久会话信息 SHALL 遵循只读观察契约，不隐式恢复执行或修改磁盘投影。

#### Scenario: Persistence acknowledgment never arrives
- **WHEN** 会话写入 ACK 一直不返回且运行实例尚未退出
- **THEN** 状态查询仍能返回最后确认的提交位置和观察限制，或在期限内返回超时，不能永久排在该 ACK 后面。

#### Scenario: Durable metadata read exceeds the deadline
- **WHEN** 无 handle 的会话只读扫描超过查询期限
- **THEN** 调用方获得超时；仍在运行的读取保留其工作许可，后续请求不能绕过并发上限，也不启动 writer 修复。

#### Scenario: Execution returned before result publication
- **WHEN** owner 已确认执行返回，但结果提交尚未确认
- **THEN** 观察同时保留这两个事实，不显示为仍等待模型，也不发布未确认的 durable Finished。

证据与实施入口：`crates/codegen/shell/src/session/handle.rs`、`crates/codegen/shell/src/session/actor/spawn.rs::SessionThread`、`crates/codegen/shell/src/session/storage/jsonl/mod.rs`；既有只读与 writer drain 契约继续适用。

### Requirement: Subagent finalization retains one accountable owner

子任务执行返回、失败、panic 或取消后，系统 SHALL 保留该 child 的收尾责任，直到所需持久事实和交付责任已确认，或明确展示仍待修复。执行 outcome、提交状态和交付状态 SHALL 分离。未确认收尾不得被普通完成缓存淘汰、作为已完成依赖使用或用于绕过源实例仍存活时的 resume 拒绝。并发推进和暂存资源 SHALL 有界。Coordinator capacity accounting SHALL count each unique child identity still held by pending execution, active execution, pending finalization, or physical retirement. If one child has both a pending finalization and a physical retirement owner, it SHALL consume one capacity slot. Reaching the existing bound SHALL apply backpressure without discarding either responsibility; a slot becomes available only after the corresponding owners meet their existing completion conditions.

#### Scenario: Runner exits after output publication fails
- **WHEN** runner 已返回，但 output artifact 或 child result 提交失败
- **THEN** 查询显示执行已返回且提交受阻，保留同一 child 的收尾责任；不会把它静默移入可淘汰的完成项。

#### Scenario: Panic competes with cancellation
- **WHEN** runner panic 与取消或正常收尾竞争
- **THEN** 只有一个收尾 owner 推进原 child 的事实；已确认 outcome 不被覆盖，未确认状态仍可查询。

#### Scenario: Pending finalization reaches capacity
- **WHEN** 待收尾元数据或未持久正文达到容量上限
- **THEN** 新准入受到反压，超限正文保全失败可见，既有未确认责任不被当作成功完成或静默丢弃。

#### Scenario: Physical retirement reaches capacity
- **WHEN** children have completed execution but their physical retirement owners remain outstanding until the existing capacity is reached
- **THEN** another child is not dispatched, and all pending retirement and finalization responsibilities remain owned

#### Scenario: Retirement and finalization overlap
- **WHEN** one child simultaneously has a pending finalization and a physical retirement owner
- **THEN** its identity consumes one capacity slot rather than two

#### Scenario: Retiring owner is released
- **WHEN** a retiring owner is confirmed retired and a child identity is admitted afterward
- **THEN** capacity is available again, and the released owner is not joined or removed a second time

#### Scenario: Retiring identity remains unique after completed-cache eviction
- **WHEN** the completed presentation entry for a child is evicted while its physical retirement owner remains outstanding
- **THEN** a spawn reusing that child identity is rejected, and the existing retirement owner remains intact

证据与实施入口：`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs::finish_child/finish_panicked_child`、`crates/codegen/shell/src/agent/subagent/handle_request.rs`。

### Requirement: Subagent reconciliation advances only verified commit prefixes

运行期与重启恢复 SHALL 按同一 child/parent 身份链核对已提交前缀，依序补齐结算、结果、父引用和回执。重试 SHALL 保留原 immutable event identity 与 payload；ACK 不明不得解释为未写入。writer 失效后 SHALL 先满足完整 writer drain、重新取得独占 lease 并校验记录，才执行后续写入。普通观察不得隐式触发修复。

#### Scenario: Commit succeeds but acknowledgment is lost
- **WHEN** 任一收尾事实可能已写入但调用方未取得 ACK
- **THEN** 系统核对或 exact 重放该事实并完成所需同步屏障，不追加重复事实、不改变原 outcome，也不重发 provider 或工具。

#### Scenario: Space becomes available after writer failure
- **WHEN** StorageFull 使 writer 失效，随后磁盘空间恢复
- **THEN** 只有旧 actor/persistence owner 结束且 lease 释放后，新 owner 才能校验原记录并继续收尾；旧 handle 不被重新视为有效 writer。

#### Scenario: Actor exited while persistence still owns storage
- **WHEN** actor 已退出但 persistence task 或已派发 I/O 尚未完成
- **THEN** 替代 writer 仍被拒绝，等待者可得到待确认状态，原写入所有权不会因超时被清除。

#### Scenario: Parent terminal already exists
- **WHEN** child result 与 parent Ended 已通过严格链接校验，但回执或展示投影缺失
- **THEN** 恢复只补缺失部分，保留原终态及一次性的用量累计。

#### Scenario: Conflicting evidence is found
- **WHEN** 同 identity 的 payload、序号或父子链接冲突
- **THEN** 停止自动收尾并保留证据，不覆盖记录或猜测另一份结果。

证据与实施入口：`crates/codegen/shell/src/agent/subagent/mod.rs::reconcile_orphaned_subagents_with_backend/ensure_recovered_child_result_with_opened`、`crates/codegen/shell/src/session/storage/jsonl/mod.rs`、`crates/codegen/chat-state/src/actor/mod.rs`。

### Requirement: Recovered child outcomes preserve evidence and availability

已经验证的 child terminal outcome SHALL 保持不变，正文可用性与交付失败分别报告。只有证明原执行实例已结束、合法 writer 已取得所有权且无有效终态或有效挂起续跑依据时，恢复才可在结算未闭合 scope 后记录 Recovery 来源的 interrupted 结果。存在未消费的挂起意图或节点 checkpoint 时 SHALL 先按挂起协议核对；有效挂起不生成 child terminal，部分挂起证据不足时保持恢复受阻。未知用量 SHALL 保持 incomplete，未知时间不得以整个离线间隔冒充执行耗时。

#### Scenario: Completed child loses its output artifact
- **WHEN** child terminal 及父子身份可验证，但结果正文文件缺失或校验失败
- **THEN** 已确认 outcome 仍可只读展示，并明确正文不可用；不得改写成新的失败 outcome 或拼凑正文交付。

#### Scenario: Inspection failed while child may still run
- **WHEN** backend 不可达或超时，无法确认旧实例已退出
- **THEN** 保持收尾待确认，不生成 interrupted/cancelled 结果，也不抢占 writer。

#### Scenario: Cold recovery finds an interrupted child
- **WHEN** 新 writer 验证原实例已结束，没有有效 child terminal 或尚可消费的挂起续跑依据，且还有未闭合执行或结算
- **THEN** 先按既有结算规则恢复这些 scope，再记录明确的恢复中断来源及用量下界；不伪造用户取消或零消费。

#### Scenario: Cold recovery finds a suspended child
- **WHEN** 新 writer 找到与 root 挂起操作匹配的 child 续跑位置
- **THEN** 分流到挂起核对与同身份恢复，不由孤立 child 修复生成 interrupted terminal。

证据与实施入口：`crates/codegen/shell/src/agent/subagent/mod.rs::result_from_inspection/finish_from_durable_facts/reconcile_orphaned_subagents_with_backend`、`crates/codegen/chat-state/src/timeline.rs::SubagentResultEvent`。

### Requirement: Finalization wait deadlines preserve durable delivery ownership

单次收尾推进与回执交接的 caller 等待 SHALL 默认总计不超过三十秒，回执每次 ACK 等待不超过五秒，调用方更早期限优先。收尾写入重试 SHALL 共享本周期绝对期限，期限到达后不再派发新的 append。等待超时 SHALL 返回提交/交付未确认而非虚构执行失败，且不取消仍需持有的写入所有权。未确认操作仍在途时不得叠加 mutation 重试；明确可重试的回执尝试每周期至多三次。迟到结果 SHALL 通过原身份的持久回执交接，每个 tool call 只提交一份 tool_result。

#### Scenario: Receipt producer remains alive without replying
- **WHEN** 回执 ACK sender 始终存活但不回复
- **THEN** caller 在期限内退出等待并报告交付未确认，原操作继续受 owner 管理，不因 sender 存活无限挂起 caller。

#### Scenario: Caller already received a pending result
- **WHEN** 等待工具已结束原 tool call，之后 canonical terminal 和回执提交成功
- **THEN** 结果经既有通知交付，不给原 call id 再提交第二份 tool_result，回执消费按原 identity 去重。

#### Scenario: Transient failures exhaust the recovery period
- **WHEN** 收尾持久化持续返回可重试错误直至本周期期限
- **THEN** 不再派发新的重试，返回待修复状态并保留责任；重连不重新起表，在途 I/O 的所有权保持到其实际结束。

#### Scenario: Parent writer also fails
- **WHEN** 父会话无法持久接纳 tool_result 或回执
- **THEN** 显示未确认交付并保留恢复事实，不把内存发送成功声称为持久接纳。

证据与实施入口：`crates/codegen/shell/src/agent/subagent/mod.rs::admit_notification_receipt`、`crates/codegen/shell/src/session/actor/completion_delivery.rs`、`notification_drain.rs`。

### Requirement: Recovery dependencies constrain automatic resource reclamation

自动 session、artifact、worktree 及 snapshot 回收 SHALL 保留未闭合子任务链、未确认输入和未完成交付所需的可验证资源。清理资格 SHALL 由持久身份、引用及实际 owner 规则决定，不仅由 TTL、最近 activity、runtime handle 或 completed cache 决定。无需通知的 child 及已持久消费/按规则 dismissed 的回执 SHALL 按各自事实判定，不人为制造永久交付依赖。

#### Scenario: Inactive child has an unresolved parent spawn
- **WHEN** 旧 writer 已退出且 TTL 已到，但原 child/parent 结果链尚未闭合
- **THEN** 自动清理保留恢复所需 session、结果和工作资源，并报告保留原因。

#### Scenario: Parent terminal exists but delivery is pending
- **WHEN** parent Ended 已提交，但对应结果尚需回执或消费
- **THEN** 清理保留尚需读取的结果及关联证据，不能因任务已显示完成就删除。

#### Scenario: Worktree snapshot failed on a full disk
- **WHEN** 含修改的工作树未取得可验证持久 snapshot 及必要引用
- **THEN** 原工作树保持可恢复，正常收尾和自动 GC 都不能把快照尝试当作保全成功。

#### Scenario: Internal child needs no completion notification
- **WHEN** 原 spawn 明确不产生模型完成回执且其其他生命周期义务已确认
- **THEN** 不因不存在本就无需创建的回执而保留无效交付依赖，仍需满足其他清理条件。

证据与实施入口：`crates/codegen/shell/src/session/storage/jsonl/mod.rs::cleanup_stale_sessions_sync`、`crates/codegen/shell/src/agent/subagent/handle_request.rs`、`crates/codegen/workspace/src/worktree/mod.rs`、`crates/codegen/fast-worktree/src/api.rs`。

### Requirement: Destructive maintenance revalidates recovery references at deletion

自动维护 SHALL 在实际删除的所有权边界内重新核对同一资源实体、引用和可回收资格，并与相关发布/写者操作串行化。扫描缓存、临时路径相同或无 live handle 不构成删除许可。无法取得所需所有权、校验失败、扫描超预算或缺少上层恢复证据时 SHALL 保留该候选；仍在运行的读取或删除不得因 caller 超时而被重复派发。

#### Scenario: New reference appears after candidate scanning
- **WHEN** 资源曾被扫描为候选，但在取得删除所有权前产生了应保留的引用
- **THEN** 删除边界的重新核对发现引用并保留原资源，不依据旧扫描结果删除。

#### Scenario: Standalone worktree GC lacks session authority
- **WHEN** 独立 GC 遇到任务关联 worktree 或其 snapshot，但不能验证相应恢复义务
- **THEN** 普通自动清理跳过该资源，不以年龄或进程消失替代资格证明。

#### Scenario: Recovery dependency scan cannot complete
- **WHEN** 所需记录不可读、损坏或扫描达到预算
- **THEN** 报告本轮资格未确认并保留候选，未扫描的引用不被解释为不存在。

#### Scenario: Fresh pristine worktree was never admitted
- **WHEN** 创建失败有明确证据表明新 pristine worktree 尚未发布 spawn、未交给执行器且没有引用
- **THEN** 允许既有回滚清理；ACK 不明或包含用户修改的资源不能使用此例外。

证据与实施入口：`crates/codegen/shell/src/session/storage/jsonl/mod.rs::delete_if_still_stale`、`crates/codegen/shell/src/session/worktree.rs::cleanup_worktree_on_failure`、`crates/codegen/workspace/src/worktree/mod.rs::run_auto_gc_best_effort`、`crates/codegen/shell/src/session/input_inbox.rs`。

### Requirement: Confirmed storage failure bounds new execution admission

已确认使持久写入不可用的故障 SHALL 关闭受影响 owner，或当前运行管理实例内已确认共享故障存储域的新执行准入，包含 prompt promotion、child spawn 和后续 provider/tool 派发。故障范围 SHALL 根据来源与存储身份确认，不能仅凭 errno 影响无关域或声称控制其他独立进程。诊断、取消及合法收尾恢复仍可执行。准入恢复 SHALL 确认有效 writer 的持久屏障，并继续受既有 Goal/权限/预算约束；剩余磁盘字节变化本身不构成恢复成功。运行中的外部副作用不得被声称已经撤回。

#### Scenario: Shared session storage reports no space
- **WHEN** 写入确认共享 Grow 存储域空间或配额耗尽
- **THEN** 当前管理实例内该域不继续准入依赖持久化的新工作，已有任务保持可观察和可请求取消，收尾责任仍被保留。

#### Scenario: Failure belongs to a single owner
- **WHEN** 一个 session 的权限或完整性故障没有证据影响其他存储 owner
- **THEN** 关闭该 owner 的准入，不无依据关闭无关域。

#### Scenario: Space recovers but old writer remains invalid
- **WHEN** 磁盘空间恢复而旧 writer 已失效或尚未退出
- **THEN** 不重开执行；合法 writer 恢复并确认持久屏障后才重新评估准入。

证据与实施入口：`crates/codegen/chat-state/src/persistence.rs::persistence_error_is_permanent`、`crates/codegen/shell/src/session/actor/run_loop.rs`、`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs`；此处新增故障准入契约，不替代既有 Goal 准入权威。

### Requirement: Linked session history is reclaimed as one durable unit

Automatic TTL cleanup SHALL treat sessions connected by a parent/child result reference as one reclaim component. It SHALL reclaim the component only when every member is independently stale and all parent spawn, child seed, child result, parent terminal, delivery receipt, and local recovery obligations are proven complete while exclusive writer ownership is held for every member. If any member is fresh, active, missing, unreadable, changed, unresolved, or over budget, cleanup SHALL retain the whole component.

Before removing any member, cleanup SHALL durably record the exact validated component and SHALL resume that committed reclaim after restart. An unresolved or unprovable reclaim intent SHALL block admission or deletion of its listed sessions and SHALL retain the evidence for repair. Per-session quarantine alone SHALL NOT be treated as group-atomic.

#### Scenario: Both members of a closed chain are stale
- **WHEN** a parent and all linked child sessions are stale, no writer is active, and their exact result and delivery chain is complete
- **THEN** automatic cleanup durably decides the whole component and removes every member, resuming the same decision after a crash if needed.

#### Scenario: One member of a closed chain is still fresh
- **WHEN** one session in a closed parent/child component is fresh while another member exceeds TTL
- **THEN** cleanup retains every member and does not remove only the stale endpoint.

#### Scenario: A writer or source cannot be proven
- **WHEN** a member has a live writer, changed identity, missing or malformed source, unresolved receipt, or exhausted scan budget
- **THEN** cleanup retains the entire component without writing a reclaim decision.

#### Scenario: Cleanup restarts after committing a component decision
- **WHEN** process interruption occurs after a durable component reclaim intent but before every listed directory is removed
- **THEN** cleanup resumes only that exact intent and does not expose a remaining half-chain as an ordinary session.

### Requirement: Explicit deletion preserves cross-session result sources

An explicit single-session delete SHALL reject a target whose canonical Timeline participates in a cross-session parent/child result chain. The refusal SHALL identify the linked session and explain that single-session deletion would remove recovery evidence. It SHALL NOT recursively delete related sessions.

#### Scenario: Explicit delete targets a linked parent or child
- **WHEN** a user explicitly deletes one session that has a validated cross-session result-chain edge
- **THEN** deletion is refused with the related session identity and no session directory is removed.

#### Scenario: Explicit delete targets an unlinked session
- **WHEN** a user explicitly deletes a session with no cross-session result-chain edge and no unfinished runtime handoff
- **THEN** the existing single-session quarantine and deletion behavior applies.

### Requirement: Human interaction waits have durable attempt boundaries

Timeline SHALL persist typed open and resolution facts for user question, permission, and Plan approval reverse-request attempts. Each fact SHALL identify the original tool call, interaction kind, and unique attempt. The facts SHALL NOT contain question text, user answers, permission option contents, or tool arguments. Timeline SHALL reject duplicate opens, mismatched resolutions, duplicate resolutions, and resolutions without an open. Live dispatch SHALL persist Opened before sending the reverse request and persist a terminal resolution for answer, rejection, cancellation, timeout, transport failure, malformed response, or suspension. A request SHALL NOT be sent when its Opened fact is unconfirmed. Cold recovery SHALL leave an unclosed historical attempt unknown rather than assigning it a synthetic resolution time. A rebound request SHALL use a fresh attempt identity.

#### Scenario: Human question is answered

- **WHEN** a user question reverse request is sent and answered
- **THEN** Timeline contains one matching Opened/Resolved pair and exposes the interval from their recorded event times without persisting question or answer content in those facts.

#### Scenario: Permission is decided automatically

- **WHEN** local permission policy grants or denies a tool without sending a human reverse request
- **THEN** Timeline creates no human-wait interval for that decision.

#### Scenario: Request cannot be sent or resolved durably

- **WHEN** Opened cannot be confirmed, or a request returns but its matching Resolved append cannot be confirmed
- **THEN** the first case does not send the reverse request; the second remains unresolved/unknown and is not projected as a completed wait.

#### Scenario: Restore rebinds an unanswered request

- **WHEN** a suspended unanswered request is reissued after restoration
- **THEN** the old attempt is closed at the durable suspension boundary and the new reverse request uses a distinct attempt identity; the offline interval is not counted as human response time.

### Requirement: Activity excludes validated suspension offline intervals

Replay activity SHALL exclude time between a validated `TreeSuspended` event and its matching `ExecutionReleased` event for the same operation. `Resumed` alone SHALL NOT end the offline interval. A missing, mismatched, or reversed pair SHALL remain unknown and SHALL NOT be converted into confirmed idle or execution time. Other operation spans that overlap the offline interval SHALL remain protected. Recovered terminal timestamps SHALL continue to use explicit recovery-gap treatment rather than representing the full offline interval as active work. After idle, recovery, and offline ranges are split around one another, only final fragments strictly longer than 30 seconds SHALL be compressed; shorter fragments SHALL retain their recorded duration.

#### Scenario: Runtime resumes after suspension

- **WHEN** an open tool/request spans a valid tree suspension and later execution release
- **THEN** the suspension-to-release interval is excluded from protected activity while pre-suspend and post-release work remains protected.

#### Scenario: Another operation remains active

- **WHEN** one node is suspended while a separate captured operation remains active outside that suspension owner
- **THEN** that operation's known activity remains protected.

#### Scenario: Restore commit is not release

- **WHEN** `Resumed` is durable but `ExecutionReleased` is absent
- **THEN** the runtime remains treated as offline/closed through the captured frontier.

#### Scenario: Short fragments around a long gap

- **WHEN** verified offline ranges split a longer candidate gap into pieces shorter than or equal to 30 seconds
- **THEN** those short pieces remain at recorded speed, only longer final fragments are compressed, and source-to-playback mapping remains monotone.

### Requirement: Session tree suspension preserves logical work

会话 SHALL 将主动挂起记录为独立于完成、取消和失败的生命周期，覆盖指定 root 拥有的全部未结束递归 child、前后台工作和等待关联。挂起 SHALL 保留逻辑 session/task/prompt 身份、已提交进度、模型路线、工作区与结果交付责任；不得仅因运行实例退出生成 child cancelled/completed 结果。真实完成或已明确取消的任务 SHALL 保留原终态。

#### Scenario: Suspend a root with mixed child states
- **WHEN** root 等待两个 child，一个已经完成，另一个仍在执行且拥有更深层 child
- **THEN** 完成结果保持原值，未结束子树进入挂起，原父子等待关联保留；不会把挂起转换成取消或重新委派。

#### Scenario: Spawn competes with suspension
- **WHEN** 挂起关闭准入时另一个 child spawn 已进入提交或 ACK 不明
- **THEN** 挂起依据原身份核对该 spawn，纳入所有已准入 child；未准入者不启动，未知者不会被忽略后声称整树挂起成功。

#### Scenario: Child finishes during suspension
- **WHEN** child 的真实结果与挂起请求竞争
- **THEN** 已验证完成结果与待交付责任优先保留，不覆盖为 Suspended，也不重复结算结果和用量。

目标入口：`crates/codegen/shell/src/session/actor/run_loop.rs`、`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs`、`crates/codegen/chat-state/src/timeline.rs`。

### Requirement: Suspension acknowledges a durable tree boundary

挂起 SHALL 在停止后继执行准入后核对参与节点及其持久续跑位置，只在全部必要事实确认后报告 Suspended。重复请求 SHALL 复用同一次挂起身份。ACK 丢失、写入失败、节点不可达或等待期限到达 SHALL 报告未确认，保留恢复依据和仍在途的写入所有权，不推断未写入或虚构成功。部分挂起 SHALL 不自动重启已经停住的节点。

#### Scenario: All participating nodes acknowledge
- **WHEN** root 和所有参与 child 的续跑位置、结算与依赖引用均已持久确认
- **THEN** root 可确认整树 Suspended，资源关闭沿原 writer drain 规则完成，随后退出。

#### Scenario: Checkpoint requires command settlement evidence
- **WHEN** 节点准备提交 checkpoint，且挂起 operation 尚未记录命令结算
- **THEN** Timeline 拒绝 checkpoint；节点先为同一 operation 持久记录一次 CommandsSettled（没有活跃命令时也记录空集合），相同内容的 ACK 重试幂等，冲突内容或不同 operation 被拒绝。

#### Scenario: Command runtime state was retired after settlement
- **WHEN** CommandsSettled 已持久确认，命令 runner 已退役或其完成缓存已淘汰，但 checkpoint 写入或 ACK 需要重试
- **THEN** 从同一 operation 的持久结算复用原 call/command 身份、完成或中断证据、后台属性与有界输出；不再次终止命令，不依赖已退役的内存缓存，不将已有证据改为空集合或 Unknown。

#### Scenario: Background command settlement reaches a durable checkpoint

- **WHEN** 挂起已持久记录一个后台命令的 CommandsSettled，且该命令的完成通知尚未接纳
- **THEN** 挂起 SHALL 以 Timeline 接受的终态通知身份持久接纳该结果，再提交节点 checkpoint；相同 operation 的重试 SHALL 复用命令结算和通知，不重新运行命令或写入第二个逻辑通知。

#### Scenario: Root acknowledgment is lost
- **WHEN** 所有节点已保存，但 root 挂起提交的 ACK 丢失
- **THEN** 重试或重启核对同一挂起事实，不追加另一份逻辑任务，不重新执行已保存的工作。

#### Scenario: Process exits during partial suspension
- **WHEN** 挂起意图已提交但只有部分节点保存后进程退出
- **THEN** 恢复先核对原节点与 writer，补齐可验证的挂起事实；无法证明续跑位置的节点保持恢复受阻，不将整树当作完整 checkpoint 自动启动。

#### Scenario: Checkpoint binds the exact runtime source
- **WHEN** SessionActor 持久化运行时 checkpoint
- **THEN** checkpoint 包含工作区、Agent 定义及其跳过序列化的能力源、selector/plugin、role prompt 与模型路线的 64 位十六进制 source hash；原始配置、凭据与 prompt 正文不进入 checkpoint，source hash 格式无效时 Timeline 拒绝写入。

目标入口：`crates/codegen/shell/src/session/timeline_persistence.rs`、`crates/codegen/shell/src/session/actor/spawn.rs`；复用 `session-timeline` 的完整 writer drain、exact ACK 和收尾核对契约。

#### Scenario: Settlement preserves command execution timing
- **WHEN** 挂起结算获得命令的执行快照
- **THEN** CommandsSettled 持久化实际执行起止时间，包括转后台前的执行时间；已有结算重试复用同一事实。

### Requirement: Suspended trees resume the original identities automatically

用户通过执行型 resume 打开已挂起 root 时，系统 SHALL 先验证并重建原树的全部未结束节点、运行配置、工作区、等待与交付关联，再允许可运行节点继续。不得通过新 child identity、`resume_from` 派生任务或重新接纳原用户 prompt 代替恢复。重复或并发 resume SHALL 不启动重叠 writer、重复 child 或重复结果交付。只读查询、export、replay 和历史 child 查看 SHALL 不触发执行。

#### Scenario: Resume the suspended tree
- **WHEN** 用户恢复已确认挂起的 root，且全部必要来源与运行环境有效
- **THEN** 未结束 child 自动以原逻辑身份继续，完成 child 不再执行，父 Agent 按原依赖继续等待或消费原结果，无需模型重新规划或用户逐个恢复。

#### Scenario: A required node cannot be restored
- **WHEN** child 来源、运行路线、工作区或恢复 artifact 缺失、不匹配，或旧 writer 尚未退出
- **THEN** 整树保持执行准入关闭并指出受阻节点与原因；不静默换模型、创建空白 child 或先启动部分树。

#### Scenario: Resume is repeated after work has begun
- **WHEN** 同一挂起状态的 resume 请求重复、ACK 丢失或两个客户端并发恢复
- **THEN** 复用已接纳的恢复实例或返回其状态，不再次创建执行、消费输入或发出完成通知。

#### Scenario: A resumed runtime crashes without another suspension
- **WHEN** 挂起恢复资格已消费，节点已重新运行，随后无新的挂起事实就异常退出
- **THEN** 根据最新执行证据走既有异常恢复，不回退旧 checkpoint 或重发已派发工作；旧挂起记录不授予永久自动重启资格。

目标入口：`crates/codegen/shell/src/agent/mvp_agent/acp_agent.rs::load_session`、`crates/codegen/shell/src/agent/subagent/handle_request.rs`、`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs`。

#### Scenario: Resume during a background child completion notification
- **WHEN** a parent is suspended during the internal Turn triggered by completed child A while background child B remains unfinished, and the root is cold resumed
- **THEN** A retains its unique completed result, B continues automatically under its original child and Turn identities, and the parent retains its notification Turn; suspension creates no cancelled task result, re-admitted original user prompt, replacement Spawn or repeated command execution.

### Requirement: Suspended operations retain interruption evidence

快速挂起 SHALL 请求中止活跃工具和后台命令，不等待其业务自然完成。操作结果 SHALL 区分已确认完成、确认终止但未完成的 Interrupted、无法确定执行或副作用的 OutcomeUnknown，以及确认尚未派发。取消信号、超时或断线本身 SHALL NOT 证明操作已终止或未产生副作用。命令中断 SHALL 不终结其所属 Agent 任务。

#### Scenario: Local command termination is confirmed
- **WHEN** 挂起中确认原命令及受控进程组停止，但命令没有正常完成
- **THEN** 保存原调用身份、可得输出、终止证据及 Interrupted 结果；所属 child 挂起并可继续，不伪造业务成功。

#### Scenario: Remote operation has an unknown outcome
- **WHEN** MCP、远程命令或脱离控制的进程无法确认停止或副作用结果
- **THEN** 保存 OutcomeUnknown 及可核对的原操作信息，明确外部工作可能仍在运行；挂起仅确认 Grow 自身停止推进，不声称外部世界已冻结。

#### Scenario: Resume encounters an interrupted or unknown call
- **WHEN** 恢复后 Agent 继续处理被中断或结果未知的操作
- **THEN** 获得对应事实并检查现场；恢复机制不自动重发原调用，也不以“继续”提示指示盲重试。确认中断后的新调用遵循正常授权；未知副作用先核对或取得明确处置决定。

#### Scenario: A batch contains completed and undispatched calls
- **WHEN** 同一批工具已有完成结果，另一些调用可证明尚未派发
- **THEN** 复用已保存结果，保留未派发调用及原身份，经当前权限检查后继续；不重新执行整个批次。

目标入口：`crates/codegen/shell/src/session/actor/tool/{mod,dispatch,result}.rs`、命令/task runner 与现有 MCP transport 取消边界。

### Requirement: Suspended waits and deliveries remain attributable

父子等待、人工问题、待交付结果与已挂起的调用 SHALL 保留稳定关联。恢复 SHALL 重建实际等待，不把临时 Future、channel 或 waiter 消失解释为任务完成。每个 tool call SHALL 至多提交一份 tool_result；已提交中断或未知结果的调用，其迟到事实 SHALL 经既有通知或观测路径交付。

#### Scenario: Parent is waiting for a suspended child
- **WHEN** 父调用正在等待 child，而 child 达到挂起位置
- **THEN** 父调用保存对原 child 的等待，不要求 child 完成才能挂起；恢复后重新绑定该 child，不收到虚构取消结果。

#### Scenario: Result was committed before delivery
- **WHEN** child result 已确认而父回执尚未完成时发生挂起
- **THEN** 恢复只补原身份的交付，保留一次性的用量累计，不重新运行 child。

#### Scenario: A late result follows an unknown tool result
- **WHEN** 原 call 已提交 OutcomeUnknown tool_result，后续取得可验证最终事实
- **THEN** 保留原未知事实并追加可归属的新事实，不为同一 call 写入第二份 tool_result。

目标入口：`crates/codegen/shell/src/session/actor/completion_delivery.rs`、`notification_drain.rs`、`crates/codegen/shell/src/agent/subagent/mod.rs`。

### Requirement: Suspended recovery references protect their resources

未恢复或恢复受阻的挂起事实 SHALL 保护必要的 child 存储、worktree、脚本、prompt/result artifact 和交付引用；运行实例退出或完成缓存淘汰 SHALL NOT 授权清理这些依赖。fork、导入副本或 rewind SHALL NOT 复制原树的执行所有权，只有原树的合法 writer 可消费其挂起恢复资格。

#### Scenario: Cleanup sees suspended work
- **WHEN** 自动 TTL、任务缓存淘汰或工作区清理遇到仍被挂起树引用的资源
- **THEN** 保留该资源或报告清理受阻，不破坏原任务的恢复依据。

#### Scenario: History is copied or rewound
- **WHEN** 用户 fork、导入或回退包含挂起记录的历史
- **THEN** 复制的历史不启动原 child；会破坏当前挂起引用的 destructive 操作须沿现有删除/所有权核对拒绝或先明确终止原工作。

目标入口：`crates/codegen/shell/src/session/storage/`、子 Agent worktree 清理及 `session-timeline` 的恢复引用删除护栏。

### Requirement: Planning changes durably own their delivery obligations

局部计划 SHALL 由 SessionActor 经 Timeline 提交，TODO Resources、模型和 UI SHALL 只读取其投影。产生重规划的来源提交 SHALL 同时包含可重建的目标交付责任；跨 session 投递经既有 inbox 与 reconciliation 推进，不要求跨 session 原子事务。ACK 不明 SHALL 核对原 identity，不重复来源修改或副作用。

#### Scenario: ST-01 Source commits before delivery fails
- **WHEN** 父项变化已持久提交但投递前进程退出，或 child inbox 暂不可用
- **THEN** 合法 writer 恢复后可核对原责任并补投递；不会丢失变更或重新提交同一父项修改。

#### Scenario: ST-02 Source write fails or acknowledgment is unknown
- **WHEN** 来源写入失败或 ACK 不明
- **THEN** 不先发布成功投影或执行依赖该变更的通知；明确失败可重试，未知状态先核对原事实，不能另造 identity。

#### Scenario: ST-03 Resources or UI contains stale data
- **WHEN** Resources、UI 缓存与已验证 Timeline 计划不同
- **THEN** 从 Timeline 重建投影，缓存不能覆盖计划或重新产生变更事件。

证据与实施入口：`crates/codegen/chat-state/src/timeline.rs`、`crates/codegen/tools/src/registry/types.rs`、`crates/codegen/tools/src/persistence.rs`、`crates/codegen/shell/src/session/actor`。

### Requirement: Replanning receipt consumption and handling remain distinct

重规划 SHALL 复用 agent 消息的 durable Received/Consumed 与准确 context 提交；Handled SHALL 是 child 对指定来源集合的独立持久事实，与该次局部计划修改或 no-change 决定一起提交。恢复 SHALL NOT 把已消费消息重新消费/注入，而应保留尚未处理的工作责任；只有合法同身份冻结恢复可以继续原检查，终态执行则明确记录未应用。处理确认与父级交接 SHALL 可按原身份核对。

#### Scenario: ST-04 Consumed update has no handling acknowledgment
- **WHEN** child 已消费更新，但在提交局部计划/处理确认前完成了可验证的同身份冻结
- **THEN** 已消费消息仍只出现一次，未处理责任保留；合法树恢复通过当前工作投影继续检查，不伪造 Handled。

#### Scenario: ST-05 Handling commits but parent misses acknowledgment
- **WHEN** child 已持久确认处理，父级未收到 ACK
- **THEN** 核对原确认收敛义务，不要求 child 重改 TODO；迟到旧确认不能清除新变化。

#### Scenario: Child and parent plans advance independently
- **WHEN** child 的 Handled 回执引用其实际局部计划版本，该版本大于父计划的当前版本
- **THEN** 父级按原委派和来源身份接纳该回执，不比较两个 owner 的版本计数；child 自己仍拒绝引用尚不存在的本地版本，较新的父级变更继续待处理。

#### Scenario: ST-14 Received batch is followed by a newer update
- **WHEN** A 已 durable Received 但尚未 Consumed，B 在消费边界之前或之后到达
- **THEN** A 的正文和身份不变；边界前可按顺序消费 A/B 并一次确认覆盖二者，边界后只能先确认 A、保留 B 待处理，不能用发送方失效标记跳过接收方事实。

#### Scenario: ST-15 Unhandled update meets a verified terminal child
- **WHEN** 已消费未处理的 child 正常完成/取消，或普通崩溃恢复验证旧实例结束并记录 interrupted
- **THEN** 原消息不重复消费，变更记录为未应用并交父级决定，不复活 child；旧实例状态尚不明时保持未确认，不能提前制造终态来关闭责任。

证据与实施入口：`crates/codegen/shell/src/session/actor/notification_drain.rs`、`crates/codegen/chat-state/src/timeline.rs` 的通知消费事实。既有 “Agent opinion consumption preserves source and exact context” 继续适用。

### Requirement: Delegated task results reach their direct parent once

新接纳的普通 task 委派 SHALL 为直接父 session 保存可恢复结果交付责任，独立于 root lifecycle owner 与 Task/Goal owner。嵌套委派 SHALL NOT 仅因 root 重挂接或展示抑制而跳过直接父级完成回执。等待工具与通知 SHALL 使用同一 canonical result/receipt，最多一次逻辑模型消费，不重复 tool_result。child 最终结果 SHALL 保留本地交付的有界验收摘要/引用与未闭合必需项，不复制整棵后代结果树。Workflow journal 自有交付和真正无模型消费者的内部执行保持原协议；历史无回执记录不凭空生成新工作。

#### Scenario: ST-06 Nested result goes to the delegating child
- **WHEN** grandchild 完成，其 lifecycle spawn 存于 root，直接委派者为 child
- **THEN** child 获得原结果回执并可验收，root 保留生命周期观察但不收到第二份需消费的模型交付。

#### Scenario: ST-07 Wait completion races with steering or notification
- **WHEN** task_output 等待被用户/父指导打断，child 随后完成且通知并发到达
- **THEN** 原 tool call 至多一份 tool_result；结果按同一回执消费一次，迟到完成不丢失且不重复唤醒。

#### Scenario: ST-08 Result finalization or delivery is unavailable
- **WHEN** child 已返回，但结果 artifact、严格链接或直接父级 durable 接纳尚未确认
- **THEN** 分别显示提交/交付未确认或正文不可用，不把执行返回当作已交付，也不改写已验证终态。

#### Scenario: ST-16 Parent result summarizes its local deliverable decisions
- **WHEN** child 验收自己委派的 grandchild 并产生自身最终结果，或提前结束仍留有必需子交付
- **THEN** child 的 canonical result 保留可验证局部验收摘要/引用及未闭合项，供直接父级审计；不为 root 再生成一份 grandchild 模型交付，也不赋予 child Goal 修改权。

证据与实施入口：`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs`、`crates/codegen/shell/src/agent/subagent/{mod.rs,handle_request.rs}`、`crates/codegen/shell/src/session/actor/completion_delivery.rs`。

### Requirement: Planning restoration preserves authority and unresolved work

计划、关联、等待、待处理重规划与未验收结果 SHALL 从持久事实恢复。与 `suspend-session-tree` 联合时 SHALL 在开放执行前恢复原树身份与依赖，遵循原预算、权限及业务暂停状态；Interrupted/OutcomeUnknown SHALL 进入检查而非工具重放。无冻结恢复权威的冷崩溃和历史 fork/rewind/export/replay SHALL NOT 因计划未完成而自动恢复执行。

#### Scenario: ST-09 Frozen tree contains both updates and interrupted commands
- **WHEN** 合法树级冻结保存了 child 等待、未处理父项变化和中断/未知命令，随后用户 resume
- **THEN** 先恢复同身份树及原责任，再在允许准入的节点检查最新要求和命令现场；不新建替代 child 或自动重复副作用。

#### Scenario: ST-10 Suspended child cannot currently receive a message
- **WHEN** 父项已提交变化而目标 child 挂起/正在恢复，原 inbox 不接纳新消息
- **THEN** 来源责任保留，合法恢复后投递；不为送达消息绕过暂停、用户/权限等待或预算 gate。

#### Scenario: ST-11 Historical state does not resume old work
- **WHEN** 普通崩溃没有有效冻结 checkpoint，或用户 fork、rewind、resume_from、导出及播放历史
- **THEN** 按原恢复/历史规则处理；旧 TODO、等待和 transcript 不能授权自动重启 child 或命令，新委派需新的当前 owner 校验。

证据与实施入口：`crates/codegen/shell/src/agent/subagent/mod.rs` 的 orphan reconciliation、`crates/codegen/shell/src/session/storage`、`crates/codegen/chat-state/src/timeline.rs`；冻结协议遵循本规范中的树挂起与恢复条款，本条不替代它。

### Requirement: Planning obligations participate in bounded retention

未闭合通知、处理确认、有效等待和必需结果验收 SHALL 保留所需身份与证据，复用现有回收规则；已处理、被合并覆盖并确认、明确取消或终态无法应用的责任 SHALL 可持久收敛。并发交接与内存排队 SHALL 有界，容量或存储失败 SHALL 可见且不得丢失已提交责任。

#### Scenario: ST-12 Cleanup overlaps pending planning work
- **WHEN** TTL 到期但变更交付、处理确认或结果验收仍需某 artifact/session
- **THEN** 必要资源保留；责任收敛后可按原清理条件回收，不靠永久保留全部历史解决交付。

#### Scenario: ST-13 Delivery capacity is exhausted
- **WHEN** 待交付内存或存储达到边界
- **THEN** 保留已提交来源责任并有界反压/重试，新接纳失败明确返回；不无限排模型轮次或将未写入变更声称成功。

证据与实施入口：`crates/codegen/shell/src/session/storage/jsonl/mod.rs` 的清理、原 inbox 与 subagent reconciliation。

### Requirement: Retained plan references and decisions are durable facts
计划候选、其当前资格及影响执行的决定 SHALL 由现有 Timeline/Control owner 持久记录并引用 immutable artifact。稳定决定重试 SHALL 核对原接纳/交接状态，不生成新的执行意图；未知 ACK 不构成未执行证据。feedback SHALL 只消费一次，不附加普通 HumanIntent 副本。

决定身份 SHALL 绑定不可变 action、候选提交和 feedback。同身份同内容 SHALL 返回原状态，同身份不同内容 SHALL 拒绝。只读快照未发现记录 SHALL NOT 单独证明未接纳；负面结论需要原操作明确拒绝或完整旧 writer 退出后合法 owner 的核对证据。

#### Scenario: Approval acknowledgment is lost
- **WHEN** 决定可能已提交但客户端未取得 ACK
- **THEN** 以原身份核对或重试，不重新生成 prompt 或第二次 handoff。

#### Scenario: Two clients decide concurrently
- **WHEN** 不同决定身份对同候选的批准和放弃或两次批准竞争
- **THEN** 仅一个合法决定改变权威状态，另一方得到明确过期/冲突结果。

#### Scenario: Retry changes feedback or decision
- **WHEN** 同一决定身份被用于不同 action、feedback 或候选
- **THEN** 在改变控制状态或消费反馈前返回身份冲突，原决定保持不变。

#### Scenario: Status read overtakes the original decision
- **WHEN** 查询快照未包含仍可能接纳的原决定，或旧 writer 的在途写入尚未退出
- **THEN** 返回未确认，不能授权新决定、新 prompt 或第二次 handoff。

#### Scenario: Process exits at the defer commit boundary
- **WHEN** 候选保留与清除审批 gate 的提交失败、ACK 丢失，或已提交但原工具终态尚未完成时进程退出
- **THEN** 失败/未确认不乐观释放用户内容；恢复核对原决定和工具记录，已确认保留只补合法收尾，不自动审批、实施或重弹已延后的 waiter。

实施入口：`crates/codegen/chat-state/src/timeline.rs`、`shell/src/session/actor/tool/mod.rs::admit_plan_handoff_notification`、既有 Control 提交；新字段/schema 待实现评审。

### Requirement: Retained plan recovery validates artifacts without starting work
读取或恢复展示候选 SHALL 校验引用与 artifact 的大小、hash、编码和可用性，不隐式执行、修复 writer 或从模型历史猜正文。恢复执行 SHALL 另行核对决定、handoff 消费和执行 owner。

#### Scenario: Read a retained plan after restart
- **WHEN** 用户仅打开已保留计划且 artifact 有效
- **THEN** 显示原版本，不生成实施 turn、writer 修复或审批 waiter；明确再次审阅/执行才可申请新审批关系。

#### Scenario: Artifact is missing or corrupt
- **WHEN** 候选引用的正文缺失、超限、hash 不符或编码无效
- **THEN** 明确不可用，不从旧消息拼接并执行替代正文。

实施入口：`shell/src/session/behavior.rs` artifact 读写和 `actor/tool/mod.rs::reconcile_restored_plan_approval`。

### Requirement: Retained plan artifacts participate in existing reclamation checks
有效保留候选及未确认决定/交接所需 artifact 和承载它们的 session 目录 SHALL 在既有回收所有权边界内受引用保护；UI 收起、进程离线或 TTL 本身不解除保护。放弃候选后仍按剩余历史/恢复引用判定，不直接删除正文。扫描后的引用变化 SHALL 在实际删除边界重新核对。

#### Scenario: Retained candidate outlives the cleanup window
- **WHEN** 自动清理扫描到仍有有效候选引用的计划 artifact
- **THEN** 保留正文；只有实际删除边界验证无保护引用时才按既有规则回收。

#### Scenario: Abandoned candidate still has recovery references
- **WHEN** 候选已放弃，但存在历史/未确认交接引用，或扫描后新候选引用已发布
- **THEN** artifact 与所属 session 不被旧 GC 候选列表删除；无法验证引用时保持资源并报告资格未确认。

实施入口：`shell/src/session/storage/jsonl/mod.rs` 和计划 artifact 引用；须与当前 working tree 恢复资源保全契约对齐，不另建 GC owner。

### Requirement: Plan history copying does not transfer execution authority
fork/导入新 session 或 rewind SHALL NOT 复制有效的旧审批关系、重新消费已结算决定或自动启动来源 handoff。可见正文不等于目标会话的执行资格；跨 session 实施 SHALL 以目标新提交和新审批建立关系。无法验证候选来源时 SHALL 拒绝执行，而非从 UI 历史重建授权。

#### Scenario: Fork or import a retained or approved plan
- **WHEN** 计划正文或控制历史复制到不同 session/workspace
- **THEN** 目标不复用来源 waiter/批准/handoff；若使用正文，按目标 owner 新提交并重新审批，不启动原工作。

#### Scenario: Import preserves a Plan execution relation
- **WHEN** `grow/session/import` receives an exact Timeline mirror that still contains a reviewable Deferred/Reviewing Plan candidate, pending approval or unresolved PlanApproval Interaction, AwaitingApproval/Amending/Executing Plan state, a `last_plan_handoff`, or an unconsumed PlanHandoff receipt
- **THEN** import is rejected before publishing the target session, with an explanation that the target owner must create and approve a new Plan submission; an import containing only closed Plan history and no retained execution relation remains valid.

Closed Approved/Abandoned candidate metadata alone does not grant review or execution authority and remains importable when the current state is Normal and there is no handoff or unconsumed receipt.

#### Scenario: Rewind meets a consumed plan decision
- **WHEN** rewind 后旧批准窗口或已消费 handoff 再次出现
- **THEN** 旧操作不能重新获执行资格；候选保留/失效由当前 Control 与来源校验决定，展示回退不复活执行。

实施入口：SessionControl、`shell/src/session/fork.rs`、`actor/rewind.rs` 与现有 Timeline 分支恢复，不建立独立计划历史引擎。

### Requirement: Skill loads persist independent context facts
加载结果 SHALL 关联真实 session、输入引用和工具调用身份，持久保存来源、调用参数、结果及实际正文快照。用户触发 SHALL 在一次权威发布中消费该输入并追加原用户消息及整组 Runtime 来源的独立结果，不改写原始用户正文或伪造模型响应；模型触发 SHALL 复用真实工具结果，不重复注入正文。Loaded SHALL 只由完整正文及上下文贡献的提交确认派生，准备事实本身 SHALL 不进入模型 Surface。

#### Scenario: User-triggered load commits
- **WHEN** 用户触发的加载成功完成
- **THEN** 一次权威发布同时确认输入消费、原始用户消息和有序独立结果，结果关联输入、引用序号及真实 ToolEvent；整组确认后才显示 Loaded，依赖采样还须通过首次消费完整性检查。

#### Scenario: Model-triggered load commits
- **WHEN** 已接纳模型工具调用发起技能加载
- **THEN** 结果关联真实 call identity，正文只作为该次工具结果贡献一次，不增加虚假用户输入或 Runtime 副本。

#### Scenario: Prepared body without durable confirmation
- **WHEN** 正文已准备但提交失败或确认状态不明
- **THEN** 不宣称 Loaded，不放行依赖采样；确定失败按失败处理，未知结果按权威日志对账。

#### Scenario: Crash at the user group publication boundary
- **WHEN** 进程在用户输入与多项技能结果发布期间退出，随后恢复
- **THEN** 权威历史只能确认整组未发布或整组已发布，不出现原输入已进入 Surface 但部分技能缺失的状态；未确认时先对账，不重复消费或执行 Hook。

证据入口：`crates/codegen/chat-state/src/timeline.rs` 的 MessageCause 与事实校验、`crates/codegen/sampling-types/src/conversation.rs` 的 ConversationItem、`crates/codegen/shell/src/session/event_tracker.rs` 的持久工具事件。新增行为不得借用虚假的 sampler response admission。

### Requirement: Runtime skill loading reuses causal tool execution boundaries
用户加载 SHALL 在真实 Runtime Step 中使用现有工具开始、终态与 Hook 因果关系，不需要前置 provider 请求。工具开始 SHALL 先于对应 PreToolUse 持久化，Post Hook SHALL 晚于工具终态确认。加载失败的输入 SHALL 合法结算且不被重新消费；用户加载 SHALL 不伪造 Request、模型响应或用量。

#### Scenario: First user load without a model step
- **WHEN** 首条或队列用户技能输入获准执行且尚无模型步骤
- **THEN** 在所属 turn 的真实 Runtime Step 记录加载工具及合法 Hook cause，结束后再决定是否进入模型步骤；该 Runtime Step 不产生 provider 采样用量。

#### Scenario: Failed FIFO and steering settlement
- **WHEN** 已被 turn 预留的 FIFO 技能输入失败，或未消费的技能插话失败
- **THEN** FIFO 沿未送模型的 Handled 语义结算，插话沿适用的 Dismissed / Invalidated 语义结算并保留错误；不对 reserved 输入直接 Dismissed，不关闭原任务来处理失败插话。

证据入口：`crates/codegen/shell/src/session/actor/tool/dispatch.rs` 的 handle_direct_bash_command、`event_tracker.rs` 的 tool_started、`actor/input_admission.rs` 的 complete_unmodeled_fifo_inputs / dismiss_input_ids，以及 `crates/codegen/chat-state/src/timeline.rs` 的 Hook 和 Input fold（Shell 的相对文件均位于 `crates/codegen/shell/src/session/`）。

### Requirement: Skill load identity makes result delivery idempotent
相同加载 identity 与相同 payload 的重复提交 SHALL 返回原结果，不重新读取正文或执行 Hook；相同 identity 的冲突 payload SHALL 拒绝。再次主动调用 SHALL 使用新的输入或模型调用身份。提交确认不明 SHALL 先对账，不以新执行猜测旧结果。

#### Scenario: Acknowledgement lost after commit
- **WHEN** 已提交加载结果的确认丢失，调用方重送同一 identity 与 payload
- **THEN** 返回原正文快照和结果，不重复加载、Hook 或上下文贡献。

#### Scenario: Identity conflict
- **WHEN** 相同加载 identity 携带不同来源或参数
- **THEN** 拒绝冲突，不覆盖原结果。

#### Scenario: Intentional repeat
- **WHEN** 用户再次主动提交相同技能命令
- **THEN** 新输入身份允许新的加载，不因旧历史成功而跳过。

证据入口：`crates/codegen/chat-state/src/actor/mutations.rs` 与 `timeline.rs` 的持久提交、身份校验，以及现有输入 identity 契约；本条只增加加载所需幂等边界。

### Requirement: Skill history replay is observational
恢复、导出导入、fork 与 rewind SHALL 根据持久事实和原正文快照投影加载结果，不执行工具、重跑 Hook 或读取当前技能文件。快照损坏 SHALL 明确失败，不以当前文件代替。加载事实及前提 SHALL 遵守既有历史因果边界，不形成全局已加载状态。

#### Scenario: Source edited after loading
- **WHEN** 技能加载后源文件被修改或删除，随后恢复或导出会话
- **THEN** 已提交记录仍显示原来源、参数和正文快照，不产生新的加载。

#### Scenario: Missing body artifact
- **WHEN** 被持久结果引用的正文快照缺失或损坏
- **THEN** 加载历史明确报告完整性错误，不重新读源文件修补成功记录。

#### Scenario: Fork and rewind
- **WHEN** 从包含加载结果的历史 fork 或 rewind
- **THEN** 仅保留因果边界内的加载事实和上下文贡献，不重新执行它们，也不从被截断历史继承 loaded 标记。

#### Scenario: Incomplete operation during replay
- **WHEN** 历史包含尚未确认终态的加载操作
- **THEN** replay 显示未确认状态，只有取得执行所有权的恢复路径可以对账或继续，纯历史加载不自行重启它。

#### Scenario: Published content withdrawn before first consumption
- **WHEN** 已发布加载在首次关联模型步骤获得已接纳响应前因执行终止而从 Surface 撤下，随后恢复、fork 或导出
- **THEN** 原发布和 Loaded 作为历史保留，当前 Surface 及续跑判断遵守关联到该组的撤下事实，不重新注入正文或改动无关输入 / 工具结果；纯回放不触发执行。

证据入口：`crates/codegen/chat-state/src/timeline.rs`、Shell 会话恢复与 export/fork/rewind 路径，主规范既有只读观察与 Hook 恢复契约。

### Requirement: Cold writer identity recovery is independent of client replay

Cold load SHALL 在发布 writer 或新持久事实前恢复全部 Timeline 展示/领域身份占用与序列下界；noReplay、cursor、rewind 可见性不得降低该下界。派生通知 SHALL 使用稳定来源身份，不依赖已删除的物理 updates 记录；相同身份不同 payload 仍拒绝。

#### Scenario: Headless loads without replay
- **WHEN** cold noReplay load 不向客户端发送历史
- **THEN** 仍恢复全部已占用身份，新持久事实不与历史冲突。

#### Scenario: Historical row is hidden from replay
- **WHEN** rewind 或 cursor 隐藏历史事实
- **THEN** 其合法身份仍参与 writer 身份恢复。

#### Scenario: Display expectation precedes cache publication
- **WHEN** Timeline 已提交事实但进程在通知交付前停止
- **THEN** 该身份仍被占用，恢复派生同一展示而不创建另一个逻辑事实。

### Requirement: Suspension retries reuse canonical completion receipts

挂起 SHALL 复用相同后台任务终态身份已接纳的完成回执，包括已消费回执；仅无回执时提交 CommandsSettled 对应通知。原正文及消费状态 SHALL 保持不变，不能通过放宽异正文身份冲突或新建通知版本绕过重试。

#### Scenario: A normal completion precedes suspension
- **WHEN** 后台任务正常完成回执已接纳，挂起又收集到同一任务结算，且首次挂起失败后按同 operation 重试并恢复
- **THEN** checkpoint 与恢复成功复用原回执及正文，不重复提交或重新消费终态通知。

#### Scenario: Suspension creates the first receipt
- **WHEN** 挂起结算尚无终态回执，通知接纳后 checkpoint 前失败
- **THEN** 同 operation 重试复用该回执，恢复仅交付一次原结果。

### Requirement: Suspension retries retain human wait evidence

挂起 SHALL 从当前周期的持久交互事实和匹配恢复 checkpoint 明确保留的等待保留原调用、等待种类及 attempt。物理 owner 退出或首次挂起超时 SHALL NOT 把未回答等待变成 OutcomeUnknown 或 tool_result。已回答、取消、失败或未被匹配恢复 checkpoint 保留的历史交互 SHALL NOT 被复活。

#### Scenario: Owners drain after the first deadline
- **WHEN** 人工问题、权限或计划审批 owner 在挂起中释放，checkpoint 前首次挂起因期限失败，随后以同 operation 重试
- **THEN** 重试 checkpoint 保留 AwaitUser 或 AwaitPermission 与原调用依赖，原 attempt 合法结算为 Suspended，恢复重建原等待而不伪造结果。

#### Scenario: A wait was already resolved
- **WHEN** Timeline 已记录交互的真实解决，或历史 Suspended 未被匹配恢复 checkpoint 保留
- **THEN** 本次挂起不因旧 Opened 事实恢复该等待，不覆盖真实完成结果。

#### Scenario: Question receiver closes before service shutdown
- **WHEN** 挂起已关闭执行准入，前台 owner 先释放问题接收器，而问题服务 shutdown token 尚未取消
- **THEN** 该交互按 Suspended 结算并保留原等待资格，不能因清理顺序被记录为业务取消；普通非挂起的接收器关闭仍沿原取消语义。

### Requirement: Tree admission freeze has a durable suspension identity
树级挂起 SHALL 在首次 coordinator freeze 副作用前持久确认 root operation。冻结后的初始化超时或 ACK 未确认 SHALL 保留该身份，重试 SHALL 复用它，不允许覆盖不同 owner。

#### Scenario: Initializing child exceeds the freeze deadline
- **WHEN** coordinator 已冻结，但 child 初始化未在期限内完成
- **THEN** root 保留持久挂起身份，重试继续同 operation 并重新核对 child，不发生 conflicting suspension owner。

#### Scenario: Freeze acknowledgement is lost
- **WHEN** coordinator 接纳冻结后 ACK 丢失
- **THEN** 首轮报告未确认，重试向 coordinator 发送相同持久 operation。

### Requirement: Suspension wait evidence spans admission closure
人工等待 SHALL 在当前执行周期内保留因挂起结算的 attempt，即使 Suspended 早于该节点 SuspendRequested。ExecutionReleased SHALL 隔离未被匹配 checkpoint 明确保留为 AwaitUser/AwaitPermission 的历史证据；真实交互解决和工具结果 SHALL 不被旧等待覆盖。

#### Scenario: Child wait settles before node suspension intent
- **WHEN** root 或 child 准入已关闭，问题、权限或计划审批先记为 Suspended，节点随后提交挂起意图，且首次 drain 超时后重试
- **THEN** checkpoint 与冷恢复保留原 AwaitUser/AwaitPermission，不伪造 OutcomeUnknown 或工具结果。

#### Scenario: A previous suspension was released
- **WHEN** 历史 Suspended 之后存在 ExecutionReleased，再进入新的挂起周期
- **THEN** 只延续匹配 checkpoint 明确保留的逻辑等待，其余历史 attempt 不复活；后续新 attempt 与真实解决事实优先。

#### Scenario: Re-suspend before a restored human wait rebinds
- **WHEN** 问题、权限或计划审批的 checkpoint 已恢复并放行，但物理 worker 尚未建立新 attempt，此时再次挂起
- **THEN** 新 checkpoint 保留原逻辑等待且无伪造工具结果，不将其转为 OutcomeUnknown；真实回答或工具结果不得被旧 checkpoint 覆盖。

### Requirement: Timeline wire decoding rejects ambiguous typed fields

Timeline 解码 SHALL 保留现有 canonical wire、任意合法字段顺序与 JSON Value 调用入口，并拒绝未知 envelope/event 字段和重复的 typed envelope/event 字段。不得通过先构造通用 Value、以 last-wins 覆盖重复字段来接受歧义事件。版本不兼容仍 SHALL 在存储读取边界先报告准确 persisted/current schema，不以解析未来 payload 的错误掩盖版本错误。

#### Scenario: Valid fields arrive in another order
- **WHEN** 合法 Timeline 记录的 event、type 与公共字段重新排列，或调用方从 JSON Value 解码
- **THEN** 得到与 canonical 编码一致的事件，恢复结果不变。

#### Scenario: Typed field repeats or an unknown field appears
- **WHEN** 原始记录重复 typed envelope/event 字段，或带未知 envelope/event 字段
- **THEN** 解码明确拒绝，不覆盖前一个值或发布部分恢复状态。

#### Scenario: A future schema has an unknown shape
- **WHEN** 存储记录的 schema 与当前版本不兼容且 payload 缺失或是未知形状
- **THEN** 先返回 persisted/current schema mismatch，仍拒绝恢复。

### Requirement: Timeline owns reconstructable durable history

Timeline SHALL 保存完整重建历史所需的 typed 事实或不可变来源引用、稳定展示身份与顺序依据；同一 canonical 正文不得为 replay 再持久化一份。现有独立 ACP/Grow 持久展示义务 SHALL 由其 Timeline 事实承担，保留 preview budget、脱敏、原 owner 与准入失败边界；瞬时状态不因本次改造获得永久或执行权威。客户端原始更新不得未经领域校验变成通用 payload 事件。

#### Scenario: Display metadata alone cannot reconstruct a row
- **WHEN** Workflow/Control 或用户 echo 只有 identity/revision/digest，缺少重建所需来源
- **THEN** 新格式写入前必须保留对应版本的事实引用或最小 typed 内容；不可只写悬空 expectation 再依赖 updates 正文。

#### Scenario: Anchor and independent event interleave
- **WHEN** anchor A、独立事实 B、引用 A 的 admission C 依次提交
- **THEN** 展示为 A 位置的 response 后跟 B；C 不把 response 改排到 B 后，discarded A 不产生 accepted 正文。

#### Scenario: Artifact publication succeeds before fact failure
- **WHEN** artifact 已写入但引用事实未确认
- **THEN** 不宣称 admission 成功；允许无引用对象沿原策略回收，不允许已确认事实引用未持久正文。

### Requirement: Stored Timeline facts validate their encoded integrity

新格式 SHALL 为明确版本的事实编码保存 checksum，覆盖 seq、类型、时间和 payload；恢复与历史读取 SHALL 对各自读取的原字节校验并执行相关领域验证，不为 checksum 重新序列化整个 response。执行依赖的 artifact SHALL 在执行释放前验证。冷历史 artifact SHALL 在读取或完整验证时校验；checksum 不替代 exact identity/payload 判定或执行所有权。

#### Scenario: Payload remains valid JSON after modification
- **WHEN** 读取的持久正文被修改，仍可解析但与保存的 checksum 不符
- **THEN** 恢复拒绝该完整记录，不发布部分 Timeline 或修改原文件。

#### Scenario: Incomplete final record or incompatible schema
- **WHEN** 文件含未完成尾片或旧 schema
- **THEN** 尾片沿既有完整行规则处理；不支持的 schema 明确拒绝，不自动重写旧会话或绕过验证。

#### Scenario: An incremental observer reads interleaved physical facts
- **WHEN** Trajectory 或搜索观察读者读取含领域与展示事实的统一物理前缀
- **THEN** 校验每条物理记录与连续位置，只按原 Domain seq 投影领域事件；读取预算覆盖实际物理记录，捕获后追加不可混入，刷新失败不推进已缓存前缀。

### Requirement: Cold child reconciliation settles historical scopes before delivery

Cold reconciliation SHALL 先核对并补齐 child result 与 parent terminal，关闭旧进程遗留的本地 scope，随后才发布可触发当前 actor 工作的恢复展示与完成回执。恢复清理不得关闭本次 owner 新启动的通知回合或 Hook；补发历史 child 展示不得重新执行 SubagentStart Hook。已有 identity、结果引用、独占 lease 与持久确认要求保持。

#### Scenario: Recovered completion starts a notification turn
- **WHEN** orphan child 的结果与 parent terminal 已恢复，完成回执可启动新的通知回合
- **THEN** 旧 scope 的 interrupted 清理先完成，新通知回合不被该清理关闭，session/load 保持有效 owner，parent terminal 仍引用同一 canonical child result。

#### Scenario: Spawn hook completed before its display was committed
- **WHEN** parent Spawn 与对应 SubagentStart Hook 已完成，但进程在持久展示前退出
- **THEN** 恢复补发缺失展示并保留原 Hook occurrence，不再次执行或追加该 Hook。

### Requirement: Unavailable child output cannot establish a new successful result
Recovery SHALL NOT synthesize a successful canonical child result from CompletedOutputUnavailable alone. An existing valid canonical result SHALL preserve its outcome independently of output availability. Without such a result the parent spawn SHALL remain open and no successful terminal or completion delivery SHALL be forged.

#### Scenario: Child exists without a published result
- **WHEN** inspection says CompletedOutputUnavailable and valid child storage contains Seed but no SubagentResult
- **THEN** recovery leaves child and parent terminal facts unchanged and reports result unavailable.

#### Scenario: Existing completed result loses its output
- **WHEN** a valid canonical Completed result exists but its referenced output is missing or corrupt
- **THEN** recovery reuses the exact result reference and outcome without rewriting history or guessing output.

### Requirement: Suspension drains compaction before retiring the foreground
挂起 SHALL 在活动压缩的持久化与结算 owner 退出后收回并 join foreground，不等待已经为 runtime handoff 停驻的 foreground 自行退出。挂起 SHALL 沿用同一 operation 身份，并遵守调用方显式提供的 deadline；压缩尚未排空时不得提前 abort 或确认 Suspended。

#### Scenario: Active compaction settles into a parked foreground
- **WHEN** 挂起关闭准入并取消活动压缩，压缩完成结算并释放 lease，foreground 随后停驻等待 handoff
- **THEN** 挂起 owner 收回并 join foreground，完成 checkpoint，并遵守调用方提供的期限（如有），不生成 Turn cancelled/error/completed。

#### Scenario: Compaction acknowledgement exceeds the suspension deadline
- **WHEN** 压缩持久确认仍在途且调用方显式提供的 deadline 已到
- **THEN** 返回未确认并保留压缩任务，不提交 Suspended；ACK 结算后同 operation 重试可以收回 foreground 并完成挂起。

#### Scenario: An admitted manual worker reaches lease acquisition after suspension
- **WHEN** 手动压缩已获得会话活动许可但尚未取得 publication lease，挂起先关闭执行准入
- **THEN** 该 worker 不能取得新压缩 lease；原活动 lease 释放后仍保持关闭，只有恢复执行才重新开放。

#### Scenario: Confirmed exit waits for late compaction settlement
- **WHEN** 已确认退出的压缩持久确认超过五秒才返回
- **THEN** 原挂起 owner 继续等待确认，随后收回 foreground 并完成 checkpoint；无需重新发起挂起。

### Requirement: Restored children retain their original birth authority

原 suspended child 重建 SHALL 从原 Spawn 的已持久化有效 capability_mode 恢复出生 RWX，并与当前直接父权限上限相交；当前定义默认或已选 profile 不得扩大原生命周期的出生权限及后代 ceiling。恢复事实缺失或无效 SHALL 阻止整树执行准入。逐调用授权仍须按当前策略重新检查，不复用旧 permit。

#### Scenario: A readonly child resumes with an all-capability profile
- **WHEN** 原 Task 未指定 capability override，child 出生为 ReadOnly，当前 profile 默认为 All，整树挂起并销毁后从持久化 checkpoint 恢复
- **THEN** child 保持原身份和 ReadOnly 出生权限，超出出生 RWX 的工具仍需当前授权，后代上限不扩大。

#### Scenario: Persisted birth authority is unavailable
- **WHEN** 原 Spawn 缺失有效 capability_mode
- **THEN** 恢复报告出生权限事实不可用并保持树执行准入关闭，不回退当前 profile 默认。

### Requirement: Fork display ancestry does not establish a result-chain dependency

Single-session deletion SHALL distinguish fork display ancestry from canonical cross-session dependencies. Summary parent_session_id alone SHALL NOT block deletion of an independent fork or its source. Canonical Spawn and SubagentSeed references SHALL protect both endpoints, including an incoming Spawn whose child has not yet committed its Seed. Writer ownership, unfinished runtime handoffs and identity-bound quarantine SHALL retain their existing checks; deletion SHALL NOT recursively remove related history.

#### Scenario: Delete an independent fork or source
- **WHEN** a persisted fork has only summary ancestry and no canonical result-chain edge or unfinished handoff
- **THEN** either copy can be explicitly deleted while the other copy remains readable, in the same or another cwd.

#### Scenario: Parent committed Spawn before child Seed
- **WHEN** a canonical parent Spawn references the target but the target has no Seed or summary parent yet
- **THEN** deleting that target alone is refused with the parent identity and both histories remain.

### Requirement: Explicit deletion validates canonical references without observation quotas

An explicit single-session deletion SHALL validate the committed journal's existing per-record integrity, sequence, canonical causal state, presentation bindings and receipt ownership under the writer lease. It SHALL determine cross-session and runtime eligibility from those facts without inheriting aggregate read-only/TTL observation or discovery quotas. Provider bodies and presentation/execution artifacts SHALL NOT be required to be readable merely to delete an otherwise eligible session. Automatic maintenance, model recovery and read-only observations SHALL retain their own evidence validation and budgets. Invalid committed canonical evidence SHALL still refuse deletion; quarantine identity checks and cross-session protections SHALL remain.

#### Scenario: Valid long history exceeds observation budget
- **WHEN** an eligible explicit target has a valid journal or sampling evidence references exceeding the maintenance aggregate budget
- **THEN** explicit deletion can complete while bounded observation continues to report budget exhaustion.

#### Scenario: Journal integrity cannot be established
- **WHEN** committed journal checksum, sequence, canonical causality or receipt ownership is invalid
- **THEN** deletion is refused and the target directory remains.

### Requirement: Explicit permanent deletion can abandon independent local continuation

An explicit permanent deletion SHALL be allowed to abandon an independent session's unconsumed local suspension or restoration continuation after the existing writer ownership, canonical cross-session reference and quarantine identity checks succeed. The quarantine commit SHALL dispose of that local history; deletion SHALL NOT synthesize ExecutionReleased, resume work, claim completion, or recursively delete another session. An active competing writer or a canonical cross-session dependency SHALL still refuse deletion. Automatic maintenance SHALL continue preserving unconsumed runtime handoffs, and recovery/import/rewind SHALL retain their existing evidence rules.

#### Scenario: User permanently deletes an independent suspended history
- **WHEN** explicit deletion targets independent Suspending, Suspended or Restoring history without a competing writer
- **THEN** quarantine and permanent removal can complete without first restoring it or appending a fabricated execution release.

#### Scenario: Automatic cleanup sees the same continuation
- **WHEN** TTL maintenance sees the same unconsumed runtime history
- **THEN** it retains the history and its recovery responsibility.

#### Scenario: A writer still owns the target
- **WHEN** another writer holds the independent target while explicit deletion is requested
- **THEN** deletion is refused, the bytes remain unchanged, and the user can retry after writer settlement.

### Requirement: Restored project instructions use the effective durable branch
Restoring an existing task SHALL use the ordered typed ProjectInstructions in its validated current Surface for model context, runtime source identity and the owning permission classifier. Current disk rules SHALL NOT replace or supplement those instructions during restore. A child sharing a permission manager SHALL NOT overwrite its parent classifier.

#### Scenario: Project rules changed on disk
- **WHEN** a suspended task is restored after AGENTS.md changed
- **THEN** its original effective durable rules are retained for model/source/classifier without rewriting its checkpoint, and unrelated recovery and authorization checks remain enforced.

#### Scenario: No durable rules
- **WHEN** an existing task without effective typed ProjectInstructions is restored after new rules are added on disk
- **THEN** the restored task retains the absence of project rules; untyped user text is not treated as project instructions.

#### Scenario: Effective branch changes
- **WHEN** compaction, rewind or fork changes the validated current Surface
- **THEN** rule selection follows the typed blocks retained on that branch in model order rather than physical log order.

#### Scenario: New child with a durable seed
- **WHEN** a new child or normalized fork is bootstrapped from its newly persisted seed
- **THEN** current project instructions are durably added once when absent; a verbatim mirror retains the inherited prefix exactly, and restoration of an existing child does not add current disk rules.

### Requirement: Explicit restore retry reloads an unprepared temporary owner
A failed load SHALL physically retire and drain only the actor newly created by that load when its original runtime remains Suspended and has not acquired RestorePrepared. The next explicit load SHALL rebuild that actor from authoritative history and available dependencies. Retirement SHALL preserve logical work and its original checkpoint/operation, and an unconfirmed retirement SHALL retain the physical owner.

#### Scenario: A failed cold load is retried
- **WHEN** a cold load fails before preparation and its checkpoint source becomes available before an explicit retry
- **THEN** the temporary actor is retired without finalizing the logical task, and the retry rechecks current authoritative facts rather than reusing the failed snapshot.

#### Scenario: Restore ownership was already prepared or released
- **WHEN** an existing viewer or a Restoring/Running owner is involved in a failed load
- **THEN** that owner is retained and the same operation/instance is reconciled; no replacement execution is created.

### Requirement: Suspended restore admission follows execution dependencies
Restore admission SHALL verify original operation/writer ownership, Agent selector and plugin identity, actual workspace directory, persisted model destination, valid Workflow frozen sources and child birth ceilings. Effective durable role and project instructions SHALL govern the resumed model. Unrelated display metadata, current rule files, inactive Hook registry entries and numeric limit equality SHALL NOT block the whole tree. Aggregate source fingerprints SHALL remain diagnostic facts and SHALL NOT replace these checks or grant authority. Pending calls SHALL retain their identity and final arguments and revalidate current tool/transport/permission authority; unknown effects SHALL NOT be replayed.

#### Scenario: Presentation or unrelated configuration changes
- **WHEN** color, description, current rules or unrelated Hook registry/limit configuration changes while a task is suspended
- **THEN** valid execution dependencies allow restoration under its effective durable role/rules and current authorization, without rewriting its checkpoint or replenishing usage.

#### Scenario: Workspace aliases
- **WHEN** current and recorded cwd spellings resolve to directory capabilities with the same entity identity
- **THEN** restoration uses that workspace and preserves the durable session namespace; a different or unavailable directory is rejected.

#### Scenario: Catalog alias and actual route
- **WHEN** a persisted catalog alias is replaced by a selectable alias with the exact same recorded provider/model and backend/endpoint/query transport identity
- **THEN** restoration may rebind the alias through the existing route observation; a different data destination/model is rejected before execution.

#### Scenario: Original Agent cannot be resolved
- **WHEN** the persisted selector/plugin cannot be reconstructed as that formal identity
- **THEN** restore reports that missing dependency and never runs a same-name or global default substitute.

#### Scenario: Source digest changes without an execution dependency change
- **WHEN** the diagnostic aggregate digest differs but the required independent dependencies remain valid
- **THEN** the original operation may continue with current authority; a matching digest cannot compensate for a missing birth or frozen-source fact.

#### Scenario: Completion recovery policy changes
- **WHEN** an ordinary Agent's optional completion recovery configuration changes offline
- **THEN** restored execution uses the current harness recovery policy while retaining original Goal/TODO gates, output schema and committed tool prefix; Workflow execution retains its frozen policy.

#### Scenario: A restored child has switched away from its birth Agent
- **WHEN** an existing child's durable Agent control selected a different formal Agent before suspension and its birth profile is later removed
- **THEN** exact restore reconstructs the persisted active Agent and retains birth RWX/MCP ceilings without treating the old birth profile as a new delegation; fresh child admission still uses current delegation filters.

#### Scenario: A new seeded child records its own model route
- **WHEN** a child starts a new lineage from a new, forked or resumed Surface seed
- **THEN** it durably records its actual initial provider route before execution; inherited conversation content does not substitute for the child's route authority.

### Requirement: Derived Task resumes retain inherited transcript presentation
A Task resume_from child SHALL persist the selected source branch's historical user, assistant, thinking and tool transcript, including visible content preceding compaction, together with its new Seed before publication. Model context and inherited presentation SHALL derive from the same validated canonical source cut. Presentation references retained in the active Surface SHALL be rebound to the new child's Seed; source response, cursor, ingress, control and execution identities SHALL NOT become the new child's authorities. Source runtime, route, usage, Plan and child lifecycle state projections SHALL NOT replace the new child's own state. Ordinary fresh/fork context selection SHALL retain its existing semantics.

#### Scenario: A resumed Task is viewed after reconnect
- **WHEN** a canonical completed or cancelled Task is used as resume_from and the derived child is later cold-viewed
- **THEN** the inherited transcript precedes the derived child's new prompt and output exactly once, under the derived display lineage.

#### Scenario: Source context has been compacted
- **WHEN** the selected source history contains user-visible messages no longer present in its active model Surface
- **THEN** the derived transcript retains that history while model context still uses only the validated active Surface.

#### Scenario: Source display echo and execution state
- **WHEN** the source transcript includes an admitted user display echo and source control/runtime presentation
- **THEN** the historical echo remains readable without a new ingress receipt, while source current-state projections and admission identities are not inherited.

#### Scenario: Inherited presentation cannot be committed
- **WHEN** source validation, history projection or staged child journal publication fails
- **THEN** the requested derived epoch fails without exposing a partially initialized transcript or changing the immutable source lifecycle.

#### Scenario: Derived context approaches the destination window
- **WHEN** an authorized Task resume_from source has a large active Surface
- **THEN** the derived child's first ordinary model request SHALL use the normal effective request projection, compaction policy and window admission. A raw estimate of the inherited Surface alone SHALL NOT reject the lineage. Any compaction operates on the derived child and retains inherited transcript presentation.

#### Scenario: The derived request cannot fit
- **WHEN** normal request projection and permitted recovery cannot fit the derived child's first request
- **THEN** the child SHALL report failure through its normal terminal path without dispatching an ordinary request known to exceed the model window or modifying the source.

### Requirement: Plan approval restoration retains one exact candidate snapshot
A restored Plan approval attempt SHALL bind its artifact lookup and user request to one exact pending Behavior snapshot. It SHALL reuse that validated content rather than rereading a mutable current candidate. Missing or invalid artifacts MAY normalize only that exact snapshot; a replacement Plan SHALL remain unchanged and SHALL NOT be approved or abandoned by the old attempt.

#### Scenario: Plan is replaced while artifact validation is in flight
- **WHEN** recovery reads candidate A while the current Plan is replaced by candidate B
- **THEN** A's completion neither requests approval for B nor normalizes B, including when B's artifact is unavailable.

#### Scenario: The original candidate artifact is invalid
- **WHEN** the exact current pending snapshot has an absent, empty, corrupt or unreadable artifact
- **THEN** existing durable normalization applies only to that snapshot and no replacement body is inferred.

#### Scenario: Malformed external approval response
- **WHEN** an external client sends a malformed approval response
- **THEN** the interaction attempt closes as Failed, the pending candidate remains unchanged, and an explicit later restore/load can repark it on the same connection with a new attempt identity; no automatic retry or implementation turn starts.

#### Scenario: Candidate changes before request construction completes
- **WHEN** an approval request already has body A but the current candidate changes while awaiting internal state or notification hooks
- **THEN** it never combines body A with B's submission/revision/hash; stale or body/hash-mismatched requests fail before opening a waiter and the new candidate remains unchanged.

#### Scenario: Stale transport state is normalized
- **WHEN** a persisted approval-pending bit has no approval-capable phase
- **THEN** normalization acquires the existing control transaction boundary, compares the captured snapshot, and publishes only its cleared bit after durable confirmation; a replacement snapshot or failed Control write remains unchanged.

### Requirement: Image projection ownership covers allocated Surface coordinates

Timeline source ownership SHALL recognize every Surface coordinate allocated by an accepted `ImageProjection`: one coordinate per shadow, one per projected tool-call shadow, and one per carrier source. Coordinates at or beyond the number of allocated slots SHALL NOT be considered owned.

#### Scenario: Projected tool and carrier coordinates remain valid sources

- **WHEN** a Sideband selection refers to a tool-call or carrier Surface coordinate allocated by an acknowledged ImageProjection
- **THEN** Timeline recognizes that coordinate as owned, including after replay, while rejecting coordinates beyond the projection's allocated slots.

证据入口：`crates/codegen/chat-state/src/timeline.rs` — `Timeline::owns_surface_id`、ImageProjection live apply、`fold_branch_provenance`；回归为 `image_projection_scrubs_response_carrier_paths_from_compaction_summary` 和 `canonical_surface_coordinate_producers_are_complete`。

### Requirement: Model subagent queries retain access to authorized durable results

模型子任务详情与等待查询在 coordinator 无该 child 注册时 SHALL 在原查询期限内只读核对当前来源的 durable Spawn、Ended 和适用的 child Result 链。lifecycle root 和 immediate parent SHALL 保留原有读取权限；无关来源、未知 ID 及隐藏的 Workflow child SHALL 保持授权拒绝且不泄漏存在性。历史查询 SHALL 使用有界只读 worker，不创建 writer、恢复执行或重新投递结果；有授权 Spawn 但无可信终态 SHALL 保持观察未知。

#### Scenario: Parent queries an original child after cold recovery
- **WHEN** 父会话恢复后 coordinator 没有原 child，但其 durable Spawn/Ended/Result 链可验证
- **THEN** 单项和多项详情返回原 completed、failed 或 cancelled 状态及可信统计；wait_subagent可立即返回适用最终结果，详情不读取答案artifact，不把完成缓存缺项解释为权限丢失。

#### Scenario: Unrelated or hidden source is queried
- **WHEN** 来源未获 root/direct-parent 授权，或目标是 Workflow 隐藏 child 或未知 ID
- **THEN** 查询继续拒绝，不读取或泄漏目标结果。

#### Scenario: Historical result cannot be proven
- **WHEN** 来源已授权但无 terminal、Result 链损坏或只读查询超时
- **THEN** 返回对应观察未知或无效证据，不从文件改动、注册表缺项或部分正文生成任务终态。

### Requirement: Subagent observations remain independent of progress delivery

子 Agent 接入 coordinator 时 SHALL 使用已有真实 signals 初始化本地进度观察，普通启动与恢复原 Turn SHALL 使用相同的持续采样入口。UI 进度通知的交付确认 SHALL NOT 阻止后续本地观察更新；仍 SHALL 最多保留一项在途进度交付，并沿用既有取消与完成所有权。没有真实样本时 SHALL 保留观察未知，不虚构零计数。

#### Scenario: Parent queries a restored open child Turn
- **WHEN** child 从树挂起恢复原有未结束 Turn，父 Agent 查询该 child
- **THEN** 查询可取得真实 signals 的运行快照，不因没有提交新 prompt 而持续返回不可用。

#### Scenario: Progress gateway acknowledgment is blocked
- **WHEN** 一项 UI 进度通知等待网关确认且 child signals 继续变化
- **THEN** 本地查询反映后续样本，UI 通知仍只有原在途项；确认后后续通知使用当前样本。

### Requirement: Task output distinguishes observation errors from confirmed execution

子任务详情和等待入口的单项和多项结果 SHALL 将不可达、超时、无效证据分别表达为 observation_unavailable、observation_timed_out、observation_invalid_evidence，不将这些观察失败报告为 running 或任何任务终态。观察失败 SHALL 保留任务身份和未确认结果；授权拒绝继续独立处理。

#### Scenario: Subagent status cannot be observed
- **WHEN** 单项或多项 get_subagent_status / wait_subagent 查询得到不可达、超时或无效证据
- **THEN** 结果返回对应观察失败状态和未知说明，既不确认运行，也不计入已完成数量。

### Requirement: Public task observations share one call deadline
命令输出、子任务枚举/详情/等待和 ACP 子任务查询 SHALL 从公共入口使用同一个绝对期限覆盖识别、队列、等待和结果读取。非阻塞查询总期限 SHALL 为五秒；命令输出与 wait_subagent 显式等待 SHALL 使用 timeout_ms 与现有工具 cap 的较小值作为整次调用预算。各 ID 和来源读取 SHALL 不重开预算。等待取消 SHALL 保留完成通知的正确收据责任。

#### Scenario: A terminal mailbox or multiple child replies stall
- **WHEN** 命令观察的terminal探测不回复，或subagent详情/等待的批量查询不回复
- **THEN** 调用在共享期限结束时返回对应 observation_timed_out，保留全部 ID，不串行叠加五秒预算。

#### Scenario: Backend returns Running after a shorter segment
- **WHEN** backend 单次等待上限早于公共等待期限且 child 仍运行
- **THEN** 等待继续使用剩余期限等待真实状态，不声称其他任务完成，也不把配置时长当实测时长。

#### Scenario: Completion and observation uncertainty are aggregated
- **WHEN** 输出包括 completed、failed、cancelled、timed_out 或 output_unavailable
- **THEN** 单项判定和摘要将这些执行终态计入完成，列表仅在存在结果且全部项终态时为终态，空发现清单不代表执行终态；running 和 observation_* 不计入完成。

### Requirement: Authorized subagent observations agree across public entries
模型与 ACP 的 parent-owned 查询 SHALL 复用相同来源授权与 canonical 历史结果核对，在 coordinator 缺项或不可达时仍可于原期限内返回可信终态。prompt_status SHALL 以所需生命周期事实及引用验证状态，不因无关模型产物超过诊断读取额度而拒绝可信状态。所有入口 SHALL 保留 root/direct-parent、隐藏 Workflow 与精确来源链接约束。

#### Scenario: Historical child is queried through ACP after coordinator loss
- **WHEN** 合法来源查询可验证 Spawn/Seed/Ended/Result 的原 child，coordinator 缺项或通道关闭
- **THEN** ACP 与模型入口返回相同终态及谱系；未结束或无效证据仍为观察未知，越权和隐藏目标仍拒绝。

#### Scenario: Lifecycle evidence exceeds diagnostic body budget
- **WHEN** child 或 parent 存在大量无关采样产物，但 canonical 生命周期引用有效
- **THEN** prompt_status 可确认该生命周期，不加载无关正文；链接损坏仍报告无效证据。

#### Scenario: Resident source contains unrelated conversation history
- **WHEN** 枚举或查询使用 resident 来源且存在大量无关历史
- **THEN** 由 owner 返回已接纳的窄生命周期事实，不扫描或复制无关 Timeline 事件，并保持 Seed/Spawn 与结果链接验证。

#### Scenario: Coordinator accepts the query but never replies
- **WHEN** 已授权查询的 runtime 端保持沉默，但来源历史可以确认终态
- **THEN** 在原绝对期限内返回经验证的终态，历史读取不等待 runtime 超时才启动。缺项或观察错误不得盖过有效 runtime 响应。

### Requirement: Interrupted waits preserve identities without inventing execution state
用户或 parent intervention 只中断观察时 SHALL 为全部被查询身份保留结构化 observation_interrupted 结果，不据此推断 running 或 cancelled。已成功返回的正常工具结果和完成通知收据所有权 SHALL 保持原有优先与转移规则。

#### Scenario: A multi-task wait is interrupted
- **WHEN** 多项等待因 intervention 退出且没有获得目标状态
- **THEN** 按实际工具执行共用的身份解析保留全部 ID 为观察中断且不计入完成，后续完成通知仍可正确交付。

### Requirement: Active child inventories retain unknown progress
list_running SHALL 保持原有 active 和来源权限范围，缺少 progress 样本的项 SHALL 显式表达计数未知并保留身份，不遮蔽其他已知项，不伪造零计数。

#### Scenario: One active child has no progress sample
- **WHEN** 同一来源拥有正常样本和缺样本的 active child
- **THEN** 列表返回两项，正常项保留事实，缺样本项明确未知，隐藏或无关 child 不泄漏。

### Requirement: Progress sampling cancellation covers signal observation
采样器的现有 child cancellation token SHALL 覆盖 signals snapshot 等待，在 actor 不回复时仍能释放采样 owner；单项 UI 在途交付和本地样本更新 SHALL 保持原有边界。

#### Scenario: Signals actor retains but does not answer a snapshot request
- **WHEN** sampler 等待 signals 回复期间 runner 退出或其 child token 取消
- **THEN** sampler 退出并释放 progress owner，无需等待 signals actor 被销毁，不反向取消任务或排队额外交付。

### Requirement: Main agents can rediscover live child identities through task observation
主模型 SHALL 可通过专用list_subagent入口按需枚举当前来源获准观察的 未终态或观察未知的child，即使压缩或先前文字遗漏其 ID，也不依赖旧 roster 或文件改动推断清理。发现 SHALL 沿用同一调用期限和来源权限；缺进度、正在收尾与真正执行终态 SHALL 保持区分。消息路由失败 SHALL 不被接口表达成已清理或已终态；直接父级消息授权 SHALL 保持。

#### Scenario: A still executing child is missing from the model's remembered task list
- **WHEN** 模型通过list_subagent(scope=active)请求重新发现当前未终态任务
- **THEN** 返回当前来源可见的运行期与持久child身份及基本状态，包括缺进度、初始化、挂起、收尾与未确认项；其他来源与隐藏 Workflow child 继续过滤，失败保持观察未知；subagent入口不读取Terminal或枚举共享命令列表。

#### Scenario: A child cannot be addressed over a direct message route
- **WHEN** 消息返回无可用直接路由
- **THEN** 接口明确路由失败不证明目标已终态或已清理，调用方可按任务身份继续状态核对，不绕过直接父级权限。

### Requirement: Answering sessions consume consultation evidence durably
A new-contract successful incoming inquiry's canonical terminal SHALL establish one context-synchronization obligation in its original answering Session. Its structured proof SHALL bind the asking Session, original target Session, inquiry, actual Sideband and its frozen source. Only that original target's runtime SHALL materialize the obligation through the existing Timeline notification receipt/consumption path, validating the Sideband owner against the proof. Receipt identity SHALL be derived from canonical inquiry identity, and source version SHALL bind the successful terminal. Consumption and its exact model input SHALL be committed together before a request may include that input. New consumption SHALL use the runtime AgentMessage context item, with its receipt ID, requester and answering Session IDs, inquiry ID, and exact receipt body containing the complete question, answer and frozen Sideband result reference. The context projection SHALL preserve the receipt payload and confer no message reply authority. Historical Answered observations without this new proof and UI presentation SHALL NOT establish obligations.

#### Scenario: Completed consultation is consumed
- **WHEN** an answering Session reaches an eligible sampling boundary after a successful incoming inquiry
- **THEN** it commits the receipt and exact attributed AgentMessage together before building the request. The host projection carries the question and answer as context without synthesizing human permission or a model-authored tool call.

#### Scenario: Consultation consumption omits model input
- **WHEN** live append or strict replay encounters a Consumed event selecting an InquiryAnswered receipt with no materialized input
- **THEN** it rejects the event rather than clearing the obligation without making consultation context visible; other sources retain their existing tool-result input-none rules.

#### Scenario: Success is durable but receipt is missing
- **WHEN** live reconciliation, same-identity retry or replacement-writer recovery finds a successful canonical inquiry terminal without its derived receipt
- **THEN** it reconstructs only the missing receipt from that exact terminal/Sideband evidence, without running the inquiry again or replacing Answered with Failed; the obligation is coordinated before subsequent foreground sampling.

#### Scenario: Consumption acknowledgement is unavailable
- **WHEN** consumption cannot be durably confirmed
- **THEN** no request claims to contain the unconfirmed input, the runtime follows existing Timeline ownership/reconciliation rules, and a confirmed historical consumption is not appended a second time.

#### Scenario: Receipt identity conflicts
- **WHEN** an existing inquiry-derived receipt is presented with conflicting source, terminal or payload
- **THEN** the conflict is rejected without rewriting the original receipt or guessing a new identity from question text.

#### Scenario: Historical success has no new-contract proof
- **WHEN** a stored Answered observation predates the structured synchronization proof, even if its UI shows the full question and answer
- **THEN** it remains historical consultation evidence and does not create a new synchronization obligation or trigger a backfill from presentation data.

#### Scenario: Read-only observation encounters an incomplete synchronization
- **WHEN** a session list, full/light observation, trajectory viewer or UI replay reads a valid success with a missing derived receipt
- **THEN** it remains read-only without acquiring writer ownership or appending the missing receipt; reconciliation belongs to the legitimate runtime writer.

#### Scenario: Previously consumed notification text is replayed
- **WHEN** Timeline restores an inquiry already consumed as notification text before typed consultation context was introduced
- **THEN** it retains that historical model input and creates no second receipt, consumption or Sideband execution.

### Requirement: Required notification consumption failures block dependent requests
The shared sampling-boundary notification path SHALL distinguish an empty eligible set from failure to read required payloads or confirm their consumption. A first request, successor Step or final-response continuation that depends on that boundary SHALL NOT dispatch after such failure. The existing fatal storage-boundary error path SHALL preserve the cause rather than treating the failure as ordinary completion recovery. This applies to existing notification sources using the same required-consumption path as well as consultation evidence.

#### Scenario: Required payload cannot be read
- **WHEN** a selected notification payload is unavailable while preparing the first or a subsequent model request
- **THEN** the request is not dispatched and the actual boundary error remains observable; the missing payload is not treated as an empty inbox.

#### Scenario: Final-response consumption fails
- **WHEN** a captured candidate requires consumption to continue the same Turn but the durable consumption fails or its acknowledgement is unavailable
- **THEN** no dependent continuation request is dispatched, the failure is not interpreted as a successful empty drain, and canonical committed facts are preserved.

### Requirement: Context-only receipts remain passive across execution boundaries
A passive context-only receipt SHALL NOT open an idle Turn or abort active execution. Live delivery of a verified successful consultation MAY persist idle continuation eligibility on its canonical receipt when the original answering actor is eligible for idle injection. Only that unconsumed eligible receipt may justify one internal continuation through idle arbitration. User FIFO, foreground ownership, Goal admission and lifecycle gates take precedence. It SHALL remain pending across Turn cancellation, idle time and suspension until an otherwise authorized Turn/Step consumes it. Final-response settlement SHALL capture exact candidate receipt identities at an actor-owned boundary; only those candidates may justify a further Step while the original owner, budget and Behavior still authorize continuation. Later arrivals SHALL NOT be back-inserted into that candidate decision. If a successor Step is admitted, later arrivals may join its next normal boundary; if final closure wins, they SHALL wait for a later authorized Turn. Receipt ownership SHALL NOT move to a fork as actionable pending work.

#### Scenario: Idle Session receives only consultation context
- **WHEN** the answering Session is idle and its only new receipt is passive context-only
- **THEN** no Turn or provider request starts; a later otherwise authorized Turn can include it at its first sampling boundary.

#### Scenario: Consultation races the final response
- **WHEN** context-only receipt admission races the Turn's final-close cutoff
- **THEN** only the captured candidates may justify a next Step when continuation is otherwise authorized; later arrivals wait for a subsequent authorized boundary, and if final closure wins they wait for a later Turn. Neither outcome cancels the in-flight request, overrides a budget/termination gate or adds input to an ended Turn.

#### Scenario: A later receipt joins an already-admitted successor
- **WHEN** one receipt is captured before the final-response candidate snapshot, a second arrives afterward, and the first legitimately causes a successor Step in the same Turn
- **THEN** the second does not change the old candidate decision but may be consumed at the successor's normal safe boundary, without a new Turn or a new durable minimum-Turn route.

#### Scenario: Passive delivery races loss of continuation authority
- **WHEN** a passive receipt exists before final-close but cancellation, exhausted budget or a committed control transition closes the original Turn's continuation authority
- **THEN** the receipt remains pending for later authorized consumption and cannot reopen that Turn, change the Goal state or force a provider request.

#### Scenario: Consumption commits before a request can be sent
- **WHEN** a receipt's Consumed fact is durable but the process stops before sending the intended model request
- **THEN** recovery reconstructs the committed Surface without consuming again or claiming the model observed it; subsequent authorized requests use normal context projection and admission.

#### Scenario: Cancel or suspend occurs before consumption
- **WHEN** the owning Turn is cancelled or the Session is suspended while consultation context is pending
- **THEN** the original Session retains the unconsumed receipt and no passive delivery wakes it; restoring the Session does not create a synthetic Turn solely for that receipt.

#### Scenario: Fork inherits history
- **WHEN** a Session is forked with already-consumed consultation history and other pending receipts
- **THEN** its inherited context follows existing fork history/provenance rules without inheriting the original Session's pending delivery or consumption authority.

#### Scenario: Fork inherits an unanswered synchronization obligation
- **WHEN** a fork contains historical evidence of a successful consultation owned by the source Session but no derived local receipt
- **THEN** the fork does not reconstruct a local pending receipt from that inherited evidence; only the original answering Session may fulfill the obligation.

#### Scenario: An eligible live consultation is retried

- **WHEN** a live idle consultation is received and the same canonical inquiry or receipt is retried
- **THEN** the first permitted internal or otherwise authorized Turn consumes its exact context once, and the retry cannot start a second continuation.

#### Scenario: Live idle admission loses to existing work or a closed gate

- **WHEN** a real input takes precedence, the actor has foreground work, or automatic admission is closed
- **THEN** the receipt follows the next authorized context boundary and does not preempt or override the owner or gate.

### Requirement: Subagent tools separate enumeration detail and completion waiting
模型工具 SHALL 分离为list_subagent、get_subagent_status、wait_subagent和get_subagent_result。list_subagent SHALL 默认使用scope=active，并通过显式scope=all枚举历史。两种范围均枚举当前来源授权的任务，仅返回subagent_id、类型、描述、基本状态、适用时间与错误信息，不含工具调用明细或最终答案。active SHALL 包括未终态或观察未知的任务；all SHALL 包括同一来源可见的持久历史。详情 SHALL 使用非空subagent_ids数组查询状态、计数和时间（不读取答案）；阻塞等待及适用最终结果交付 SHALL 通过wait_subagent调用，同样保留全部目标身份。get_subagent_result SHALL 按单一subagent_id读取当前状态及可验证的最终答案；可重复查询且不等待子任务进入终态。详情和枚举不消费完成通知。主动读取成功交付可验证最终答案时，仅确认同一子任务的完成通知，原答案仍可重复读取。command SHALL 通过get_command_output独立读取，不注册旧get_task_output/get_command_or_subagent_output混合入口，不保留空数组发现协议。

#### Scenario: List active and historical children without loading payloads
- **WHEN** 当前来源具有初始化、运行、挂起、收尾与历史终态child，并选择active或all
- **THEN** 省略scope或选择active时返回未终态和未知身份，已有canonical Ended的历史项不打开child日志验证；all还返回可验证历史终态及其状态；基本结果不含tool调用或最终输出，不依赖完成缓存保留或答案artifact存在。

#### Scenario: List across runtime loss or invalid history
- **WHEN** coordinator不可达但source有canonical Spawn/Ended/Result，或某个链接损坏
- **THEN** all保留可信历史终态，开放Spawn保持观察未知，损坏项明确无效证据；source历史不可读不能返回一份伪称all的runtime缓存清单。

#### Scenario: Query multiple child details with known and unknown metrics
- **WHEN** get_subagent_status接收一个或多个已授权subagent_ids
- **THEN** 每项返回真实状态、持续时间和可确认的调用次数等统计；未取得的字段明确未知，不伪造0，失败或取消的已有统计仍保留。

#### Scenario: Wait without mixing observation and execution outcomes
- **WHEN** wait_subagent接收目标ID组和等待预算
- **THEN** 它在共享期限内等待，任一目标确认终态即以 any_finished 返回该目标 ID、真实状态和可用结果，不等待其他目标；分段 Running、挂起与收尾不算终态。返回真实耗时及全部目标身份，保留最近实际观察，提前结束时未观察项明确 observation_interrupted；中断观测不取消任务或丢掉未交付终态的完成通知责任。

#### Scenario: Command and subagent capabilities remain distinct
- **WHEN** 工具preset、能力依赖、通知提示和等待UI生成新的工具集合
- **THEN** command使用get_command_output，subagent分别使用四个专用入口；无Terminal资源的subagent查询仍可运行，详情/列表不被误标阻塞等待。

#### Scenario: Metadata observation does not consume completion payloads
- **WHEN** list_subagent或get_subagent_status确认一个任务已终态但只交付基本信息或统计
- **THEN** 它们不消费该任务的完成通知；wait_subagent交付真实终态结果后才按原收据机制确认消费。

#### Scenario: Command output has one concise registered name
- **WHEN** 当前工具集注册、发现或调用后台命令输出工具
- **THEN** 仅使用get_command_output；旧get_terminal_command_output不作为别名提供，参数、权限与command-only行为保持。

#### Scenario: Read one child result again
- **WHEN** 模型使用 get_subagent_result 查询已授权的单一 subagent ID
- **THEN** 可重复取得该 ID 的可验证终态和最终答案。未终态或证据不可用时返回对应状态，且不执行、恢复、取消子任务。

#### Scenario: One child finishes while another remains blocked
- **WHEN** 同一 wait_subagent 等待 A 和 B，A 已完成而 B 仍未返回观察
- **THEN** 本次等待立即返回 any_finished 和 A 的 ID、终态及答案，B 保持原执行且未观察状态明确未知，不等 B 或整次预算。

#### Scenario: Failure and cancellation wake the parent
- **WHEN** 任一目标确认 failed、cancelled 或 output_unavailable，其余目标未完成
- **THEN** 等待以 any_finished 返回对应目标的真实终态及原因，不将它解释为成功结果；没有真实终态的单项观察失败不触发 any_finished。

#### Scenario: Unfinished observations and receipts survive early return
- **WHEN** A 完成前已观察到 B 的非终态，C 尚无观察
- **THEN** 返回 B 的最近实际状态与 C 的 observation_interrupted，只确认实际交付终态的完成通知，其余目标继续执行并保留完成通知责任。

#### Scenario: A result read reaches the model before its completion reminder
- **WHEN** get_subagent_result 交付含答案的 Completed，且相应完成通知仍待交付或尚未接纳
- **THEN** 同一 Timeline 工具结果记录确认交付身份，已待发或迟到的回执均不会重复投递，冷恢复沿相同事实重建。再次读取仍返回原答案。答案不可用、非终态或观察失败不确认回执。

### Requirement: Persisted output reader panics are isolated to their observation
When the build enables panic unwinding, the subagent coordinator SHALL isolate an unwind from one persisted-output reader to that deduplicated read. Every query or inspection waiting on that read SHALL receive `Unavailable`; the reader's owned permit SHALL be released as its future unwinds; and the coordinator SHALL continue servicing unrelated requests. The panic boundary SHALL NOT include child lifecycle, validation, or other coordinator owners, and the failed read SHALL NOT be retried automatically.

#### Scenario: A persisted-output reader panics
- **WHEN** a query or inspection awaits persisted output and the reader future panics with unwinding enabled
- **THEN** all targets attached to that read receive `Unavailable`, a later request can use the released reader slot, and the coordinator remains available for unrelated lifecycle and observation messages.

#### Scenario: Build uses panic abort
- **WHEN** the selected build profile uses panic=abort
- **THEN** the existing process-abort policy remains authoritative; this observation boundary does not promise recovery from an abort.

### Requirement: Post-load child recovery only settles historical Workflow executions

A child reconciliation pass that runs after a Session actor starts SHALL NOT perform whole-session interrupted-work recovery on that actor. Its Workflow settlement authority SHALL be limited to the exact `(run_id, execution_epoch)` pairs captured from the validated cold-load Timeline before actor startup. The Timeline owner SHALL settle a requested execution only while that same epoch is still open, has no open subagent, and is not preserved by a runtime checkpoint. It SHALL leave the current Turn, Step, requests, tools, hooks, input reservations, skill loads and unrelated Workflow epochs unchanged. A resident reconnect SHALL grant no cold Workflow settlement authority. Settlement SHALL retain the existing durable acknowledgement boundary, interruption status and Workflow completion handoff semantics.

#### Scenario: A pending notification starts a turn during cold load

- **WHEN** the new actor starts a notification-drain Turn before post-load child reconciliation finishes
- **THEN** reconciliation leaves that Turn open, and the exact pending receipt can be durably consumed by its original Turn without an intervening recovery terminal

#### Scenario: A historical Workflow waits for its child

- **WHEN** a captured historical Workflow epoch still has an open subagent
- **THEN** Workflow settlement leaves it open until the child terminal has been confirmed through the existing canonical reconciliation path

#### Scenario: Historical child settlement completes while new work runs

- **WHEN** the last child of a captured historical Workflow epoch reaches a confirmed terminal while a new actor Turn or unrelated Workflow is active
- **THEN** settlement ends only that captured Workflow epoch as Interrupted with its completion handoff, preserving the new actor work

#### Scenario: A Workflow identity has advanced or already ended

- **WHEN** a requested Workflow is absent, already ended or closed, or its execution epoch differs from the captured epoch
- **THEN** settlement creates no terminal for that target and does not replace it with the current execution

#### Scenario: Repeated or checkpoint-owned recovery

- **WHEN** settlement is repeated, or the runtime checkpoint preserves the requested execution
- **THEN** it creates no duplicate terminal and does not consume checkpoint-owned execution rights

#### Scenario: A batch fails after one terminal was acknowledged

- **WHEN** an earlier target has been durably settled and a later target fails to persist
- **THEN** the acknowledged terminal remains canonical, the batch reports the failure without accepting an unconfirmed later terminal, and replaying the same targets from the durable prefix does not duplicate the settled execution

#### Scenario: A resident viewer reconnects

- **WHEN** an already resident Session is loaded for another view
- **THEN** child projection reconciliation does not acquire cold Workflow settlement authority or end resident work

### Requirement: Worktree deletion confines linked registration cleanup to its owner

Deleting a checkout SHALL NOT authorize recursive deletion of an arbitrary gitfile target. Fast worktree cleanup SHALL remove an external Git registration only after verifying its linked-registration location under the matching common Git directory and its backlink to that exact checkout. Unverified separate metadata and unrelated targets SHALL remain unchanged. Symbolic checkout pointers SHALL NOT grant deletion authority over their targets. Failure to complete a verified registration cleanup SHALL remain observable and SHALL NOT be reported as complete successful removal.

#### Scenario: Remove a linked worktree
- **WHEN** the public removal API receives a checkout with a valid linked registration and matching common-dir/backlink
- **THEN** it removes the checkout and its registration while retaining the common repository and sibling registrations.

#### Scenario: Gitfile names separate or unrelated metadata
- **WHEN** a checkout's editable gitfile points at separate Git metadata or an unrelated directory lacking matching linked-registration ownership
- **THEN** removal does not recursively delete that target; only the explicitly requested checkout can be removed.

#### Scenario: Relative registration references
- **WHEN** gitdir, commondir or the registration backlink uses a legal relative path
- **THEN** identity validation resolves each reference relative to its owning directory and applies the same deletion boundary.

#### Scenario: Registration cleanup cannot complete
- **WHEN** a verified registration cannot be removed after the checkout has been removed
- **THEN** the API reports incomplete removal and retains recoverable metadata rather than recording full success.

#### Scenario: Follow-up stale cleanup preserves rejected registration
- **WHEN** public checkout removal or linked rehydration is followed by path- or prefix-scoped stale cleanup and the candidate registration has a foreign commondir or otherwise unverified linked ownership
- **THEN** every cleanup entry applies the same registration ownership proof and preserves that candidate; a best-effort result cannot grant deletion authority withheld by the removal verifier.

#### Scenario: Retry a tracked linked cleanup after checkout removal
- **WHEN** a prior partial removal has left a tracked linked-worktree record while the checkout is missing
- **THEN** retry revalidates only that checkout's registration from the record's source repository and completes or confirms its absence before unregistering; unreadable or unverifiable recovery evidence remains an observable incomplete result.

### Requirement: Runtime planning context remains a request-only projection

The ChatState request builder SHALL accept host-owned runtime context separately from persistent retrieved memory. It SHALL include runtime context in the effective provider request, source projection and request-pressure accounting without appending a Messages event, Surface item or synthetic user-history row. Each request SHALL use only its current supplied planning context. Existing memory-reminder persistence, causal tool pairing and native continuation boundaries SHALL remain valid.

#### Scenario: Build with runtime planning context
- **WHEN** a request is assembled with runtime planning context
- **THEN** the provider request contains it and its input budget accounts for it, while Timeline messages, Surface identities and user-facing history remain unchanged by that context.

#### Scenario: Refresh or omit runtime context
- **WHEN** the next request supplies different runtime context or omits it
- **THEN** only that request's context is projected and no previous runtime-context item leaks from persistent memory.

#### Scenario: Actual retrieved memory accompanies runtime planning
- **WHEN** a request includes both a new retrieved-memory reminder and runtime planning context
- **THEN** memory follows its existing durable exactly-once behavior and planning stays request-only, with both included in complete input accounting.

### Requirement: Prompt usage freeze observes within its absolute deadline

Shell prompt-end usage freeze SHALL bound every Outstanding subagent-usage observation, including coordinator queueing and the one-shot ACK wait, by the freeze's single absolute deadline. A receiver that keeps the responder alive without replying SHALL NOT extend the freeze past that deadline; expiry SHALL follow the existing query-failure fail-closed semantics, marking the prompt report and both usage ledgers incomplete without terminating the child, recording zero usage or creating another ledger. Late usage folds SHALL keep settling on the session ledger through the existing attribution path. The turn-error usage fallback SHALL use the same bounded observation convention as cancellation: a short fixed window whose expiry maps to query failure. Zero remaining budget MAY consume an immediately ready observation or fail closed. Cancellation's own bounded query and the existing freeze outcomes (clean, background-only, sticky-only, foreground-live timeout) SHALL remain unchanged.

#### Scenario: ACK is held without replying

- **WHEN** the freeze sends an Outstanding query and the receiver keeps the respond_to channel alive without sending a reply
- **THEN** the freeze ends at its original deadline with the prompt report and both usage ledgers marked incomplete, and the child is neither terminated nor billed as zero.

#### Scenario: Late settlement after the deadline

- **WHEN** a foreground child's usage fold arrives after the freeze failed closed
- **THEN** the settlement still lands on the session ledger through the existing attribution path without duplicate billing.

#### Scenario: Error-path fallback query is bounded

- **WHEN** a turn fails and its completion error path queries outstanding usage while the receiver holds the responder without replying
- **THEN** the fallback ends within its short observation window and reports usage as possibly under-counting instead of blocking completion.

#### Scenario: Existing freeze outcomes unchanged

- **WHEN** the receiver answers promptly with an empty outstanding set, a background-only child, a sticky report-only state, or keeps a foreground child live until the deadline
- **THEN** the freeze retains the existing clean, background report-only, sticky report-only and fail-closed outcomes respectively.

### Requirement: Child terminal result is the last fact of its own session lifecycle

child 会话的 canonical `SubagentResult` SHALL 由该 child 自身的 SessionActor 提交：在已封闭新准入、foreground/控制/辅助工作退役、SessionEnd 生命周期（Hook 事实、memory/dream、Goal 结算与 checkpoint）与全部晚位正常 producer（含 memory summary 发送与 Hook UI 投影）完成、且所有仍可 append 的 owner 已排空之后，最终 persistence frontier 之前，作为该 child Timeline 的最后一条正常事实写入。runner SHALL 通过内部终态提交请求把完整事件（含 planning_summary 与 output artifact 引用）与绝对 deadline 交给 child actor，并只在 durable 完成后收到精确 `TimelineRangeRef`；失败 SHALL 返回 typed Timeline 写失败，不伪造成功。runner SHALL 保留 output artifact、最终 usage/outcome 与父链接责任；父 `Ended` 与 completion receipt SHALL 引用 ACK 返回的同一结果且各只提交一次。`Timeline` 对已记录 subagent result 的封闭保护 SHALL NOT 被放宽，SessionEnd SHALL NOT 被跳过或吞掉。

#### Scenario: Normal completion with a SessionEnd hook

- **WHEN** 配置了 SessionEnd Hook 的 child 正常完成执行且 runner 收到执行返回
- **THEN** child Timeline 中 SessionEnd Hook occurrence（Triggered 与其 Completed 聚合）恰好一次且位于 `SubagentResult` 之前，`SubagentResult` 恰好一次且是该 Timeline 最后一条事件，父 `Ended` 恰好一次并精确引用该结果。

#### Scenario: No SessionEnd handlers are configured

- **WHEN** child 未配置任何 SessionEnd handler
- **THEN** 空 plan 的 Hook 事实仍在 Result 之前记录，Result 仍为最后一条 canonical 事实；收尾不因 handlers 为空而被跳过、降级或改由 runner 直接写。

#### Scenario: SessionEnd lifecycle is not durable

- **WHEN** child 的 SessionEnd Hook 生命周期未达 durable（例如 Hook 事实写入失败）
- **THEN** child 不提交 Result，runner 不直接写 child Timeline，父不写 `Ended` 与 completion receipt，finalization 按原 identity 保持 pending；后续恢复只读取既有 Hook 事实，不重新执行 Hook 或 provider。

#### Scenario: Child actor is already retired

- **WHEN** 取消或早期错误路径已使 child actor 退役（命令通道关闭或已 latch 终止），runner 无法送达终态提交请求
- **THEN** runner 不等待已退出 actor 的 ACK、不直接写 child Result、不重放 Hook，结果按原 identity 保持 pending，由既有冷恢复（exact 身份、owner lease、`ensure_recovered_child_result`）补齐 Result；收尾 deadline 不因该等待续期。

#### Scenario: Result commit acknowledgement is lost or the deadline elapses

- **WHEN** 终态提交请求已送达但 durable ACK 丢失，或收尾预算 deadline 到期
- **THEN** 不二次提交 Result、不写父 `Ended` 与 receipt；恢复按原 identity 精确核对已写入事实，仅在证明未写入后 exact 重放一次，绝不追加第二份 Result 或第二份父终态。

#### Scenario: Committed result write fails

- **WHEN** child actor 侧 Result 写入返回 typed 失败（含 deadline、持久化失败或 append owner 未能在期限内排空）
- **THEN** ACK 携带该 typed 失败，runner 记录 ChildResult 阶段失败并保持 finalization pending，不把失败伪装成成功或取消；普通 shutdown 的最终 frontier 扣留行为保持。

#### Scenario: Cancelled child still ends through its own actor

- **WHEN** child 的执行被取消但其 SessionActor 仍存活
- **THEN** 取消结果的提交沿用同一终态顺序（SessionEnd 生命周期在前、取消 `SubagentResult` 为最后事实），父 `Ended` 引用同一取消结果；runner 的普通取消与子任务拆除行为不变。

#### Scenario: Ordinary shutdown without a terminal commit is unchanged

- **WHEN** 未携带终态提交的普通 `Shutdown` 触发（非 subagent 会话、早期失败路径或显式关闭）
- **THEN** 其 SessionEnd 生命周期、最终 persistence frontier 与既有行为完全一致，不产生 Result 提交或 ACK。

证据与实施入口：`crates/codegen/shell/src/agent/subagent/handle_request.rs`（runner 终态交接）、`crates/codegen/shell/src/agent/subagent/mod.rs::record_child_result_before`（事件准备与交接）、`crates/codegen/shell/src/session/commands.rs`（内部终态提交命令）、`crates/codegen/shell/src/session/actor/run_loop.rs::finish_graceful_shutdown`、`crates/codegen/shell/src/session/actor/teardown.rs::final_session_persistence_flush`（append owner 排空段）、`crates/codegen/chat-state/src/timeline.rs::validate_header`（封闭保护不放宽）；既有 `ensure_recovered_child_result` 冷恢复与 `test_session_end_hook_e2e` / subagent 隔离测试为对照证据。

### Requirement: Finalization readiness does not consume reconciliation attempts

Within an existing finalization period, the Coordinator SHALL observe host readiness before admitting a reconciliation attempt. Observations that the original output I/O or complete child actor/persistence incarnation still owns publication, or that no healthy effective parent writer is available, SHALL NOT consume the three-attempt budget. These observations SHALL NOT renew the period's original absolute deadline, acquire replacement writer authority or dispatch recovery mutations. Observing the existing incarnation MAY retain its existing request to stop the persistence rail after its actor exits; that retirement signal SHALL NOT grant recovery write authority. Once ready, reconciliation SHALL retain existing lease, identity, exact-ACK, retry and deadline checks. An admitted attempt still consumes its budget if a later race or operation fails. Read-only status/wait SHALL NOT open another period.

#### Scenario: Owner retires after several observations

- **WHEN** more than three readiness observations in one period find the old writer alive and the writer retires before that period's original deadline
- **THEN** no reconciliation was dispatched during those observations, an attempt can proceed after retirement, and the original deadline remains unchanged.

#### Scenario: Owner retires after the deadline

- **WHEN** readiness becomes true only after the original period deadline
- **THEN** no new reconciliation is dispatched until the existing explicit next-turn recovery period is admitted; ordinary observation does not reopen it.

#### Scenario: Admitted attempts fail

- **WHEN** the host is ready and three admitted reconciliation attempts fail
- **THEN** the same period dispatches no fourth attempt and preserves the pending child responsibility and unknown operations.

### Requirement: Executable resume hydrates committed working state

Working state SHALL bind the session, storage generation, branch, physical record frontier and domain event frontier to one durable publication. It SHALL restore the current model Surface with its original identities and revision, effective control and model selection, pending inputs, interactions, work, results, accounting, and exact next identities. Earlier facts consulted by live admission or recovery SHALL be available by exact indexed lookup. The previous complete working state and canonical facts SHALL suffice after an interrupted publication. Writer ownership and exact settlement requirements apply before execution release.

#### Scenario: A session is created and used without a graceful exit
- **WHEN** Grow creates a session and commits facts during normal operation
- **THEN** creation establishes the initial publication and ordinary writes incrementally persist the indexes and working-state effects. A process stopping without Ctrl+D leaves a complete publication and a replayable tail. Building the initial index for these sessions is not deferred until exit or resume.

#### Scenario: Normal exit with long closed history
- **WHEN** confirmed exit is requested with a valid resident owner
- **THEN** it settles current work, confirms the required writes and retires the writer without scanning or copying unrelated closed records.

#### Scenario: Cold execution after checkpoint
- **WHEN** a supported working state and committed tail exist
- **THEN** the writer validates and hydrates the state, applies the committed tail and resolves necessary execution dependencies without reading unrelated closed history.

#### Scenario: Crash during publication or tail write
- **WHEN** the process terminates before or after checkpoint publication or leaves a partial final record
- **THEN** recovery selects a complete publication and applies each complete later fact once, preserving original identities. Invalid required facts fail closed and partial records do not advance ownership.

#### Scenario: A large indexed session loses its writer at publication
- **WHEN** the process exits before or after manifest replacement for a journal above 515 MB
- **THEN** the selected publication and committed suffix retain exact execution and accounting authority, and opening the derived index does not require rebuilding its allocator or scanning the canonical prefix.

#### Scenario: Durable commits advance an indexed frontier
- **WHEN** an admitted writer extends the journal past a published working-state frontier
- **THEN** subsequent publication advances using only the committed suffix and its working-state effects. A reader holding the previous cut can continue to resolve its indexed facts, and no snapshot may refer to journal bytes that have yet to be made durable.

#### Scenario: Pre-existing journal lacks a checkpoint
- **WHEN** a session written before incremental publication has no usable working-state checkpoint
- **THEN** rebuilding verifies the canonical facts and preserves their identities. Rebuild can run before the session is opened, independently of presentation and unrelated sessions. A direct open with no verified execution state keeps admission closed until that state is ready. Rebuild timing is reported separately from normal first resume.

#### Scenario: A writer starts during background migration
- **WHEN** an interactive writer acquires ownership or changes the journal while background migration builds an unpublished generation
- **THEN** migration leaves the writer's journal and publication untouched. Migration publishes only under the same writer lease after verifying that its original cut is still current.

#### Scenario: Only closed history grows
- **WHEN** comparable sessions differ only in the volume of unrelated closed history
- **THEN** for sessions written with incremental publication, the first and subsequent cold resumes, recent and older page reads, and confirmed exit do not read, copy or replay work proportional to that volume. Acceptance uses sessions written through the normal commit path without pre-opening them to build an index.

#### Scenario: Closed tool identity remains available after eviction
- **WHEN** a Tool call closes and a later checkpoint evicts its historical lifecycle from the execution fold
- **THEN** a later duplicate start or PostToolUse Hook observes the same exact call identity and state as full replay, and a historical range can still retrieve the original facts. An incomplete or invalid lookup does not prove absence.

#### Scenario: Closed Turn and Step boundaries are archived
- **WHEN** a published prefix contains closed Turn and Step pairs unrelated to any current Surface activation, wait, or continuation
- **THEN** cold execution does not replay those boundaries. Their exact identities and original prompt coordinates remain queryable. A new admission rejects reuse, and a later Hook or input route can resolve an archived Turn at the required predecessor position.

#### Scenario: A session title has been revised
- **WHEN** a published cut contains multiple title revisions
- **THEN** execution recovery uses the latest revision and any required source evidence. Older revisions remain addressable at their original event coordinates. A later generated or fallback title still cannot override a user title.

#### Scenario: The startup ContextRebuild is in the unpublished tail
- **WHEN** the committed suffix contains the validated pre-turn context replacement
- **THEN** cold recovery applies it to the saved Surface and restores the new branch coordinate. History paging uses that branch for admitted responses and keeps independent inherited display records at their original positions.

#### Scenario: Model routing changed before a suspension
- **WHEN** a published cut covers multiple model transitions and a suspended owner refers to its checkpoint frontier
- **THEN** publication validates exact transition continuity. Cold execution uses the latest route and terminal sampling receipts, and suspended execution validates the route at its original frontier. Other route transitions remain addressable without replay during execution recovery.

#### Scenario: An auxiliary Sideband has settled
- **WHEN** a working publication verifies a terminal Sideband whose purpose has no later consumer of the original result, including side questions, recaps, permission or laziness judgments, memory processing, progress reports, and ContextRecall with a write-time seal bound to its exact ledger prefix
- **THEN** the next executable recovery omits its archived body and preserves its exact spawn identity. A started ledger without a terminal remains eligible for interruption recovery; a terminal ContextRecall without a valid seal stays in the executable fold for dense validation. Complete history validation can still verify every ledger against its canonical frozen branch.

#### Scenario: A closed Step has already consumed a Stop continuation
- **WHEN** a published cut contains an active Turn and an earlier closed Step consumed a response or a completed Stop decision
- **THEN** suspension and recovery use the same response-consumption and committed-continuation evidence as dense replay without retaining the closed Step solely to derive that progress.

#### Scenario: Compaction replaced historical message bodies
- **WHEN** an executable cut has been published after a compaction replacement
- **THEN** the restored Surface preserves the exact replacement, revision and item coordinates. An explicit rewind or historical response lookup reads the original canonical evidence and applies the existing branch selection rules.

#### Scenario: A branch has no executable publication after a transformation
- **WHEN** a rewind or image projection requires branch evidence that the published cut does not cover
- **THEN** recovery validates that evidence against the canonical journal before opening admission. A presentation marker cannot select an execution branch by itself. The supported-cut performance bound applies only when the cut covers the selected branch.

#### Scenario: A startup context rebuild preceded ordinary work
- **WHEN** the journal published a ContextRebuild before the first prompt on its current branch and has no rewind or image projection requiring different branch evidence
- **THEN** cold recovery restores the replacement Surface and its original source coordinates. Its branch boundary still invalidates stale history cursors and excludes earlier admissions from current branch projection. The existence of that startup rebuild does not force closed Tool or Turn facts back into cold recovery.

#### Scenario: A closed Request is consulted after checkpoint
- **WHEN** an original Request is covered by a working publication and a new fact refers to its identity, attempt, owner or provider terminal
- **THEN** the live validator resolves the original Request at the new fact's predecessor position and enforces the same ownership, attempt and retry rules as dense replay. Open Requests preserve their original start and may be settled in the suffix. Closed Request bodies do not contribute to cold replay work.

#### Scenario: Closed families grow while the working set stays fixed
- **WHEN** a series of sessions adds only already settled Request, Hook, Input, child delivery and usage facts, while the current Surface, active obligations and unpublished suffix are fixed
- **THEN** cold execution and confirmed exit visit only the live snapshot, its necessary exact references and the fixed suffix. Exact retry, previously committed results and historical usage remain recoverable by key or page. Settlement that still owes a result, notification or usage charge remains live.

#### Scenario: A completed Hook still owns a pending decision
- **WHEN** a publication covers a completed Hook whose result can still be consumed by input admission, Tool preparation or a suspended Turn
- **THEN** the checkpoint restores the exact causal decision at its original position. A fully settled Hook stays available by occurrence and run identity for exact validation and history, without entering cold execution replay.

#### Scenario: Published sampling audit is outside the working state
- **WHEN** the published frontier covers a sampling audit reference and its body is only used as historical evidence
- **THEN** indexed execution resume does not open the body. A full audit or transfer still verifies the referenced chunks and rejects missing or altered evidence.

#### Scenario: Closed tool history grows inside an active Turn
- **WHEN** sessions have the same open execution state but different amounts of completed Tool lifecycle history, including within an ongoing Turn
- **THEN** resume, the first subsequent operation and confirmed exit do not scan or copy the completed lifecycle prefix.

#### Scenario: An older consumed input was replaced by compaction
- **WHEN** the published cut covers a consumed input whose user item was replaced on the Surface
- **THEN** cold execution restores the remaining Surface without decoding the older input body. The original input and its ordered echo blocks remain available at their canonical identities and positions.

#### Scenario: Consumption and its echo straddle publication
- **WHEN** the writer published an echo before committing the consuming input fact, or a new writer recovers a suffix containing that consume
- **THEN** the proof still binds the exact ordered blocks to the canonical input. A provisional echo does not become visible before its consume; a failed proof cannot authorize a history row or release execution.

#### Scenario: A response candidate precedes the published cut
- **WHEN** a response in the unpublished suffix names a candidate anchor from the published prefix
- **THEN** recovery loads that exact anchor by Request and attempt, verifies the original physical position and preserves its display ordering. Unrelated historical candidates stay on disk.

#### Scenario: The local plan has many earlier revisions
- **WHEN** the working publication covers successive local Planning commits
- **THEN** cold recovery restores the latest validated plan and its original compare-and-swap coordinate. A suffix update must name that coordinate. Earlier revisions remain available for exact history reads.

#### Scenario: A settled Hook fired inside a closed boundary
- **WHEN** a Hook ran during a Turn or Step that subsequently closed, and its result no longer has a live owner
- **THEN** neither the Hook nor its closed boundaries enter the cold replay solely to revalidate their original causal relationship. The published Hook remains readable at the exact trigger and handler coordinates.

#### Scenario: Recovery observations supersede earlier snapshots
- **WHEN** a published prefix contains multiple valid analytics or announcement snapshots
- **THEN** cold recovery loads the latest snapshot of each family at its original coordinate. Earlier snapshots remain available to full readers and exact history queries.

#### Scenario: An interaction attempt closes before the working cut
- **WHEN** the prefix contains resolved interaction attempts and an optional open wait
- **THEN** only open attempts enter the execution fold. A repeated attempt identity is rejected from the index, and suffix resolution can still close its published open attempt. A suspended resolution preserves its Runtime wait under the existing release rule.

#### Scenario: A suspended Turn waits for an original child
- **WHEN** the execution owner settles an original child wait and the lifecycle root actor is available
- **THEN** it resolves only the named spawn and terminal from the root's current ownership and its published index. Child seed and result proof still bind to that spawn. Repeated wait observations do not copy the rest of the lifecycle root history.

#### Scenario: A child terminal points to a published result
- **WHEN** the parent terminal names an exact result covered by the child's published cut or its bounded tail
- **THEN** verification reads the original child Seed and Result by position, checks their record digests and verifies the same cross-ledger link and terminal fields as full replay. Full export and audit still validate all facts.

#### Scenario: A retired child needs an interruption result
- **WHEN** a recovery writer has acquired the child lease and needs to close its execution and settle usage before issuing an exact result
- **THEN** recovery uses the child's verified working publication and suffix. The result still counts the original Turn and Tool starts and uses the same cumulative usage and completeness as dense recovery. A retry preserves the canonical result and previously committed usage.

#### Scenario: The user opens a legacy session before maintenance migrates it
- **WHEN** no usable working-state publication exists for the selected journal
- **THEN** interactive recovery validates the original journal once to establish execution state. Building and syncing the derived generation runs independently of input readiness. A generation built while the session is active may publish only under the current writer epoch after checking the same journal prefix. It must not replace or overwrite a concurrent publication.

#### Scenario: Earlier Control revisions are superseded
- **WHEN** a published execution cut covers multiple Control revisions
- **THEN** the latest durable selection, effective and pending model context per layer, and highest durable terminal intent of each client remain recoverable. Cold recovery does not replay earlier Control transitions that no longer own those projections.

#### Scenario: A recap covered an earlier set of main turns
- **WHEN** a working publication covers recap display rows
- **THEN** the recap scheduler restores the last explicit frozen coverage without loading earlier recap bodies. A newer success in the suffix supersedes it. Unavailable or legacy recap rows do not erase known coverage. The historical rows remain pageable.

#### Scenario: Completed retry, compaction, and memory notices accumulate
- **WHEN** published history contains standalone terminal notices from retries, compaction, or memory processing
- **THEN** cold execution does not decode those notice bodies. Recent and older history pages can still return the original notice positions and identities, and complete history includes the original notices.

#### Scenario: Historical Goal display revisions accumulate
- **WHEN** a working publication covers multiple Goal display revisions
- **THEN** cold execution restores the canonical Goal from Control. Goal display revisions remain ordered and verifiable in history pages and complete reads. Old display revisions cannot replace the live Goal.

#### Scenario: Source inquiry audit leaves the cold execution fold
- **WHEN** a working publication covers outgoing coordination start or completion facts
- **THEN** the writer resolves the first durable request and terminal by inquiry identity and applies the same duplicate and conflict rules across the publication boundary. Explicit retries can still consult the original facts. Ordinary cold recovery does not decode the archived questions or results.

#### Scenario: Agent communication has been delivered
- **WHEN** the published cut covers agent message receipts and their settled inbox dispositions
- **THEN** cold execution hydrates only pending inbox entries and the current Surface. A retry or reply resolves the original receipt by sender and operation, preserving the source and payload match. The payload remains a retention root. Historical presentation reads the original receipt at the saved display anchor or, if no anchor has been published at the page cut, at its original domain position.

#### Scenario: A consultation terminal and its receipt cross publication
- **WHEN** an incoming consultation starts, ends, or durably injects its answer across a working-state cut
- **THEN** recovery retains exactly the unresolved notice or answer obligation. Before admitting a receipt it verifies the original local terminal, its InfoRequest result, and the exact quoted payload. Settled consultations remain available by sender and inquiry ID and the original display position. They do not reopen their InfoRequest ledger during cold execution.

#### Scenario: A presentation identity is retried after publication
- **WHEN** a committed presentation record is retried after its cut has been published or recovered
- **THEN** the writer validates the exact original payload by identity across all presentation families. It accepts an identical retry without appending a row and rejects conflicting content.

#### Scenario: The background image sweep encounters archived physical references
- **WHEN** an indexed writer reconciles image assets after recovery
- **THEN** the sweep obtains committed ownership from indexed image roots and the suffix, including images removed from the model Surface. It does not materialize the unrelated journal. An unavailable or corrupt ownership read cannot authorize deletion.

#### Scenario: A compaction closes with a sealed Sideband proof
- **WHEN** publication covers a compaction terminal and its linked Sideband result and replacement have been verified
- **THEN** the checkpoint keeps the resulting Surface and latest completed prompt coordinate. A later cold resume does not reopen that compaction's historical ledger. Open transactions and unresolved Sidebands remain available to recovery. Full history validation, recall and rewind continue to use the original facts.

#### Scenario: A consumed completion or task signal is outside the working set
- **WHEN** a cut covers the consumption, dismissal or supersession of a task or child receipt
- **THEN** the receipt and its disposition remain addressable by their original identities. Cold execution restores only the pending receipts and the model-facing Surface. A later receipt for an already delivered child or a closed task observes the same disposition as full replay.

#### Scenario: A background command settled in a prior runtime
- **WHEN** a published cut covers a background start and its durable Runtime settlement or ordinary completion
- **THEN** cold execution does not replay their historical bodies. A display page reads the matching source metadata and terminal at their original positions. Only unresolved starts are needed to reconcile the current task surface, including a start whose terminal is in the unpublished tail.

#### Scenario: Workflow execution epochs have settled before publication
- **WHEN** a publication covers closed Workflow runs or earlier epochs of a current run
- **THEN** execution restores the current open epochs with their original start coordinates. Lookup by run identity and predecessor verifies the original spawn and relevant epoch boundary. Restoring the bounded recent Workflow list visits candidates in descending spawn order, including older valid candidates when more recent sidecars are unavailable.

#### Scenario: A Workflow or Plan handoff was acknowledged
- **WHEN** the journal publishes a handoff receipt and its consumption or dismissal
- **THEN** the inbox does not replay the settled receipt on cold recovery. Exact identity and disposition remain available to retries and restoration. Workflow projection revisions remain available at their original history positions.

#### Scenario: Delivery of an AgentMessage batch has committed
- **WHEN** the published cut covers the consumption of a typed AgentMessage batch
- **THEN** the working Surface preserves any still-visible messages and the inbox observes the original disposition. A query for a consumed message resolves its original batch by identity. Historical batches do not require their closed Turn to be replayed.

#### Scenario: The current Surface contains a SkillLoad
- **WHEN** the primary request or recovery materializes a published Surface containing a SkillLoad
- **THEN** it preserves the exact unconsumed SkillLoad identities and applies later response admissions and Surface changes to that decision. An original model-origin SkillLoad still requires exactly one matching call from an admitted response.

### Requirement: Working publications cover rewind and image projection

A working publication SHALL bind the selected transformed Surface, item identities and revision to the canonical transformation and published journal frontier. It SHALL preserve exact execution identity, pending ownership, and branch-selected prompt coordinates while leaving closed facts available by original identity. Image-projection source, description proof and redaction relationships SHALL remain canonically verifiable.

#### Scenario: A rewind selected earlier history
- **WHEN** an acknowledged rewind is covered by the working publication
- **THEN** cold recovery restores the selected Surface and branch-local prompt admissions. Discarded facts retain their physical identities and cannot occupy the next branch-local prompt coordinate. Subsequent explicit rewind and exact audit can read original evidence.

#### Scenario: An image projection is covered by publication
- **WHEN** the committed projection is covered by the working publication
- **THEN** cold recovery restores the validated Surface including causal item identities and all image, carrier, call and compaction redactions. Original image and Sideband evidence remain available for exact audit. Closed unrelated facts do not enter working recovery.

#### Scenario: A process stops around branch publication
- **WHEN** the writer stops before or after manifest publication or before a rewind display marker finishes
- **THEN** recovery resolves the committed canonical result once and preserves original identities. An unproven or partial publication cannot open admission. A subsequent reopen uses the repaired published cut without rescanning the branch prefix.

#### Scenario: Unrelated closed history grows
- **WHEN** sessions with a published transformed branch have the same working state and unpublished suffix and differ only by unrelated closed history
- **THEN** cold recovery, the first ordinary operation and confirmed exit do not read or replay work proportional to that history.

### Requirement: Suspended logical turns restore their accounting attribution

原逻辑 Turn 的已确认用量 SHALL 跨会话挂起与冷恢复保留。恢复同一 Turn 时，其结果用量 SHALL 包含挂起前后按原归属计入的主 attempt、辅助 attempt 及子 Agent 结算，且每份事实至多计入一次。Session-only 迟到消费 SHALL 保持原归属，不得因恢复时存在活动 prompt 而改记到该 Turn。用量恢复 SHALL 复用已验证执行投影与后缀结算，不以加载展示历史为前提。

#### Scenario: One logical turn spans two incarnations
- **WHEN** 同一 Turn 挂起前已确认 100 token，恢复后再确认 50 token，然后完成
- **THEN** 该 Turn 的结果为 150 token，lifetime 只累计这两份事实一次；两个 incarnation segment 保留各自结算边界。

#### Scenario: Restore finishes without another model request
- **WHEN** 同一 Turn 挂起前已有主模型、辅助或子 Agent 用量，恢复后直接完成而无新模型调用
- **THEN** 最终结果仍保留该 Turn 原已确认用量，不返回空账单或精确零。

#### Scenario: A child bill has only session ownership
- **WHEN** 子 Agent 账单的持久归属明确为 session-only
- **THEN** 恢复后它仍只进入原 session 账本，不根据最近 prompt 推断新的 Turn 归属。

#### Scenario: Rewind reuses a prompt position or client prompt id
- **WHEN** rewind 后新 Turn 复用旧 prompt_index 或客户端 prompt_id，旧 attempt 或 child 迟到结算
- **THEN** 按原稳定 Turn 身份保留归属，旧消费不进入新 Turn；相同结算键改换 Turn owner 视为冲突，不能覆盖原事实。

#### Scenario: A historical attribution cannot be proven
- **WHEN** 既有记录不足以证明某份已知 lifetime 消费属于恢复中的 Turn
- **THEN** 保留 lifetime 事实，Turn 结果明确不完整，不伪造归属、丢弃已知消费或从正文估计精确数。

证据入口：`crates/codegen/chat-state/src/actor/{state,mutations}.rs`、`session_runtime.rs`、working publication；`crates/codegen/shell/src/session/actor/turn/{admission,mod}.rs`。

### Requirement: Completed turn usage remains an observational result

逻辑 Turn 的完成用量 SHALL 随既有完成结果持久留存并可按原身份有界查询。它 SHALL 保留冻结时的完整性、各模型用量和缓存分类，不因后续展示页加载、resume 或 session-only 后台结算而改写。读取完成结果 SHALL NOT 重投 completion、结束 live Turn 或再次累计 token。

#### Scenario: A completed result is outside the initial page
- **WHEN** 历史完成结果不在最近页中，随后通过滚动或时间线加载到该结果
- **THEN** 显示原 Turn 的相同用量与完整性，无需先读取全部历史或重新运行计量。

#### Scenario: Background usage settles after result freeze
- **WHEN** 已冻结完成结果之后出现原本 session-only 的后台用量
- **THEN** lifetime 按原结算累计，已冻结 Turn 结果保持原值，不伪称此前已包含该消费。

证据入口：`crates/codegen/shell/src/session/history/grow_facts.rs::GrowHistoryFact::TurnCompleted`、`session/storage/jsonl/` 的完成历史索引与原 usage 结算路径。

### Requirement: Context recall verifies the frozen journal frontier on indexed reload
ContextRecall parent validation SHALL reconstruct the frozen branch at the request's canonical sequence frontier when validated diagnostics are omitted from an indexed parent.

#### Scenario: The journal reader omits diagnostics during index migration
- **WHEN** the reader has validated a parent journal through the frozen frontier and removes diagnostic observations from its in-memory branch
- **THEN** recall validates the same revision, live coordinates and unloaded transcript leaves as dense replay. Unavailable frontiers, invalid coordinates and mismatched manifests still fail validation.

### Requirement: Subagent resume source validation yields the Shell executor

Shell SHALL keep its command executor available while validating a delegated resume source in storage. The derived child SHALL await the complete source checks before admission.

#### Scenario: Resume reads a large source lineage
- **WHEN** a derived child requests a stored resume source whose validation takes time
- **THEN** independent executor work can proceed during the storage read, and the child still requires the matching parent Spawn and Ended, authorized identity, and verified child result link before launch.

### Requirement: Delegated resume uses targeted lifecycle proof and indexed source recovery
Shell SHALL resolve a resume_from source by searching the owning parent's committed lifecycle facts for the requested delegation newest-first. For an indexed lifecycle lookup, unrelated published parent history SHALL stay on disk. If the committed suffix needs execution state to validate and no matching resident writer cut is available, Shell SHALL validate it through ordinary working-state recovery before looking up the delegation. The source child SHALL use the same validated working cut and canonical references as ordinary indexed resume to recover its effective model, Surface, inherited presentation and required evidence. A missing usable publication SHALL preserve canonical recovery and all existing authorization and result-link checks.

#### Scenario: Several children resume under one long-lived parent
- **WHEN** requests identify different completed delegations in a published parent, including lifecycle records in the committed suffix
- **THEN** each request resolves its exact spawn and matching terminal, checks the requesting owner, and binds the child seed and result without materializing the full published parent conversation.

#### Scenario: Source child has extensive closed history
- **WHEN** a resumed child has a usable working publication and a validated suffix
- **THEN** the derived child receives the full eligible conversation and ordered inherited display, current model route and exact result proof, without replaying unrelated published execution history.

#### Scenario: Evidence is incomplete or invalid
- **WHEN** indexed recovery cannot establish a valid source cut or the parent and child facts disagree
- **THEN** the existing canonical recovery and rejection rules apply, preserving source identity, validation errors and the original session.

### Requirement: Ordinary persistence acknowledgements preserve the resident writer

An ordinary Timeline append without a caller deadline SHALL remain owned by the original writer while its persistence acknowledgement is outstanding. The writer SHALL serialize later facts behind it, accept a durable success exactly once, and admit subsequent facts on the same writer. A confirmed permanent error SHALL still close the affected writer. Retry dispatch following reported failures or a lost acknowledgement SHALL remain bounded.

#### Scenario: The Shell persistence queue stalls during a delegated resume
- **WHEN** an ordinary foreground write waits more than 30 seconds for a live acknowledgement while the persistence worker is delayed
- **THEN** the original writer retains the pending identity, sends no duplicate or subsequent record during the delay, then accepts a successful acknowledgement and continues at the next sequence without reloading the session.

#### Scenario: A bounded operation expires while waiting in the mailbox
- **WHEN** the operation deadline has already elapsed before its first append is submitted
- **THEN** the caller receives a deadline error, no storage request is submitted, and the same writer can use the next sequence for another operation.

#### Scenario: A bounded barrier has an unresolved write at its deadline
- **WHEN** an explicit barrier has submitted its write and the acknowledgement is still outstanding when its caller deadline expires
- **THEN** the caller receives a deadline error and the original pending identity remains available for reconciliation without admitting a competing write.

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

### Requirement: Shadow-git `/rewind` checkpoints capture file-edit and shell mutations
Grow SHALL record `/rewind` workspace checkpoints in a per-workspace bare shadow git repository at `$GROW_HOME/state/checkpoints/<ws-hash>.git` using a per-session `GIT_INDEX_FILE` (`$GROW_HOME/state/session-files/<sid>/checkpoint.index`) and refs `refs/grow/<sid>/<point_id>`, operating under single-writer-per-session semantics without modifying the user's `.git` repository.

#### Scenario: Shell and file-edit mutations revert accurately while preserving gitignored caches
- **WHEN** a session captures a checkpoint for safe point `sp1`, modifies existing files, creates new files via `bash` or file-edit tools, deletes an executable (`0o755`) script, and writes a gitignored build artifact, then rewinds to `sp1`
- **THEN** `/rewind` restores modified and deleted files with their exact original contents and executable permissions, removes newly created non-ignored files, leaves gitignored files and the user's `.git/` directory untouched, and reports the restored and removed paths.

#### Scenario: Adversarial symlink replacement fails safe without touching external target
- **WHEN** a regular file tracked at checkpoint `sp1` is replaced by a symlink pointing outside the workspace and the session rewinds to `sp1`
- **THEN** `/rewind` unlinks the symlink and restores the original regular file without modifying the external symlink target, and genuine symlinks captured in `sp1` are preserved as symlinks rather than dereferenced.

#### Scenario: Fork shares checkpoint history and session deletion prunes refs
- **WHEN** a session with checkpoints is forked into a child session (same workspace or worktree) and the parent session is later deleted
- **THEN** the child session retains rewind capability for inherited safe points under `refs/grow/<child_sid>/*`, and deleting a session prunes its `refs/grow/<sid>/*` namespace.

### Requirement: Engine metadata is the sole source of truth for Grow session metadata
Grow SHALL store session metadata (`cwd`, `title`, `manualTitle`, `worktreeBranch`, `worktreePath`, `forkedFrom`, `model`, `reasoningEffort`, `agentName`, `sandboxProfile`, `gitHead`, `behavior`, `permissionMode`, `lastPrompt`, bounded `goalState`) exclusively in Solaris `session:meta.metadata` via `CreateSessionOptions`, `ForkSessionOptions`, and `Session::update_metadata` (clamped within the 16 KiB UTF-8 limit), and SHALL NOT create or read a separate host `meta.json` file.

#### Scenario: Lock-free session listing, inspection, and offline rename
- **WHEN** Grow lists sessions, resolves a `/resume` title or saved sandbox profile, searches sessions, or exports/replays a trace
- **THEN** it reads session summaries and metadata lock-free via Solaris `list_session_summaries()`, `inspect_session().view()`, or `journal.jsonl` `session:meta.metadata` without opening a write lock or creating `meta.json`; renaming a session updates `session:meta.metadata` via `Session::update_metadata` (directly when open, or through a locked maintenance session when offline, surfacing `VolumeLocked` if held by another process).

#### Scenario: Forked worktree session preserves live root working directory
- **WHEN** a session is forked into a new worktree (`fork_session`)
- **THEN** the child session receives complete updated `session:meta.metadata` (including new `cwd` and worktree fields), and root `"main"` spawn resolution and root `Stop`/`Goal` hooks use the session's live `cwd` rather than stale inherited `conversation:main.metadata.cwd`.

### Requirement: Rewind honors requested scope and previews affected workspace files
`/rewind` preview SHALL compute and report the actual workspace files that would be modified or deleted for `All` and `FilesOnly` scopes (and an empty file list for `ConversationOnly`) without mutating disk. `/rewind` execution SHALL strictly honor `RewindScope`: `ConversationOnly` SHALL rewind only the Solaris conversation timeline while preserving workspace files on disk; `FilesOnly` SHALL rewind only workspace files via shadow-git checkpoints while preserving conversation history; `All` SHALL rewind both and invalidate stale recap epochs.

#### Scenario: Conversation-only rewind preserves workspace edits on disk
- **WHEN** a file was edited during a turn and the user confirms `/rewind` with `ConversationOnly`
- **THEN** preview reports zero affected files and execution rewinds conversation history while leaving the edited file on disk untouched

#### Scenario: Files-only rewind restores workspace files without truncating conversation
- **WHEN** a file was edited during a turn and the user confirms `/rewind` with `FilesOnly`
- **THEN** preview lists the modified file and execution restores the file from the shadow-git checkpoint while keeping all conversation turns intact

### Requirement: Resumed sessions preserve persisted permission mode and snapshot reasoning effort
Loading or resuming an existing session without an explicit permission-mode override MUST preserve the session's persisted `permission_mode` rather than overwriting it with the global config default, and snapshot hydration MUST apply the snapshot's `current_effort` to the active model state.

#### Scenario: Resuming an always-approve session under default ask config preserves always-approve
- **WHEN** a session saved with `permission_mode = always-approve` is resumed via `load_session` (or headless `--resume` without `--permission-mode`) while global config defaults to `ask`
- **THEN** the resumed session retains `permission_mode = always-approve` in both runtime gate state and persisted metadata

#### Scenario: Snapshot hydration preserves reasoning effort
- **WHEN** Pager applies a `SessionRuntimeSnapshot` whose `model_state.current_effort` is `Some(High)`
- **THEN** the agent view's `models.reasoning_effort` reflects `Some(High)` rather than resetting to `None`

### Requirement: Session deletion checks active turns before closing and reports exact invalidation
Deleting a session MUST NOT close a locally open session that is currently busy, and deletion failures MUST accurately report whether the local runtime handle was invalidated.

#### Scenario: Deleting a busy open session fails without closing it
- **WHEN** `Effect::DeleteSession` targets a locally open session with an active root turn
- **THEN** the runtime refuses deletion without closing the session and returns `DeleteSessionFailed` with `runtime_invalidated: Some(false)`

#### Scenario: Deleting a non-open or closed session reports exact invalidation on error
- **WHEN** `delete_session` fails on a session that was not open locally
- **THEN** `DeleteSessionFailed` reports `runtime_invalidated: Some(false)`, whereas a failure after closing a locally open idle session reports `runtime_invalidated: Some(true)`

### Requirement: Cold session resume heals stale conversation model bindings
When `grow-runtime` opens or reloads a session whose persisted non-closed conversations reference a `model` absent from the active `RuntimeConfig.models` catalog (such as a deleted, renamed, or legacy split-protocol model key) or an `effort` unsupported by the target model, `grow-runtime` SHALL configure Solaris `v0.20.0` `AgentServerOptions::with_binding_fallback(BindingFallbackPolicy::custom(...))` via `build_binding_fallback_policy` (resolving candidates strictly against `ctx.live_defaults` and profile `allowed_models`, stripping legacy `provider--variant/`, matching unique model slugs, preferring `cfg.subagent_model` for children and `cfg.default_model` / `profile.default_model` for `main`, preserving compatible `ctx.current_effort()` or explicitly clearing unsupported effort) and reconcile via `Session::rebind(None, None)` without creating temporary bridge surfaces or retaining dummy entries for `closed` child conversations. After rebinding, `grow-runtime` SHALL synchronize `main`'s authoritative `activeBinding.{model, effort}` into session state, metadata, and `ContextInfo`.

#### Scenario: Resuming a session whose main model key was renamed or removed heals and accepts prompts
- **WHEN** a persisted Schema v7 session has `conversation:main.activeBinding.model = "magpie--anthropic-messages/glm-5.4"` (or any model key absent from current `config.toml`) and is opened via `load_session` while `"magpie/glm-5.4"` is configured
- **THEN** `load_session` heals `conversation:main.activeBinding.model` to `"magpie/glm-5.4"` via `BindingFallbackPolicy::Custom` and `Session::rebind`, leaves `implementation.compatible == true`, populates `ContextInfo.total` from `"magpie/glm-5.4"`'s real `context_window` rather than the `200K` fallback, and subsequent `submit_prompt` calls succeed without `implementation-incompatible`.

#### Scenario: Resuming a session with a closed child referencing a removed model remains usable
- **WHEN** a persisted Schema v7 session contains a `closed` child conversation bound to a removed model key alongside `main`
- **THEN** `load_session` heals `main` (and any non-closed children) natively via `BindingFallbackPolicy::Custom`, leaves the `closed` child immutable without retaining dummy entries in the live provider surface, maintains `implementation.compatible == true`, and subsequent `submit_prompt` calls on `main` succeed.

### Requirement: Schema v7 usage-statistics@0.4.0 decoding and live main binding synchronization
`grow-runtime` SHALL decode Solaris `v0.20.0` `usage-statistics@0.4.0` payloads by reading `tokens[dimension]["observed"]` for `input`, `output`, `cacheWrite`, and `reasoning`, reading `cache.hitTokens` (falling back to `tokens.cacheRead.observed`) for `cached_read_tokens` so cache hits stay paired with `cache.eligibleInputTokens`, populating unknown-call counters from `cache.eligibleAttempts` (`attempts - eligibleAttempts`) and `tokens.cacheWrite.finalAttempts` (`attempts - finalAttempts`), and setting `PromptUsage.usage_is_incomplete` from `totals.incompleteAttempts > 0`. When Solaris emits a `conversation_binding` WatchStream event for `"main"` (or config hot-reload / rewind updates `"main"`'s binding), `grow-runtime` SHALL synchronize `current_model`, `current_effort`, persisted `GrowSessionMeta`, `ContextInfo`, and emit session-scoped live model/context update events so Pager chips stay synchronized across tabs. Opening a legacy pre-v7 session returning `session-schema-unsupported` SHALL report a clear diagnostic message indicating the unsupported schema version.

#### Scenario: Usage parser decodes structured v0.4.0 token metrics and incomplete-attempt status
- **WHEN** `parse_prompt_usage` or `parse_usage_response` parses a Solaris `v0.20.0` `Session::usage` payload containing object-typed `tokens.{input,output,cacheRead,cacheWrite,reasoning}.observed`, `cache.{eligibleAttempts,eligibleInputTokens,hitTokens}`, `tokens.cacheWrite.finalAttempts`, and `incompleteAttempts`
- **THEN** `PromptUsageModel` populates exact observed token counts (and falls back to `input + output` when `tokens.total` is `null`), pairs `cached_read_tokens` with `cache_read_known_input_tokens` via `cache.hitTokens` / `eligibleInputTokens`, derives unknown-call deltas from `attempts - eligibleAttempts` and `attempts - finalAttempts`, and sets `PromptUsage.usage_is_incomplete == (incompleteAttempts > 0)`.

#### Scenario: Main conversation binding fallback updates live runtime state and notifies clients
- **WHEN** Solaris emits a `conversation_binding` WatchStream event for `conversationId == "main"` with updated `model` and/or `effort` (including clearing `effort` to `null` or preserving compatible `effort` on model fallback)
- **THEN** `grow-runtime` updates `state.current_model`, `state.current_effort`, `state.meta`, and `ContextInfo` and broadcasts session-scoped `RuntimeEvent::ModelsUpdated` and `RuntimeEvent::ContextUpdated` so Pager updates the targeted tab's `current` model and `reasoning_effort` authoritatively without cross-contaminating peer tabs.

### Requirement: Canonical session metadata title resolution includes Goal objectives
`GrowSessionMeta::resolved_title(&self) -> Option<&str>` SHALL serve as the single authoritative title resolution rule across runtime snapshots, session listing, search, CLI `grow --resume` / `grow --continue`, and export projections, resolving in strict precedence: persisted `title` -> `goal_state.objective` -> `last_prompt`, ignoring empty/whitespace-only strings and the internal `"Untitled session"` placeholder while preserving raw borrowed string content. `GrowSessionMeta::display_title(&self)` SHALL delegate to `resolved_title().unwrap_or("New session")`, and `search_sessions_in` SHALL match `goal_state.objective` alongside `id`, usable `title`, and usable `last_prompt` in metadata search.

#### Scenario: Legacy Goal-only session on disk resolves its Goal objective across resume and snapshot
- **WHEN** an existing persisted session has `title = None`, `last_prompt = None`, and `goal_state = Some(GoalState { objective: "Implement OpenSpec tasks", .. })`
- **THEN** `GrowSessionMeta::resolved_title()` returns `Some("Implement OpenSpec tasks")`, `GrowSessionMeta::display_title()` returns `"Implement OpenSpec tasks"` instead of `"New session"`, `search_sessions_in` matches words in the objective without scanning `journal.jsonl`, `select_by_title` matches the session, and `build_runtime_snapshot` derives a single-line bounded title from the objective instead of `"Untitled session"`.

#### Scenario: Blank and Untitled session placeholders fall through to lower-precedence sources
- **WHEN** a `GrowSessionMeta` record has `title = Some("Untitled session")` or `title = Some("   ")` and a non-empty `goal_state` objective or `last_prompt`
- **THEN** `GrowSessionMeta::resolved_title()` skips the placeholder/blank value and returns the next usable source in precedence order (or `None` when none exists), and `search_sessions_in` does not false-match `"untitled"` against the placeholder.

### Requirement: Workspace checkpoints exclude Grow machine data
当工作区等于或包含 Grow 主目录时，快照捕获、预览及文件回退 SHALL 排除该主目录下的 state、cache、logs 和 bin 目录，并保留用户配置等工作区文件的回退能力。

实现入口见 `crates/grow-runtime/src/storage.rs` 的 `ShadowGitCheckpoints`。

#### Scenario: 从 Grow 主目录编辑配置
- **WHEN** 已获批准的编辑在 Grow 主目录捕获撤回快照
- **THEN** 快照可还原 config.toml，并跳过运行数据，包括快照仓库和会话索引。

#### Scenario: 旧快照包含运行数据
- **WHEN** 预览或还原的快照曾收录 Grow 的机器目录
- **THEN** 预览和还原均跳过这些目录，保留磁盘上的当前内容。

#### Scenario: 从托管工作树编辑项目
- **WHEN** 工作区是 Grow 的 state/worktrees 下的项目
- **THEN** 该项目的文件仍可捕获及回退。
