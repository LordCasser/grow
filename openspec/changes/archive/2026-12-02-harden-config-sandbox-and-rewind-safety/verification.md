# Verification — `harden-config-sandbox-and-rewind-safety` (Stage 0)

Date: 2026-12-02

## 1. Automated Tests

| Suite | Command | Result |
|---|---|---|
| `config --lib` | `cargo test --offline -p config --lib` | **96 passed, 0 failed** (incl. `preserving_mode_defaults_new_file_to_0600_and_retains_existing_mode`, `config_file_lock_serializes_concurrent_writers`) |
| `grow-runtime --lib` | `cargo test --offline -p grow-runtime --lib` | **47 passed, 0 failed** (incl. `resolve_startup_sandbox_profile_rejects_invalid_names_fail_closed`, `mutate_toml_preserves_0600_mode_and_serializes_concurrent_updates`, `safe_point_snapshots_reject_symlinks_and_preserve_executable_mode`) |
| `pager --lib` (config writers) | `cargo test --offline -p pager --lib -- acp::tests config_toml_edit::tests dashboard::state::tests agents_modal::tests` | **212 passed, 0 failed** (incl. `apply_config_writes_at_refuses_to_clobber_malformed_config_and_preserves_0600`) |
| `pager` integration | `cargo test --offline -p pager --test settings_e2e` | **235 passed, 0 failed** |
| `cli --bin grow` | `cargo test --offline -p cli --bin grow` | **2 passed, 0 failed** |
| Binary build | `cargo build --offline --bin grow` | **PASS** |

## 2. Live CLI Fail-Closed Verification (`target/debug/grow`)

Executed against freshly built `target/debug/grow` in an isolated temporary `GROW_HOME`:

- **Malformed `config.toml`** (`[sandbox\nprofile = "workspace"\n`): exits non-zero immediately with `error: failed to load configuration before applying sandbox ... Refusing to start because a malformed configuration could disable sandbox protection.`
- **Invalid `--sandbox '../escape'`**: exits non-zero immediately with `error: invalid sandbox profile '../escape' ...; refusing to start.`
- **Missing `config.toml`**: passes startup sandbox resolution cleanly without false failure.

## 3. OpenSpec Validation

Run `openspec validate --all --strict --no-interactive` before and after `openspec archive harden-config-sandbox-and-rewind-safety --yes`.
