# Verification — `unify-session-metadata-and-usage`

## Automated Tests

- `cargo test --offline -p grow-runtime --lib` — **55 passed, 0 failed**, including:
  - `types::tests::parses_canonical_solaris_five_dimensional_usage` (canonical `totals.attempts` + `totals.tokens.*` + `byModel` + `byConversation` + `byPurpose`).
  - `storage::tests::metadata_serialization_clamps_within_solaris_16kib_limit` (enforces `<= 16_384` UTF-8 byte ceiling on oversized `lastPrompt`/`goalState`).
  - `storage::tests::per_session_dir_metadata_search_rename_trace_and_locked_delete_respect_solaris_ownership` (zero `meta.json`, lock-free `read_session_meta_in`/`search_sessions_in`, `VolumeLocked` on concurrent offline rename/delete, live `Session::update_metadata`, offline `rename_session_in`, journal-only trace metadata extraction, locked delete).
  - `presets::tests::tools_directive_emits_null_when_unnarrowed_and_list_when_narrowed` (`Value::Null` when unnarrowed).
  - `presets::tests::untrusted_workspace_excludes_project_skills_until_trusted` (project `.grow/skills/` excluded when untrusted, loaded once trusted).
- `cargo test --offline -p pager --lib -- status_blocks transcript_projection export_cmd session_title_resolve headless` — **140 passed, 0 failed**, including `status_blocks::tests::session_usage_report_renders_by_conversation_and_by_purpose`.
- `cargo test --offline -p cli --bin grow` — **2 passed, 0 failed**.
- `cargo build --offline --bin grow` — built cleanly.

## Real-Binary Live Verification

Executed `target/debug/grow --sandbox off --output-format json -p "ping test"` against an isolated `GROW_HOME` and mock OpenAI HTTP server returning `prompt_tokens=120, completion_tokens=30, cached_tokens=60`:
- Confirmed **zero `meta.json`** files anywhere under `$GROW_HOME`.
- Confirmed `target/debug/grow sessions list` lists the session (`ping test`) purely via lock-free Solaris `v0.11.0` `list_session_summaries()`.
- Confirmed headless JSON output reports exact non-zero usage (`full_input_tokens: 120`, `input_tokens: 60`, `cache_read_input_tokens: 60`, `output_tokens: 30`).

## Spec Validation

- `openspec validate --all --strict --no-interactive` — all specs and changes valid.
