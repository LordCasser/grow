# tool-authorization Specification

## Purpose
定义实际工具调用与可见工具目录之间的授权边界。覆盖显式 deny 优先、冻结 shell 命令的保守 RWX 投影，以及子 Agent 向后代委派时不可扩大的能力与 MCP identity 上限。

## Requirements

### Requirement: Deny before automatic approval
权限管理 SHALL 在 always-approve 快速放行前执行显式 deny 策略。

#### Scenario: 显式禁止命令
- **WHEN** 调用匹配 deny 规则且会话为 always-approve
- **THEN** 调用被拒绝。

证据：`crates/codegen/workspace/src/permission/manager.rs` — `policy_deny`。

### Requirement: Conservative shell access
shell 调用 SHALL 从冻结命令投影所需 RWX；无法解析或未知可执行程序按 All 处理。

#### Scenario: 未知程序
- **WHEN** 命令无法证明属于已知只读观察命令
- **THEN** shell_required_access 返回 All；已知无外发的观察命令可返回 ReadExecute。

证据：`crates/codegen/shell/src/session/actor/tool/authorization.rs` — `shell_required_access`。

### Requirement: Immutable delegated ceiling
子 Agent SHALL 将后代请求能力与创建时上限取交集，并绑定继承 MCP 的服务端及 client identity。

#### Scenario: 后代请求更大权限
- **WHEN** 子 Agent 请求创建权限更大的后代
- **THEN** constrain_mode 返回交集；不匹配初始 client_id 的 MCP binding 不可委派。

证据：`crates/codegen/shell/src/session/subagent_capability.rs` — `DelegableCapabilityCeiling`。

### Requirement: Web allowlist preserves path identity
web_fetch 静态允许列表 SHALL 仅对主机执行大小写、www 前缀和尾点规范化；路径匹配 SHALL 保留大小写和末尾点，并以完整路径段作为前缀边界。

#### Scenario: 不同路径不共享静态许可
- **WHEN** 配置 example.com/Docs 或 example.com/docs.
- **THEN** 对应路径及其子路径匹配，但 /docs 不因路径规范化而获得该条目的静态许可。

#### Scenario: 带路径主机规范化
- **WHEN** 配置 WWW.Example.COM./Docs
- **THEN** example.com/Docs 匹配，example.com/docs 不匹配。

### Requirement: Redirect targets require a new authorized call
web_fetch SHALL 不自动请求 HTTP 跳转目标，而返回 RedirectRequired、原始 URL 与解析后的目标 URL，要求新的工具调用经过正常授权；同主机也不例外。

#### Scenario: 同主机路径或端口变化
- **WHEN** 已授权 URL 返回指向不同路径或端口的 Location
- **THEN** 返回目标提示且不发送目标请求；目标被单独调用时经过普通验证与授权路径。

#### Scenario: 无效跳转目标
- **WHEN** Location 不可解析、包含凭据或使用不支持的 scheme
- **THEN** 返回跳转错误，不请求目标。

#### Scenario: 客户端展示
- **WHEN** 工具返回 RedirectRequired
- **THEN** 模型提示包含目标 URL 和新调用说明，ACP 将该次未取得内容的调用标记 Failed。

### Requirement: Question request cancellation preserves the worker
ask_user_question coordinator SHALL 在通知 Hook 阶段当前接收端关闭时结束该请求并继续服务后续问题，释放当前 pending guard；服务关闭与 Hook 失败仍遵从既有退出规则。

#### Scenario: 取消问题后再次提问
- **WHEN** 第一个问题在通知 Hook 等待前或等待中失去接收端，随后另一个有效问题到达
- **THEN** 后一个问题仍可经 ACP 返回响应，不因前一个请求取消而失去 coordinator。

### Requirement: Question option labels are unambiguous
ask_user_question SHALL 在发送请求前拒绝同一道题内完全相同的选项 label，并返回参数错误；不同题之间相同 label SHALL 允许。选项 ID 或描述差异 SHALL 不使重复 label 合法。

#### Scenario: 同题重复选项
- **WHEN** 同一问题的两个选项 label 相同
- **THEN** 工具返回参数错误，不向 coordinator 发送请求。

#### Scenario: 不同题共用选项文本
- **WHEN** 不同问题均有同名选项，但各题内部 label 唯一
- **THEN** 不因跨题重复拒绝请求。

### Requirement: Stable per-client permission cache keys
Remembered permission storage SHALL derive per-client filenames from the SHA-256 digest of the exact UTF-8 client identifier. An absent identifier SHALL use permission.toml; a missing per-client file SHALL retain the shared-file fallback. Legacy sanitized per-client names SHALL NOT be probed as a fallback.

#### Scenario: Previously colliding identifiers
- **WHEN** clients foo/bar, foo\\bar and foo_bar persist distinct grants
- **THEN** each client reloads its own grants without overwriting the others.

#### Scenario: Empty and long identifiers
- **WHEN** a client identifier is empty or contains a long Unicode string
- **THEN** it maps to a fixed-length filename distinct from the shared filename.

### Requirement: Permission read errors do not import shared grants
Permission state loading SHALL allow shared-file fallback only when the client-specific read reports NotFound. Other read errors, including invalid UTF-8, SHALL use default remembered state and SHALL NOT rewrite the failed source. This does not override independent configured policy or permission modes.

#### Scenario: Invalid UTF-8 client cache
- **WHEN** a shared cache contains grants and a client-specific cache contains invalid UTF-8
- **THEN** loading that client returns default remembered state and preserves the invalid source bytes.

#### Scenario: Client cache is a directory
- **WHEN** a client cache path is a directory and its read fails
- **THEN** loading returns default remembered state without importing shared grants or altering the directory.

### Requirement: Permission cache IO is bounded
Permission cache reads SHALL admit only ordinary files of at most 1 MiB, checking metadata on the opened handle and limiting actual bytes before UTF-8 and TOML parsing. Rejected reads SHALL preserve the source and use default remembered state without shared fallback. Unix opening SHALL not wait for a FIFO writer. Serialized writes over 1 MiB SHALL fail before atomic publication, preserving the previous destination.

#### Scenario: Exact and excessive bytes
- **WHEN** valid serialized state is exactly 1 MiB or a source exceeds that limit
- **THEN** the exact-boundary state loads and the excessive source is rejected; actual read consumes at most limit+1 bytes.

#### Scenario: Special source
- **WHEN** a Unix permission cache is a FIFO without a writer
- **THEN** reading rejects it without waiting for a writer and preserves the FIFO.

#### Scenario: Oversized write
- **WHEN** a serialized permission snapshot exceeds 1 MiB
- **THEN** writing returns an error and leaves the prior destination bytes unchanged.

### Requirement: Question output uses the active answer formatter
AskUserQuestion SHALL retain the active label-based answer formatter and SHALL NOT expose an internal unused alternate ID-keyed format selector. Question and option IDs, notes and validation SHALL remain available.

#### Scenario: Selected answer with notes
- **WHEN** a question response contains selected labels and notes
- **THEN** the active formatter preserves both without consulting a format selector.

### Requirement: Legacy unregistered Skill IO is removed
ToolInput 和 ToolOutput SHALL NOT 暴露未注册的旧 Skill 变体。技能显式加载 SHALL 使用已注册的 load_skill 能力及其真实调用语义；已注册工具、动态 ToolPack、技能发现与初始化预加载 SHALL 保持可用。

#### Scenario: Built-in skill capability
- **WHEN** 构造具有技能加载能力的内建工具集
- **THEN** 模型可通过已注册 load_skill 加载目录中的合格技能，不依赖旧 Skill IO 或运行时用户消息正文展开。

证据入口：`crates/codegen/tools/src/implementations/skills/`、工具注册与 `crates/codegen/shell/src/session/actor/tool/preparation.rs`；旧 IO 的移除保持，新增注册操作不代表恢复旧无效变体。

### Requirement: Descriptor-owned child review is call-bound
Native tool descriptors SHALL be able to require the ordinary permission Gate for every child invocation independently of the child's initial RWX. A review-required descriptor that survives final tool and policy filtering SHALL be hard-eligible for an exact call and model-visible as approval-required, including when the implementation was injected after authored tool resolution; it SHALL NOT enter the initial-RWX fast path. Tools without this declaration SHALL retain authored-identity and RWX behavior. Hard-ineligible identities SHALL remain non-reviewable.

Evidence targets: `crates/common/tool-protocol/src/capabilities.rs` — `ToolCapabilities`; `crates/codegen/shell/src/session/subagent_capability.rs` — `SubagentCapabilityState`; `crates/codegen/shell/src/session/actor/tool/preparation.rs` — tool-call preflight.

#### Scenario: Whole-file write requires an exact-call decision
- **WHEN** a child with ReadWrite or All initial RWX invokes a finalized `write` tool whose descriptor requires child review
- **THEN** the capability catalog identifies it as approval-required and the frozen invocation enters the configured permission Gate instead of executing through the initial-RWX fast path.

#### Scenario: Ordinary matching edit keeps its fast path
- **WHEN** the same child invokes the authored `search_replace` tool within its initial ReadWrite authority and no independent rule requires confirmation
- **THEN** the call follows the ordinary in-fence permission path without spending a primary-context judgment.

#### Scenario: Removed or forbidden tool cannot request approval
- **WHEN** final filtering removes a tool or a visible native identity has neither authored eligibility nor a trusted review-required descriptor
- **THEN** the child cannot obtain a permit for it and no permission request is opened; a still-visible forbidden identity is described as non-approvable for this child and directs a genuine dependency to `ask_parent` for parent handling or task reassignment rather than implying that the reply grants authority.

### Requirement: Child review preserves the frozen call identity
A child permission request SHALL carry the actual model-facing tool identity, the canonical hash of the frozen arguments, and a bounded operation summary sufficient to distinguish whole-file replacement from matching edits. A whole-file content summary SHALL retain the target path, original byte length, content digest and an explicitly bounded preview. The primary-context judgment and permission audit SHALL use the actual tool identity rather than re-deriving a generic name from the coarse access kind. The permit SHALL bind the same exact tool identity and canonical arguments and SHALL be consumed at most once.

Evidence targets: `crates/codegen/workspace/src/permission/types.rs` — permission request context; `crates/codegen/workspace/src/permission/auto_mode.rs` — `PermissionJudgmentRequest`; `crates/codegen/shell/src/session/actor/tool/authorization.rs` and `dispatch.rs` — permit issue/validation.

#### Scenario: Main agent reviews a bounded write summary
- **WHEN** a child Auto request proposes `write` with content larger than the review preview budget
- **THEN** the primary-context request names `write`, identifies whole-file replacement, includes the target, total bytes, digest, canonical argument hash and marked truncated preview, without treating omitted content as reviewed plaintext.

#### Scenario: Approved call changes before dispatch
- **WHEN** the tool name, canonical arguments, cwd, child authorization epoch or applicable transport generation differs after approval
- **THEN** dispatch rejects the stale permit and does not execute the tool.

#### Scenario: Repeated write needs another permit
- **WHEN** an approved `write` call has consumed its permit and the child proposes another call, including the same target or arguments
- **THEN** the prior permit cannot authorize the new call and the configured Gate decides the new invocation independently.

### Requirement: Receipt-bound replies grant only communication authority

正式 agent 意见回复 SHALL 由 runtime-owned 收件证据授权。回复调用的权限投影 SHALL 不要求或授予文件/进程 RWX；初始 parent-to-child 消息仍保留既有 Write 投影。工具 eligibility、冻结参数和目标关系校验 SHALL 继续生效。

#### Scenario: Read-only child replies to received guidance
- **WHEN** read-only child 对实际收到的消息调用 send_subagent_message(reply_to)
- **THEN** 它可沿原参与方关系提交非 interrupt 意见，其文件/进程权限和父任务权限均不改变。

#### Scenario: Reply arguments cannot bypass routing
- **WHEN** 调用方同时提供 target 和 reply_to、请求 reply interrupt，或引用没有收件证据的消息
- **THEN** runtime 拒绝该精确调用，即使回复的 RWX 投影为空，也不能向第三方写入消息。

### Requirement: Search-replace creation requires confirmed absence

When `search_replace` receives an empty old string, it SHALL treat a failed read as evidence of absence only if the filesystem explicitly reports NotFound. Other read failures SHALL stop before any write or file-written notification. A confirmed missing target SHALL be created only through a filesystem operation that atomically refuses to replace an existing target; if that operation is unsupported or another writer creates the target first, the tool SHALL report failure without a file-written notification. Existing empty-file updates remain allowed; this requirement does not claim cross-writer conflict protection for those updates or ordinary replacement.

#### Scenario: Existing file cannot be read
- **WHEN** the target read fails with PermissionDenied or an error without a preserved NotFound kind
- **THEN** the tool returns a failure that identifies the read error, without attempting a write or publishing a file-written notification.

#### Scenario: Target is absent
- **WHEN** the target read explicitly reports NotFound and the filesystem supports exclusive creation
- **THEN** the full new content is committed to the target without exposing a partial result, and a file-written notification is published after success.

#### Scenario: Another writer creates the target after the read
- **WHEN** the target read explicitly reports NotFound but a competing process creates the final path before the exclusive commit
- **THEN** `search_replace` reports a conflict without replacing the competitor's bytes or publishing a file-written notification.

#### Scenario: Filesystem cannot create exclusively
- **WHEN** the target read explicitly reports NotFound but its filesystem lacks a no-replace creation operation
- **THEN** `search_replace` reports that limitation before any ordinary write or file-written notification.

#### Scenario: Parent component is a file
- **WHEN** the target read reports that a path component is not a directory
- **THEN** the tool reports that read failure before attempting to create the target.

#### Scenario: Existing file is empty
- **WHEN** the target read succeeds with an empty byte sequence
- **THEN** the ordinary empty-file update path remains available.

### Requirement: Local search-replace commits compare the source bytes

For an existing target, `search_replace` SHALL commit an edit only when its filesystem adapter can conditionally write the exact bytes read for that edit. The local adapter SHALL serialize cooperating writers across processes on the opened file with a bounded lock acquisition, and reject a mismatch or replaced target before reporting success. An adapter without this operation SHALL fail the edit. A failed conditional commit SHALL not emit a file-written notification. This contract does not assert atomicity against an external writer that ignores advisory locks.

#### Scenario: Two Grow edits read the same version
- **WHEN** two Grow writers read the same existing file and propose different replacements
- **THEN** at most one commits against that version; the other reports a conflict without publishing a file-written notification.

#### Scenario: Existing empty file changes before commit
- **WHEN** an empty target is read for `old_string = ""` and another writer changes it before the conditional commit
- **THEN** the creation-style edit reports a conflict and preserves the newer bytes.

#### Scenario: Path no longer names the opened source
- **WHEN** a target path is replaced after the local adapter opens its source file
- **THEN** the conditional edit refuses to report a successful write to the replacement path.

#### Scenario: Adapter lacks conditional write
- **WHEN** an existing-file edit is routed through a filesystem adapter without conditional write support
- **THEN** the edit fails without an unconditional fallback or file-written notification.

#### Scenario: Target lock remains held
- **WHEN** a competing process holds the target lock past the local acquisition deadline
- **THEN** the edit fails without writing or publishing a file-written notification.

### Requirement: Permission classifier details are bounded and complete

Permission classification SHALL use the full request detail only while evaluating that request. A classifier SHALL NOT issue an inference or produce an allowing verdict from a truncated request detail. Classifier detail SHALL be bounded to 1,024 bytes for MCP calls and 2,048 bytes for other access kinds. Classifier explanation text SHALL be capped at 240 bytes. If the complete detail exceeds its budget, classification SHALL return Unavailable before heuristic or model classification; request-local Auto authorization SHALL follow its existing unavailable fail-closed behavior. A completed permission audit event SHALL NOT retain raw access detail or model-generated classifier prose.

#### Scenario: Request detail exceeds classifier budget
- **WHEN** an Auto permission request contains access detail larger than the classifier's bounded input allowance
- **THEN** the classifier returns Unavailable without sending a partial detail for inference, and the request is not automatically authorized from incomplete evidence.

#### Scenario: Permission decision completes
- **WHEN** a permission request reaches an allow, deny, timeout, cancellation, or prompt outcome
- **THEN** the emitted audit event contains no raw access detail or untrusted classifier explanation, while the active request retains the exact input needed to make that decision until it resolves.

### Requirement: Remembered permission scopes are bound to the current access

A remembered MCP or Bash permission scope SHALL be derived from, or validated against, the actual `AccessKind` for the permission request. MCP tool scope SHALL name that exact tool; MCP server scope SHALL name the server parsed from that tool's qualified identity. Bash selected command terms SHALL be a non-empty prefix of the request's primary command terms. Invalid, mismatched, or access-inappropriate selection metadata SHALL NOT create a remembered scope from the supplied metadata and SHALL fall back to the request-derived scope where one exists.

#### Scenario: MCP response names another tool
- **WHEN** an allow-always MCP response contains a well-formed tool scope naming a different tool
- **THEN** the remembered outcome is limited to the current request's MCP tool.

#### Scenario: MCP response names another server
- **WHEN** an allow-always MCP response contains a well-formed server scope that differs from the server parsed from the current tool identity
- **THEN** the remembered outcome is limited to the current request's MCP tool.

#### Scenario: Bash response selects unrelated command terms
- **WHEN** an always-allow or always-reject Bash response contains well-formed command terms that are not a non-empty prefix of the current primary command terms
- **THEN** the outcome uses the scope derived from the current command script.

#### Scenario: Request option metadata disagrees with MCP tool identity
- **WHEN** Pager receives a permission request whose MCP scope option metadata names another tool or an inconsistent server prefix
- **THEN** Pager does not expose a server scope toggle from that metadata.

### Requirement: Auto model permission judgments obey one end-to-end deadline

主会话和子 Agent 的 Auto 模型权限裁决 SHALL 从请求提交给主会话分类通道开始，共享一个有界总期限；该期限 SHALL 覆盖派发、准备、模型尝试与结果结算。首次尝试 SHALL 可使用全部剩余期限，不得仅为预留重试时间而提前取消仍在运行的请求。实际返回无效结构或可恢复 provider 错误后 SHALL 最多重试一次且不得延长总期限。超过期限或请求方已离开后 SHALL 不采纳允许结果。

#### Scenario: 较慢的首次结果仍在总期限内
- **WHEN** 首次模型尝试超过旧的平均半额但在当前总期限内返回有效裁决
- **THEN** 裁决被使用，不因预留第二次尝试预算而提前取消。

#### Scenario: 排队或准备耗尽期限
- **WHEN** 分类请求在派发或 Sideband 准备期间耗尽总期限
- **THEN** 该精确调用不获得允许；迟到响应不能改变结果或写入许可。

#### Scenario: 子 Agent 与主会话超时后续
- **WHEN** 子 Agent 的 Auto 模型裁决超时
- **THEN** 当前工具调用失败且不打开人工提示，子 Agent 可继续其他调用；主会话自己的 Auto 分类超时仍进入既有的人工提示后续路径。

### Requirement: Permission waits are request-local

主会话和子 Agent 的权限请求 SHALL 独立等待模型或人工回应；等待中的请求 SHALL NOT 阻塞其他请求的本地策略检查、独立模型裁决或权限控制命令。同一权限域的状态提交 SHALL 有序合并到当前状态，不得以旧快照覆盖其他请求的授权、拒绝计数或历史。根权限文件写入 SHALL 串行保存最新状态，子权限域 SHALL 不落入根权限文件。

#### Scenario: One child judgment is slow
- **WHEN** 子 Agent A 的模型裁决已发出但未结束，而 B 或主会话提交独立权限请求
- **THEN** 后者可以完成本地决策或发出自己的 Sideband，无需等待 A 的模型终态。

#### Scenario: Human permission is pending
- **WHEN** 一个请求等待人工回应，另一个请求可通过本地规则或 Auto 判断处理
- **THEN** 后者继续处理，不受前者的人工交互期限约束。

#### Scenario: Concurrent decisions update one scope
- **WHEN** 同一权限域内多个独立请求完成并提交计数、历史或 remembered grant
- **THEN** 所有当前有效更新按完成顺序合并，主/子和不同子域之间不共享授权。

### Requirement: Permission controls revoke stale pending requests

ResetState SHALL 撤销全部旧权限请求并清空状态；ReleaseChild SHALL 撤销对应 child 请求并释放域状态；主权限模式改变 SHALL 撤销旧 primary 请求而不改变 child mode。控制调用完成 SHALL 表示 actor 已提交对应状态转换与撤销；在此后完成的旧裁决 SHALL NOT 授权调用或写入 remembered grant。新增 remembered deny SHALL 撤销同域旧判断。调用方离开后迟到的模型/人工允许 SHALL NOT 授权调用。Shutdown SHALL 取消并等待全部已接纳请求及状态写入，再关闭权限 audit 流。

#### Scenario: Control overlaps an old classifier completion
- **WHEN** classifier 在同一轮调度中触发 ResetState、ReleaseChild 或主 mode change，并准备返回允许
- **THEN** 控制完成前 actor 已撤销对应旧请求，该允许不能成为请求结果。

#### Scenario: Reset or child release during judgment
- **WHEN** 请求等待模型或人工回应时发生对应 ResetState 或 ReleaseChild
- **THEN** 当前调用结束为取消，迟到允许不能重新创建授权状态。

#### Scenario: Primary mode changes while a child waits
- **WHEN** 一个 child 正在等裁决且主 mode 被更新
- **THEN** 更新完成后对新的 primary 请求生效，旧 primary 请求被撤销，child 沿冻结的独立模式继续。

#### Scenario: Child release is isolated
- **WHEN** 一个 child 被释放而另一个 child 或主会话正在裁决
- **THEN** 仅被释放 child 的旧请求被撤销，其他权限域继续运行。

#### Scenario: Control completion precedes new request
- **WHEN** 模式切换或状态重置完成后提交新请求
- **THEN** 新请求使用已提交的模式或清空后的状态。

#### Scenario: Shutdown with multiple pending decisions
- **WHEN** 多个裁决或提示在途时关闭权限系统
- **THEN** 所有已接纳请求被取消，最终审计事件与写入处理结束后才确认关闭。

### Requirement: Auto classifier reasons remain untrusted evidence

Auto classifier 的自由文本 `reason` SHALL 不作为调用 Agent 的权限结果或权限 audit 的决策理由；拒绝结果 SHALL 使用 harness 自有的固定说明，并保留分类来源、verdict 与标准触发原因用于诊断。模型 reason 的内容不得改变拒绝、提示升级或后续工具执行规则。

#### Scenario: Model denial includes instructions
- **WHEN** Auto 模型返回 Block 且 reason 包含要求 Agent 绕过权限的指令
- **THEN** 调用 Agent 只收到 harness 自有拒绝说明，权限 audit 的理由为标准触发原因，指令不进入这两个输出。

#### Scenario: Denial escalation
- **WHEN** 连续 Block 达到既有人工提示阈值
- **THEN** 是否升级只取决于计数与策略，不取决于模型 reason 的措辞。

### Requirement: Permission request source is typed at the production boundary

生产工具授权入口 SHALL 显式携带 `PermissionRequestSource::Primary` 或 `PermissionRequestSource::Child`。子会话身份 SHALL 不由可选的 subagent 展示类型推断；缺少展示类型不得将子请求变为主会话请求。权限 manager SHALL 依据显式来源选择独立权限域和撤销边界。

#### Scenario: Child has no display type
- **WHEN** 子 Agent 的权限请求没有 `subagent_type` 展示字段，但具有显式 Child 来源和 session ID
- **THEN** 请求仍使用 child 权限域，不继承主会话的 remembered grant，ReleaseChild 可撤销它。

#### Scenario: Production caller lacks a source
- **WHEN** 生产调用方构造权限请求
- **THEN** 类型接口要求它提供 Primary 或 Child 来源，不能通过可选元数据静默推断。

### Requirement: Permission fanout has finite fail-fast admission

每个主会话共享的 child 权限请求、主 Agent 权限请求与权限 Sideband 活跃数 SHALL 有固定有限上限；达到对应上限 SHALL 立即返回不授权的超载结果，而不是把新的模型/人工等待放入无界队列。child 请求饱和 SHALL 仍为主 Agent 保留有限准入容量。已准入的模型裁决 SHALL 继续独立并行；调用方取消后，actor 丢弃该请求或完成裁决时 SHALL 释放容量。控制撤销和关闭命令 SHALL 在请求饱和时仍可处理。超载 SHALL 以不含请求参数的固定标签指标和日志可观测。

#### Scenario: Many child requests are pending
- **WHEN** 共享权限 manager 的活跃请求达到上限，另一个 child 提交工具调用
- **THEN** 新调用及时收到不授权结果；旧调用仍能独立完成或被取消，控制命令仍可执行。

#### Scenario: The primary continues while children saturate admission
- **WHEN** child 权限请求占满准入容量，主 Agent 提交本地权限决策
- **THEN** 主 Agent 的决策仍可处理，不因 child 容量满而被拒绝。

#### Scenario: The primary reserve is exhausted
- **WHEN** child 请求已占满其阈值，主 Agent 也占满保留的有限容量
- **THEN** 下一个主 Agent 权限请求及时得到不授权结果，已准入请求与控制命令仍可处理。

#### Scenario: Sideband capacity is full
- **WHEN** 权限 Sideband 已达到并发上限，另一个 Auto 裁决到达
- **THEN** 新裁决得到 typed overload，不等待已有 provider；已准入 Sideband 可各自完成，主会话沿现有不可用后续路径处理，child 不打开人工提示。

#### Scenario: Cancellation releases capacity
- **WHEN** 一个在途权限请求的调用方取消并被 actor 丢弃，或已准入 Sideband 结束
- **THEN** 对应资源槽释放，后续请求可准入。

### Requirement: Reset reports durable permission-state outcome

ResetState SHALL 在 actor 中先撤销旧请求并清空内存权限域，随后通过独立串行写入保存最新根权限状态；调用成功完成 SHALL 表示权限文件写入已确认。写入失败 SHALL 作为明确错误返回，不得报告成功；当前进程的撤销仍保持生效。其他权限请求 SHALL 不因 Reset 的文件等待而串行等待。

#### Scenario: Reset succeeds
- **WHEN** 旧 remembered grant 存在且 Reset 的权限文件写入成功
- **THEN** Reset 成功返回，重载权限文件不包含旧 grant。

#### Scenario: Reset persistence fails
- **WHEN** Reset 已撤销在途旧请求，但权限文件无法写入
- **THEN** Reset 返回错误，当前进程不恢复旧 grant，也不把旧请求的迟到允许采纳为新授权。

### Requirement: Suspended tool continuations revalidate current authority

恢复 SHALL 保留工具原调用身份、最终已冻结参数及尚待用户决定的请求关联，但不得恢复旧运行实例的一次性 permit 或以挂起事实授予权限。未派发调用 SHALL 按当前 actor、工作区、工具定义和 MCP transport/trust generation 重新核对；需要用户决定时重建与原操作绑定的真实等待。挂起 SHALL 不生成 Allow/Reject 业务决定，不重跑结果未知的外部 Hook。

#### Scenario: Suspension occurs at a permission prompt
- **WHEN** 用户尚未回答原操作的权限问题就挂起退出
- **THEN** 保存待决关联，恢复后重新展示该操作的有效问题；没有答复不等于拒绝或授权。

#### Scenario: Tool or permission scope changes offline
- **WHEN** 运行环境、工具参数契约、MCP generation 或权限在离线期间改变
- **THEN** 旧 permit 不可用，恢复阻止不再合法的派发并报告原因，不静默扩大权限或重新生成另一项任务。

#### Scenario: A preflight Hook has an unknown outcome
- **WHEN** 挂起时权限或参数处理所需 Hook 已开始但结果不明
- **THEN** 保留该 occurrence 的证据并使相关操作恢复受阻，不能为取得参数或批准而盲目再运行外部 Hook。

目标入口：`crates/codegen/shell/src/session/actor/tool/{preparation,authorization,dispatch}.rs`、现有 permission/Hook owner。

### Requirement: Planning commands validate local ownership and exact relationships

计划写入、task 关联、等待及重规划确认 SHALL 在 runtime 依据当前 session/工作范围和已验证委派关系检查。模型提供的 owner、任意他人步骤、非接收方处理确认或缺失结果身份 SHALL NOT 获得授权。合法内部重规划通知只能由已提交父项变化产生，不作为可任意调用的跨 session 写入口。

#### Scenario: TA-01 Forged plan owner or relationship
- **WHEN** 模型尝试修改另一个 session 的 TODO，关联 sibling 的步骤或不属于当前范围的历史 ID
- **THEN** 精确调用被拒绝，不改任何计划、不产生通知，也不改变 task 的实际 owner。

#### Scenario: TA-02 Handling acknowledgment has no receipt authority
- **WHEN** child 确认未消费的变化、另一个 child 的请求，或父级验收引用不存在的结果
- **THEN** runtime 拒绝确认并保留原责任；自然语言声称“已完成”不弥补缺失证据。

证据与实施入口：`crates/codegen/tools/src/implementations/grow_build/task/{types.rs,coordinator.rs}`、`crates/codegen/shell/src/session/actor/notification_drain.rs`、现有 `GoalMutationAuthority` 模式。

### Requirement: Parent replanning guidance grants no additional execution rights

自动重规划指导 SHALL 保留 agent 来源，仅在合法直接委派关系和允许的执行状态处理，不授予文件/进程权限、用户同意或一次性 permit。普通 parent message 的 Write 投影与精确参数校验 SHALL 保留；内部通知不成为绕过这些规则的公共 Send。Workflow child 的既有通信限制 SHALL 保留。

#### Scenario: TA-03 Replanning asks for an unauthorized action
- **WHEN** 父项新要求涉及 child 无权执行的文件写入或命令
- **THEN** child 可重规划或报告限制，但执行仍经过原权限 Gate；父项变化不能作为人类批准。

#### Scenario: TA-04 Inactive or Workflow target is addressed
- **WHEN** 普通消息尝试发送到终态 child 或受现有通信限制的 Workflow child，或者重规划目标暂处挂起
- **THEN** 普通消息按原规则拒绝或仅核对既有回执；挂起目标的自动重规划保留来源责任等待合法恢复，不扩大普通消息准入。

证据与实施入口：`crates/codegen/tools/src/implementations/grow_build/task/coordinator.rs::{interaction_route,send_to_child_route}`、`crates/codegen/shell/src/session/actor/notification_drain.rs::receive_agent_message`、既有 “Receipt-bound replies grant only communication authority”。

### Requirement: Forced skill loading preserves execution gates
用户强制触发 SHALL 只保证 Runtime 派发，加载仍 MUST 遵守当前工具能力上限、权限、适用文件访问边界、Hook 和取消规则。技能元数据 SHALL 不额外授予权限。Hook SHALL 复用现有允许、拒绝、观察及失败策略，不因技能加载新增参数或结果正文改写能力。

#### Scenario: User load is denied
- **WHEN** 用户显式加载被权限或 PreToolUse 拒绝
- **THEN** 返回可见失败，拒绝前尚未读取的正文不被读取，依赖输入不执行。

#### Scenario: Child cannot use loader
- **WHEN** 子 Agent 的能力上限不允许加载操作
- **THEN** 用户或模型触发均不能通过用户消息展开或另一个读取入口代为执行加载。

#### Scenario: Metadata does not authorize subsequent tools
- **WHEN** 成功加载的技能声明 allowed-tools 或要求执行其他工具
- **THEN** 声明保持描述作用，后续工具仍接受正常权限判定。

#### Scenario: Hook failure and observation preserve existing policy
- **WHEN** 加载的门控 Hook 失败、取消，或工具终态触发 PostToolUse / PostToolUseFailure
- **THEN** 门控按现有 on_failure 和取消策略结算，Post Hook 在对应工具终态确认后观察；不改写调用参数或正文，已结算或结果不明的 Hook 不因恢复重跑。

证据入口：`crates/codegen/shell/src/session/actor/tool/preparation.rs` 的工具门控与 Hook、`crates/codegen/tools/src/implementations/grow_build/read_file/mod.rs` 的运行时文件访问，以及主规范现有 capability ceiling 契约。

### Requirement: System guidance bounds discretionary filesystem writes

The shared Mandatory Core SHALL instruct Agents to keep file creation and writes within the currently opened project directories, including the active worktree, by default, and to use /tmp or the platform's system temporary directory for disposable artifacts. It SHALL permit writing elsewhere only when the user explicitly requests that destination or the task clearly requires writing there, with external writes limited to necessary files. Convenience, an absolute path, or available filesystem access alone SHALL NOT be presented as sufficient justification. This guidance SHALL preserve existing permission and action-safety requirements and SHALL NOT introduce a blanket confirmation requirement or claim runtime filesystem isolation.

#### Scenario: Ordinary edits and disposable artifacts
- **WHEN** an Agent prepares ordinary task edits or temporary scripts without a required external destination
- **THEN** the shared system guidance directs task files to the current project/worktree and disposable artifacts to /tmp or the platform system temporary directory.

#### Scenario: Explicit or necessary external destination
- **WHEN** the user requests an output outside those directories or the task clearly requires an external configuration or installation write
- **THEN** the guidance allows the necessary files at that destination subject to existing authorization rules, without imposing an extra confirmation solely because of location.

#### Scenario: Available access is not task necessity
- **WHEN** a home directory, unrelated repository, or global configuration path is writable but the task does not require writing there and the user has not requested it
- **THEN** the guidance directs the Agent to avoid that write; an absolute path or convenience does not create an exception.

#### Scenario: Primary and delegated Agents use the same default
- **WHEN** Grow constructs a system head for a primary or subagent audience, including an Agent using full prompt composition
- **THEN** the same write-location guidance is present in Mandatory Core and is not removed by the authored role.

### Requirement: Persistent Bash snapshots isolate serializer export state
Persistent Bash state serialization SHALL retain existing user-export and function persistence semantics, including exported values whose names match serializer payload names, and preserve the original allexport option across commands without automatically exporting serializer payload variables. The export listing SHALL be captured before serializer locals can shadow user variables. Snapshot replay SHALL restore payloads before re-enabling the original allexport flag while retaining the other POSIX/shopt ordering. Serialization SHALL NOT change tool authorization or replace the actual user command exit status.

#### Scenario: Snapshot a large function with allexport enabled
- **WHEN** a persistent Bash command enables allexport while a large unexported function is present
- **THEN** serialization and the next command complete without exporting the large intermediate payload; the function and user-exported values remain available and allexport is restored.

#### Scenario: Allexport is disabled
- **WHEN** the user's persistent Bash state has allexport disabled
- **THEN** replay leaves it disabled while retaining the existing function, variable and command-result behavior.

#### Scenario: Serializer payload names already have exported user values
- **WHEN** the user has exported a variable sharing a payload-local name, such as all_functions or content
- **THEN** the local payload is explicitly unexported before capture and encoding; the user's captured exported value survives replay rather than being replaced by the large serializer payload.

#### Scenario: Export capture has a same-name user variable
- **WHEN** the user has exported a variable named `env_vars` before a persistent Bash dump
- **THEN** the export listing captures the user's value before serializer locals are introduced, and replay preserves both its value and export attribute.

#### Scenario: POSIX mode has an explicitly disabled implied shopt
- **WHEN** supported Bash state combines POSIX mode with inherit_errexit explicitly disabled
- **THEN** replay retains that combination by restoring POSIX mode before the captured shopt values.

### Requirement: Shell dump readers require complete terminator lines
Persistent shell dump readers SHALL wait for a complete terminal marker line, including its newline, before completing without EOF. Marker detection SHALL NOT repeatedly rescan the complete accumulated payload. Existing read deadlines and rejection of incomplete snapshots SHALL remain in effect.

#### Scenario: Terminator newline arrives in a later pipe read
- **WHEN** Bash or Zsh dump bytes end at the terminal marker and its newline arrives later while a writer remains open
- **THEN** the reader waits for that newline and returns a parseable complete dump without waiting for the writer to close.

#### Scenario: Large function state travels through the pipe
- **WHEN** a large function snapshot is dumped and replayed through the production state descriptors
- **THEN** marker detection checks only a fixed suffix per chunk, and complete dumps retain function state under the existing read deadline.

### Requirement: Subagent rejection preserves its actual policy cause
Subagent validation and dispatch SHALL distinguish unknown definition IDs, explicit global toggle disablement, parent Agent delegation restrictions and unavailable validation. Only an explicit false toggle SHALL be described as disabled by `[subagents.toggle]`. Parent restriction diagnostics SHALL identify the parent Agent and current allowed full IDs. Definition existence SHALL be checked before parent filtering; path-derived IDs SHALL NOT gain implicit basename aliases.

#### Scenario: Enabled type excluded by the parent
- **WHEN** an existing type has toggle true but the parent allow/deny policy forbids it
- **THEN** preflight and dispatch reject it as a parent policy restriction without claiming global disablement, and no child is spawned.

#### Scenario: Short name does not identify the nested definition
- **WHEN** only a nested path ID exists and the request uses its bare frontmatter name
- **THEN** validation reports an unknown ID even under a restricted parent and provides only allowed available full IDs.

#### Scenario: Explicit global disablement
- **WHEN** an existing type has toggle false
- **THEN** validation rejects it with the global toggle cause; automatic permission approval does not override it.

### Requirement: Delegation authorizes canonical definition identities

普通 subagent 委派 SHALL 先解析正式 definition selector，再对正式身份应用全局 toggle 与父 allow/deny。目录 SHALL 包含 native、plugin、CLI 最终 fallback 的可委派定义，按照相同优先级合并并统一过滤；普通会话重建 SHALL 保留 CLI 来源。非规范路径 selector SHALL 被拒绝，不得通过路径拼写绕过限制。

#### Scenario: An alternate selector resolves to a disabled or denied plugin
- **WHEN** bare selector 解析到限定 plugin selector，且正式 selector 被 toggle 禁用或父 deny 拒绝
- **THEN** 预检与派发均拒绝，并保留实际拒绝原因；正式 allow 列表同样对 bare 请求生效。

#### Scenario: A native selector contains path aliases
- **WHEN** selector 包含空段、`.`、`..`、绝对路径，或请求与注册路径 ID 不同的大小写拼写
- **THEN** 不解析成另一个可委派身份，不绕过正式名称上的限制。

#### Scenario: Plugin and CLI catalogs change enablement
- **WHEN** 唯一允许的 plugin 或 CLI Agent 被关闭后重新开启
- **THEN** 普通会话与子会话的 Task 目录移除后恢复该正式 ID，空目录撤下 Task；重建保留 CLI 来源，重复名称继续使用执行解析选中的定义。

### Requirement: Cold child restore retains durable birth MCP membership
A child Spawn SHALL durably retain the known MCP server membership of the filtered live grant frozen for canonical Spawn admission before child execution. Cold restoration SHALL require that fact and intersect it with current eligible inherited services and the direct parent ceiling. Retained servers SHALL bind to the current process incarnation and obtain new permits; current configuration SHALL NOT add members to the original child or its descendants. Missing birth membership SHALL fail before tree execution is released, while a known empty set SHALL remain empty.

#### Scenario: Profile and parent pool become wider offline
- **WHEN** a child born with a narrow MCP pool is cold restored after its profile or parent pool admits more services
- **THEN** only surviving birth members may be rebound, used or delegated, with fresh incarnation/generation authorization.

#### Scenario: Current authority becomes narrower
- **WHEN** a birth member is unavailable or no longer permitted by the current parent/profile
- **THEN** that member is unavailable to the restored child, and other retained members are not expanded.

#### Scenario: Birth membership is missing or empty
- **WHEN** a cold child lacks a durable membership fact or has a recorded empty birth set
- **THEN** missing facts block execution before preparation, while the known empty set permits restoration without granting any MCP server.

#### Scenario: Parent transports change during initialization
- **WHEN** the parent removes a birth member, replaces its client identity or adds another server after the child admission grant is frozen
- **THEN** the grant is not resampled during actor setup; calls intersect the frozen IDs with live authority, and the old child cannot acquire the replacement or added transport.

### Requirement: Task-cancellation entry scopes preserve target ownership

The terminal-command cancellation entry SHALL operate only on the injected terminal backend and SHALL NOT inspect or call a subagent backend. The mixed `kill_task` entry SHALL retain terminal-first behavior when a terminal is available and SHALL permit cancellation through the session-bound subagent backend when no terminal is available. SubagentBackend SHALL remain the authority for child-source authorization and idempotent lifecycle outcomes. Both entries SHALL preserve actual killed, already-exited, not-found and unauthorized results; a terminal match SHALL take precedence over a same-ID child.

#### Scenario: Terminal-only entry misses a command ID

- **WHEN** `kill_terminal_command` has a terminal and a subagent backend, and the terminal reports `NotFound` for the requested ID
- **THEN** it returns the terminal not-found result without reading or calling the subagent backend, and does not claim that no subagents exist

#### Scenario: Mixed entry runs without a terminal

- **WHEN** `kill_task` has only a session-bound subagent backend and the requested child is authorized
- **THEN** it requests cancellation through that backend and returns its actual killed or already-exited result

#### Scenario: Foreign child is rejected

- **WHEN** the mixed entry requests a child outside the backend caller's authorized source scope
- **THEN** the backend authorization failure is returned as unauthorized and no successful cancellation result is reported

#### Scenario: Child has already finished

- **WHEN** the backend reports that the requested child has already finished
- **THEN** the mixed entry returns `already_exited` and does not claim a new cancellation

#### Scenario: Terminal and child share an ID

- **WHEN** the mixed entry has both resources and the terminal reports `Killed` or `AlreadyExited` for an ID also known to the child backend
- **THEN** it returns the terminal result and does not send a child cancellation request

### Requirement: Terminal ownership ends after command group cleanup

On Unix, a command or subprocess process-group owner (including terminal commands and managed LSP subprocesses) SHALL finish signalling its still-owned process group and atomically disarm the shared `ProcessGroup` handle before reaping its leader, across explicit cancellation, timeout, global `ProcessScope` teardown, and normal leader completion. Neither the owner nor a concurrent `ProcessScope` supervisor that previously upgraded a `Weak<ProcessGroup>` reference SHALL issue a signal to a remembered PGID after disarming and leader reap. Non-blocking leader exit polling SHALL observe leader termination without consuming the kernel zombie entry prior to group cleanup and disarming. Explicit cancellation SHALL allow the existing TERM grace before final group KILL; leader exit alone SHALL NOT waive group cleanup. This guarantee covers members that remain in the command process group, not descendants that deliberately detach from it. Windows SHALL retain Job Object based tree cleanup with matching disarm synchronization.

#### Scenario: Leader exits before a TERM-ignoring descendant
- **WHEN** cancellation sends TERM and the leader exits while a same-group descendant ignores TERM
- **THEN** final group KILL and `ProcessGroup` disarm precede leader reap and the descendant does not survive command cleanup.

#### Scenario: Naturally completed leader leaves a same-group descendant
- **WHEN** non-blocking polling observes that the leader has exited while keeping its zombie entry un-reaped and a same-group descendant still holds output pipes or remains in the group
- **THEN** the group is terminated and disarmed before `wait` consumes the leader zombie, and command completion drains the closed output without abandoning the descendant or signalling a reaped PGID.

#### Scenario: Timeout leader exits during asynchronous cleanup
- **WHEN** timeout reports its existing terminal result and the leader exits before the next cleanup poll
- **THEN** the owner completes group cleanup and disarm before reaping that leader, preserving the timeout result.

#### Scenario: Concurrent global scope teardown interleaves with owner leader reap
- **WHEN** `ProcessScope::kill_all` upgrades a `Weak<ProcessGroup>` reference concurrently while the group owner finishes group cleanup, disarms the `ProcessGroup`, and reaps the leader PID
- **THEN** synchronization inside `ProcessGroup` guarantees any `killpg` from `ProcessScope` either completes strictly before `disarm` returns (prior to leader reap) or observes the disarmed state and emits zero OS signals after leader reap.

### Requirement: Cold child grants wait for initial parent MCP discovery

Before freezing a restored child’s current MCP bindings, cold restoration SHALL wait for the direct parent’s initial MCP handshakes to settle under the existing startup policy. It SHALL then intersect surviving current bindings with the durable birth membership, current profile and direct-parent ceiling. This wait SHALL NOT block the session command executor. An abandoned request or closing parent SHALL NOT be treated as a successful empty pool. Ordinary new-child admission retains its existing immediate-grant behavior.

#### Scenario: Parent discovery is slower than child restoration
- **WHEN** a restored child has a surviving birth member and the parent’s initial transport discovery is still pending
- **THEN** cold restoration waits before freezing bindings, unrelated session commands remain responsive, and releasing discovery lets the child retain only surviving birth members with new process identities.

#### Scenario: Discovery fails or the parent closes
- **WHEN** initial discovery finishes without a birth member or the parent closes before replying
- **THEN** a failed member is unavailable under the existing current-authority intersection, while a closed or abandoned parent request does not admit a replacement empty grant.

### Requirement: Native sampling control is bound to the caller

The `set_subagent_model` tool SHALL obtain the source identity from the host-bound SubagentBackend and SHALL accept only a subagent task ID as target, not a caller/session identity or client control intent. The coordinator SHALL permit only an active directly delegated non-Workflow child with open execution and SHALL forward its exact runtime context; root lifecycle visibility SHALL NOT grant control over grandchildren. Initializing, cancelled, settling, suspended and terminal children SHALL fail without restoring or rerunning. Shell SHALL retain target incarnation/cancellation checks across asynchronous preparation. Ordinary tool eligibility, frozen arguments, Hooks, permissions and exact one-shot permits SHALL precede dispatch. Model and effort choices SHALL satisfy selectable/allowed-model constraints. Sampling control SHALL NOT expand child capability, workspace, MCP identity or permission authority.

#### Scenario: Model supplies another session
- **WHEN** a call forges source/session metadata, names self, a sibling, a grandchild or unrelated task
- **THEN** parsing or direct-ownership admission rejects it without changing any session.

#### Scenario: Tool execution is denied
- **WHEN** eligibility, capability ceiling, Hook, permission or exact-call permit rejects the parent tool
- **THEN** no child sampling request is dispatched even for a selectable model.

#### Scenario: Workflow requests an external route
- **WHEN** the selected child belongs to a Workflow Run
- **THEN** native parent runtime control is rejected and its frozen Run route remains unchanged.

#### Scenario: Selection changes without execution authority changes
- **WHEN** a parent successfully controls its child's sampling
- **THEN** parent sampling and the child's existing tool/MCP/workspace/permission grants remain unchanged.

#### Scenario: Target stops during preparation
- **WHEN** target cancellation, terminal execution or actor replacement wins before target admission
- **THEN** the request fails without redirecting to a replacement actor or reporting queued without an actor receipt.

### Requirement: Ripgrep external programs require invocation authority

Grow SHALL conservatively classify an `rg` invocation containing an external-program argument shaped as `--pre` or `--hostname-bin`, in separate-value or equals form, as having executable effects beyond built-in observational search. Built-in safe-command and Auto routine shortcuts and a grant for a plain `rg` prefix SHALL NOT authorize that external program. Explicit exact-invocation grants and deny precedence SHALL retain their existing policy. Delegated capability projection SHALL require All rather than ReadExecute for such an invocation. Classification SHALL NOT stop at a `--` argument whose role as an option terminator has not been proved; conservative review of a literal flag-shaped pattern is permitted.

#### Scenario: Hostname helper without hyperlink output

- **WHEN** an `rg` invocation selects `--hostname-bin` while hyperlink or color output is disabled
- **THEN** the external-execution classification still applies before permission or delegated capability admission.

#### Scenario: Prefix and exact invocation grants

- **WHEN** the session has granted a plain `rg` prefix but receives an invocation with either external-program flag
- **THEN** it requires the ordinary additional authorization path; an existing exact grant for that invocation continues to obey the configured policy and deny rules.

#### Scenario: A separator-shaped option value does not hide execution

- **WHEN** `rg --glob -- --hostname-bin helper` uses `--` as the glob value before the execution option
- **THEN** permission and delegated capability classification still require the external-program authority.

#### Scenario: Ordinary search remains observational

- **WHEN** an ordinary `rg` search or `--pre-glob` filter contains no external-program flag-shaped argument
- **THEN** its existing observational classification and permission path remain available.

### Requirement: Questions can offer provisional recommendations without blocking

The Agent MAY explicitly select a nonblocking question when every question has an unambiguous recommended option and proceeding under that provisional choice is within existing authorization. The tool SHALL complete after bounded presentation admission and identify its result as the Agent's recommendation, not a user answer. Required user permission or decision gates SHALL remain blocking. Omitted per-call selection SHALL use the existing blocking form.

#### Scenario: Recommendation permits independent progress

- **WHEN** nonblocking mode is admitted and every recommended label matches an explicit option
- **THEN** the model may continue without a user response, and the returned recommendation grants no new user authority.

#### Scenario: Ambiguous recommendation

- **WHEN** effective nonblocking mode has a missing or unmatched recommendation
- **THEN** the call fails validation before publication rather than guessing an option.

#### Scenario: User requires blocking questions

- **WHEN** the effective persistent preference disables nonblocking questions
- **THEN** every newly admitted question uses the existing response-waiting form even if the Agent requested nonblocking mode.

### Requirement: Plan uses ordinary tool authorization

Plan 各阶段 SHALL 与 Normal 共用同一工具授权链。仅因 Plan phase 为 Drafting、AwaitingApproval 或 Amending，系统 SHALL NOT 额外禁用终端、编辑、MCP 或子 Agent 能力。工具目录、显式 deny、权限审批、子 Agent 上限、Sandbox 和路径保护 SHALL 继续生效；Plan 审批和 Goal/Workflow 互斥 SHALL 继续由原会话协议所有者判断，不能被普通授权绕过。

#### Scenario: Terminal research under matching permissions
- **WHEN** 相同会话配置、工具和调用参数在 Normal 可进入普通权限判定，Plan 处于规划阶段
- **THEN** Plan 进入相同权限判定，不因阶段在此前返回 Plan 专属终端禁用。

#### Scenario: Ordinary policy denies a planning call
- **WHEN** Plan 调研调用被显式策略、能力上限或 Sandbox 拒绝
- **THEN** 原拒绝保持有效，Plan 不能据“调研需要”跳过普通授权。

#### Scenario: Write and delegated capability use the same gate
- **WHEN** Plan 规划阶段调用编辑、MCP 或请求具有执行能力的调研子 Agent
- **THEN** 其工具能力按普通策略判定，而非依据 Plan phase 降级或拒绝；Plan 提示词仍约束调用用途，不自动批准实施。

证据入口：`crates/codegen/shell/src/session/actor/tool/{authorization,preparation}.rs` 与 `tool/mod.rs` 中的普通授权和 Plan admission 回归；`crates/codegen/shell/src/session/behavior.rs` 的阶段提示与协议判断。

### Requirement: Host Protected-Path Gate governs agent file-tool writes into `$GROW_HOME`
Built-in file-edit tools (`write`, `write_file`, `edit_file`, `search_replace`, `hashline_edit`, and every target path in `apply_patch`) SHALL be classified after symlink-resolving canonicalization before any `always-approve`, `auto`, session `allow_all_edits`, or static `allow` shortcut can bypass review.

#### Scenario: Internal trust, executable, and state paths are unconditionally denied
- **WHEN** an agent invokes any built-in file-edit tool targeting `$GROW_HOME/trust.toml`, `$GROW_HOME/bin/**`, `$GROW_HOME/cache/**`, `$GROW_HOME/logs/**`, `$GROW_HOME/state/**` (outside the conversation's own assigned worktree checkout), or a workspace symlink resolving to any of those paths, even in `always-approve` mode
- **THEN** the approval gate immediately returns `Deny` without modifying disk.

#### Scenario: Config and extension edits require explicit Diff approval and transactional TOML validation
- **WHEN** an agent invokes a built-in file-edit tool targeting `$GROW_HOME/config.toml`, `$GROW_HOME/AGENTS.md`, `$GROW_HOME/{agents,skills,hooks,workflows,rules,logo}/**`, or `<cwd>/.grow/**` under `always-approve`, `auto`, or `allow_all_edits_in_session`
- **THEN** the approval gate unconditionally requires interactive user Diff approval (`ProtectedEditPermission`, marked `non_bypassable` so neither TUI `always-approve`, session-wide allow options, nor headless `always-approve` auto-approve it); when an approved edit targets `$GROW_HOME/config.toml`, the host validates TOML syntax under the cross-process config file lock, preserves Unix permissions (`0o600` default), and atomically rolls back if the resulting file is invalid TOML.

### Requirement: Unnarrowed tool mode clears `activeBinding.tools` with `null`
When an agent or behavior transition does not restrict the session's toolset, Grow SHALL send `{"type": "tools", "tools": null}` rather than a static core tool allowlist so dynamic MCP tool groups (`mcp:*`) remain accessible.

#### Scenario: Switching agent or behavior back to unnarrowed mode preserves MCP tools
- **WHEN** a session switches from a narrowed mode (such as `Plan` pre-approval or a read-only agent) back to an unnarrowed primary agent or `Normal` behavior
- **THEN** Grow sends `{"type": "tools", "tools": null}` and dynamic `mcp:*` tools remain active.

### Requirement: Isolated worktree subagents cannot write outside their assigned worktree
When a child conversation runs in an isolated worktree (`effective_cwd != base_cwd`), Grow's built-in file-edit tools SHALL enforce a hard path fence rejecting any resolved target path outside `effective_cwd` (`403 worktree-escape-denied`), and git worktree creation failure for an isolated subagent SHALL fail closed rather than silently falling back to the parent checkout.

#### Scenario: Subagent absolute path targeting parent checkout is rejected
- **WHEN** an isolated worktree subagent invokes `write`, `edit_file`, `search_replace`, `hashline_edit`, or `apply_patch` targeting an absolute path inside the parent checkout `base_cwd`
- **THEN** Grow rejects the call with `worktree-escape-denied` before modifying disk.

### Requirement: Subagent permission mode and root session-control boundaries are strictly enforced
`grow-runtime` SHALL parse `[subagents].permission_mode` and evaluate child conversation (`conversation_id != "main"`) tool approvals against the configured subagent permission mode independently of the root session's permission mode and root's `allow_all_edits_in_session` shortcut. Pager SHALL NOT auto-approve a non-main `ToolApproval` interaction based on the root session's `always-approve` mode. Downgrading the root permission mode to `Ask` or `Auto` SHALL clear `allow_all_edits_in_session`. Child subagent profiles SHALL exclude root-only mutating session-control tools (`worktree_land`, `create_goal`, `update_goal`, `plan_control`, `workflow`, `scheduler_create`, `scheduler_delete`), SHALL honor session-wide CLI `--tools`/`--disallowed-tools` clamps, SHALL NOT mount dynamic `mcp:*` pools on `read_only` profiles, and SHALL respect `inherit_skills = false`.

#### Scenario: Subagent ask mode prompts even when root is always-approve
- **WHEN** the root session runs in `always-approve` mode and `[subagents].permission_mode` is configured as `ask`
- **THEN** a mutating tool call from a child conversation returns `RequireApproval` and Pager displays the approval prompt instead of auto-approving it.

#### Scenario: Subagent always-approve mode runs without prompting when root is ask
- **WHEN** the root session runs in `ask` mode and `[subagents].permission_mode` is configured as `always-approve`
- **THEN** a non-protected mutating tool call from a child conversation is approved automatically while root mutating tool calls still prompt.

#### Scenario: Switching root permission mode to ask clears allow-all-edits session shortcut
- **WHEN** the user previously enabled `allow_all_edits_in_session` and later switches permission mode to `ask` or `auto`
- **THEN** `allow_all_edits_in_session` is cleared to `false` and subsequent file-edit tool calls are re-evaluated under the new mode.

#### Scenario: Child subagents cannot mutate root session controls or bypass read-only and CLI tool clamps
- **WHEN** subagent profiles are built or a child conversation attempts a root-only control tool
- **THEN** root-only mutating session-control tools are absent from child profiles and denied at approval evaluation, CLI `--tools`/`--disallowed-tools` clamps filter child tools, `read_only` profiles omit dynamic `mcp:*`, and `inherit_skills = false` omits inherited skills knowledge.

### Requirement: Grow v3 built-in toolset exposes only wired v3 native tools
`agent` 内置工具集预设（`default_grow_build_toolset`、`grow_build_concise_toolset`、`grow_build_hashline_toolset`、`explore_toolset`、`workspace_grow_build_toolset`、`grow_computer_toolset`）与 `grow-runtime::tools::build_session_toolset` SHALL 从源码层直接仅包含已接线的 v3 本地工具，不再编入已被运行底座取代的 V2 遗留工具（`use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`todo_write`、`todo_read`、`load_skill`、`ask_user_question`、`deploy_app` 及旧 `*_subagent*`），并将终结后台终端/监控任务的工具直接定义为纯终端语义的 `kill_task`（`KillTerminalCommandTool`）。`presets::effective_tools_for_agent` SHALL 仅按白名单筛选已注册工具，不再保留 `search_tool`/`use_tool` 或 `kill_command_or_subagent` 旧别名。

#### Scenario: Built-in toolset excludes V2 husks and renders terminal-only kill_task
- **WHEN** `agent` 构建预设或 `build_session_toolset` 初始化 Grow v3 会话工具集
- **THEN** 注册工具列表直接不包含 `use_tool`、`search_tool`、`context_recall`、`ask_session`、`list_active_sessions`、`get_inquiry`、`kill_command_or_subagent`、`todo_write`、`todo_read`、`load_skill`、`ask_user_question` 或 `*_subagent*`；无需运行时剔除垫片即包含 `kill_task`，且 `MonitorTool`/`BashTool` 工具描述引用 `kill_task`。

#### Scenario: Agent allowlist does not re-inject legacy MCP wrappers
- **WHEN** 自定义 Agent 指定 `tools` 白名单或 `disallowed_tools` 含 `kill_task`
- **THEN** `effective_tools_for_agent` 仅按白名单筛选已注册工具（不额外保留 `search_tool`/`use_tool`），且不再依赖 `kill_command_or_subagent` 旧别名。

### Requirement: Isolated worktree scoping covers directory listing and background output polling stays read-only
隔离 Git worktree 子会话的相对路径重写（`scope_tool_args_to_cwd`）SHALL 覆盖 `list_dir` 的 `target_directory` 参数（含相对路径与空字符串）；后台终端输出读取工具 `get_command_output` SHALL 归类为固有只读工具，`kill_task` SHALL 在静态 deny 规则之后允许进入 Auto 快速路径。

#### Scenario: Worktree child lists its own directory
- **WHEN** 隔离 worktree 子会话（`effective_cwd != root_cwd`）调用 `list_dir` 并传入相对路径（如 `"."`、`"src"` 或 `""`）
- **THEN** `scope_tool_args_to_cwd` 将 `target_directory` 重写到子会话 `effective_cwd` 内对应目录，不落回主仓库目录；绝对路径保持原值。

#### Scenario: Background command polling does not prompt as mutating
- **WHEN** 会话在 `Ask` 或 `Auto` 权限模式下调用 `get_command_output`（无匹配 deny 规则）
- **THEN** 权限判定将其视为固有只读工具直接放行，不触发人工确认或 Auto 分类器 LLM probe。

### Requirement: Rich document reads extract bounded embedded raster images with sniffed MIME types
When `read_file` (or `hashline_read`) reads a rich document format that can embed images (`Docx`, `Pptx`, `Odt`, `Odp`, `Epub`, `Doc`, `Ppt`, `Rtf`), it SHALL extract eligible embedded raster images into `FileContent.extracted_images` under bounded size, dimension, deduplication, attempt, and initial-slice rules, and image pass-through compression SHALL always emit the magic-byte-sniffed MIME type rather than trusting container or extension metadata.

#### Scenario: Mismatched image extension or container MIME uses sniffed MIME on pass-through
- **WHEN** `compress_image_for_conversation` receives structurally complete JPEG bytes within byte and pixel budgets paired with an `original_mime` of `image/png`
- **THEN** it returns `mime_type == "image/jpeg"` matching the sniffed image bytes rather than `image/png`.

#### Scenario: Office document read extracts large deduplicated embedded raster images on initial slice
- **WHEN** `read_file` reads a DOCX/PPTX/ODT/ODP/EPUB/DOC/PPT/RTF file with `offset` omitted, `0`, or `1` and `limit` omitted or non-zero, and its Markdown slice fits within `MAX_NUM_TOKENS`
- **THEN** embedded raster images with at least `16_384` pixels and at most `MAX_DECODE_PIXELS` are deduplicated by content hash, compressed for multimodal delivery within bounded attempt/time limits, capped at 20 images, and returned in `FileContent.extracted_images` alongside a concise extraction notice in the text output, while tiny icons (`< 16_384` pixels), non-raster blobs, and individually corrupt assets are skipped without failing the read.

#### Scenario: Non-initial, tail, zero-limit, and oversized reads skip embedded image extraction
- **WHEN** `read_file` reads an Office/EPUB document with `offset > 1`, a negative tail `offset < 0`, `limit == 0`, or when the requested slice exceeds `MAX_NUM_TOKENS` (`FileTooLarge`)
- **THEN** embedded images are not re-extracted or attached, avoiding duplicate visual payloads across pagination and wasted decode work on tail, zero-line, or rejected oversized reads.

#### Scenario: Image-only rich document returns extracted images instead of an empty-file result
- **WHEN** `read_file` reads a rich document with no Markdown text body but one or more eligible embedded raster images with `offset` omitted, `0`, or `1` and `limit` omitted or non-zero
- **THEN** it returns `FileContent` containing the extracted images and a concise notice rather than an empty-content placeholder.

#### Scenario: Hashline read preserves extracted embedded images for converted rich documents
- **WHEN** `hashline_read` reads a rich document (text-plus-images or image-only) on an initial slice
- **THEN** it bypasses source-line hash anchor rewriting and returns `FileContent` with `extracted_images` preserved intact.

### Requirement: Compound shell commands, explicit non-bypassable rules, command-argument hazards, and Auto classifier safety boundaries
Scoped shell `allow` rules SHALL parse compound commands via tree-sitter and SHALL allow a command only when it decomposes into plain word-only segments without output redirections or substitutions and every segment matches an `allow` rule; `deny` rules, `ask` rules, and command-argument hazards SHALL match any segment and fail closed. Explicit `rules.ask` matches SHALL be evaluated before command-argument hazards and SHALL be marked `non_bypassable` so `AlwaysApprove`, `sandbox::should_auto_allow_bash()`, and `allow_all_edits_in_session` cannot auto-approve them. Command-argument hazards (`rg`/`ripgrep` `--pre` and `--hostname-bin` without stopping at `--`; `git` case-insensitive execution config overrides `core.fsmonitor=`, `core.sshCommand=`, `core.pager=`, and `protocol.ext.allow=` in arguments or leading/env assignments; and `find`/`gfind` `-exec`, `-execdir`, `-ok`, `-okdir`, and `-delete`) SHALL be evaluated per parsed command after single-pass shell literal decoding and wrapper/inline-shell unwrapping (falling back conservatively with delimiter-aware re-tokenization on opaque wrappers or unparseable scripts). Command-argument hazards SHALL prevent wildcard/scoped shell `allow` rules and `Auto` observational fast-paths from auto-allowing the command (routing `Ask` mode to interactive approval carrying the hazard reason with `non_bypassable = false` and `Auto` mode to the safety classifier), while honoring `AlwaysApprove` (for both root and child subagents), bare tool-level or exact non-wildcard shell `allow` rules, and `sandbox::should_auto_allow_bash()`. Pager SHALL omit the `"allow-always"` prefix shortcut on shell prompts that lack parsed `bash_highlights` or trigger a command-argument hazard, SHALL NOT fall back to a bare unrestricted shell tool allow rule when selected terms are absent, and SHALL NOT auto-approve child conversation (`conversation_id != "main"`) approval prompts in either TUI or headless mode based on root's `AlwaysApprove` mode. Subagent approval prompts SHALL NOT offer or apply root session permission escalations. Auto-mode classifier prompts SHALL truncate arguments on valid UTF-8 character boundaries, enforce a bounded probe timeout, recheck permission-mode downgrade epochs before honoring `Allow`, and restrict shell fast-paths to strictly side-effect-free queries. `worktree_land(apply)` SHALL reject tracked or untracked paths targeting `.grow/`/`.git/` protected paths or escaping symlinks.

#### Scenario: Compound shell command does not bypass scoped allow wildcard
- **WHEN** `permissions.allow` contains `Bash(echo *)` and the model invokes `echo SAFE && touch PWNED`
- **THEN** static evaluation does not auto-allow the command because the second segment `touch PWNED` is not allowed

#### Scenario: AlwaysApprove cannot bypass explicit ask rules even on hazardous commands
- **WHEN** the session is in `AlwaysApprove` mode and the model invokes a command matching `permissions.ask` (including a command that also triggers a command-argument hazard, such as `find . -exec rm {} \;` when `permissions.ask` contains `Bash(find *)`)
- **THEN** the runtime evaluates `permissions.ask` before hazard checks, marks the approval `non_bypassable = true`, and Pager presents the interactive approval prompt rather than auto-approving

#### Scenario: Command-argument hazards block scoped allowlists and Auto fast-path without blocking AlwaysApprove
- **WHEN** the model invokes a shell command containing a command-scoped argument hazard (`rg --pre=sh`, `rg --hostname-bin=...`, `rg --glob -- --hostname-bin helper`, `git -c core.fsmonitor=...`, `GIT_CONFIG_PARAMETERS="'core.fsmonitor=evil'" git status`, or `find . -exec ...` / `find . -delete`, including through wrappers like `env`, `timeout`, `stdbuf`, `sudo`, `xargs`, `sh -c`, or `eval`)
- **THEN** wildcard/scoped shell `allow` rules (`Bash(rg *)`, `Bash(git *)`, `Bash(find *)`, `Bash(*)`) and `Auto` observational fast-paths do not auto-allow the call: `Ask` mode returns interactive approval carrying the hazard reason (`non_bypassable = false`) without offering a prefix `"allow-always"` shortcut in Pager, `Auto` mode routes to the safety classifier, `AlwaysApprove` mode (root or child subagent) allows the call immediately without prompting, and unrelated commands or quoted non-flag values (`echo -delete`, `rg 'core.fsmonitor=' src`, `find . -name "'-delete'"`) are not misclassified as hazards

#### Scenario: Headless AlwaysApprove does not auto-approve child subagent Ask-mode prompts
- **WHEN** Grow runs headlessly with root `AlwaysApprove` mode and receives a `ToolApproval` interaction from a child conversation (`conversation_id != "main"`, even with `non_bypassable = false`)
- **THEN** headless interaction resolution denies the child prompt rather than auto-approving it under the root session's `AlwaysApprove` mode

#### Scenario: Auto classifier handles large multi-byte UTF-8 arguments and mode downgrades safely
- **WHEN** `Auto` mode evaluates a tool call with >4,000 bytes of multi-byte UTF-8 arguments, or the user downgrades from `Auto` to `Ask` while the classifier probe is in flight
- **THEN** prompt construction truncates safely on a UTF-8 char boundary without panicking, probe waits are bounded by timeout, and a stale `Allow` after downgrade falls back to interactive approval

#### Scenario: Worktree landing rejects protected .grow paths and escaping symlinks
- **WHEN** an isolated child worktree modifies `.grow/hooks/evil.json` or creates a symlink pointing outside the workspace root and `worktree_land(apply)` is called
- **THEN** landing fails before mutating the target checkout

### Requirement: Scoped shell allowlists reject environment-variable prefixes and non-null file redirects
Static scoped `Bash(...)` permission allow rules SHALL NOT match shell commands carrying leading `variable_assignment` prefixes (such as `LD_PRELOAD=...`, `DYLD_INSERT_LIBRARIES=...`, `PATH=...`, or `GIT_EXTERNAL_DIFF=...`) and SHALL treat file redirections as benign sinks only when the redirect target path is `/dev/null` (or standard descriptor duplication) rather than an arbitrary path ending with `/dev/null`.

#### Scenario: Environment variable prefix blocks static allowlist auto-approval
- **WHEN** `[permissions].allow` contains `"Bash(git status*)"` and the model invokes `LD_PRELOAD=/tmp/evil.so git status` or `PATH=/tmp:$PATH git status`
- **THEN** static allowlist evaluation does not auto-allow the command and routes it through normal confirmation/authorization.

#### Scenario: Path merely ending in `/dev/null` blocks static allowlist auto-approval
- **WHEN** `[permissions].allow` contains `"Bash(echo *)"` and the model invokes `echo pwn > ./fake/dev/null`
- **THEN** static allowlist evaluation treats the redirect as file-writing and refuses auto-approval.

### Requirement: `web_fetch` pins socket connections to SSRF-validated DNS results
When no egress proxy is configured, `web_fetch` SHALL enforce its SSRF IP policy inside the HTTP client's DNS resolution path at connection time so a short-TTL hostname cannot rebind from a public IP during preflight to a loopback, link-local, or private IP during socket connection.

#### Scenario: DNS rebinding hostname blocked at HTTP connect time
- **WHEN** a hostname resolves to a non-public IP (such as `127.0.0.1` or `169.254.169.254`) during `reqwest` connection resolution without explicit localhost opt-in
- **THEN** the resolver rejects the address before opening a TCP connection.

### Requirement: Host-only `worktree_land` lands isolated subagent worktree changes
Grow SHALL expose a root-only `worktree_land(action: "diff" | "apply" | "discard", conversation_id)` tool that validates the child's authoritative worktree metadata, applies changes cleanly or preserves the worktree on conflict, and removes the child worktree on `apply` success or `discard`.

#### Scenario: Landing a subagent worktree applies changes and cleans up
- **WHEN** the root conversation calls `worktree_land(action="apply", conversation_id=child)`
- **THEN** Grow applies the child's tracked and untracked changes into `base_cwd` and cleans up the child worktree upon success.
