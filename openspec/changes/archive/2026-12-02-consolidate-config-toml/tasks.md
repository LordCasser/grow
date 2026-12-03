## Tasks

### 1. Shared Locked TOML Mutator & Atomic `state/ui.json` Store (`config`)
- [x] 1.1 Add `toml_edit` to `crates/codegen/config` and expose `config::fs_atomic::mutate_toml_file_atomically` (locked, fail-closed on unreadable/invalid TOML, re-validated, mode-preserving atomic write); delegate `grow-runtime::config::mutate_toml_file_atomically_sync` to it.
- [x] 1.2 Add `crates/codegen/config/src/ui_state.rs` providing locked atomic read/mutate helpers for `$GROW_HOME/state/ui.json` (`slash_mru`, `dashboard`, `hints`), and remove `GrowPaths::slash_mru_file`.

### 2. Consolidate Split Config Files into `config.toml` (`sandbox`, `hooks`, `tools`, `pager-render`, `grow-runtime`)
- [x] 2.1 Migrate `sandbox::profiles` (and tests/diagnostics) from `sandbox.toml` to `[sandbox.profiles.<name>]` inside `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` (preserving additive-only project semantics and conflict detection).
- [x] 2.2 Migrate `hooks::trust` from `$GROW_HOME/disabled-hooks` to `[hooks].disabled` in `$GROW_HOME/config.toml` using `config::fs_atomic::mutate_toml_file_atomically`; update `HooksMap::from_toml_value` to skip `"disabled"` and update `grow-runtime` echo guard & `live_config`.
- [x] 2.3 Migrate `tools::implementations::lsp::config` from `lsp.json` to `[lsp.servers.<name>]` in `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml`, preserving `ConfigSource` and untrusted-project filtering.
- [x] 2.4 Consolidate MCP server loading in `grow-runtime::config` and `live_config` onto `[mcp_servers.<name>]` in `config.toml` (retiring `mcp.json` / `.grow/mcp.json` / `.mcp.json`) and update `trust::repo_configs_present` to inspect `[lsp.servers]` and `[hooks]` in `.grow/config.toml`.
- [x] 2.5 Migrate `pager-render::appearance` from `pager.toml` to `[pager]` inside `$GROW_HOME/config.toml` (using `config::fs_atomic::mutate_toml_file_atomically` for `persist_respect_manual_folds` and removing `pager_toml_path` / `PAGER_TOML_SAVE_LOCK`).

### 3. Enforce Explicit Per-Key Layering Policy (`grow-runtime`)
- [x] 3.1 Replace blind `deep_merge_toml` in `RuntimeConfig::load_in` with explicit `merge_trusted_project_config` enforcing user-only protection (`sandbox.profile`, `sandbox.auto_allow_bash`, `folder_trust`, `hooks.disabled`, `permissions.mode`, `ui`, `pager`, `dashboard`), additive-only `sandbox.profiles`, and union-preserving `permissions.deny`; add thorough unit tests.

### 4. Move Machine UI State to `$GROW_HOME/state/ui.json` (`pager`)
- [x] 4.1 Migrate `pager/src/slash/mru.rs` from `slash-mru.json` to `state/ui.json` (`slash_mru`).
- [x] 4.2 Migrate `pager/src/views/dashboard/state.rs` ephemeral persistence (`grouping`, `pinned`, `reorder`) to `state/ui.json` (`dashboard`), keeping `[dashboard].enabled` read-only from `config.toml`.
- [x] 4.3 Migrate `hints` (`project_picker_disabled`, `new_session_worktree`, `fork_worktree`) reads/writes in `pager` (`event_loop.rs`, `effects/helpers.rs`, `config_toml_edit.rs`) to `state/ui.json` (`hints`).

### 5. Documentation & Verification
- [x] 5.1 Update affected tests, user-guide docs (`05-configuration.md`, `10-hooks.md`, `18-sandbox.md`, `23-dashboard.md`), and `docs/architecture/README.md`.
- [x] 5.2 Run verification suites (`config`, `sandbox`, `hooks`, `tools`, `grow-runtime`, `pager-render`, `pager`, `cli`), build `grow`, run live check confirming zero machine writes to `config.toml`, record `verification.md`, validate, and archive.
