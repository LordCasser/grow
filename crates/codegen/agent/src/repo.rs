//! Shared git-repo dir-chain primitive.
//!
//! Path-only Git discovery + one cwd→root walk, reused across the many repo-local
//! config marker checks the folder-trust gate runs back-to-back. Lives in its
//! own module (rather than `discovery`) because it is a generic repo-walk
//! primitive consumed cross-crate by `workspace`, not agent-definition
//! discovery.

use std::path::{Path, PathBuf};

/// Failure discovering a Git checkout boundary without reading repository config.
#[derive(Debug, thiserror::Error)]
pub enum RepoDiscoverError {
    #[error("no Git checkout found")]
    NotFound,
    #[error("bare repository has no checkout root")]
    BareRepository,
    #[error("invalid Git repository metadata at '{}': {message}", path.display())]
    InvalidRepository { path: PathBuf, message: String },
    #[error("failed to inspect path: {0}")]
    Io(#[from] std::io::Error),
}

enum GitDirProbe {
    Checkout(PathBuf),
    Bare(PathBuf),
    None,
}

fn probe_git_dir_at(dir: &Path) -> Result<GitDirProbe, RepoDiscoverError> {
    let dot_git = dir.join(".git");
    match std::fs::symlink_metadata(&dot_git) {
        Ok(_) => {
            let kind = gix_discover::is_git(&dot_git).map_err(|error| {
                RepoDiscoverError::InvalidRepository {
                    path: dot_git.clone(),
                    message: error.to_string(),
                }
            })?;
            let git_dir = match kind {
                gix_discover::repository::Kind::WorkTree {
                    linked_git_dir: Some(git_dir),
                }
                | gix_discover::repository::Kind::Submodule { git_dir } => git_dir,
                _ => dot_git,
            };
            Ok(GitDirProbe::Checkout(git_dir))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if gix_discover::is_git(dir).is_ok() {
                Ok(GitDirProbe::Bare(dir.to_path_buf()))
            } else {
                Ok(GitDirProbe::None)
            }
        }
        Err(error) => Err(RepoDiscoverError::Io(error)),
    }
}

/// Validate Git metadata at `dir` only (single-level, fail-closed, without
/// opening repository configuration or climbing to parent directories).
///
/// Returns `Ok(Some(git_dir))` when `dir` is a valid checkout (resolving `.git`
/// directories and `gitdir:` files) or bare repository, `Ok(None)` when `dir`
/// has no Git metadata, and `Err` if a `.git` entry exists at `dir` but is
/// corrupt or unreadable.
pub fn resolve_git_dir_at(dir: &Path) -> Result<Option<PathBuf>, RepoDiscoverError> {
    match probe_git_dir_at(dir)? {
        GitDirProbe::Checkout(git_dir) | GitDirProbe::Bare(git_dir) => Ok(Some(git_dir)),
        GitDirProbe::None => Ok(None),
    }
}

/// Find the checkout boundary without opening repository configuration.
///
/// Opening the full repository can hydrate cloud files and fail on config that
/// is irrelevant to directory discovery. Instead, probe one ancestor level at a
/// time with `gix_discover::is_git` (failing closed on corrupt `.git` entries
/// or bare repositories) so the returned checkout boundary is unambiguous.
pub fn discover_worktree_root(cwd: &Path) -> Result<PathBuf, RepoDiscoverError> {
    let cwd = dunce::canonicalize(cwd)?;
    for dir in cwd.ancestors() {
        match probe_git_dir_at(dir)? {
            GitDirProbe::Bare(_) => return Err(RepoDiscoverError::BareRepository),
            GitDirProbe::Checkout(_) => return Ok(dir.to_path_buf()),
            GitDirProbe::None => {}
        }
    }
    Err(RepoDiscoverError::NotFound)
}

/// The git worktree root for `cwd` (if any) plus the directory chain from `cwd`
/// up to that root (inclusive, cwd-first), resolved with path-only Git discovery
/// and ONE upward walk.
///
/// The folder-trust gate's `repo_configs_present` probes a dozen repo-local
/// code-exec markers (`.grow/mcp.json`, `.grow/config.toml`, project plugin and
/// Agent directories, …) back-to-back on the Agent startup path. Each
/// marker walker used to run its own `discover` + cwd→root walk; sharing one
/// `RepoDirChain` collapses that to a single traversal (each redundant syscall
/// is taxed 10-100x on Windows, and on a non-git dir each `discover` walks to
/// the filesystem root). Both the gate and the real loaders consume the same
/// chain via `*_in` walker variants, so detection can't drift from loading.
///
/// The public cwd-taking delegators (`find_project_configs`,
/// `project_plugin_dirs`, `project_agent_dirs`, …) now resolve through this
/// chain too, so their non-gate callers (config watcher, reloader, the mcp/
/// config loaders, inspect, and mcp_doctor) gain the per-level canonicalize
/// below. That is deliberate: all those callers are cold (startup / file-change /
/// session-setup / manual commands), never per-keystroke, and the canonical stop
/// is strictly more correct.
///
/// Outside a git repo `git_root` is `None` and `dirs` is just `[cwd]`, matching
/// every walker's no-repo branch (probe `cwd` only).
#[derive(Debug, Clone)]
pub struct RepoDirChain {
    /// Git worktree root (`workdir`), or `None` when `cwd` is not inside a repo.
    pub git_root: Option<PathBuf>,
    /// `cwd` up to and including `git_root`, cwd-first (`[cwd]` with no repo).
    pub dirs: Vec<PathBuf>,
}

impl RepoDirChain {
    /// Resolve the chain without opening Git configuration.
    pub fn resolve(cwd: &Path) -> Self {
        let git_root = discover_worktree_root(cwd)
            .ok()
            // Home-is-a-git-repo (dotfiles in $HOME): a discovery that walks up
            // to $HOME must NOT treat the whole home subtree as one repo, or
            // home-level `.grow`/`.mcp.json`/plugins would look repo-local. Drop
            // it so cwd is handled as no-repo (probe cwd only). Home is compared
            // canonically to match the symlink handling in the walk below.
            .filter(|root| !is_home_dir(root));

        let mut dirs = Vec::new();
        if let Some(ref root) = git_root {
            // Canonicalize only for the stop test so a symlinked cwd/ancestor
            // still halts AT the worktree root instead of over-walking to the
            // filesystem root; pushed dirs keep their original spelling (callers
            // `join` markers onto them, which resolve the same either way). The
            // per-level canonicalize is required to stop at root through a
            // symlinked ancestor while keeping raw spelling — do NOT reduce to a
            // 2-call `starts_with` variant (it would mis-handle a mid-chain
            // absolute symlink and reintroduce the over-walk).
            let root_canonical = dunce::canonicalize(root).unwrap_or_else(|_| root.clone());
            let mut current = Some(cwd.to_path_buf());
            while let Some(dir) = current {
                let dir_canonical = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                let parent = dir.parent().map(|p| p.to_path_buf());
                dirs.push(dir);
                if dir_canonical == root_canonical {
                    break;
                }
                current = parent;
            }
        } else {
            dirs.push(cwd.to_path_buf());
        }

        Self { git_root, dirs }
    }
}

/// Whether `path` canonicalizes to the user's home directory. Local (not reused
/// from `workspace`, which depends on THIS crate) to keep the dep edge
/// one-way; backs the home-is-dotfiles guard in [`RepoDirChain::resolve`].
fn is_home_dir(path: &Path) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    let canon = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(path) == canon(&home)
}

/// Existing `<dir>/<subdir>` directories under each dir of a precomputed
/// cwd→git-root chain ([`RepoDirChain::dirs`]), in chain order (cwd-first, then
/// each `subdirs` entry in order). Shared body for the project plugin/agent dir
/// walkers so the byte-identical double-loop lives in one place.
pub(crate) fn existing_subdirs_along(chain_dirs: &[PathBuf], subdirs: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in chain_dirs {
        for subdir in subdirs {
            let candidate = dir.join(subdir);
            if candidate.is_dir() {
                found.push(candidate);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    /// RAII guard: set an env var, restore the prior value (or unset) on drop,
    /// so a test never leaves process-global env pointing at a dropped tempdir.
    struct EnvVarGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let prev = std::env::var_os(key);
            unsafe { std::env::set_var(key, value) };
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => unsafe { std::env::set_var(self.key, v) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
    }

    #[test]
    fn resolve_in_repo_yields_cwd_to_root_chain() {
        // A git-init'd tmp with a 2-deep subdir: the chain is cwd→root inclusive,
        // cwd-first, in the dirs' original spelling, and `git_root` is the root.
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let nested = tmp.path().join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();

        let chain = RepoDirChain::resolve(&nested);
        assert_eq!(
            chain.dirs,
            vec![
                nested.clone(),
                tmp.path().join("a"),
                tmp.path().to_path_buf(),
            ]
        );
        // `git_root` is the canonical worktree root; compare by canonical form
        // so a `/tmp`→`/private/tmp` symlink doesn't fail the test.
        let root = chain.git_root.expect("inside a repo");
        assert_eq!(
            dunce::canonicalize(&root).unwrap(),
            dunce::canonicalize(tmp.path()).unwrap()
        );
    }

    #[test]
    fn resolve_does_not_require_readable_git_config() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        std::fs::write(tmp.path().join(".git/config"), "[invalid config").unwrap();
        assert!(gix::open(tmp.path()).is_err());
        let nested = tmp.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();

        let chain = RepoDirChain::resolve(&nested);
        assert_eq!(
            chain
                .git_root
                .map(|root| dunce::canonicalize(root).unwrap()),
            Some(dunce::canonicalize(tmp.path()).unwrap()),
        );
        assert_eq!(
            chain.dirs,
            vec![nested, tmp.path().join("a"), tmp.path().to_path_buf()]
        );
    }

    #[test]
    fn discover_resolves_relative_gitfile_without_config() {
        let tmp = tempfile::tempdir().unwrap();
        let checkout = tmp.path().join("checkout");
        gix::init(&checkout).unwrap();
        std::fs::rename(checkout.join(".git"), tmp.path().join("gitstore")).unwrap();
        std::fs::write(checkout.join(".git"), "gitdir: ../gitstore\n").unwrap();
        std::fs::write(tmp.path().join("gitstore/config"), "[invalid config").unwrap();
        let nested = checkout.join("src/nested");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            discover_worktree_root(&nested).unwrap(),
            dunce::canonicalize(checkout).unwrap()
        );
    }

    #[test]
    fn discover_stops_at_bare_repository_inside_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let bare = tmp.path().join("bare.git");
        gix::init_bare(&bare).unwrap();
        let error = discover_worktree_root(&bare).unwrap_err();
        assert!(matches!(error, RepoDiscoverError::BareRepository));
    }

    #[test]
    fn discover_rejects_invalid_gitfile() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let nested = tmp.path().join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join(".git"), "invalid gitfile").unwrap();
        let error = discover_worktree_root(&nested).unwrap_err();
        assert!(matches!(error, RepoDiscoverError::InvalidRepository { .. }));
    }

    #[test]
    fn discover_fails_closed_on_corrupt_dot_git_dir_inside_trusted_parent() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let nested = tmp.path().join("nested");
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        let error = discover_worktree_root(&nested).unwrap_err();
        assert!(
            matches!(error, RepoDiscoverError::InvalidRepository { .. }),
            "corrupt .git directory must fail closed rather than climbing into parent: {error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn discover_and_resolve_fail_closed_on_dangling_dot_git_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let nested = tmp.path().join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("does-not-exist"), nested.join(".git")).unwrap();
        assert!(matches!(
            discover_worktree_root(&nested).unwrap_err(),
            RepoDiscoverError::InvalidRepository { .. }
        ));
        assert!(matches!(
            resolve_git_dir_at(&nested).unwrap_err(),
            RepoDiscoverError::InvalidRepository { .. }
        ));
    }

    #[test]
    fn discover_stops_when_cwd_is_dot_git_dir() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let err = discover_worktree_root(&tmp.path().join(".git")).unwrap_err();
        assert!(matches!(err, RepoDiscoverError::BareRepository));
    }

    #[test]
    fn resolve_git_dir_at_follows_linked_worktree_gitfile() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        gix::init(&main).unwrap();
        let wt_git_dir = main.join(".git/worktrees/wt1");
        std::fs::create_dir_all(&wt_git_dir).unwrap();
        std::fs::write(wt_git_dir.join("HEAD"), "ref: refs/heads/wt1\n").unwrap();
        std::fs::write(wt_git_dir.join("commondir"), "../..\n").unwrap();
        let wt = tmp.path().join("wt1");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", wt_git_dir.display()),
        )
        .unwrap();

        let resolved = resolve_git_dir_at(&wt).unwrap().expect("resolved git dir");
        assert_eq!(
            dunce::canonicalize(resolved).unwrap(),
            dunce::canonicalize(wt_git_dir).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn discover_resolves_checkout_through_directory_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let checkout = tmp.path().join("checkout");
        gix::init(&checkout).unwrap();
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(checkout.join("src"), &alias).unwrap();
        assert_eq!(
            discover_worktree_root(&alias).unwrap(),
            dunce::canonicalize(checkout).unwrap()
        );
    }

    #[test]
    fn resolve_outside_repo_is_cwd_only() {
        // A non-git tmp: no discovery hit, so the chain is just `[cwd]` and there
        // is no git root. Only assert the no-repo shape when the temp dir is
        // genuinely outside any repo (a dev/CI checkout may place $TMPDIR inside
        // a larger git worktree).
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        if gix_discover::upwards(&plain).is_err() {
            let chain = RepoDirChain::resolve(&plain);
            assert_eq!(chain.dirs, vec![plain]);
            assert_eq!(chain.git_root, None);
        }
    }

    #[test]
    #[serial(home_env)]
    fn resolve_treats_home_git_repo_as_no_repo() {
        // Home-is-a-git-repo (dotfiles in $HOME): discovery walks up to $HOME,
        // but the guard drops that root so a subdir resolves as no-repo (probe
        // cwd only) instead of spanning the whole home subtree. $HOME is guarded
        // (dirs::home_dir reads it) and canonicalized to match the guard.
        let tmp = tempfile::tempdir().unwrap();
        let home = dunce::canonicalize(tmp.path()).unwrap();
        gix::init(&home).unwrap();
        let _home_guard = EnvVarGuard::set("HOME", &home);
        let sub = home.join("proj");
        std::fs::create_dir_all(&sub).unwrap();

        let chain = RepoDirChain::resolve(&sub);
        assert_eq!(chain.git_root, None, "a home-dir git root must be dropped");
        assert_eq!(chain.dirs, vec![sub]);
    }

    #[test]
    #[serial(home_env)]
    fn resolve_keeps_non_home_git_root() {
        // The guard is home-EXACT: a git root that is NOT $HOME still resolves
        // normally (no over-trigger), so $HOME points at an unrelated dir here.
        let home = tempfile::tempdir().unwrap();
        let _home_guard = EnvVarGuard::set("HOME", home.path());
        let repo = tempfile::tempdir().unwrap();
        gix::init(repo.path()).unwrap();
        let sub = repo.path().join("pkg");
        std::fs::create_dir_all(&sub).unwrap();

        let chain = RepoDirChain::resolve(&sub);
        let root = chain.git_root.expect("a non-home git root must be kept");
        assert_eq!(
            dunce::canonicalize(&root).unwrap(),
            dunce::canonicalize(repo.path()).unwrap()
        );
    }
}
