## ADDED Requirements

### Requirement: Untrusted project skills are excluded until trusted
Project-scoped skills under `<cwd>/.grow/skills/` SHALL NOT be loaded into session skill discovery or system prompts unless the project workspace is trusted (`is_folder_trusted(cwd)`).

#### Scenario: Untrusted workspace hides project skills until trust is granted
- **WHEN** a session opens in an untrusted workspace containing `<cwd>/.grow/skills/`
- **THEN** only user/global skills under `$GROW_HOME` are discovered; once the user grants project trust, live reconciliation immediately reloads and exposes the project's skills.
