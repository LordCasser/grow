## ADDED Requirements

### Requirement: Cancellation reconciles the editable prompt with the active conversation
Grow SHALL restore an eligible pristine prompt only after its cancellation and rewind are confirmed. Once text, reasoning or a tool has been emitted, cancellation SHALL keep the conversation visible. A stale terminal SHALL NOT end a replacement turn.

#### Scenario: Interrupt before the first output
- **WHEN** the user cancels an uncommitted current prompt before output with an empty composer and no queued drafts
- **THEN** a successful rewind restores it for editing, omits it from resumed history and sends exactly one copy on resubmission.

#### Scenario: Partial answer or newer input
- **WHEN** output has started, a newer draft exists or the original block has committed to native scrollback
- **THEN** cancellation retains the prompt and preceding answers and preserves the newer draft.

#### Scenario: Late cancellation or failed rewind
- **WHEN** a cancelled turn reports again after rewind, or the runtime rejects an outdated rewind
- **THEN** a late event cannot finalize the new turn and a rejected rewind never claims successful removal.

### Requirement: Discovery guidance uses the effective MCP directory
Grow SHALL guide model requests to use the published group identifier and avoid repetitive lookups when a server is missing.

#### Scenario: Server missing from the current catalog
- **WHEN** the requested server is absent from the effective catalog and a scoped lookup finds no tools
- **THEN** guidance asks the model to report the unavailable group and avoid repeating per-name queries against an unchanged catalog.

#### Scenario: Check several names on a large server
- **WHEN** a user wants to check several tool names from one catalog group
- **THEN** guidance asks the model to query the names together, compare the returned identities, and narrow a truncated page only for unresolved names. A presence check needs no separate selection.
