## ADDED Requirements

### Requirement: Manual rewind targets the start of a selected user turn
Grow SHALL present each eligible main-conversation user turn with its own prompt preview and bind it to a stable preceding Solaris safe point. Execution SHALL check the selected branch head, restore the original prompt text and preserve workspace files. A control-only point or trailing post-turn boundary SHALL NOT appear as an additional prompt.

#### Scenario: Rewind an earlier prompt with a long body
- **WHEN** the session contains multiple completed user turns and the user chooses a prompt longer than its picker preview
- **THEN** the retained branch contains the preceding turns and the composer receives the selected full user text, without safety-point labels or preview truncation.

#### Scenario: Invalidated selection
- **WHEN** the selected branch advances or its target can no longer be resolved before execution
- **THEN** the runtime rejects the stale selection without switching branches or choosing another prompt.

#### Scenario: Cancel a turn before retrieving choices
- **WHEN** the user accepts the stop offer while opening a rewind interaction
- **THEN** the client awaits cancellation and settlement before reading rewind options, and reports any error with the draft recoverable.

#### Scenario: History cursor beyond the displayed window
- **WHEN** the chosen prompt is outside the currently loaded page or the conversation has been rewound before
- **THEN** the refreshed page and subsequent history requests reflect the retained branch, and stale pages cannot restore removed turns.
