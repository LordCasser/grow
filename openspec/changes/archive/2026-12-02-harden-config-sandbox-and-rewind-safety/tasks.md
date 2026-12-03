## Tasks

### 1. Durable Atomic Writes & Cross-Process Config Locking
- [x] 1.1 Add `write_bytes_atomically` (with `sync_all` + parent dir sync), `write_bytes_atomically_preserving_mode`, and `with_config_file_lock` (process mutex + OS `File::lock`) to `crates/codegen/config/src/fs_atomic.rs`, with unit tests covering permission preservation, `0o600` defaults, and error cleanup.
- [x] 1.2 Upgrade `grow_runtime::config::mutate_toml_file_atomically` (and add synchronous `mutate_toml_file_atomically_sync`) to hold `with_config_file_lock`, refuse non-`NotFound` read errors and TOML syntax errors, validate serialized output, and write via `write_bytes_atomically_preserving_mode(..., 0o600)`.
- [x] 1.3 Route all remaining `pager` `config.toml` writers (`acp::apply_config_writes`, `views/agents_modal.rs`, `views/dashboard/state.rs`, `config_toml_edit.rs`, and `app/mod.rs` template write) through the unified locked/atomic writer and fix `read_config_document_for_edit` to reject non-`NotFound` read errors.

### 2. Fail-Closed Startup Config & Sandbox Resolution
- [x] 2.1 Add `resolve_startup_sandbox_profile` in `grow_runtime::config`, fail closed on invalid sandbox profile names in `apply_sandbox_for_startup`, and replace `RuntimeConfig::load(...).unwrap_or_default()` in `crates/codegen/cli/src/main.rs` with fail-closed startup rejection.

### 3. `/rewind` Safe-Point Symlink & Durability Hardening
- [x] 3.1 Harden `SafePointFileSnapshots` in `crates/grow-runtime/src/storage.rs` to reject symlinks via `symlink_metadata` / `O_NOFOLLOW` on both capture and restore, capture and restore Unix file permission bits, write restored files atomically via `write_bytes_atomically`, and remove baseline files only after successful restoration.

### 4. Verification & Documentation
- [x] 4.1 Add unit & integration tests covering: fail-closed malformed `config.toml` startup, invalid sandbox profile rejection, `acp::apply_config_writes` preserving malformed `config.toml`, `0600` permission preservation & concurrent locked writes, and `/rewind` symlink refusal + executable permission preservation.
- [x] 4.2 Run targeted test suites (`config`, `grow-runtime`, `pager`, `cli`), build `grow`, verify fail-closed CLI startup live, record results in `verification.md`, and run `openspec validate --all --strict --no-interactive`.
