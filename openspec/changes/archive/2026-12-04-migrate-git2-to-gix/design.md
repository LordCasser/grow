# Design: migrate-git2-to-gix

## Security & Correctness Guardrails

1. **Single-level fail-closed path-only discovery (`agent/src/repo.rs` & `grow-runtime/src/trust.rs`)**:
   - **Never** use `gix_discover::upwards_opts` with `ceiling_dirs` for single-level probes because `gix_discover` can silently keep climbing or skip corrupt `.git` entries differently from fail-closed boundary semantics.
   - Instead, walk `cwd.ancestors()` manually (after `dunce::canonicalize(cwd)`):
     - If `dir.join(".git")` exists via `symlink_metadata` (catching regular dirs, gitfiles, symlinks, and dangling symlinks), validate it with `gix_discover::is_git(&dot_git)` (which checks `HEAD`, `objects/`, `refs/`, and `commondir` without reading `.git/config`). If invalid, **fail closed immediately** with `RepoDiscoverError::InvalidRepository` rather than climbing into a trusted parent.
     - Otherwise, check `gix_discover::is_git(dir)`: if `Ok(_)`, `dir` itself is a bare repository or gitdir, so stop immediately with `RepoDiscoverError::BareRepository` (or return `Ok(Some(dir))` in `resolve_git_dir_at`).
     - Otherwise, advance to the next ancestor.
   - Export `agent::repo::resolve_git_dir_at(&dir)` so `grow-runtime/src/trust.rs` shares the exact same single-level gitfile/dir validation for `commondir` resolution.

2. **Full uncommitted-change guard (`grow-runtime/src/worktree.rs`)**:
   - **Never** use `repo.is_dirty()` (omits untracked files) or `into_index_worktree_iter` (omits staged-only changes).
   - Use the combined `repo.status(gix::progress::Discard)` platform wrapped with `grow_gix_status::with_budgeted_thread_limit(...)`, explicitly repopulating `dirwalk_options` from `repo.dirwalk_options()` whenever `status.showUntrackedFiles = no` cleared it, then `.untracked_files(gix::status::UntrackedFiles::Collapsed)` and `.into_iter(Vec::<gix::bstr::BString>::new())`.
   - `gix::status` defaults `head_tree` to `Some(None)` which uses `head_tree_id_or_empty()`, yielding BOTH `Item::TreeIndex` (staged changes, including unborn HEAD) and `Item::IndexWorktree` (modified/deleted/untracked working-tree changes), while capping worker threads safely under `RLIMIT_NPROC` + `panic=abort`.
   - Fail closed (return `Err`) if `gix::open`, status setup, or any status item fails when `!force`, preventing silent destructive removal; `--force` still bypasses the check.
   - Absolutize relative paths via `std::path::absolute` before `gix::discover` in `find_git_root_from_path` / `find_main_repo_root_from_path` so returned paths stay absolute.

3. **Global gitignore (`agent/src/prompt/ignore.rs`)**:
   - Use locked `gix_config::File::from_globals()` (`default-features = false`, already compiled into `cli` via `gix`) which reads git installation, system, and global (`GIT_CONFIG_GLOBAL`, XDG, `~/.gitconfig`) files and follows `[include]` directives.
   - Read `core.excludesFile` via `cfg.path("core.excludesFile")` and interpolate `~/` using `$HOME`-first resolution (matching `gix_path::env::home_dir()` on both Unix and Windows, with `dirs::home_dir()` fallback), preserving the `~/.gitignore` fallback.

4. **Branch/worktree display parity (`pager/src/git_info.rs`)**:
   - Map `repo.head()` so `head.is_unborn()` yields `None`, `head.is_detached()` yields `Some(String::new())`, and symbolic heads yield `head.referent_name().map(|n| n.shorten().to_string())`, matching previous `git2` semantics across normal, slash-named, detached, and unborn repos.
   - Derive `main_repo_display` when `repo.git_dir() != repo.common_dir()` by canonicalizing/normalizing `repo.common_dir()` first (since `gix` keeps un-normalized `../..` segments in `common_dir`) before taking `.parent()`.
