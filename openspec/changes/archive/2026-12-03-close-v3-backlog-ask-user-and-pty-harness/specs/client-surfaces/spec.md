## MODIFIED Requirements

### Requirement: Native Solaris `ask_user` schema and queued concurrent interactions
Pager SHALL parse Solaris's native `ask_user` payload (`question`, `options`, `multiSelect`), queue concurrent runtime `AskUser` interactions (`local_kind.is_none()`) sequentially without discarding, fabricating answers, or pushing a displacement notice, displace any open client-local question modal (`local_kind.is_some()`, such as `/fork`, `/new`, `/doctor` fix, `ProjectSelect`, or `AdvisoryReply`) while preserving its `stashed_prompt` and recording a lifecycle notice explaining why the local modal closed, register subagent metadata before rendering permission provenance, and display queue depth (`[1/N pending]`) when multiple approvals are queued.

#### Scenario: Concurrent ask_user and tool approvals preserve every interaction
- **WHEN** two runtime interactions arrive concurrently from the root or child conversations while the first runtime `AskUser` is active
- **THEN** the first runtime `AskUser` remains active, the second `AskUser` preserves all options and queues sequentially in `question_queue` without synthetic cancellation answers or a displacement notice, and `PermissionView` shows the pending queue count and accurate subagent label.

#### Scenario: Incoming runtime ask_user displaces an open local /fork modal
- **WHEN** a client-local `/fork` modal (`LocalQuestionKind::Fork`) is open and a runtime `InteractionPrompt::AskUser` arrives
- **THEN** Pager replaces the local modal with the runtime `AskUser` immediately, preserves the local modal's `stashed_prompt`, and appends a lifecycle `RenderBlock::Notice` stating `"/fork cancelled because another question opened."`.
