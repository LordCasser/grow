# client-surfaces Specification Delta

## ADDED Requirements

### Requirement: Failed tool calls are expandable to inspect the error reason
Every failed or cancelled tool call block rendered in the scrollback (`Read`, `Edit`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `Execute`, `UseTool`, `Other`, `Skill`) SHALL report `is_foldable() == true` when an error is recorded so the row displays a foldable indicator and double-clicking expands inline to display the wrapped error reason in error styling. Opening the detail viewer (`Enter`) on an error-only tool call block SHALL also render the error message rather than silently failing to open or displaying blank content. `grow-runtime` and `pager` SHALL preserve concrete tool failure reasons (extracting `/error/details/message` and unwrapping Solaris JSON error receipts `{"error":{"code":...,"message":...}}`) instead of discarding them for generic fallback labels.

#### Scenario: Double-clicking a failed Read or Search or ListDir or WebFetch tool call expands to show the failure reason
- **WHEN** a tool call (`read_file`, `list_dir`, `grep_search`, `web_fetch`, `search_tools`, `search_replace`, or `bash` with empty output) fails with a concrete error message (including a Solaris JSON error receipt)
- **THEN** the scrollback block carries the unwrapped failure reason, reports `is_foldable() == true`, renders wrapped error text when expanded via double-click or fold toggle, and displays the error in `BlockViewerPane` when opened
