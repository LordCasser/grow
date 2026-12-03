## ADDED Requirements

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
