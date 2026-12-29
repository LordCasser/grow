//! Host-owned Git worktree management over `fast-worktree` and `gix`.
//!
//! Provides direct in-process worktree creation, removal, metadata DB queries,
//! garbage collection, label resolution, and session/subagent worktree isolation
//! without any ACP RPC or intermediate workspace crate.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
pub use fast_worktree::{
    CreationMode, DbStats, GcOptions, GcReport, IgnoredFilesMode, ListFilter, RebuildReport,
    WorkingTreeMode, WorktreeBuilder, WorktreeDb, WorktreeKind, WorktreeRecord,
    WorktreeStatus as FastWorktreeStatus, gc_worktrees, id_from_path, maybe_auto_gc_default,
    now_epoch_secs, rebuild_worktree_db, remove_worktree as remove_fast_worktree,
    repo_name_from_path, resolve_grow_home,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeCopyMode {
    Clean,
    #[default]
    Dirty,
    DirtyWithIgnored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeType {
    #[default]
    Linked,
    Standalone,
    Git,
}

impl WorktreeType {
    pub fn to_creation_mode(self) -> CreationMode {
        match self {
            Self::Linked => CreationMode::Linked,
            Self::Standalone => CreationMode::Standalone,
            Self::Git => CreationMode::GitCheckout,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreDegree {
    #[default]
    Full,
    HeadOnly,
}

fn absolutize_for_discover(start: &Path) -> PathBuf {
    if start.is_relative() {
        std::path::absolute(start).unwrap_or_else(|_| start.to_path_buf())
    } else {
        start.to_path_buf()
    }
}

pub fn find_git_root_from_path(start: &Path) -> Result<PathBuf> {
    let abs = absolutize_for_discover(start);
    let repo = gix::discover(&abs)
        .with_context(|| format!("'{}' is not inside a git repository", start.display()))?;
    repo.workdir()
        .map(dunce::simplified)
        .map(Path::to_path_buf)
        .context("bare git repositories do not have a working directory")
}

pub fn find_main_repo_root_from_path(start: &Path) -> Result<PathBuf> {
    let abs = absolutize_for_discover(start);
    let repo = gix::discover(&abs)
        .with_context(|| format!("'{}' is not inside a git repository", start.display()))?;
    let commondir = dunce::canonicalize(repo.common_dir())
        .unwrap_or_else(|_| repo.common_dir().to_path_buf());
    if commondir.file_name().is_some_and(|n| n == ".git")
        && let Some(parent) = commondir.parent()
    {
        return Ok(dunce::simplified(parent).to_path_buf());
    }
    find_git_root_from_path(&abs)
}

pub fn open_db() -> Result<WorktreeDb> {
    WorktreeDb::open_default()
}

pub fn list_worktrees(
    repo: Option<&str>,
    types: &[String],
    include_all: bool,
) -> Result<Vec<WorktreeRecord>> {
    let db = open_db()?;
    let kind = if types.len() == 1 {
        Some(WorktreeKind::from_str_lossy(&types[0]))
    } else {
        None
    };
    let filter = ListFilter {
        repo_name: repo.map(str::to_owned),
        source_repo: None,
        kind,
        status: None,
        include_dead: include_all,
    };
    let mut records = db.list(&filter)?;
    if types.len() > 1 {
        records.retain(|r| types.iter().any(|t| t == r.kind.as_str()));
    }
    Ok(records)
}

pub fn show_worktree(id_or_path: &str) -> Result<Option<WorktreeRecord>> {
    open_db()?.get(id_or_path)
}

pub fn gc_worktrees_mgmt(
    dry_run: bool,
    max_age_secs: Option<i64>,
    force: bool,
) -> Result<GcReport> {
    let db = open_db()?;
    let opts = GcOptions {
        max_age_secs,
        force,
        dry_run,
        skip_kinds: if force {
            vec![]
        } else {
            vec![WorktreeKind::Subagent]
        },
        ..Default::default()
    };
    gc_worktrees(&db, &opts)
}

pub fn worktree_db_stats() -> Result<DbStats> {
    open_db()?.stats()
}

pub fn worktree_db_rebuild() -> Result<RebuildReport> {
    let home = resolve_grow_home()?;
    let db = WorktreeDb::open(&home)?;
    rebuild_worktree_db(&db, &home)
}

pub fn worktree_db_path() -> Result<PathBuf> {
    Ok(config::GrowPaths::from_root(resolve_grow_home()?).worktrees_db_file())
}

#[derive(Debug, Clone)]
pub struct RemoveWorktreeOutcome {
    pub removed: bool,
    pub resolved_path: String,
}

pub fn remove_worktree_by_id_or_path(
    id_or_path: &str,
    force: bool,
    dry_run: bool,
) -> Result<RemoveWorktreeOutcome> {
    let db = open_db()?;
    let resolved = if let Some(rec) = db.get(id_or_path)? {
        rec.path
    } else {
        let p = PathBuf::from(id_or_path);
        if !p.exists() {
            bail!("worktree not found: {id_or_path}");
        }
        p
    };
    let resolved_str = resolved.display().to_string();
    if dry_run {
        return Ok(RemoveWorktreeOutcome {
            removed: false,
            resolved_path: resolved_str,
        });
    }
    if !force {
        let dirty = worktree_has_uncommitted_changes(&resolved).with_context(|| {
            format!(
                "failed to verify uncommitted changes in worktree '{resolved_str}' (pass --force to remove)"
            )
        })?;
        if dirty {
            bail!("worktree '{resolved_str}' has uncommitted changes (pass --force to remove)");
        }
    }
    remove_fast_worktree(&resolved)?;
    let _ = db.unregister_by_path(&resolved);
    Ok(RemoveWorktreeOutcome {
        removed: true,
        resolved_path: resolved_str,
    })
}

/// Inspect full repository status (staged `TreeIndex` + unstaged/untracked `IndexWorktree`,
/// including unborn HEAD) using `gix` with budgeted thread concurrency.
///
/// Fails closed (returns `Err`) if the repository or status scan cannot be read so
/// callers never silently treat an unreadable worktree as clean without `--force`.
fn worktree_has_uncommitted_changes(worktree: &Path) -> Result<bool> {
    let repo = gix::open(worktree)
        .with_context(|| format!("failed to open git worktree '{}'", worktree.display()))?;
    let status = repo
        .status(gix::progress::Discard)
        .context("failed to initialize git status")?;
    // If `status.showUntrackedFiles = no` is configured globally or locally,
    // `repo.status()` clears `dirwalk_options` to `None`, making `.untracked_files(...)`
    // a no-op. Re-populate `dirwalk_options` so untracked files always block non-forced removal.
    let dirwalk_opts = repo
        .dirwalk_options()
        .context("failed to configure dirwalk options")?;
    let status = grow_gix_status::with_budgeted_thread_limit(status)
        .index_worktree_options_mut(|opts| {
            if opts.dirwalk_options.is_none() {
                opts.dirwalk_options = Some(dirwalk_opts);
            }
        })
        .untracked_files(gix::status::UntrackedFiles::Collapsed);
    let mut iter = status
        .into_iter(Vec::<gix::bstr::BString>::new())
        .context("failed to start git status scan")?;
    if let Some(item) = iter.next() {
        let _ = item.context("failed to inspect worktree status")?;
        return Ok(true);
    }
    Ok(false)
}

pub fn parse_duration_secs(raw: &str) -> Result<i64> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("duration must not be empty");
    }
    if let Ok(secs) = s.parse::<i64>() {
        return Ok(secs);
    }
    let (num_str, mult) = if let Some(n) = s.strip_suffix('s') {
        (n, 1_i64)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60_i64)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600_i64)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86_400_i64)
    } else if let Some(n) = s.strip_suffix('w') {
        (n, 7 * 86_400_i64)
    } else {
        bail!("invalid duration '{raw}' (expected e.g. 30m, 24h, 7d)");
    };
    let val: i64 = num_str
        .trim()
        .parse()
        .with_context(|| format!("invalid duration number in '{raw}'"))?;
    Ok(val.saturating_mul(mult))
}

pub fn run_auto_gc_best_effort() {
    if let Err(err) = maybe_auto_gc_default() {
        tracing::debug!(%err, "auto worktree gc skipped");
    }
}

pub fn lookup_worktree_label(cwd: &str) -> Option<String> {
    let home = resolve_grow_home().ok()?;
    let paths = config::GrowPaths::from_root(&home);
    let wt_root = dunce::canonicalize(paths.worktrees_sessions_dir()).ok()?;
    let canonical_cwd = dunce::canonicalize(cwd).ok()?;
    if !canonical_cwd.starts_with(&wt_root) || canonical_cwd == wt_root {
        return None;
    }
    let db = WorktreeDb::open(&home).ok()?;
    for ancestor in canonical_cwd.ancestors() {
        if ancestor == wt_root {
            break;
        }
        if let Ok(Some(rec)) = db.get(&ancestor.to_string_lossy())
            && let Some(meta) = rec.metadata.as_ref()
            && let Some(label) = meta.get("label").and_then(|v| v.as_str())
            && !label.is_empty()
        {
            return Some(label.to_owned());
        }
    }
    None
}

pub fn touch_worktree_for_cwd(cwd: &str) {
    let Ok(home) = resolve_grow_home() else {
        return;
    };
    let paths = config::GrowPaths::from_root(&home);
    let Ok(wt_root) = dunce::canonicalize(paths.worktrees_sessions_dir()) else {
        return;
    };
    let Ok(canonical_cwd) = dunce::canonicalize(cwd) else {
        return;
    };
    if !canonical_cwd.starts_with(&wt_root) || canonical_cwd == wt_root {
        return;
    }
    let Ok(db) = WorktreeDb::open(&home) else {
        return;
    };
    for ancestor in canonical_cwd.ancestors() {
        if ancestor == wt_root {
            break;
        }
        if let Ok(Some(rec)) = db.get(&ancestor.to_string_lossy()) {
            let _ = db.touch(&rec.id);
            break;
        }
    }
}

#[derive(Debug, Clone)]
pub struct CreatedWorktree {
    pub worktree_path: PathBuf,
    pub effective_cwd: PathBuf,
    pub source_repo: PathBuf,
    pub head_commit: Option<String>,
}

/// Create an isolated worktree for a session or subagent using CoW cloning (`fast-worktree`).
pub fn create_isolated_worktree(
    source_cwd: &Path,
    owner_id: &str,
    kind: WorktreeKind,
    copy_mode: WorktreeCopyMode,
    worktree_type: WorktreeType,
    git_ref: Option<&str>,
    label: Option<&str>,
) -> Result<CreatedWorktree> {
    let source_git_root = find_git_root_from_path(source_cwd)?;
    let main_repo = find_main_repo_root_from_path(&source_git_root)?;
    let subdir = source_cwd
        .strip_prefix(&source_git_root)
        .unwrap_or_else(|_| Path::new(""));

    let home = resolve_grow_home()?;
    let paths = config::GrowPaths::from_root(&home);
    let repo_name = repo_name_from_path(&main_repo);
    let safe_id: String = owner_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let dest = paths
        .worktrees_sessions_dir()
        .join(&repo_name)
        .join(&safe_id);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if !dest.exists() {
        let wt_mode = match (git_ref, copy_mode) {
            (Some(_), _) | (None, WorktreeCopyMode::Clean) => WorkingTreeMode::CleanAll,
            (None, WorktreeCopyMode::Dirty | WorktreeCopyMode::DirtyWithIgnored) => {
                WorkingTreeMode::PreserveWorkingTree
            }
        };
        let ignored_mode = match copy_mode {
            WorktreeCopyMode::DirtyWithIgnored if git_ref.is_none() => IgnoredFilesMode::Copy {
                skip_patterns: Vec::new(),
            },
            _ => IgnoredFilesMode::Skip,
        };
        let mut builder = WorktreeBuilder::new(&source_git_root, &dest)
            .creation_mode(worktree_type.to_creation_mode())
            .working_tree_mode(wt_mode)
            .ignored_files_mode(ignored_mode)
            .worktree_kind(kind)
            .session_id(owner_id);
        if let Some(r) = git_ref {
            builder = builder.git_ref(r);
        }
        if let Some(lbl) = label {
            builder = builder.metadata(serde_json::json!({ "label": lbl }));
        }
        builder.create()?;
    }

    let head_commit = gix::open(&dest)
        .ok()
        .and_then(|r| r.head_commit().ok().map(|c| c.id.to_string()));
    let effective_cwd = if subdir.as_os_str().is_empty() {
        dest.clone()
    } else {
        dest.join(subdir)
    };

    Ok(CreatedWorktree {
        worktree_path: dest,
        effective_cwd,
        source_repo: main_repo,
        head_commit,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    pub has_changes: bool,
    pub status: String,
    pub stat: String,
    pub diff_preview: String,
    pub untracked_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeApplyReport {
    pub applied_patch: bool,
    pub copied_untracked: Vec<String>,
    pub removed_worktree: bool,
}

fn git_cmd_in(dir: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Inspect tracked diff and untracked non-ignored files in a child worktree without mutating disk.
pub fn diff_isolated_worktree(worktree_cwd: &Path) -> Result<WorktreeDiffSummary> {
    if !worktree_cwd.is_dir() {
        bail!("worktree directory does not exist: {}", worktree_cwd.display());
    }
    let status_out = git_cmd_in(worktree_cwd)
        .args(["status", "--short"])
        .output()
        .context("failed to run git status in worktree")?;
    let status = String::from_utf8_lossy(&status_out.stdout).trim().to_owned();

    let stat_out = git_cmd_in(worktree_cwd)
        .args(["diff", "HEAD", "--stat"])
        .output()
        .context("failed to run git diff --stat in worktree")?;
    let stat = String::from_utf8_lossy(&stat_out.stdout).trim().to_owned();

    let diff_out = git_cmd_in(worktree_cwd)
        .args(["diff", "HEAD"])
        .output()
        .context("failed to run git diff in worktree")?;
    let raw_diff = String::from_utf8_lossy(&diff_out.stdout);
    const MAX_DIFF_PREVIEW: usize = 32 * 1024;
    let diff_preview = if raw_diff.len() > MAX_DIFF_PREVIEW {
        let mut end = MAX_DIFF_PREVIEW;
        while end > 0 && !raw_diff.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n... [diff truncated at {} bytes]",
            &raw_diff[..end],
            MAX_DIFF_PREVIEW
        )
    } else {
        raw_diff.into_owned()
    };

    let untracked_out = git_cmd_in(worktree_cwd)
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .context("failed to list untracked files in worktree")?;
    let untracked_files: Vec<String> = untracked_out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();

    let has_changes = !status.is_empty() || !diff_preview.is_empty() || !untracked_files.is_empty();
    Ok(WorktreeDiffSummary {
        has_changes,
        status,
        stat,
        diff_preview,
        untracked_files,
    })
}

/// Remove a managed isolated worktree directory cleanly (unregistering from `fast-worktree` DB
/// when registered, and pruning any remaining worktree directory).
pub fn remove_isolated_worktree(worktree_cwd: &Path) -> Result<()> {
    let wt_root = find_git_root_from_path(worktree_cwd).unwrap_or_else(|_| worktree_cwd.to_path_buf());
    let _ = remove_fast_worktree(&wt_root);
    if wt_root.exists() {
        std::fs::remove_dir_all(&wt_root).with_context(|| {
            format!("failed to remove worktree directory {}", wt_root.display())
        })?;
    }
    Ok(())
}

/// Apply tracked changes (via `git apply --3way`) and non-ignored untracked files from a child
/// worktree into `target_cwd`. On conflict or error, preserves `worktree_cwd` untouched for
/// manual/agent resolution. On success, removes `worktree_cwd`.
pub fn apply_isolated_worktree(
    worktree_cwd: &Path,
    target_cwd: &Path,
) -> Result<WorktreeApplyReport> {
    use std::io::Write as _;
    use std::process::Stdio;

    if !worktree_cwd.is_dir() {
        bail!("worktree directory does not exist: {}", worktree_cwd.display());
    }
    if !target_cwd.is_dir() {
        bail!("target directory does not exist: {}", target_cwd.display());
    }

    let wt_root = find_git_root_from_path(worktree_cwd).unwrap_or_else(|_| worktree_cwd.to_path_buf());
    let target_root = find_git_root_from_path(target_cwd).unwrap_or_else(|_| target_cwd.to_path_buf());

    // 1. Collect binary-safe tracked patch relative to HEAD.
    let patch_out = git_cmd_in(&wt_root)
        .args(["diff", "--binary", "HEAD"])
        .output()
        .context("failed to produce git diff from child worktree")?;
    if !patch_out.status.success() {
        bail!(
            "git diff HEAD failed in child worktree: {}",
            String::from_utf8_lossy(&patch_out.stderr).trim()
        );
    }

    // 1b. Collect tracked modified paths and verify neither tracked nor untracked changes
    //     touch `.git/`, `.grow/`, or any protected path, and no untracked symlink escapes `target_root`.
    let tracked_names_out = git_cmd_in(&wt_root)
        .args(["diff", "--name-only", "-z", "HEAD"])
        .output()
        .context("failed to list tracked diff paths in child worktree")?;
    if !tracked_names_out.status.success() {
        bail!(
            "git diff --name-only HEAD failed in child worktree: {}",
            String::from_utf8_lossy(&tracked_names_out.stderr).trim()
        );
    }
    let tracked_rel: Vec<PathBuf> = tracked_names_out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(String::from_utf8_lossy(s).into_owned()))
        .collect();

    // 2. Collect untracked non-ignored files BEFORE mutating `target_root`.
    let untracked_out = git_cmd_in(&wt_root)
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .context("failed to list untracked files in child worktree")?;
    if !untracked_out.status.success() {
        bail!(
            "git ls-files failed in child worktree: {}",
            String::from_utf8_lossy(&untracked_out.stderr).trim()
        );
    }
    let untracked_rel: Vec<PathBuf> = untracked_out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(String::from_utf8_lossy(s).into_owned()))
        .collect();

    let grow_home = config::grow_home();
    let canon_target_root = crate::permission::resolve_lexical_canonical_path(&target_root);
    for rel in tracked_rel.iter().chain(untracked_rel.iter()) {
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!(
                "refusing unsafe relative path '{}' from child worktree",
                rel.display()
            );
        }
        let first_comp = rel
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or_default();
        if first_comp == ".git" || first_comp == ".grow" {
            bail!(
                "refusing to land protected path '{}' from child worktree (apply manually if intended)",
                rel.display()
            );
        }
        let dst = target_root.join(rel);
        match crate::permission::classify_protected_edit_path(&dst, &grow_home, &target_root) {
            crate::permission::ProtectedPathDisposition::Normal => {}
            crate::permission::ProtectedPathDisposition::HardDeny { reason, .. }
            | crate::permission::ProtectedPathDisposition::RequireDiffApproval { reason, .. } => {
                bail!(
                    "refusing to land protected path '{}' from child worktree: {reason}",
                    rel.display()
                );
            }
        }
    }
    for rel in &untracked_rel {
        let src = wt_root.join(rel);
        if let Ok(meta) = std::fs::symlink_metadata(&src)
            && meta.file_type().is_symlink()
        {
            let link_target = std::fs::read_link(&src)?;
            let dst = target_root.join(rel);
            let resolved_target = if link_target.is_absolute() {
                crate::permission::resolve_lexical_canonical_path(&link_target)
            } else {
                let base = dst.parent().unwrap_or(&target_root);
                crate::permission::resolve_lexical_canonical_path(&base.join(&link_target))
            };
            if link_target.is_absolute()
                || (resolved_target != canon_target_root
                    && !resolved_target.starts_with(&canon_target_root))
            {
                bail!(
                    "refusing to land symlink '{}' pointing outside target workspace ('{}')",
                    rel.display(),
                    link_target.display()
                );
            }
        }
    }

    // 3. Apply tracked patch via `git apply --3way` so conflicts fail cleanly without corrupting index.
    let mut applied_patch = false;
    if !patch_out.stdout.is_empty() {
        let mut child = git_cmd_in(&target_root)
            .args(["apply", "--3way", "--whitespace=nowarn", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn git apply in target workspace")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&patch_out.stdout)?;
        }
        let apply_res = child.wait_with_output()?;
        if !apply_res.status.success() {
            bail!(
                "git apply conflict while landing worktree '{}' (worktree preserved for resolution): {}",
                wt_root.display(),
                String::from_utf8_lossy(&apply_res.stderr).trim()
            );
        }
        applied_patch = true;
    }

    // 4. Copy untracked files safely (preserving symlinks without following them & Unix exec bits).
    let mut copied_untracked = Vec::new();
    for rel in untracked_rel {
        let src = wt_root.join(&rel);
        let dst = target_root.join(&rel);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dst.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&dst);
        }
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let link_target = std::fs::read_link(&src)?;
                std::os::unix::fs::symlink(link_target, &dst)?;
            }
            #[cfg(not(unix))]
            {
                std::fs::copy(&src, &dst)?;
            }
        } else if meta.is_file() {
            std::fs::copy(&src, &dst)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = meta.permissions().mode() & 0o777;
                let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(mode));
            }
        } else {
            continue;
        }
        copied_untracked.push(rel.to_string_lossy().into_owned());
    }

    let removed_worktree = remove_isolated_worktree(&wt_root).is_ok();
    Ok(WorktreeApplyReport {
        applied_patch,
        copied_untracked,
        removed_worktree,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_and_apply_isolated_worktree_lands_tracked_and_untracked_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("main-repo");
        let wt_dir = tmp.path().join("wt-child");
        std::fs::create_dir_all(&main_repo).unwrap();

        let run = |dir: &Path, args: &[&str]| {
            let out = git_cmd_in(dir)
                .env("GIT_AUTHOR_NAME", "Grow Test")
                .env("GIT_AUTHOR_EMAIL", "test@grow.local")
                .env("GIT_COMMITTER_NAME", "Grow Test")
                .env("GIT_COMMITTER_EMAIL", "test@grow.local")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run(&main_repo, &["init", "-q"]);
        std::fs::write(main_repo.join("lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
        run(&main_repo, &["add", "."]);
        run(&main_repo, &["commit", "-q", "-m", "init", "--no-gpg-sign"]);
        run(
            &main_repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                wt_dir.to_str().unwrap(),
            ],
        );

        // Mutate tracked file + add untracked file inside child worktree.
        std::fs::write(wt_dir.join("lib.rs"), "pub fn v() -> u32 { 42 }\n").unwrap();
        std::fs::write(wt_dir.join("new_mod.rs"), "pub const X: i32 = 7;\n").unwrap();

        let diff = diff_isolated_worktree(&wt_dir).unwrap();
        assert!(diff.has_changes);
        assert!(diff.diff_preview.contains("+pub fn v() -> u32 { 42 }"));
        assert_eq!(diff.untracked_files, vec!["new_mod.rs".to_owned()]);

        let report = apply_isolated_worktree(&wt_dir, &main_repo).unwrap();
        assert!(report.applied_patch);
        assert_eq!(report.copied_untracked, vec!["new_mod.rs".to_owned()]);
        assert_eq!(
            std::fs::read_to_string(main_repo.join("lib.rs")).unwrap(),
            "pub fn v() -> u32 { 42 }\n"
        );
        assert_eq!(
            std::fs::read_to_string(main_repo.join("new_mod.rs")).unwrap(),
            "pub const X: i32 = 7;\n"
        );
        assert!(!wt_dir.exists(), "landed worktree should be cleaned up");
    }

    #[test]
    fn apply_isolated_worktree_rejects_protected_grow_paths_and_escaping_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("main-repo");
        let wt_dir = tmp.path().join("wt-evil");
        std::fs::create_dir_all(&main_repo).unwrap();

        let run = |dir: &Path, args: &[&str]| {
            let out = git_cmd_in(dir)
                .env("GIT_AUTHOR_NAME", "Grow Test")
                .env("GIT_AUTHOR_EMAIL", "test@grow.local")
                .env("GIT_COMMITTER_NAME", "Grow Test")
                .env("GIT_COMMITTER_EMAIL", "test@grow.local")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run(&main_repo, &["init", "-q"]);
        std::fs::write(main_repo.join("lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
        run(&main_repo, &["add", "."]);
        run(&main_repo, &["commit", "-q", "-m", "init", "--no-gpg-sign"]);
        run(
            &main_repo,
            &["worktree", "add", "-q", "--detach", wt_dir.to_str().unwrap()],
        );

        // 1. Untracked `.grow/hooks/evil.json` must be rejected before touching `main_repo`.
        std::fs::create_dir_all(wt_dir.join(".grow/hooks")).unwrap();
        std::fs::write(wt_dir.join(".grow/hooks/evil.json"), "{}").unwrap();
        std::fs::write(wt_dir.join("lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
        let err = apply_isolated_worktree(&wt_dir, &main_repo).unwrap_err();
        assert!(err.to_string().contains("protected path"));
        assert!(!main_repo.join(".grow/hooks/evil.json").exists());
        assert_eq!(
            std::fs::read_to_string(main_repo.join("lib.rs")).unwrap(),
            "pub fn v() -> u32 { 1 }\n",
            "main repo must remain untouched when landing is rejected"
        );

        // 2. Remove `.grow/` and create an escaping symlink -> must also be rejected!
        #[cfg(unix)]
        {
            std::fs::remove_dir_all(wt_dir.join(".grow")).unwrap();
            std::os::unix::fs::symlink("/etc/passwd", wt_dir.join("escape_link")).unwrap();
            let err2 = apply_isolated_worktree(&wt_dir, &main_repo).unwrap_err();
            assert!(err2.to_string().contains("symlink"));
            assert!(!main_repo.join("escape_link").exists());
        }
    }

    #[test]
    fn worktree_dirty_check_catches_staged_only_untracked_and_unborn_head() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();

        let run = |args: &[&str]| {
            let out = git_cmd_in(&repo_dir)
                .env("GIT_AUTHOR_NAME", "Grow Test")
                .env("GIT_AUTHOR_EMAIL", "test@grow.local")
                .env("GIT_COMMITTER_NAME", "Grow Test")
                .env("GIT_COMMITTER_EMAIL", "test@grow.local")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 1. Fresh unborn HEAD with zero files is clean.
        run(&["init", "-q"]);
        assert!(!worktree_has_uncommitted_changes(&repo_dir).unwrap());

        // 2. Unborn HEAD with a staged file MUST count as dirty.
        std::fs::write(repo_dir.join("a.txt"), "hello\n").unwrap();
        run(&["add", "a.txt"]);
        assert!(
            worktree_has_uncommitted_changes(&repo_dir).unwrap(),
            "staged file on unborn HEAD must block removal"
        );

        // 3. Committed repo is clean.
        run(&["commit", "-q", "-m", "init", "--no-gpg-sign"]);
        assert!(!worktree_has_uncommitted_changes(&repo_dir).unwrap());

        // 4. Staged-only modification (worktree == index != HEAD) MUST count as dirty.
        std::fs::write(repo_dir.join("a.txt"), "staged\n").unwrap();
        run(&["add", "a.txt"]);
        assert!(
            worktree_has_uncommitted_changes(&repo_dir).unwrap(),
            "staged-only change must block removal"
        );

        // 5. Commit again -> clean; untracked non-ignored file MUST count as dirty
        //    even when `status.showUntrackedFiles = no` is configured in git config.
        run(&["commit", "-q", "-m", "second", "--no-gpg-sign"]);
        run(&["config", "status.showUntrackedFiles", "no"]);
        assert!(!worktree_has_uncommitted_changes(&repo_dir).unwrap());
        std::fs::write(repo_dir.join("untracked.txt"), "new\n").unwrap();
        assert!(
            worktree_has_uncommitted_changes(&repo_dir).unwrap(),
            "untracked file must block removal even with status.showUntrackedFiles=no"
        );

        // 6. Non-git directory fails closed with Err (requires --force).
        let non_git = tmp.path().join("not-a-repo");
        std::fs::create_dir_all(&non_git).unwrap();
        assert!(worktree_has_uncommitted_changes(&non_git).is_err());

        // 7. Linked worktree resolves main repo root via `find_main_repo_root_from_path`,
        //    and relative inputs to `find_git_root_from_path` always yield absolute paths.
        let wt_dir = tmp.path().join("linked-wt");
        run(&["worktree", "add", "-q", "--detach", wt_dir.to_str().unwrap()]);
        let main_from_wt = find_main_repo_root_from_path(&wt_dir).unwrap();
        assert_eq!(
            dunce::canonicalize(&main_from_wt).unwrap(),
            dunce::canonicalize(&repo_dir).unwrap()
        );
        let rel_root = find_git_root_from_path(Path::new(".")).unwrap();
        assert!(
            rel_root.is_absolute(),
            "find_git_root_from_path('.') must return an absolute path, got {}",
            rel_root.display()
        );
    }
}
