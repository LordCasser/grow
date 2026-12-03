## ADDED Requirements

### Requirement: Compaction honors configured model and sidebands enforce timeouts and durable recap watermarks
Manual compaction MUST forward configured `compaction_model` to Solaris, `/btw` and `/recap` sidebands MUST enforce wall-clock timeouts, and the recap turn watermark MUST persist across session resumes.

#### Scenario: Compaction forwards mapped compaction_model
- **WHEN** `compaction_model` is configured and mapped in the session's model catalog
- **THEN** `compact_session_for` passes that mapped model ID in `CompactOptions.model`

#### Scenario: Recap watermark survives cold session resume
- **WHEN** a session commits a recap at turn 4, closes, and is reopened via `load_session`
- **THEN** `meta.last_recap_main_turn` restores as 4 so automatic away-recap does not duplicate the same turn
