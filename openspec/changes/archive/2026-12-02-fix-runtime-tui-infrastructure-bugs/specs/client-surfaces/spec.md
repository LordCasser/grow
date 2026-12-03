## ADDED Requirements

### Requirement: In-process runtime tool artifacts, prompt status, and structured tool outputs
The runtime SHALL create the per-session files directory before initializing `ResourcesPersistence` so terminal logs write inside the session directory rather than `/dev`. `Effect::QueryPromptStatus` SHALL query live in-process runtime turn state and return a stable `"in-process"` control epoch so long-running turns do not trigger false identity-mismatch warnings. Watch-projected tool events SHALL carry cached tool arguments and structured `ToolOutput` payloads for UI rendering without polluting LLM tool outputs or logging spurious diff deserialization warnings on plain-text strings.

#### Scenario: New session initializes terminal resource persistence in its own directory
- **WHEN** `build_session_toolset` runs for a fresh session whose `session_files_dir` does not yet exist
- **THEN** `session_files_dir` is created before `ResourcesPersistence::local` initializes and resource/terminal paths stay inside `session_files_dir`

#### Scenario: Watchdog queries prompt status during an active in-process turn
- **WHEN** Pager issues `Effect::QueryPromptStatus` against a resident in-process session
- **THEN** the response carries `observation_source = "runtime"`, a stable `response_control_epoch`, and the live `Running`/`Queued`/`Terminal`/`Absent` status from Solaris

#### Scenario: Edit tool completes and renders structured diff hunks cleanly
- **WHEN** an edit tool (`search_replace` or `write`) completes via `grow-runtime`
- **THEN** `RuntimeEvent::ToolCallState` supplies `raw_input` and structured `raw_output` so Pager extracts edit hunks without warning, and non-object `raw_output` values are ignored cleanly by `extract_edit_hunks`
