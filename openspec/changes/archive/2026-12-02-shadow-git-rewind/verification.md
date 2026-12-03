# Verification — `shadow-git-rewind`

## Automated Tests

- `cargo test --offline -p config --lib -- --test-threads=1` — **88 passed, 0 failed** (including `GrowPaths::checkpoints_dir()`, `checkpoint_repo_dir()`, and `ensure_layout()`).
- `cargo test --offline -p grow-runtime --lib` — **51 passed, 0 failed**, including all new shadow-git checkpoint tests:
  - `storage::tests::shadow_git_checkpoints_rewind_multi_turn_edits_bash_and_preserve_gitignore` (multi-turn file edits + `bash` delete/move/chmod/create, `.gitignore` & user `.git/` preservation).
  - `storage::tests::shadow_git_checkpoints_preserve_symlinks_executable_mode_and_defeat_symlink_swap` (symlink preservation, executable bit preservation, adversarial symlink swap safety without following symlink).
  - `storage::tests::shadow_git_checkpoints_fork_shares_history_and_delete_prunes_only_target_session` (`/fork` ref copying & `delete_session` ref pruning without touching sibling sessions).
- `cargo test --offline -p pager --lib -- headless` — **97 passed, 0 failed**.
- `cargo test --offline -p cli --bin grow` — **2 passed, 0 failed**.
- `cargo build --offline --bin grow` — built `target/debug/grow` cleanly (zero errors).

## Real-Binary Live Verification

Executed `target/debug/grow --sandbox workspace --permission-mode always-approve -p ...` against an isolated `GROW_HOME` and mock OpenAI HTTP server issuing a `bash` tool call:
- `$GROW_HOME/state/sessions/<sid>/` contains only engine files: `['.lock', 'index', 'journal.jsonl']`.
- `$GROW_HOME/state/session-files/<sid>/` contains `['checkpoint.index', 'meta.json']` (legacy `file-baselines/` directory is gone).
- `$GROW_HOME/state/checkpoints/<ws-hash>.git` bare repo created with ref `refs/grow/<sid>/<point_id>`.
- `git ls-tree -r --name-only <ref>` verified exact pre-`bash` workspace snapshot (`['.gitignore', 'seed.txt']`): excluded `.gitignore`-d `ignored.tmp`, excluded `hello.txt` written by `bash`, and never created `.git/` inside the user workspace.

## Spec Validation

- `openspec validate --all --strict --no-interactive` — all specs and changes valid.
