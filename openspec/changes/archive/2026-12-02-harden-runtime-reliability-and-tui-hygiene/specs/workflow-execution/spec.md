## ADDED Requirements

### Requirement: Corrupt workflow journals fail closed instead of replaying side effects
When resuming or starting a workflow whose on-disk journal file exists but fails to parse or load, the workflow host MUST fail the run with an explicit corruption error rather than discarding the journal and re-executing committed steps.

#### Scenario: Corrupt journal file aborts workflow execution cleanly
- **WHEN** a workflow run opens an existing journal file containing malformed JSON lines
- **THEN** the workflow host reports a failed outcome naming the corrupt journal path and does not execute the workflow script
