# Proposal: Harden Config Writes, Startup Sandbox Fail-Closed, and `/rewind` Safety (Stage 0)

## Why

The adversarial storage & security review uncovered four concrete safety and data-loss flaws that are completely independent of upstream SDK evolution and should be fixed before rearranging `$GROW_HOME`:

1. **Sandbox startup fail-open**: `cli/src/main.rs` loads `RuntimeConfig::load(...).unwrap_or_default()` before `apply_sandbox_for_startup`, so a TOML syntax error in `config.toml` silently downgrades sandboxing to `"off"`. Similarly, `apply_sandbox_for_startup` downgrades invalid profile names to `Off`.
2. **Fragmented, unlocked, permission-widening `config.toml` writers**: `acp::apply_config_writes` uses `.unwrap_or_default()` and overwrites malformed `config.toml` with `[cli]` only; `agents_modal` and `config_toml_edit::set_hint` use non-atomic `fs::write`; `read_config_document_for_edit` treats non-`NotFound` read errors (such as invalid UTF-8) as empty; `mutate_toml_file_atomically` lacks cross-process locking, drops `0600` permissions via `mode: None`, and omits `sync_all`.
3. **`/rewind` symlink traversal & non-atomic restore**: `SafePointFileSnapshots` uses `path.is_file()` and `fs::write` (following symlinks outside the workspace), discards Unix permission bits (losing `+x`), and truncates files in place.

## What Changes

- **Fail-closed startup**: Refuse session startup with a clear error when `RuntimeConfig::load` fails or a configured/requested sandbox profile cannot be parsed, instead of downgrading to `"off"`.
- **Single locked, durable, permission-preserving `config.toml` mutation path**: Upgrade `config::fs_atomic` with `write_bytes_atomically` (`sync_all` + parent dir sync), `write_bytes_atomically_preserving_mode` (default `0o600` for new files; preserve existing Unix mode before writing), and cross-process advisory `flock` (`with_config_file_lock`). Route all `config.toml` writers (`grow-runtime`, `acp::apply_config_writes`, `agents_modal`, `dashboard`, `config_toml_edit`, initial template creation) through this single path.
- **Hardened `/rewind` snapshots**: Reject symlinks on both capture (`symlink_metadata` + `O_NOFOLLOW`) and restore (`symlink_metadata` + atomic temp-and-rename), preserve Unix permission bits, and only delete baseline records after restoring their files.

## Impact

- Modified crates: `config`, `grow-runtime`, `pager`, `cli`.
- Updated specs: `configuration-rules`, `sandbox-boundary`, `client-surfaces`.
- Zero `$GROW_HOME` directory layout changes and zero upstream `solaris-agent` dependency.
