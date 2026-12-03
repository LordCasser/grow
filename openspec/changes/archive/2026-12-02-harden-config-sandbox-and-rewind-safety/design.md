# Design: Stage 0 — Config, Sandbox Startup, and `/rewind` Safety Hardening

## 1. Durable Atomic Writes & Cross-Process Config Locking (`crates/codegen/config/src/fs_atomic.rs`)

- Extract `write_bytes_atomically(final_path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()>`:
  - Creates a unique sibling temp file with `create_new(true)` (`<name>.<pid>.<nonce>.tmp`).
  - On Unix, applies `mode` at creation AND via `file.set_permissions(Permissions::from_mode(mode))` before writing any payload bytes so umask cannot widen or strip exact preserved permissions (e.g. `0o600`, `0o640`, `0o755`).
  - Writes bytes, calls `file.sync_all()?`, closes handle, executes `std::fs::rename(tmp, final_path)?`, and performs best-effort `dir.sync_all()` on the parent directory.
  - Cleans up `tmp` on any failure after creation.
- Add `write_bytes_atomically_preserving_mode(final_path: &Path, bytes: &[u8], default_new_mode: u32) -> io::Result<()>`:
  - On Unix, reads existing mode via `std::fs::metadata(final_path)`:
    - `Ok(meta)` → preserves `meta.permissions().mode() & 0o777`.
    - `Err(NotFound)` → uses `default_new_mode` (`0o600` for config files).
    - `Err(other)` → returns `Err(other)` (fail closed; never silently widens permissions).
  - Delegates to `write_bytes_atomically`.
- Add `with_config_file_lock<R>(target_path: &Path, f: impl FnOnce() -> R) -> io::Result<R>`:
  - Uses a process-local `Mutex<()>` (serializing concurrent threads in the same process) plus OS-level exclusive `std::fs::File::lock()` (Rust 1.89+ stdlib, zero new crates) on sibling lock file `<parent>/.<filename>.lock` (mode `0o600`).
  - Ensures concurrent Grow processes serialize full read → parse → mutate → atomic write transactions with zero lost updates.

## 2. Single Canonical `config.toml` Mutator (`grow-runtime` + `pager`)

- Provide synchronous `grow_runtime::config::mutate_toml_file_atomically_sync` and delegate async `mutate_toml_file_atomically` to it via `tokio::task::spawn_blocking`:
  1. Ensure parent dir exists before acquiring lock when creating new config (only if missing; never before verifying an existing unreadable file is untouched).
  2. Hold `config::fs_atomic::with_config_file_lock(path, ...)`.
  3. Read `path`: ONLY `ErrorKind::NotFound` maps to empty document; invalid UTF-8 / `PermissionDenied` / directory errors fail closed without touching disk.
  4. Parse existing non-empty content as `toml_edit::DocumentMut`; syntax errors fail closed without touching disk.
  5. Run `mutate(&mut doc)`.
  6. Serialize and verify resulting text parses as valid TOML (`toml::Value`).
  7. Write via `write_bytes_atomically_preserving_mode(path, serialized.as_bytes(), 0o600)`.
  8. Roll back `ConfigEchoGuard` hash if publication fails.
- Migrate all remaining `pager` writers:
  - `acp::apply_config_writes`: early-return if no CLI flag writes are requested; otherwise call `mutate_toml_file_atomically_sync` (log warning on unparseable config instead of clobbering).
  - `views/agents_modal.rs` (`set_default_agent`, `toggle_agent`): call `mutate_toml_file_atomically_sync`.
  - `views/dashboard/state.rs` (`write_persisted_to_path`): call `mutate_toml_file_atomically_sync` (retain existing `Ok(())` no-op behavior on unparseable config with warning, propagate real I/O errors).
  - `config_toml_edit.rs`: fix `read_config_document_for_edit` so only `NotFound` maps to empty; route `set_hint_at` through `mutate_toml_file_atomically_sync`.
  - `app/mod.rs` (`ensure_llm_configured`): write `LLM_CONFIG_TEMPLATE` via `write_atomically(&path, LLM_CONFIG_TEMPLATE, Some(0o600))`.

## 3. Fail-Closed Startup Config & Sandbox Resolution (`cli` + `grow-runtime`)

- Extract `resolve_startup_sandbox_profile(cli_profile: Option<&str>, cfg: &RuntimeConfig) -> Result<sandbox::ProfileName, String>` in `grow_runtime::config`.
- In `cli/src/main.rs`:
  - Replace `RuntimeConfig::load(args.cwd.as_deref()).unwrap_or_default()` with explicit error handling that prints the parse/load error to stderr and exits with code 1 (refusing to start without sandbox enforcement when config cannot be parsed).
- In `grow_runtime::config::apply_sandbox_for_startup`:
  - Reject unparseable profile names by printing an error to stderr and exiting with code 1 instead of warning and falling back to `ProfileName::Off`.

## 4. Hardened `/rewind` `SafePointFileSnapshots` (`crates/grow-runtime/src/storage.rs`)

- Change `FileBaselineState::Existed` to store `{ bytes, mode: Option<u32> }` (zero backward compatibility required).
- In `record_before_write`:
  - Query `std::fs::symlink_metadata(path)`:
    - `NotFound` → `FileBaselineState::Missing`.
    - `is_symlink()` → return `io::Error::new(ErrorKind::InvalidInput, ...)` (refuse to snapshot symlinks).
    - Non-file (e.g. directory) → return `io::Error::new(ErrorKind::InvalidInput, ...)`.
    - Regular file → open with `O_NOFOLLOW` on Unix, read bytes, record `mode = Some(meta.permissions().mode() & 0o777)`.
- In `rewind_to_point`:
  - For each file in each record (newest-to-oldest):
    - Check `std::fs::symlink_metadata(path)`: if it exists and `is_symlink()`, refuse with `io::Error::new(ErrorKind::InvalidInput, ...)` without modifying the link or its target.
    - `Existed { bytes, mode }` → create parent dir if needed and restore via `config::fs_atomic::write_bytes_atomically(path, bytes, *mode)`.
    - `Missing` → if `symlink_metadata(path)` succeeds and `is_file()`, remove it (never follow symlinks).
  - Delete `rec_file` only after all files in that record have been restored without error.
