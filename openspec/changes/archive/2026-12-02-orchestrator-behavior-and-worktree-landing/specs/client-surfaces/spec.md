## ADDED Requirements

### Requirement: Native Solaris `ask_user` schema and queued concurrent interactions
Pager SHALL parse Solaris's native `ask_user` payload (`question`, `options`, `multiSelect`), queue concurrent `AskUser` interactions instead of discarding or fabricating answers, register subagent metadata before rendering permission provenance, and display queue depth (`[1/N pending]`) when multiple approvals are queued.

#### Scenario: Concurrent ask_user and tool approvals preserve every interaction
- **WHEN** two interactions arrive concurrently from the root or child conversations
- **THEN** `AskUser` questions preserve all options and queue sequentially without synthetic cancellation answers, and `PermissionView` shows the pending queue count and accurate subagent label.
