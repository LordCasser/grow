## Tasks

### 1. Typed Checkpoint Paths (`config`)
- [x] 1.1 Add `checkpoints_dir()` (`state/checkpoints/`) and `checkpoint_repo_dir(workspace_hash)` (`state/checkpoints/<ws-hash>.git`) to `config::GrowPaths`, create `state/checkpoints/` in `ensure_layout()`, and update `config` unit tests.

### 2. Shadow-Git Checkpoint Engine (`grow-runtime`)
- [x] 2.1 Replace `SafePointFileSnapshots` in `crates/grow-runtime/src/storage.rs` with `ShadowGitCheckpoints` (`open_deferred`, `open`, `capture_point_if_missing`, `rewind_to_point`, `fork_session_checkpoints`, `delete_session_checkpoints`) with isolated `GIT_INDEX_FILE`, user-config-independent git invocation, `.gitignore`/`.git` preservation, and safe symlink handling.
- [x] 2.2 Wire `ShadowGitCheckpoints` in `crates/grow-runtime/src/tools.rs` (capturing before file-edit AND shell tools `bash`/`run_terminal_cmd`/`run_terminal_command` when operating in workspace) and `crates/grow-runtime/src/controller.rs` (`open`/`create`, `/fork` ref sharing, `/rewind`, and `delete_session` ref pruning).

### 3. Tests, Docs & Verification
- [x] 3.1 Add comprehensive unit tests covering multi-turn edits + shell mutations (`rm`/`mv`/`chmod`/new files), `.gitignore` & user `.git/` preservation, symlink capture & adversarial symlink replacement safety, and `/fork` + `delete` ref isolation.
- [x] 3.2 Update `docs/architecture/README.md` and `crates/grow-runtime/README.md`, run `config`, `grow-runtime`, `pager`, `cli` tests + `cargo build --bin grow`, record `verification.md`, validate, and archive.
