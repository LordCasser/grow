## Tasks

### 1. Canonical 5D Usage Accounting (`grow-runtime`, `pager`)
- [x] 1.1 Add `UsageBreakdownEntry` (`by_conversation`, `by_purpose`) to `grow_runtime::types::SessionUsageResponse` and implement canonical `parse_solaris_usage_value` reading `totals.tokens.*`, `totals.attempts`, `byModel`, `byConversation`, and `byPurpose`.
- [x] 1.2 Wire canonical usage parsing into all 5 call sites (`read_prompt_usage`, `controller.rs` Goal idle & `GoalCommand::Get`, `workflow_host.rs` `BudgetQuery` & child `tokens_used`), expose `RuntimeController::session_usage_for`, and render per-conversation & per-purpose breakdowns in `pager/src/app/status_blocks.rs` and `effects/mod.rs`.

### 2. Stage 2B — Retire `meta.json` onto Solaris `v0.11.0` Metadata (`grow-runtime`, `pager`)
- [x] 2.1 Remove `GROW_SESSION_META_FILENAME`, `save_session_meta`, `load_session_meta`, and dead `last_response`; implement byte-bounded (`<= 16 KiB`) `GrowSessionMeta::to_metadata_value()` and `from_solaris_summary()` plus lock-free `list_sessions_in`, `read_session_meta_in`, `search_sessions_in`, `rename_session_in`, and safe `delete_session_via_server` (reading `cwd` before deletion).
- [x] 2.2 Update `grow-runtime/src/controller.rs` to persist all session metadata mutations via `Session::update_metadata` / `CreateSessionOptions.metadata` / `ForkSessionOptions.metadata`, add `RuntimeController::rename_session`, and fix root `"main"` `cwd` authority in `build_spawn_resolver`, `build_root_hooks_settle_policy`, and `build_root_goal_settle_policy`.
- [x] 2.3 Migrate all `pager` metadata readers/writers (`effects/mod.rs`, `cli.rs`, `session_startup.rs`, `session_title_resolve.rs`, `app/mod.rs`, `load.rs`, `transcript_projection.rs`, `export_cmd.rs`, `test_util.rs`) off `meta.json` onto lock-free Solaris inspection / `RuntimeController::rename_session` / `journal.jsonl` `session:meta.metadata`.

### 3. P0 Trust & Tool-Narrowing Fixes (`grow-runtime`)
- [x] 3.1 Gate project `.grow/skills/` discovery on `is_folder_trusted(cwd)` in `presets.rs` and trigger `reconcile_from_disk` when trust changes.
- [x] 3.2 Send `{"type": "tools", "tools": null}` when unnarrowed in `switch_agent_for`, `apply_behavior_transition`, and startup init, and remove legacy `"ask_user_question"` filter from `presets.rs`.

### 4. Tests, Docs & Archival
- [x] 4.1 Add unit tests for canonical 5D usage parsing, 16 KiB metadata clamping & lock-free `list`/`read`/`rename`/`fork`/`delete` without `meta.json`, untrusted project skills exclusion, and `tools: null` directive emission.
- [x] 4.2 Update `docs/architecture/README.md` and `crates/grow-runtime/README.md`, run `grow-runtime`, `pager`, `cli` tests + `cargo build --bin grow` + live binary check (confirming zero `meta.json` and non-zero usage), record `verification.md`, validate, and archive.
