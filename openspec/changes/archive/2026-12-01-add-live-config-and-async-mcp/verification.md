# Verification Record: `add-live-config-and-async-mcp`

## Automated Test Suites

| Crate / Target | Command | Result |
| --- | --- | --- |
| `mcp` | `cargo test --offline -p mcp` | **9 passed**, 0 failed |
| `hooks` | `cargo test --offline -p hooks` | **230 unit + 13 integration + 1 doctest = 244 passed**, 0 failed |
| `grow-runtime` (unit + Solaris v0.8.0 E2E) | `cargo test --offline -p grow-runtime` | **41 unit + 14 E2E = 55 passed**, 0 failed (4.43s) |
| `pager` (lib + `settings_e2e`) | `cargo test --offline -p pager --lib --test settings_e2e` | **6,673 lib + 235 `settings_e2e` = 6,908 passed**, 0 failed (7 ignored) |
| `pager` (`extensions_modal` after footer overflow fix) | `cargo test --offline -p pager --lib extensions_modal` | **96 passed**, 0 failed |
| `pager-minimal` | `cargo test --offline -p pager-minimal` | **105 passed**, 0 failed |
| `cli` (`grow` unit + `mcp_doctor`) | `cargo test --offline -p cli` | **2 unit + 1 `mcp_doctor` = 3 passed**, 0 failed (2 ignored) |

### Key New Coverage Verified
- `crates/codegen/mcp/src/pool.rs`: `background_sync_returns_immediately_and_emits_progress_events` and generation-guarded async slot transitions.
- `crates/grow-runtime/src/live_config.rs`: `session_overlay_precedence_and_reset_to_inherit`, `echo_guard_suppresses_only_self_written_file_hashes`, `mcp_tool_group_id_is_valid_for_plain_and_special_names`.
- `crates/grow-runtime/tests/e2e_solaris_runtime.rs`:
  - `e2e_async_mcp_background_arrival_session_vs_global_override_and_fork`: non-blocking session open against a real 200ms Python stdio MCP server, dynamic arrival in Solaris v0.8.0 `session.list_tools()` under `mcp:echo_srv`, `SessionMemory` disable (no disk mutation), disk hot-reload adding `mock/live-v2` without clobbering `SessionMemory` override, `/fork` inheriting `SessionMemory` + Solaris `OverrideScope::Memory`, `GlobalDisk` persist + override cleanup, and close/reopen clearing ephemeral memory override.
  - `e2e_live_hot_reload_skills_hooks_and_session_overrides`: live skill edit (`V1 -> V2`) + new skill addition via Solaris two-phase `refresh_open_session_skills: true`, `SessionMemory` skill disable/reset without touching `config.toml`, and `SessionMemory` hook disable surviving hot-reload + clean reset.
- `crates/codegen/pager/src/app/agent_view/modals.rs`: `mcp_server_toggle_scope_chooser_handles_session_global_reset_and_cancel`.

## Live PTY E2E Verification (`target/debug/grow`)

1. **Isolated `GROW_HOME` with 900ms real stdio Python MCP server (`120×36` PTY)**:
   - Welcome rendered in **56–165ms**; `Enter` opened interactive session in **51–54ms** (non-blocking vs 900ms MCP server) with live `MCP (0/1)` progress chip and zero lingering `Starting session…`.
   - `/mcps` -> `Down` -> `Space` displayed inline scope chooser (`s this session only | g global (save) | Esc cancel`).
   - Pressing `s` applied `SessionMemory` disable with `[disabled · session]` badge while temp `config.toml` SHA-256 remained identical.
   - Pressing `Space` again displayed `s this session | g global | r reset to global | Esc cancel`; pressing `r` restored disk authority cleanly with `config.toml` SHA-256 unchanged.
   - `Esc` -> `Ctrl+Q` ×2 exited cleanly (`rc=0`) in **108ms**.
2. **Real `~/.grow/config.toml` read-only smoke test (`120×36` PTY)**:
   - Welcome rendered in **108ms**; single `Ctrl+Q` exited cleanly (`rc=0`) in **238ms**.
   - `Enter` opened real session in **58ms** with zero error banners, live `MCP (k/n)` progress chip, and **0** lingering `Starting session…` ticks after initial settle.
   - `Ctrl+Q` ×2 exited cleanly (`rc=0`) in **356–407ms** even mid-MCP initialization.
   - `~/.grow/config.toml` SHA-256 verified **100% untouched** before and after; temporary empty smoke session directories removed.
3. **Full-Surface Interactive VT100 PTY Walkthrough (`120×38` PTY, 28/28 passed)**:
   - **18/18 isolated interactive surfaces** (backed by local HTTP SSE mock LLM + real stdio Python MCP + Skills + Hooks + custom `.grow/agents/reviewer.md`): Welcome, non-blocking session open + async MCP chip, local `! <cmd>`, streaming multi-step chat + `read_file` tool execution, `/` completion dropdown & `Ctrl+X` command bar, `/mcps` expand tools + `Space` scope chooser + `s` (`[disabled · session]` with zero disk mutation), `/hooks` collapsed group `Space` scope chooser + `Enter` expand (`on:Pre-Tool Use /bash`), `/skills` scope chooser, live `config.toml` hot-reload into `/model` (`mock/hot-v3`), `/agent` list & live switch to `reviewer`, `/settings` + `/vim` search, `/usage`, `/plan` & `/normal`, `/btw` sideband overlay (`BTW_ANSWER_42`), `/fork` inheriting `[disabled · session]` in child `/mcps`, `/rewind`, `/resume`, `/help` (`Commands`), and `Ctrl+Q` ×2 clean exit (`rc=0`, 257ms).
   - **10/10 real `~/.grow/config.toml` read-only surface checks**: Welcome (107ms), non-blocking session open (`mcp_chip=True`, no stale `Starting session`), `/mcps`, `/skills`, `/hooks`, `/model`, `/settings`, `/resume`, `Ctrl+Q` ×2 (358ms, `rc=0`), and SHA-256 untouched.
   - **Two real TUI bugs caught & fixed during full-surface walkthrough**:
     - `crates/grow-runtime/src/controller.rs::load_session`: reuse already-open `ActiveSessionState` when `session_id` matches so TUI `/fork` (`ForkSessionReady` -> `Effect::LoadSession`) preserves inherited `SessionOverlay` & Solaris `OverrideScope::Memory` instead of closing and reopening cold from disk.
     - `crates/codegen/pager/src/views/extensions_modal.rs`: populate `entry_data_indices` with the first hook index for collapsed Hooks group rows so `Space` (group scope chooser) and `Enter` (expand) work immediately when a hook group starts collapsed.

## Adversarial Audit Remediation & Re-Verification (2026-12-01)

Following the adversarial audit (`adversarial_analysis.md`), findings **F1, F3, F4, F5, F6, F7** were fixed within this change and pre-existing v3 multi-view prompt misrouting (**F2**) was logged to `openspec/backlog.md`:

### 1. Re-Run Automated Test Suites

| Crate / Target | Command | Result |
| --- | --- | --- |
| `grow-runtime` (unit + Solaris v0.8.0 E2E) | `cargo test --offline -p grow-runtime` | **44 unit + 15 E2E = 59 passed**, 0 failed |
| `pager` (`extensions_modal`) | `cargo test --offline -p pager --lib extensions_modal` | **97 passed**, 0 failed (includes `toggle_scope_footer_renders_full_copy_at_standard_and_narrow_widths` at `120×38` and `80×24`) |
| `pager` (`modals`) | `cargo test --offline -p pager --lib modals` | **22 passed**, 0 failed (includes `hooks_group_header_behaves_symmetrically_when_collapsed_and_expanded`) |
| `mcp` | `cargo test --offline -p mcp` | **9 passed**, 0 failed |
| `hooks` | `cargo test --offline -p hooks` | **244 passed**, 0 failed |
| `pager-minimal` | `cargo test --offline -p pager-minimal -- --test-threads=1` | **105 passed**, 0 failed |
| `cli` (`grow` unit + `mcp_doctor`) | `cargo test --offline -p cli` | **3 passed**, 0 failed |

### 2. Discriminating Before/After Measurements

- **F1 / F7 (GlobalDisk write on unparsable `config.toml` + `ConfigEchoGuard` rollback)**:
  - **Before**: Adversarial PTY probe P1 wiped `config.toml` from `451 bytes -> 54 bytes` (losing all comments, providers, models, and credentials).
  - **After**: Live PTY probe P1 confirmed full scope chooser (`chooser=True`), explicit syntax error surfaced in TUI modal (`err_in_ui=True`), and `config.toml` preserved **byte-for-byte intact** (`451 -> 451`, `exact_bytes_equal=True`). Covered by `config::tests::global_config_writers_refuse_to_overwrite_unparsable_toml`, `config::tests::delete_on_missing_config_does_not_create_file_and_failed_write_rolls_back_echo_guard`, and `e2e_corrupted_config_refuses_global_write_and_load_session_reuse_checks_liveness`.
- **F3 (Extension watcher idle CPU & `configuration-rules` compliance)**:
  - Switched bounded extension directory polling (`skills/`, `commands/`, `hooks/`, `agents/`, `rules/`) from full content `blake3` hashing to **metadata-only** fingerprinting (`path`, file type, `len`, `mtime`, Unix `dev`/`ino`) on a tiered 500ms owned-config / 1.5s extension-tree schedule (zero `std::fs::read` on extension trees; verified with a `chmod 000` test in `live_config::tests::extension_tree_polling_uses_metadata_without_reading_file_contents`).
  - **A/B Idle CPU benchmark at Welcome (8s, debug build, copying real 17.2 MiB / 550-file `~/.grow/skills`)**:
    - **Before**: Control `13.4%` vs Treatment `68.4%` (`+55.0%` single-core burn).
    - **After**: Control `12.3%` vs Treatment `15.5%` (`+3.2%` delta in unoptimized debug build — **~17× reduction** in watcher overhead).
- **F4 / F5 / F6 (Spec/Docs sync, UI full copy, Solaris session liveness check, Hooks header symmetry)**:
  - Restored full `g global (save to config)` & `s this session only` footer hints with 3-row footer headroom for `ToggleScope`, verified verbatim at both `120×38` and `80×24` in buffer-level tests.
  - `RuntimeController::load_session` verifies `state.session.view().is_ok()` before reusing an active session handle.
  - Hooks group headers operate symmetrically across collapsed & expanded states via `selected_group_key()`.
  - Re-ran full 28-point interactive PTY walkthrough (`18/18` isolated + `10/10` real `~/.grow` read-only checks passed; `Ctrl+Q ×2` exit `rc=0` in `260ms` / `297ms`; `~/.grow/config.toml` SHA-256 unchanged; `solaris-agent` repo untouched).

## OpenSpec Validation

- `openspec validate --all --strict --no-interactive`: **20 passed, 0 failed** after updating delta specs, `tasks.md`, and `verification.md`.
