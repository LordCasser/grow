## ADDED Requirements

### Requirement: Grow profiles enable Solaris automatic compaction with cache-preserving defaults
`grow-runtime` SHALL configure `ContextOptions { compaction: Some(CompactionOptions { .. }) }` on both the root (`grow`) profile and all synthesized subagent profiles during session creation and live surface reload, resolving any configured `models.compaction` override through `model_key_map` and leaving `tools_mode` at Solaris's cache-preserving default (`Inherit`).

#### Scenario: Root and subagent profiles carry Solaris automatic compaction configuration
- **WHEN** `grow-runtime` builds Solaris profiles for a session (with or without `models.compaction` configured)
- **THEN** the root `grow` profile and every subagent profile define `context.compaction = Some(...)` so Solaris enforces its background (0.75) and blocking (0.95) compaction watermarks automatically.
