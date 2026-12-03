# Proposal: Replace Base64 File Snapshots with Shadow-Git `/rewind` Checkpoints (Stage 4)

## Why

`/rewind` currently relies on `SafePointFileSnapshots`, which writes uncompressed base64 copies into `state/session-files/<sid>/file-baselines/<point>.json`, only hooks single-path file edit tools, completely misses `bash` mutations (`rm`, `mv`, `sed`, `chmod`, `cargo fmt`) and multi-file `apply_patch` changes, cannot restore created/deleted directories or symlinks, and duplicates full baseline files on every `/fork`.

Replacing `SafePointFileSnapshots` with a per-workspace bare shadow git repository under `$GROW_HOME/state/checkpoints/<ws-hash>.git` using per-session private `GIT_INDEX_FILE` and `refs/grow/<sid>/<point_id>` gives content-addressed deduplication, full coverage of both file-edit and shell mutations, native symlink and permission preservation without symlink-follow risks, `.gitignore` awareness, zero-copy fork ref sharing, and clean isolation from the user's real `.git` repository — explicitly operating under single-writer-per-session semantics.

## What Changes

- **Typed checkpoint paths (`config::GrowPaths`)**: Add `checkpoints_dir()` (`state/checkpoints/`) and `checkpoint_repo_dir(workspace_hash)` (`state/checkpoints/<ws-hash>.git`), initialized in `ensure_layout()`.
- **Shadow-git checkpoint engine (`grow-runtime/src/storage.rs`)**:
  - Replace `SafePointFileSnapshots` (`file-baselines/*.json`) with `ShadowGitCheckpoints` operating on bare repo `$GROW_HOME/state/checkpoints/<ws-hash>.git` with per-session index `$GROW_HOME/state/session-files/<sid>/checkpoint.index` and refs `refs/grow/<sid>/<point_id>`.
  - Capture workspace snapshots lazily and idempotently (at most once per `point_id`) before file-edit OR shell tools (`bash` / `run_terminal_cmd` / `run_terminal_command`), never modifying the user's `.git/` and never relying on user `git config` (`user.name`, `user.email`, `commit.gpgsign`).
  - Rewind computes the exact tree diff (`git diff-tree -r --name-status -z <target_tree> <current_tree>`), removes only non-ignored files added after `point_id` (leaving gitignored caches like `target/` / `node_modules/` intact), restores modified/deleted/type-changed paths via `git checkout-index -f` (unlinking adversarial symlinks instead of following them), and returns the restored path list.
  - `/fork` shares object history by copying/fetching `refs/grow/<parent_sid>/*` to `refs/grow/<child_sid>/*`; session deletion prunes `refs/grow/<sid>/*`.

## Impact

- Modified crates: `config`, `grow-runtime`.
- Updated specs: `session-timeline`.
- Updated developer docs: `docs/architecture/README.md`, `crates/grow-runtime/README.md`.
