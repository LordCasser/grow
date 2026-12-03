# Verification: `consolidate-config-toml` (Stage 3)

## Unit & Integration Test Suites

All affected crates compiled and passed cleanly:

- `cargo test --offline -p config --lib -- --test-threads=1`: **88 passed, 0 failed** (including `fs_atomic` locked TOML mutator & `ui_state` atomic concurrent section preservation)
- `cargo test --offline -p sandbox --lib`: **55 passed, 0 failed** (`[sandbox.profiles.<name>]` in `config.toml`, additive-only project merge, conflict detection)
- `cargo test --offline -p hooks --lib`: **all passed, 0 failed** (including `[hooks].disabled` round-trip in `config.toml` and `HooksMap::from_toml_value` skipping `"disabled"`)
- `cargo test --offline -p tools --lib -- implementations::lsp::config`: **all passed, 0 failed** (including `[lsp.servers.<name>]` TOML loading and untrusted-project filtering)
- `cargo test --offline -p grow-runtime --lib`: **48 passed, 0 failed** (including `merge_trusted_project_config_enforces_user_only_security_policy`, syntax-error refusal, and echo guard rollback)
- `cargo test --offline -p pager-render --lib`: **1029 passed, 0 failed** (1 ignored; `[pager]` table loading, `[pager.*]` template generation, and locked atomic `persist_respect_manual_folds`)
- `cargo test --offline -p pager --lib -- slash::mru views::dashboard::state config_toml_edit diagnostics::tests::sandbox_profile_conflict`: **all passed, 0 failed** (`state/ui.json` persistence for `slash_mru`, `dashboard`, and `hints`; human `config.toml` untouched)
- `cargo test --offline -p pager --test grow_home_paths --test settings_e2e`: **all passed, 0 failed**
- `cargo build --offline --bin grow`: **succeeded**

## Live Binary Verification

- Ran `target/debug/grow --sandbox off --trust -p "ping"` against a local mock OpenAI HTTP server with unified `$GROW_HOME/config.toml` (`[pager.terminal]`, `[sandbox.profiles.custom_ws]`, `[hooks].disabled`, `[dashboard].enabled`) and a trusted project `.grow/config.toml` attempting to override `[sandbox].profile`, `[hooks].disabled`, and `[dashboard].enabled`.
- Verified exit status `0`, `"stage3-ok"` response, byte-for-byte identical `sha256` on `$GROW_HOME/config.toml` before and after session execution, and complete absence of legacy files (`pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, `disabled-hooks`, `slash-mru.json`).
