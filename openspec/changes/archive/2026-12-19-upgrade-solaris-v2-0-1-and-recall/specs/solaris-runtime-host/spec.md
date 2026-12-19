## MODIFIED Requirements

### Requirement: Display-only cancelled-turn partial output replay

`grow-runtime` SHALL upgrade to `solaris-agent` `>= 2.0.1` (Schema v8, with explicit POSIX `VolumeLock` unlock before file-descriptor close) and project persisted `TurnRecord.partialOutput` (`TurnPartialOutput` anchored by `afterMessageIndex`) during both live `Session` history pagination (`read_messages_page`) and lock-free `SessionInspector` transcript inspection (`inspect_session_transcript_via_server`), interleaving cancelled partial `reasoning` and `text` blocks at their exact causal position without writing synthetic `StoredMessage` records or polluting future LLM projections, enforcing `max_bytes` page budgets after interleaving while keeping real `StoredMessage` pagination cursors monotonic, surfacing an explicit truncation marker when `TurnPartialOutput.truncated` is `true`, and projecting a `"Turn cancelled"` notice in Pager while excluding cancelled partial blocks from `/copy`. When opening or inspecting a persisted session fails with `session-schema-unsupported`, `grow-runtime` SHALL derive the required schema version dynamically from `solaris_agent::SESSION_SCHEMA_VERSION` (and include `details.found` when reported by Solaris) while fault-tolerant session enumeration continues skipping `SessionSummaryStatus::UnsupportedSchema` volumes.

#### Scenario: Resuming or paging a session replays partial output from a cancelled turn

- **WHEN** an active streaming turn emits visible reasoning or text bytes, is cancelled before completion, and the session is subsequently resumed, switched back to, or inspected offline
- **THEN** `grow-runtime` reads `TurnRecord.partialOutput` from Solaris `turns()`, interleaves a display-only partial assistant transcript entry immediately after `afterMessageIndex` (or at the start of the conversation when `afterMessageIndex` is `null`), enforces `max_bytes` pagination budgets and empty-conversation `Before`/`After` cursor termination cleanly, renders a `"Turn cancelled"` notice without polluting `/copy`, and excludes that partial output from subsequent model request projections and token compaction views.

#### Scenario: Legacy pre-v8 session volume is skipped in listings and reports required Schema v8 on direct open

- **WHEN** `$GROW_HOME/state/sessions/` contains a legacy Schema v7 session alongside a Schema v8 session
- **THEN** `list_sessions_in` returns only the compatible Schema v8 session without failing, and directly opening or inspecting the legacy Schema v7 session returns a `session-schema-unsupported` diagnostic naming `v7` and `(v8 required)`.

## ADDED Requirements

### Requirement: User-scoped deterministic recall and unit-spine budget configuration

`grow-runtime` SHALL parse and validate an optional user-only `[recall]` table in `config.toml` (`max_page_bytes` in `2_048..=65_536` defaulting to `16_384`, and `spine_max_bytes` in `0..=8_192` defaulting to `2_048` where `0` disables `<unit_spine>`), ignore project-level `.grow/config.toml` `[recall]` overrides during trusted config merging, wire the resulting `solaris_agent::RecallOptions` into `ContextOptions.recall` on both the root profile and all synthesized subagent profiles, and refresh open session profiles via `AgentServer::update_surface` on `[recall]` hot-reload without emitting spurious `ModelsUpdated` events.

#### Scenario: Custom recall page and spine budgets propagate to profiles and hot-reload cleanly

- **WHEN** `$GROW_HOME/config.toml` configures `[recall]` with valid `max_page_bytes` and `spine_max_bytes` (while a trusted project `.grow/config.toml` attempts to override `[recall]`) and later updates `[recall]` on disk
- **THEN** `RuntimeConfig` retains the user's `[recall]` values, rejects out-of-range or unknown `[recall]` keys fail-closed, populates `ContextOptions.recall` on root and subagent `ProfileDefinition`s, and updates open session profile surfaces on hot-reload without rebuilding model catalogs.
