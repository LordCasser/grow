# Design: Stage 3 — Consolidate `config.toml` & `state/ui.json`

## 1. Shared Locked TOML Mutation & Atomic JSON UI State (`config`)

- Add `toml_edit = { workspace = true }` to `crates/codegen/config/Cargo.toml` and expose `config::fs_atomic::mutate_toml_file_atomically(path, mutate)`:
  - Acquires `with_config_file_lock(path)`.
  - Reads existing UTF-8 text (empty string only on `NotFound`; all other read errors fail closed).
  - Parses into `toml_edit::DocumentMut` (syntax error fails closed without modifying disk).
  - Runs `mutate(&mut doc) -> Result<(bool, R)>`; when dirty, re-validates serialized text with `toml::from_str::<toml::Value>`, then writes via `write_bytes_atomically_preserving_mode`.
- `grow-runtime::config::mutate_toml_file_atomically_sync` delegates to `config::fs_atomic::mutate_toml_file_atomically` while adding `ConfigEchoGuard` tracking.
- `hooks::trust` and `pager_render::appearance::config` call `config::fs_atomic::mutate_toml_file_atomically` directly (eliminating `PAGER_TOML_SAVE_LOCK` and raw append/truncate writes on `disabled-hooks`).
- Add `crates/codegen/config/src/ui_state.rs`:
  - Typed `UiStateDocument` (`slash_mru: HashMap<String, u64>`, `dashboard: Option<DashboardUiState>`, `hints: serde_json::Map<String, serde_json::Value>`), stored at `GrowPaths::ui_state_file()` (`$GROW_HOME/state/ui.json`).
  - `load_ui_state_from(path)` returns `Default` on missing/corrupt file (never fatal at startup).
  - `mutate_ui_state_at(path, mutate)` runs under `with_config_file_lock(path)` and writes via `write_bytes_atomically_preserving_mode`, so concurrent updates to `slash_mru`, `dashboard`, and `hints` never clobber sibling keys.
  - Remove `GrowPaths::slash_mru_file()` (no longer a separate file).

## 2. Single `config.toml` Consolidation

1. **Pager appearance (`[pager]` in `$GROW_HOME/config.toml`)**:
   - `pager-render::appearance::watcher::ConfigWatcher` reads `[pager]` subtable from `config::grow_paths().config_file()` (user-only).
   - `persist_respect_manual_folds` updates `[pager.scrollback.scroll].respect_manual_folds` in `config.toml` via `config::fs_atomic::mutate_toml_file_atomically`.
   - Remove `pager_toml_path()` helper and all `pager.toml` references.
2. **Sandbox custom profiles (`[sandbox.profiles.<name>]` in `config.toml` and `<cwd>/.grow/config.toml`)**:
   - `sandbox::profiles::load_sandbox_config(workspace)` extracts `[sandbox]` (`profiles` subtable) from `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml`.
   - Project profiles remain strictly additive-only (`entry(name).or_insert(profile)`), never overriding global custom profiles or reserved built-in names.
   - `sandbox_profile_conflicts(workspace)` compares `[sandbox.profiles]` between global `config.toml` and project `.grow/config.toml`.
3. **MCP servers (`[mcp_servers.<name>]` in `config.toml` and trusted `<cwd>/.grow/config.toml`)**:
   - `grow-runtime::config::load_mcp_servers` reads exclusively from the merged `[mcp_servers]` table (user `config.toml` overlaid by trusted project `.grow/config.toml`), removing `$GROW_HOME/mcp.json`, `<cwd>/.grow/mcp.json`, and `<cwd>/.mcp.json` loading.
   - `live_config.rs` watches only `config.toml` (user + trusted project), `AGENTS.md`, and extension dirs (removing `mcp.json`, `.mcp.json`, `disabled-hooks`).
4. **LSP servers (`[lsp.servers.<name>]` in `config.toml` and trusted `<cwd>/.grow/config.toml`)**:
   - `tools::implementations::lsp::config::{load_servers, load_servers_sourced}` parse `[lsp.servers.<name>]` from `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` via `toml::from_str`, preserving `ConfigSource::User` / `ConfigSource::Project` and `filter_project_lsp_when_untrusted`.
   - `grow-runtime::trust::repo_configs_present` detects trust-gated `[mcp_servers]`, `[lsp.servers]`, `[permissions]`/`[permission]`, and `[hooks]` inside `.grow/config.toml` (dropping `.grow/lsp.json`, `.grow/mcp.json`, `.mcp.json`).
5. **Disabled hooks (`[hooks].disabled` in `$GROW_HOME/config.toml`)**:
   - `hooks::trust::{is_hook_disabled, disable_hook, enable_hook}` read/mutate `[hooks].disabled` (sorted, deduplicated TOML string array) in `$GROW_HOME/config.toml`.
   - `hooks::config::HooksMap::from_toml_value` skips the reserved `"disabled"` key inside `[hooks]` so `[hooks].disabled` coexists cleanly with `[[hooks.pre_tool_use]]` event tables (strict JSON hook files remain event-only).
   - `grow-runtime::controller` records `config.toml` in `echo_guard` after `GlobalDisk` hook enable/disable actions.

## 3. Explicit Per-Key Layering Policy (`grow-runtime/src/config.rs`)

Replace blind `config::deep_merge_toml(&mut raw, &proj_toml)` in `RuntimeConfig::load_in` with `merge_trusted_project_config(&mut user_raw, &proj_toml)`:

- **User-only (never merged from project `.grow/config.toml`)**:
  - Top-level tables: `ui`, `pager`, `dashboard`, `folder_trust`, `hints`.
  - Nested keys: `sandbox.profile`, `sandbox.auto_allow_bash`, `hooks.disabled`, `permissions.mode`.
- **Additive-only / security-preserving**:
  - `sandbox.profiles.<name>`: only inserts profile names absent from user `sandbox.profiles` and not matching built-in profile names.
  - `permissions.deny`: set union preserving every user deny pattern and appending any additional project deny patterns (project can tighten deny, never weaken it).
  - `permissions.allow` / `permissions.ask`: project entries are appended/merged without erasing user `deny`.
- **Project-overrideable (trusted workspace)**:
  - `models`, `provider`, `agent`, `subagents`, `toolset`, `web_fetch`, `lsp`, `mcp_servers`, `mcp_disabled_tools`, `skills`, `hooks` (event tables only, never `disabled`), and remaining non-security project tables via deep merge.

## 4. Machine UI State Migration to `state/ui.json`

- `pager/src/slash/mru.rs`: loads and saves `slash_mru` inside `state/ui.json` via `config::ui_state`.
- `pager/src/views/dashboard/state.rs`: loads/writes `grouping`, `pinned`, and `reorder` inside `state/ui.json` (`dashboard` field), while reading `[dashboard].enabled` strictly from `$GROW_HOME/config.toml` (never writing back to `config.toml`).
- `pager/src/app/root/event_loop.rs` & `effects/helpers.rs` & `config_toml_edit.rs`: load and persist `hints` (`project_picker_disabled`, `new_session_worktree`, `fork_worktree`) in `state/ui.json` instead of `[hints]` in `config.toml`.
