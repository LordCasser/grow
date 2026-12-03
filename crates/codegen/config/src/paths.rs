//! Canonical, pure-value filesystem path contract for `$GROW_HOME` (`~/.grow`).
//!
//! Resolution never creates directories on disk; callers that launch writable sessions
//! explicitly invoke [`GrowPaths::ensure_layout`] before applying OS sandboxing, while
//! read-only commands (`grow du`, `grow doctor`) remain completely side-effect-free.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static GROW_HOME: OnceLock<PathBuf> = OnceLock::new();

/// Canonicalize `path` via `dunce::canonicalize` when it exists, or canonicalize its
/// deepest existing ancestor and re-append the remaining relative components.
///
/// This guarantees macOS `/var` → `/private/var` normalization (needed by Seatbelt
/// subpath rules) and Windows verbatim-prefix (`\\?\`) stripping even before the target
/// directory has been created on disk.
pub fn canonicalize_grow_path(path: &Path) -> PathBuf {
    if let Ok(canon) = dunce::canonicalize(path) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = Some(path);
    while let Some(p) = cur {
        if let Ok(canon) = dunce::canonicalize(p) {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match p.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                cur = p.parent();
            }
            None => break,
        }
    }
    path.to_path_buf()
}

/// Pure-value layout view over a `$GROW_HOME` root directory.
///
/// Brand-neutral v3 layout:
/// - Root user files & project-symmetrical extensions: `config.toml`, `trust.toml`,
///   `AGENTS.md`, `agents/`, `skills/`, `hooks/`, `rules/`, `logo/`
/// - High-trust executables: `bin/grow`, `bin/vendor/`
/// - Durable machine state: `state/{sessions,session-files,checkpoints,worktrees/{sessions,pool},worktrees.db,drafts,last-copy.txt,ui.json}`
/// - Rebuildable caches: `cache/{downloads,completions,version.json,docs,bwrap-deny-file,bwrap-deny-dir}`
/// - Unified logs & diagnostics: `logs/{unified.jsonl,hooks.log,debug,traces,memtrace,crash,sandbox-events.jsonl}`
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GrowPaths {
    root: PathBuf,
}

impl GrowPaths {
    /// Construct a `GrowPaths` rooted at `root` (canonicalized once, no disk writes).
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let raw = root.into();
        Self {
            root: canonicalize_grow_path(&raw),
        }
    }

    /// Resolve `$GROW_HOME` (if set and non-empty), else `$HOME/.grow`, without creating
    /// any directory or caching process-globally. Returns `None` when neither resolves.
    pub fn resolve() -> Option<Self> {
        if let Ok(v) = std::env::var("GROW_HOME")
            && !v.trim().is_empty()
        {
            return Some(Self::from_root(PathBuf::from(v)));
        }
        #[allow(deprecated)]
        let home = std::env::home_dir()?;
        Some(Self::from_root(home.join(".grow")))
    }

    /// Resolve like [`Self::resolve`], falling back to `./.grow` when no home resolves.
    pub fn resolve_or_default() -> Self {
        Self::resolve().unwrap_or_else(|| Self::from_root(PathBuf::from(".grow")))
    }

    /// Root `$GROW_HOME` path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Explicitly create the core runtime directory buckets before sandbox enforcement.
    /// Never called by read-only resolution (`resolve`, `grow du`, `grow doctor`).
    pub fn ensure_layout(&self) -> std::io::Result<()> {
        for dir in [
            self.root(),
            &self.bin_dir(),
            &self.state_dir(),
            &self.sessions_dir(),
            &self.session_files_root(),
            &self.checkpoints_dir(),
            &self.worktrees_sessions_dir(),
            &self.worktrees_pool_dir(),
            &self.drafts_dir(),
            &self.cache_dir(),
            &self.logs_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    // ── User-authored config & project-symmetrical extensions ────────────────

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn trust_file(&self) -> PathBuf {
        self.root.join("trust.toml")
    }

    pub fn agents_md_file(&self) -> PathBuf {
        self.root.join("AGENTS.md")
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.root.join("agents")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    pub fn hooks_dir(&self) -> PathBuf {
        self.root.join("hooks")
    }

    pub fn rules_dir(&self) -> PathBuf {
        self.root.join("rules")
    }

    pub fn logo_dir(&self) -> PathBuf {
        self.root.join("logo")
    }

    // ── High-trust executables (`bin/`) ──────────────────────────────────────

    pub fn bin_dir(&self) -> PathBuf {
        self.root.join("bin")
    }

    pub fn grow_binary(&self) -> PathBuf {
        let name = if cfg!(windows) { "grow.exe" } else { "grow" };
        self.bin_dir().join(name)
    }

    pub fn vendor_dir(&self) -> PathBuf {
        self.bin_dir().join("vendor")
    }

    /// Versioned managed `grow` release binaries targeted by `bin/grow` symlinks.
    /// Kept under high-trust `bin/` (not `cache/`) so clearing `cache/` never dangles `bin/grow`.
    pub fn releases_dir(&self) -> PathBuf {
        self.bin_dir().join("releases")
    }

    // ── Durable machine state (`state/`) ─────────────────────────────────────

    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// Pure session engine volume root (`$GROW_HOME/state/sessions/`, `sessions_dir = ""`).
    /// Grow host and tool code MUST NEVER write non-engine files inside this directory.
    pub fn sessions_dir(&self) -> PathBuf {
        self.state_dir().join("sessions")
    }

    pub fn session_volume_dir(&self, session_id: &str) -> PathBuf {
        self.sessions_dir().join(session_id)
    }

    /// Root for Grow host/tool per-session files (`$GROW_HOME/state/session-files/`).
    pub fn session_files_root(&self) -> PathBuf {
        self.state_dir().join("session-files")
    }

    pub fn session_files_dir(&self, session_id: &str) -> PathBuf {
        self.session_files_root().join(session_id)
    }

    /// Root for per-workspace bare shadow git `/rewind` checkpoint repos (`$GROW_HOME/state/checkpoints/`).
    pub fn checkpoints_dir(&self) -> PathBuf {
        self.state_dir().join("checkpoints")
    }

    /// Per-workspace bare shadow git repository (`$GROW_HOME/state/checkpoints/<ws-hash>.git`).
    pub fn checkpoint_repo_dir(&self, workspace_hash: &str) -> PathBuf {
        self.checkpoints_dir().join(format!("{workspace_hash}.git"))
    }

    pub fn worktrees_root(&self) -> PathBuf {
        self.state_dir().join("worktrees")
    }

    pub fn worktrees_sessions_dir(&self) -> PathBuf {
        self.worktrees_root().join("sessions")
    }

    pub fn worktrees_pool_dir(&self) -> PathBuf {
        self.worktrees_root().join("pool")
    }

    pub fn worktrees_db_file(&self) -> PathBuf {
        self.state_dir().join("worktrees.db")
    }

    pub fn drafts_dir(&self) -> PathBuf {
        self.state_dir().join("drafts")
    }

    pub fn clipboard_file(&self) -> PathBuf {
        self.state_dir().join("last-copy.txt")
    }

    pub fn ui_state_file(&self) -> PathBuf {
        self.state_dir().join("ui.json")
    }

    // ── Rebuildable cache (`cache/`) ─────────────────────────────────────────

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn completions_dir(&self) -> PathBuf {
        self.cache_dir().join("completions")
    }

    pub fn version_file(&self) -> PathBuf {
        self.cache_dir().join("version.json")
    }

    pub fn docs_dir(&self) -> PathBuf {
        self.cache_dir().join("docs")
    }

    pub fn bwrap_deny_file(&self) -> PathBuf {
        self.cache_dir().join("bwrap-deny-file")
    }

    pub fn bwrap_deny_dir(&self) -> PathBuf {
        self.cache_dir().join("bwrap-deny-dir")
    }

    // ── Unified diagnostics & logs (`logs/`) ─────────────────────────────────

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn unified_log_file(&self) -> PathBuf {
        self.logs_dir().join("unified.jsonl")
    }

    pub fn hooks_log_file(&self) -> PathBuf {
        self.logs_dir().join("hooks.log")
    }

    pub fn debug_logs_dir(&self) -> PathBuf {
        self.logs_dir().join("debug")
    }

    pub fn traces_dir(&self) -> PathBuf {
        self.logs_dir().join("traces")
    }

    pub fn memtrace_dir(&self) -> PathBuf {
        self.logs_dir().join("memtrace")
    }

    pub fn crash_dir(&self) -> PathBuf {
        self.logs_dir().join("crash")
    }

    pub fn sandbox_events_file(&self) -> PathBuf {
        self.logs_dir().join("sandbox-events.jsonl")
    }
}

/// The default user grow directory (`~/.grow`, canonicalized) used when `GROW_HOME` is unset.
pub fn default_grow_home() -> PathBuf {
    #[allow(deprecated)]
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("."));
    canonicalize_grow_path(&home.join(".grow"))
}

/// Process-cached user grow home root (`$GROW_HOME` or `~/.grow`), canonicalized once
/// without implicitly creating directories on disk.
pub fn grow_home() -> PathBuf {
    GROW_HOME
        .get_or_init(|| GrowPaths::resolve_or_default().root)
        .clone()
}

/// Process-cached [`GrowPaths`] view over [`grow_home`].
pub fn grow_paths() -> GrowPaths {
    GrowPaths { root: grow_home() }
}

/// The user-global grow home, returning `Some` only when `$GROW_HOME` or `$HOME` genuinely
/// resolves (never falling back to a cwd-relative `./.grow`).
pub fn user_grow_home() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("GROW_HOME")
        && !v.trim().is_empty()
    {
        return Some(canonicalize_grow_path(Path::new(&v)));
    }
    #[allow(deprecated)]
    let home = std::env::home_dir()?;
    Some(canonicalize_grow_path(&home.join(".grow")))
}

/// Canonical grow application path: `$GROW_HOME/bin/grow` (Unix) or `grow.exe` (Windows).
pub fn grow_application() -> PathBuf {
    grow_application_in(&grow_home())
}

/// [`grow_application`] under an explicit home instead of `$GROW_HOME`.
pub fn grow_application_in(home: &Path) -> PathBuf {
    GrowPaths::from_root(home).grow_binary()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn default_grow_home_has_no_verbatim_prefix() {
        let p = default_grow_home();
        let s = p.to_string_lossy();
        assert!(
            !s.starts_with(r"\\?\"),
            "default_grow_home() must not return a Windows verbatim path: {s}"
        );
    }

    #[test]
    fn grow_paths_from_root_is_pure_and_canonicalizes_nonexistent_leaf() {
        let tmp = TempDir::new().unwrap();
        let leaf = tmp.path().join("custom-grow-home");
        assert!(!leaf.exists());

        let paths = GrowPaths::from_root(&leaf);
        // Must not implicitly create directories on construction.
        assert!(!leaf.exists());

        // Canonical ancestor matches dunce::canonicalize(tmp.path()).
        let canon_tmp = dunce::canonicalize(tmp.path()).unwrap();
        assert_eq!(paths.root(), canon_tmp.join("custom-grow-home"));
        assert_eq!(paths.config_file(), paths.root().join("config.toml"));
        assert_eq!(paths.trust_file(), paths.root().join("trust.toml"));
        assert_eq!(paths.vendor_dir(), paths.root().join("bin/vendor"));
        assert_eq!(paths.sessions_dir(), paths.root().join("state/sessions"));
        assert_eq!(
            paths.session_files_dir("s1"),
            paths.root().join("state/session-files/s1")
        );
        assert_eq!(
            paths.checkpoint_repo_dir("abcd1234"),
            paths.root().join("state/checkpoints/abcd1234.git")
        );
        assert_eq!(
            paths.worktrees_sessions_dir(),
            paths.root().join("state/worktrees/sessions")
        );
        assert_eq!(
            paths.worktrees_pool_dir(),
            paths.root().join("state/worktrees/pool")
        );
        assert_eq!(
            paths.worktrees_db_file(),
            paths.root().join("state/worktrees.db")
        );
        assert_eq!(paths.releases_dir(), paths.root().join("bin/releases"));
        assert_eq!(paths.version_file(), paths.root().join("cache/version.json"));
        assert_eq!(paths.crash_dir(), paths.root().join("logs/crash"));
        assert_eq!(
            paths.sandbox_events_file(),
            paths.root().join("logs/sandbox-events.jsonl")
        );
    }

    #[test]
    fn ensure_layout_creates_expected_tiered_directories() {
        let tmp = TempDir::new().unwrap();
        let paths = GrowPaths::from_root(tmp.path().join("grow-home"));
        paths.ensure_layout().unwrap();

        for dir in [
            paths.bin_dir(),
            paths.sessions_dir(),
            paths.session_files_root(),
            paths.checkpoints_dir(),
            paths.worktrees_sessions_dir(),
            paths.worktrees_pool_dir(),
            paths.drafts_dir(),
            paths.cache_dir(),
            paths.logs_dir(),
        ] {
            assert!(dir.is_dir(), "expected layout dir {}", dir.display());
        }
    }
}
