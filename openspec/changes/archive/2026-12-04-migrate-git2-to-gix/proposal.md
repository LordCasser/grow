# Change: migrate-git2-to-gix

## Why

Grow already links pure-Rust `gix 0.86` (`gix-discover 0.54`, `gix-config 0.59`, `gix-status 0.33`) via `fast-worktree`, `hunk-tracker`, and `grow-gix-status`, yet still compiles and statically links the entire vendored C `libgit2-sys` (`git2 = "0.21"`) stack for 6 small read-only callers across `agent`, `grow-runtime`, `pager`, and `diagnostics` (plus `git2::Repository::init` test helpers). Removing `git2`/`libgit2-sys` eliminates duplicate Git C code from the release binary and speeds up cross-platform CI builds.

This is a pure internal dependency migration preserving all existing behavior and external contracts; `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Migrate `crates/codegen/agent/src/repo.rs` (`discover_worktree_root`) to single-level fail-closed path-only Git validation via `gix_discover::is_git` and replace the public `git2::Error` return type with a crate-owned `RepoDiscoverError` enum; expose `resolve_git_dir_at` for single-level `.git`/gitfile/bare gitdir resolution.
- Migrate `crates/codegen/agent/src/prompt/ignore.rs` (`get_global_gitignore_path`) from `git2::Config::open_default()` to `gix_config::File::from_globals()` with `~/` path interpolation and `[include]` support.
- Migrate `crates/grow-runtime/src/trust.rs` (`workspace_entity_identity`) to reuse `agent::repo::resolve_git_dir_at` for fail-closed single-level git metadata resolution.
- Migrate `crates/grow-runtime/src/worktree.rs` (`find_git_root_from_path`, `find_main_repo_root_from_path`, `remove_worktree_by_id_or_path`, `create_isolated_worktree`) to `gix::discover`, `gix::open`, `repo.head_commit()`, and full combined `repo.status(gix::progress::Discard)` with `grow_gix_status::with_budgeted_thread_limit` (covering staged `TreeIndex` + unstaged/untracked `IndexWorktree` + unborn HEAD).
- Migrate `crates/codegen/pager/src/git_info.rs` (`compute_snapshot`) to `gix::discover`, preserving branch/detached/unborn/worktree parity.
- Migrate `crates/codegen/diagnostics/src/context.rs` (`collect_git_context`) to `gix_discover::upwards`.
- Replace test-only `git2::Repository::init` calls across `agent`, `grow-runtime`, and `pager` with `gix::init` (and `git commit --allow-empty` in the single linked-worktree `agents_md` test), removing `git2` and `libgit2-sys` entirely from workspace manifests and `Cargo.lock`.
- Add adversarial unit tests covering corrupt `.git` inside trusted parent, bare repo, `$HOME` dotfiles repo, symlinked cwd, staged-only changes & unborn HEAD blocking `worktree remove`, and `core.excludesFile` with `~/` + `[include]`.

## Impact

- Affected specs: None (`skip_specs: true`).
- Affected code: `Cargo.toml`, `Cargo.lock`, `crates/codegen/agent/`, `crates/grow-runtime/`, `crates/codegen/pager/`, `crates/codegen/diagnostics/`.
