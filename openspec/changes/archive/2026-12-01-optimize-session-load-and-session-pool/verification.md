# Verification: `optimize-session-load-and-session-pool`

Date: 2026-12-01  
Branch: `refactor/v3.0`  
External SDK: `/Users/lordcasser/workspace/projects/solaris-agent` **`v0.10.1`** (commit `b6d4b1cd`, read-only path dependency; includes `v0.9.0` pure-data skills + `resolve_spawn`, `v0.10.0` O(working_set) `prefix_lazy` cold open + `messages_page` + `message_summaries` + `tool_facts_by_refs` + `spawn_blocking` + lock-free `inspect_session` / `list_session_summaries`, and `v0.10.1` `serde_json/preserve_order`-safe canonical JSON hashing).

## 1. Automated Crate Test Suites (against `solaris-agent v0.10.1`)

All suites executed offline after the final `v0.10.1` read-seam cutover:

| Command | Result |
| --- | --- |
| `cargo test --offline -p grow-runtime -- --test-threads=4` | **44 passed, 0 failed** (unit) + **18 passed, 0 failed** (`tests/e2e_solaris_runtime.rs`) |
| `cargo test --offline -p pager --lib` | **6,680 passed, 0 failed** (7 pre-existing ignored) |
| `cargo test --offline -p pager --test settings_e2e` | **235 passed, 0 failed** |
| `cargo test --offline -p pager-minimal -- --test-threads=1` | **105 passed, 0 failed** |
| `cargo test --offline -p cli` | **2 passed, 0 failed** (unit) + **1 passed, 0 failed** (`mcp_doctor`) (2 pre-existing ignored PTY tests) |
| `cargo build --offline -p cli --bin grow` | **Succeeded** (`target/debug/grow`) |

Total automated tests verified green: **7,085 passed, 0 failed**.

### Key New Regression Tests Added

- `grow-runtime` E2E (`crates/grow-runtime/tests/e2e_solaris_runtime.rs`):
  - `e2e_multi_session_pool_inplace_fork_and_strict_session_routing`: verifies quiescent in-place `/fork` keeps parent live in the session pool with its volatile `SessionOverlay`, explicit `send_prompt_for(Some(parent_id), ...)` vs `Some(child_id)` writes strictly to the addressed session's journal, unknown session IDs return explicit errors without falling back, and `RuntimeEventEnvelope` carries exact `Some(session_id)` routing tags.
  - `e2e_decoupled_snapshot_paginated_history_and_timeline_catalog`: verifies lightweight `SessionRuntimeSnapshot` (`HistoryMeta`), `read_messages_page` (`Latest` / `Before` / `After` / `Around` + `max_bytes` clamping + page-local tool result pairing), `read_timeline_catalog`, `read_prompt_history`, and offline lock-free `SessionInspector` reads after `close_session`.
  - `e2e_v0_10_0_warm_index_lock_free_inspect_long_prompt_and_fault_tolerant_summaries`: verifies page-boundary `assistant` + trailing `role == "tool"` pairing, untruncated long prompt (`> 600` chars) recall via `read_prompt_history`, derived `index/manifest.json` publication on clean close + warm reopen, 100% lock-free concurrent inspection from a second `RuntimeController` while the owning controller holds the write lock, and fault-tolerant `list_session_summaries()` isolating `UnsupportedSchema` (v5) and `Corrupt` entries alongside valid v6 sessions.
- `pager` unit tests:
  - `app::agent_view::history_window::tests::off_thread_latest_before_and_around_pages_merge_and_preserve_live_tail`
  - `app::agent_view::history_navigation::tests::viewport_boundary_emits_before_and_after_when_window_is_partial`
  - `app::agent_view::history_timeline::tests::partial_catalog_renders_global_ticks_and_jumps_via_around_for_unloaded_turn`
  - `app::root::dispatch::tests::session::load::session_loaded_with_lightweight_snapshot_triggers_off_thread_paging_and_skips_redundant_disk_reads`
  - `app::root::dispatch::tests::router::runtime_event_envelope_routes_strictly_by_session_id_across_multiple_open_agents`

## 2. Live PTY Discriminating Verification (`target/debug/grow` on `v0.10.1`)

### 2.1 Adversarial Probes P1 & P2 (`adversarial_probes.py all`)

- **P1 (GlobalDisk toggle while `config.toml` unparsable)**: **PASS**
  - `scope chooser shown=True`, `bytes before=451 after=451`, `user comment lost=False`, `provider tables lost=False`.
- **P2 (Backlog P0 F2 — prompt routing after `/fork` + focus back via `/agents`)**: **BEFORE: FAIL → AFTER: PASS**
  - `parent=01a23149-6c97-7fc2-a812-8ecc1303e9f1`
  - `child=01a23149-773c-7d10-87ae-e0063bd7ecef`
  - `journals containing probe token: ['01a23149-6c97-7fc2-a812-8ecc1303e9f1']` (**exclusively parent journal; zero leakage into child**)
  - `focused view shows fork notice: False`

### 2.2 28-Point Full-Surface Live PTY Walkthrough (`full_tui_e2e_walkthrough.py`)

- **Isolated Full-Surface (18/18 PASSED)**: Welcome (154ms), New Session + Async MCP chip (0ms), Local Shell (`! cmd`), Streaming + `read_file` tool call, `/` dropdown & `Ctrl+X`, `/mcps` expand & session-scoped disable `[disabled · session]`, `/hooks` & `/skills` tabs + scope chooser, Live `config.toml` hot-reload into `/model`, `/agent` switch, `/settings` filter, `/usage`, `/plan` & `/normal`, `/btw`, `/fork` inheriting `[disabled · session]`, `/rewind`, `/resume`, `/help`, `Ctrl+Q ×2` clean exit (rc=0, 262ms).
- **Real `~/.grow` Read-Only Surface (10/10 PASSED)**: Welcome (217ms), Session Open (0ms, no stale `Starting session`), `/mcps`, `/skills`, `/hooks`, `/model`, `/settings`, `/resume`, `Ctrl+Q ×2` (rc=0, 309ms), `~/.grow/config.toml` SHA-256 verified unchanged (`e9559975983e8dda544a51c87c585756e8c330f2d9ea42e90d12a5d9c15276f9`).

## 3. OpenSpec Strict Validation

- `openspec validate --all --strict --no-interactive`: **20 passed, 0 failed (20 items)**.

## 4. Residual Boundary

- Zero O(all_history) `Session::messages()` / `ConversationHandle::messages()` calls remain in `crates/grow-runtime/src/`, and the temporary hand-rolled offline `journal.jsonl` parser in `crates/grow-runtime/src/storage.rs` has been deleted.
- New user-facing UI surfaces unlocked by `v0.9.0` / `v0.10.1` (e.g., `/resume` read-only peek mode, `/rewind` frozen-branch switcher, `agentskills.io` diagnostics UI, `OverrideScope::Session` 3-tier UI) remain cleanly out of scope for this change.
