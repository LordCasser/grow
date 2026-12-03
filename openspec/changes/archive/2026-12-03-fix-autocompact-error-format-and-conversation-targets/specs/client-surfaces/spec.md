## ADDED Requirements

### Requirement: Cross-conversation actions identify targets by conversation title and refresh live and on replay
All cross-conversation UI surfaces (`Send to conversation`, `Ask conversation`, `Consulted by`, `Cancel conversation`, `Worktree …`, `Waiting on …` for `conversation_observe`, and nested `Delegated from …` headers) SHALL display the target conversation's semantic title as the primary target label (falling back to `<short-role> (<short-id>)` when no title is available yet), rather than prefixing a long `namespace/role` string that truncates the title away. When a child conversation's title updates asynchronously via `SubagentUpdated` (e.g., sideband summarization) or when a historical transcript page is hydrated, Pager SHALL refresh matching cross-conversation tool rows in place with the resolved title.

#### Scenario: Sibling conversations of the same agent role display distinct titles on Send and Ask rows
- **WHEN** the parent invokes `conversation_send` or `conversation_ask` targeting two sibling `software-engineering/software-architect` conversations titled `核对 OpenSpec 规格和实现状态` and `核对 OpenSpec 优先级和实施边界`
- **THEN** the two scrollback rows display `Send to conversation → 核对 OpenSpec 规格和实现状态` and `Send to conversation → 核对 OpenSpec 优先级和实施边界` without losing the title to role-prefix truncation.

#### Scenario: Late-arriving sideband title updates already-rendered cross-conversation rows in place
- **WHEN** `Send to conversation` or `Ask conversation` renders before a child's sideband title completes and `SubagentUpdated` subsequently delivers the child's semantic title
- **THEN** Pager updates the existing scrollback row header in place to display the child's semantic title.

### Requirement: Turn failure notices avoid redundant code duplication and surface readable context
Pager SHALL format `RuntimeEvent::TurnFailed` without repeating `code` when `message` is empty or matches `code` (never rendering `[transport] transport`), mapping well-known Solaris error codes to concise readable descriptions and displaying structured error details when provided.

#### Scenario: Solaris transport failure renders readable explanation without duplicating code
- **WHEN** Solaris emits `turn_failed` with `code = "transport"` and `message = "transport"`
- **THEN** Pager renders a readable transport failure notice including `[transport]` without repeating `transport` verbatim as `[transport] transport`.
