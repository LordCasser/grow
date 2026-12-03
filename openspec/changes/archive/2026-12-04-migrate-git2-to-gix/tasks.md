# Tasks: migrate-git2-to-gix

- [x] 1. Add workspace dependencies `gix-discover` and `gix-config` (`default-features = false`, matching locked versions); remove `git2` from `agent`, `grow-runtime`, `pager`, and `diagnostics` `Cargo.toml` files.
- [x] 2. Migrate `crates/codegen/agent/src/repo.rs` (`discover_worktree_root`, `RepoDiscoverError`, `resolve_git_dir_at`) and `crates/codegen/agent/src/prompt/ignore.rs` (`get_global_gitignore_path`) to `gix-discover` / `gix-config`.
- [x] 3. Migrate `crates/grow-runtime/src/trust.rs` and `crates/grow-runtime/src/worktree.rs` (including full combined `gix::status` + `grow_gix_status::with_budgeted_thread_limit`) to `gix`.
- [x] 4. Migrate `crates/codegen/pager/src/git_info.rs` and `crates/codegen/diagnostics/src/context.rs` to `gix` / `gix-discover`.
- [x] 5. Replace test-only `git2::Repository::init` helpers across `agent`, `grow-runtime`, and `pager` with `gix::init` and add adversarial unit tests for discovery, worktree dirty detection, and global gitignore interpolation.
- [x] 6. Verify `cargo tree -p cli -i git2` and `-i libgit2-sys` are empty, run full tests across `agent`, `grow-runtime`, `pager`, and `diagnostics`, complete independent code review, write `verification.md`, validate, and archive.
