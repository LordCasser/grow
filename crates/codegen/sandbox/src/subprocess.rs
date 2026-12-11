//! Dynamic per-subprocess OS sandboxing (`bash`, command hooks, stdio MCP, stdio LSP).
//!
//! Instead of irreversibly sandboxing the host `grow` process at startup (which forced
//! `$GROW_HOME` to remain writable to every child process and pinned the workspace to
//! startup `cwd`), Grow validates and installs a subprocess sandbox policy at startup
//! and confines each spawned child dynamically for its `effective_cwd`:
//!
//! - Host process retains full runtime/state I/O (`$GROW_HOME/state/`, `logs/`) and LLM network.
//! - Subprocesses receive `$GROW_HOME` strictly **kernel read-only** (except when
//!   `effective_cwd` is an assigned worktree checkout under
//!   `$GROW_HOME/state/worktrees/sessions/<...>`, in which case ONLY that checkout is writable).
//! - Linked git worktrees automatically receive write access to their resolved `gitdir` and
//!   `commondir` (`git-common-dir`) so `git` commands work seamlessly inside worktrees.
//! - Restricted profiles (`read-only`, `strict`, or `restrict_network = true`) block child
//!   network access on both macOS (Seatbelt) and Linux (`bwrap --unshare-net` / seccomp).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use crate::paths::temp_writable_paths;
use crate::profiles::{ProfileName, SandboxConfig, load_sandbox_config};

/// Planned child-process launch wrapper produced by [`plan_child_command`].
#[derive(Debug, Clone)]
pub struct ChildCommandPlan {
    /// Executable to pass to `Command::new(...)` (either the target program directly
    /// when sandboxing is `off`/unapplied, or `/usr/bin/sandbox-exec` / `bwrap`).
    pub program: OsString,
    /// Arguments to prepend before the caller's target arguments.
    pub prefix_args: Vec<OsString>,
    /// True when a Linux caller without `bwrap` should still install the seccomp
    /// child-network filter in `pre_exec`.
    pub restrict_network_linux: bool,
}

impl ChildCommandPlan {
    pub fn into_std_command(self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.program);
        cmd.args(&self.prefix_args);
        cmd
    }
}

/// Resolved per-child sandbox capabilities derived dynamically for one `effective_cwd`.
#[derive(Debug, Clone)]
pub struct ChildSandboxSpec {
    pub profile_name: String,
    pub workspace: PathBuf,
    pub grow_home: PathBuf,
    /// Assigned worktree checkout inside `$GROW_HOME/state/worktrees/sessions/` (if any).
    pub assigned_worktree: Option<PathBuf>,
    pub allows_workspace_writes: bool,
    pub default_read: bool,
    pub read_only: Vec<PathBuf>,
    pub read_write: Vec<PathBuf>,
    /// Workspace/git/hook control-plane paths that remain readable to subprocesses
    /// but are strictly kernel write-denied (`<workspace>/.grow`, `.git/hooks`,
    /// linked `<gitdir>/hooks`, and global hook sources).
    pub write_deny_subpaths: Vec<PathBuf>,
    pub deny: Vec<PathBuf>,
    pub restrict_network: bool,
}

/// Inspect `effective_cwd` (and ancestors) for a linked git worktree `.git` file
/// (`gitdir: <path>`) and return canonicalized `(gitdir, optional_commondir)` paths
/// that must be writable for `git` operations inside the worktree.
pub fn resolve_git_common_dirs(effective_cwd: &Path) -> Vec<PathBuf> {
    let start = dunce::canonicalize(effective_cwd).unwrap_or_else(|_| effective_cwd.to_path_buf());
    for ancestor in start.ancestors() {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.file_type().is_dir() {
            let canon_git = dunce::canonicalize(&dot_git).unwrap_or(dot_git);
            return if canon_git.starts_with(&start) {
                Vec::new()
            } else {
                vec![canon_git]
            };
        }
        if meta.file_type().is_file()
            && let Ok(content) = std::fs::read_to_string(&dot_git)
            && let Some(raw_gitdir) = content
                .lines()
                .find_map(|l| l.trim().strip_prefix("gitdir:"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let gitdir_path = {
                let p = PathBuf::from(raw_gitdir);
                if p.is_absolute() {
                    p
                } else {
                    ancestor.join(p)
                }
            };
            let canon_gitdir = dunce::canonicalize(&gitdir_path).unwrap_or(gitdir_path);
            let mut dirs = vec![canon_gitdir.clone()];

            let commondir_file = canon_gitdir.join("commondir");
            if let Ok(raw_common) = std::fs::read_to_string(&commondir_file) {
                let trimmed = raw_common.trim();
                if !trimmed.is_empty() {
                    let common_path = {
                        let p = PathBuf::from(trimmed);
                        if p.is_absolute() {
                            p
                        } else {
                            canon_gitdir.join(p)
                        }
                    };
                    let canon_common = dunce::canonicalize(&common_path).unwrap_or(common_path);
                    if !dirs.contains(&canon_common) {
                        dirs.push(canon_common);
                    }
                }
            }
            return dirs;
        }
    }
    Vec::new()
}

/// True iff `canonical_cwd` is strictly nested under `$GROW_HOME/state/worktrees/sessions/`.
pub fn is_managed_worktree_checkout(canonical_cwd: &Path, canonical_grow_home: &Path) -> bool {
    let wt_sessions = config::GrowPaths::from_root(canonical_grow_home).worktrees_sessions_dir();
    canonical_cwd != wt_sessions && canonical_cwd.starts_with(&wt_sessions)
}

/// Build the per-child sandbox specification for `(profile, effective_cwd, grow_home)`.
pub fn build_child_sandbox_spec(
    profile: &ProfileName,
    effective_cwd: &Path,
    grow_home: &Path,
) -> anyhow::Result<ChildSandboxSpec> {
    let config = load_sandbox_config_in(grow_home, effective_cwd);
    build_child_sandbox_spec_with_config(profile, effective_cwd, grow_home, &config)
}

fn load_sandbox_config_in(grow_home: &Path, workspace: &Path) -> SandboxConfig {
    let trusted = crate::profiles::is_workspace_trusted_in(Some(grow_home), workspace);
    crate::profiles::load_sandbox_config_in_with_trust(grow_home, workspace, trusted)
}

pub fn build_child_sandbox_spec_with_config(
    profile: &ProfileName,
    effective_cwd: &Path,
    grow_home: &Path,
    config: &SandboxConfig,
) -> anyhow::Result<ChildSandboxSpec> {
    let resolved = profile.resolve_profile(effective_cwd, config)?;
    let canon_ws = config::canonicalize_grow_path(effective_cwd);
    let canon_gh = config::canonicalize_grow_path(grow_home);

    let is_devbox_like = matches!(profile, ProfileName::Devbox)
        || matches!(
            profile,
            ProfileName::Custom(name)
                if config
                    .profiles
                    .get(name)
                    .and_then(|p| p.extends.as_deref())
                    == Some("devbox")
        );

    let allows_workspace_writes = !matches!(profile, ProfileName::ReadOnly)
        && !matches!(
            profile,
            ProfileName::Custom(name)
                if config
                    .profiles
                    .get(name)
                    .and_then(|p| p.extends.as_deref())
                    .is_some_and(|b| matches!(b, "read-only" | "readonly"))
        );

    let assigned_worktree =
        if allows_workspace_writes && is_managed_worktree_checkout(&canon_ws, &canon_gh) {
            Some(canon_ws.clone())
        } else {
            None
        };

    // Strip `$GROW_HOME` itself from writable paths — subprocesses NEVER write `$GROW_HOME`
    // directly (only an assigned worktree under `state/worktrees/sessions/<...>` is carved out).
    let mut read_write: Vec<PathBuf> = Vec::new();
    let push_unique = |list: &mut Vec<PathBuf>, p: PathBuf| {
        if !list.contains(&p) {
            list.push(p);
        }
    };

    for path in resolved.read_write {
        let canon = config::canonicalize_grow_path(&path);
        if canon == canon_gh {
            continue;
        }
        push_unique(&mut read_write, canon);
    }

    let git_common_dirs = resolve_git_common_dirs(&canon_ws);
    if allows_workspace_writes {
        push_unique(&mut read_write, canon_ws.clone());
        for git_dir in &git_common_dirs {
            push_unique(&mut read_write, git_dir.clone());
        }
    }
    for tmp in temp_writable_paths() {
        push_unique(&mut read_write, config::canonicalize_grow_path(&tmp));
    }

    let mut write_deny_subpaths: Vec<PathBuf> = Vec::new();
    if !is_devbox_like {
        push_unique(&mut write_deny_subpaths, canon_ws.join(".grow"));
        if canon_ws.join(".git").is_dir() || !canon_ws.join(".git").exists() {
            push_unique(&mut write_deny_subpaths, canon_ws.join(".git").join("hooks"));
        }
        for ancestor in canon_ws.ancestors() {
            let dot_git = ancestor.join(".git");
            if dot_git.exists() {
                push_unique(&mut write_deny_subpaths, ancestor.join(".grow"));
                if dot_git.is_dir() {
                    push_unique(&mut write_deny_subpaths, dot_git.join("hooks"));
                }
                break;
            }
        }
        for git_dir in &git_common_dirs {
            push_unique(&mut write_deny_subpaths, git_dir.join("hooks"));
        }
        for src in &resolved.write_deny {
            push_unique(
                &mut write_deny_subpaths,
                config::canonicalize_grow_path(&src.path),
            );
        }
        #[cfg(unix)]
        if let Ok(files) = config::validated_hook_json_files_for_sources(&resolved.write_deny) {
            for f in files {
                push_unique(&mut write_deny_subpaths, config::canonicalize_grow_path(&f));
            }
        }
    }

    let mut read_only: Vec<PathBuf> = resolved
        .read_only
        .into_iter()
        .map(|p| config::canonicalize_grow_path(&p))
        .collect();
    if !resolved.default_read && !read_only.contains(&canon_gh) {
        read_only.push(canon_gh.clone());
    }

    Ok(ChildSandboxSpec {
        profile_name: resolved.name,
        workspace: canon_ws,
        grow_home: canon_gh,
        assigned_worktree,
        allows_workspace_writes,
        default_read: resolved.default_read,
        read_only,
        read_write,
        write_deny_subpaths,
        deny: resolved.deny,
        restrict_network: resolved.restrict_network,
    })
}

/// Validate and install the active per-subprocess sandbox policy at process startup.
///
/// Unlike legacy `SandboxManager::apply`, this NEVER sandboxes the host `grow` process
/// itself; instead it validates profile configuration and platform enforcement availability
/// fail-closed, then records the active policy for every subsequent child launch.
pub fn install_subprocess_policy(profile: ProfileName, workspace: &Path) -> anyhow::Result<()> {
    crate::set_configured_profile(profile.to_string());
    if profile == ProfileName::Off {
        tracing::info!("Subprocess sandbox disabled (profile: off)");
        return Ok(());
    }

    let grow_home = crate::paths::grow_home();
    let config = load_sandbox_config(workspace);
    let spec = build_child_sandbox_spec_with_config(&profile, workspace, &grow_home, &config)?;

    #[cfg(all(feature = "enforce", target_os = "macos"))]
    {
        if !Path::new("/usr/bin/sandbox-exec").is_file() {
            anyhow::bail!("/usr/bin/sandbox-exec not found; cannot enforce macOS subprocess sandbox");
        }
        // Validate SBPL generation and deny globs eagerly at startup (fail-closed).
        let _sbpl = render_macos_seatbelt_profile(&spec)?;
    }

    #[cfg(all(feature = "enforce", target_os = "linux"))]
    {
        // Validate deny globs eagerly at startup (fail-closed).
        let (_, globs) = crate::deny::partition_deny_entries(&spec.deny);
        for g in &globs {
            crate::deny::validate_deny_glob(g)?;
        }
        if !spec.deny.is_empty() && find_bwrap_path().is_none() {
            anyhow::bail!(
                "bubblewrap (bwrap) is required to enforce custom deny paths on Linux"
            );
        }
    }

    let applied = cfg!(all(feature = "enforce", unix));
    let mut logger = crate::SandboxLogger::new();
    let resolved_for_log = profile.resolve_profile(workspace, &config)?;
    logger.log(crate::SandboxEvent::profile_applied(
        &profile.to_string(),
        workspace,
        &resolved_for_log,
    ));
    let _ = logger.flush_to_disk();

    crate::install_global_subprocess_state(
        profile,
        logger,
        applied,
        spec.restrict_network,
    );
    tracing::info!(
        profile = %spec.profile_name,
        workspace = %spec.workspace.display(),
        grow_home_ro = %spec.grow_home.display(),
        restrict_network = spec.restrict_network,
        "Subprocess sandbox policy installed (host unconfined; children kernel-isolated)"
    );
    Ok(())
}

/// Plan a sandboxed child launch using the globally installed subprocess sandbox policy.
/// Returns a direct (unwrapped) plan when the sandbox is `off` or not installed.
pub fn plan_child_command(
    program: impl AsRef<OsStr>,
    effective_cwd: &Path,
) -> io::Result<ChildCommandPlan> {
    let Some(profile) = crate::active_subprocess_profile() else {
        return Ok(ChildCommandPlan {
            program: program.as_ref().to_os_string(),
            prefix_args: Vec::new(),
            restrict_network_linux: false,
        });
    };
    let grow_home = crate::paths::grow_home();
    plan_child_command_with_profile(&profile, program, effective_cwd, &grow_home)
}

/// Path/profile-injectable variant of [`plan_child_command`] for deterministic tests.
pub fn plan_child_command_with_profile(
    profile: &ProfileName,
    program: impl AsRef<OsStr>,
    effective_cwd: &Path,
    grow_home: &Path,
) -> io::Result<ChildCommandPlan> {
    if *profile == ProfileName::Off {
        return Ok(ChildCommandPlan {
            program: program.as_ref().to_os_string(),
            prefix_args: Vec::new(),
            restrict_network_linux: false,
        });
    }

    let spec = build_child_sandbox_spec(profile, effective_cwd, grow_home)
        .map_err(|e| io::Error::other(format!("sandbox spec error: {e}")))?;

    #[cfg(all(feature = "enforce", target_os = "macos"))]
    {
        let sbpl = render_macos_seatbelt_profile(&spec)
            .map_err(|e| io::Error::other(format!("sandbox SBPL error: {e}")))?;
        return Ok(ChildCommandPlan {
            program: OsString::from("/usr/bin/sandbox-exec"),
            prefix_args: vec![
                OsString::from("-p"),
                OsString::from(sbpl),
                OsString::from("--"),
                program.as_ref().to_os_string(),
            ],
            restrict_network_linux: false,
        });
    }

    #[cfg(all(feature = "enforce", target_os = "linux"))]
    {
        if let Some(bwrap) = find_bwrap_path() {
            let args = build_linux_bwrap_args(&spec, program.as_ref())
                .map_err(|e| io::Error::other(format!("sandbox bwrap error: {e}")))?;
            return Ok(ChildCommandPlan {
                program: bwrap.into_os_string(),
                prefix_args: args,
                restrict_network_linux: false, // bwrap already applies --unshare-net
            });
        }
        if !spec.deny.is_empty() {
            return Err(io::Error::other(
                "bubblewrap (bwrap) unavailable to enforce custom sandbox deny rules",
            ));
        }
        return Ok(ChildCommandPlan {
            program: program.as_ref().to_os_string(),
            prefix_args: Vec::new(),
            restrict_network_linux: spec.restrict_network,
        });
    }

    #[cfg(not(all(feature = "enforce", unix)))]
    {
        let _ = spec;
        Ok(ChildCommandPlan {
            program: program.as_ref().to_os_string(),
            prefix_args: Vec::new(),
            restrict_network_linux: false,
        })
    }
}

/// Build a `std::process::Command` wrapped in the active per-subprocess sandbox.
pub fn sandboxed_std_command(
    program: impl AsRef<OsStr>,
    effective_cwd: &Path,
) -> io::Result<std::process::Command> {
    Ok(plan_child_command(program, effective_cwd)?.into_std_command())
}

// ── macOS Seatbelt SBPL renderer ─────────────────────────────────────────────

#[cfg(all(feature = "enforce", target_os = "macos"))]
pub(crate) fn render_macos_seatbelt_profile(spec: &ChildSandboxSpec) -> anyhow::Result<String> {
    use crate::deny::{
        SEATBELT_WRITE_DENY_ACTIONS, effective_deny_paths, escape_seatbelt_path,
        glob_to_seatbelt_regexes, macos_deny_aliases, partition_deny_entries,
        seatbelt_regex_filter, validate_deny_glob,
    };

    let mut out = String::with_capacity(2048);
    out.push_str("(version 1)\n");
    out.push_str("(deny default)\n");
    out.push_str("(allow process*)\n");
    out.push_str("(allow signal (target same-sandbox))\n");
    out.push_str("(allow sysctl-read)\n");
    out.push_str("(allow mach*)\n");
    out.push_str("(allow ipc*)\n");
    out.push_str("(allow file-ioctl)\n");
    out.push_str("(allow file-read-metadata)\n");

    // 1. Read policy.
    if spec.default_read {
        out.push_str("(allow file-read*)\n");
    } else {
        for p in spec
            .read_only
            .iter()
            .chain(spec.read_write.iter())
            .chain(std::iter::once(&spec.workspace))
            .chain(std::iter::once(&spec.grow_home))
        {
            let canon = config::canonicalize_grow_path(p);
            for form in macos_deny_aliases(p, &canon) {
                if let Some(esc) = escape_seatbelt_path(&form) {
                    out.push_str(&format!("(allow file-read* (subpath \"{esc}\"))\n"));
                }
            }
        }
    }

    // 2. Network policy (blocked on read-only / strict / restrict_network = true).
    if !spec.restrict_network {
        out.push_str("(allow network*)\n");
    }

    // 3. Base writable policy (devices + dynamic workspace + git-common-dir + temp dirs).
    out.push_str("(allow file-write* (subpath \"/dev\"))\n");
    for p in &spec.read_write {
        let canon = config::canonicalize_grow_path(p);
        for form in macos_deny_aliases(p, &canon) {
            if let Some(esc) = escape_seatbelt_path(&form) {
                out.push_str(&format!("(allow file-write* (subpath \"{esc}\"))\n"));
            }
        }
    }

    // 3b. When the profile is read-only, explicitly write-deny `workspace` even if
    //     `workspace` happens to live under `/tmp` or `/private/var/folders`.
    if !spec.allows_workspace_writes {
        let ws_canon = config::canonicalize_grow_path(&spec.workspace);
        for form in macos_deny_aliases(&spec.workspace, &ws_canon) {
            if let Some(esc) = escape_seatbelt_path(&form) {
                for filter in [
                    format!("(subpath \"{esc}\")"),
                    format!("(literal \"{esc}\")"),
                ] {
                    out.push_str(&format!("(deny file-write* {filter})\n"));
                    for action in SEATBELT_WRITE_DENY_ACTIONS {
                        out.push_str(&format!("(deny {action} {filter})\n"));
                    }
                }
            }
        }
    }

    // 4. `$GROW_HOME` is ALWAYS kernel write-denied to subprocesses (even if cwd == $HOME).
    let gh_canon = config::canonicalize_grow_path(&spec.grow_home);
    for form in macos_deny_aliases(&spec.grow_home, &gh_canon) {
        if let Some(esc) = escape_seatbelt_path(&form) {
            for filter in [
                format!("(subpath \"{esc}\")"),
                format!("(literal \"{esc}\")"),
            ] {
                out.push_str(&format!("(deny file-write* {filter})\n"));
                for action in SEATBELT_WRITE_DENY_ACTIONS {
                    out.push_str(&format!("(deny {action} {filter})\n"));
                }
            }
        }
    }

    // 5. Carve out ONLY the single assigned worktree checkout when effective_cwd lives under
    //    `$GROW_HOME/state/worktrees/sessions/<...>`.
    if let Some(ref wt) = spec.assigned_worktree {
        let wt_canon = config::canonicalize_grow_path(wt);
        for form in macos_deny_aliases(wt, &wt_canon) {
            if let Some(esc) = escape_seatbelt_path(&form) {
                let filter = format!("(subpath \"{esc}\")");
                out.push_str(&format!("(allow file-write* {filter})\n"));
                for action in SEATBELT_WRITE_DENY_ACTIONS {
                    out.push_str(&format!("(allow {action} {filter})\n"));
                }
            }
        }
    }

    // 5b. Workspace/git/hook control-plane write-deny (`.grow`, `.git/hooks`, `<gitdir>/hooks`,
    //     and global hook sources remain readable, even inside an assigned worktree).
    for protected in &spec.write_deny_subpaths {
        let canon = config::canonicalize_grow_path(protected);
        for form in macos_deny_aliases(protected, &canon) {
            if let Some(esc) = escape_seatbelt_path(&form) {
                for filter in [
                    format!("(subpath \"{esc}\")"),
                    format!("(literal \"{esc}\")"),
                ] {
                    out.push_str(&format!("(deny file-write* {filter})\n"));
                    for action in SEATBELT_WRITE_DENY_ACTIONS {
                        out.push_str(&format!("(deny {action} {filter})\n"));
                    }
                }
            }
        }
    }

    // 6. Custom profile exact & glob denies (emitted LAST so deny always wins).
    let (exact_deny, glob_deny) = partition_deny_entries(&spec.deny);
    let all_denied = effective_deny_paths(&spec.workspace, &exact_deny);
    for denied in &all_denied {
        let canon = config::canonicalize_grow_path(denied);
        for form in macos_deny_aliases(denied, &canon) {
            let Some(esc) = escape_seatbelt_path(&form) else {
                anyhow::bail!("cannot escape Seatbelt deny path: {}", form.display());
            };
            for filter in [
                format!("(literal \"{esc}\")"),
                format!("(subpath \"{esc}\")"),
            ] {
                out.push_str(&format!("(deny file-read* {filter})\n"));
                out.push_str(&format!("(deny file-write* {filter})\n"));
                for action in SEATBELT_WRITE_DENY_ACTIONS {
                    out.push_str(&format!("(deny {action} {filter})\n"));
                }
            }
        }
    }
    for glob in &glob_deny {
        validate_deny_glob(glob)?;
        let regexes = glob_to_seatbelt_regexes(&spec.workspace, glob);
        if regexes.is_empty() {
            anyhow::bail!("cannot translate deny glob {glob:?} to a Seatbelt regex");
        }
        for regex in regexes {
            let Some(filter) = seatbelt_regex_filter(&regex) else {
                anyhow::bail!("cannot express deny glob {glob:?} as a Seatbelt regex filter");
            };
            out.push_str(&format!("(deny file-read* {filter})\n"));
            out.push_str(&format!("(deny file-write* {filter})\n"));
            for action in SEATBELT_WRITE_DENY_ACTIONS {
                out.push_str(&format!("(deny {action} {filter})\n"));
            }
        }
    }

    Ok(out)
}

// ── Linux bubblewrap builder ─────────────────────────────────────────────────

#[cfg(all(feature = "enforce", target_os = "linux"))]
fn find_bwrap_path() -> Option<PathBuf> {
    for candidate in ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"] {
        let p = Path::new(candidate);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

#[cfg(all(feature = "enforce", target_os = "linux"))]
fn build_linux_bwrap_args(
    spec: &ChildSandboxSpec,
    program: &OsStr,
) -> anyhow::Result<Vec<OsString>> {
    use crate::deny::{effective_deny_paths, expand_deny_globs, partition_deny_entries};

    let mut args: Vec<OsString> = vec![
        OsString::from("--ro-bind"),
        OsString::from("/"),
        OsString::from("/"),
        OsString::from("--dev"),
        OsString::from("/dev"),
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--die-with-parent"),
    ];

    if spec.restrict_network {
        args.push(OsString::from("--unshare-net"));
    }

    for rw in &spec.read_write {
        if rw.exists() {
            args.push(OsString::from("--bind"));
            args.push(rw.as_os_str().to_os_string());
            args.push(rw.as_os_str().to_os_string());
        }
    }

    if !spec.allows_workspace_writes && spec.workspace.exists() {
        args.push(OsString::from("--ro-bind"));
        args.push(spec.workspace.as_os_str().to_os_string());
        args.push(spec.workspace.as_os_str().to_os_string());
    }

    if spec.grow_home.exists() {
        args.push(OsString::from("--ro-bind"));
        args.push(spec.grow_home.as_os_str().to_os_string());
        args.push(spec.grow_home.as_os_str().to_os_string());
    }

    if let Some(ref wt) = spec.assigned_worktree
        && wt.exists()
    {
        args.push(OsString::from("--bind"));
        args.push(wt.as_os_str().to_os_string());
        args.push(wt.as_os_str().to_os_string());
    }

    for ro_target in &spec.write_deny_subpaths {
        if ro_target.exists() {
            args.push(OsString::from("--ro-bind"));
            args.push(ro_target.as_os_str().to_os_string());
            args.push(ro_target.as_os_str().to_os_string());
        }
    }

    let (exact_deny, glob_deny) = partition_deny_entries(&spec.deny);
    let mut denied_targets = effective_deny_paths(&spec.workspace, &exact_deny);
    if !glob_deny.is_empty() {
        for g in &glob_deny {
            crate::deny::validate_deny_glob(g)?;
        }
        let expanded = expand_deny_globs(
            &spec.workspace,
            &glob_deny,
            crate::deny::DENY_GLOB_MAX_DEPTH,
            crate::deny::DENY_GLOB_MAX_MATCHES,
            crate::deny::DENY_GLOB_MAX_ENTRIES,
        )
        .ok_or_else(|| anyhow::anyhow!("sandbox deny glob expansion failed (fail-closed)"))?;
        denied_targets.extend(expanded.into_iter().map(PathBuf::from));
    }

    if !denied_targets.is_empty() {
        let paths = config::GrowPaths::from_root(&spec.grow_home);
        let deny_file = paths.bwrap_deny_file();
        let deny_dir = paths.bwrap_deny_dir();
        let _ = std::fs::create_dir_all(paths.cache_dir());
        if !deny_file.exists() {
            let _ = std::fs::write(&deny_file, b"");
        }
        if !deny_dir.exists() {
            let _ = std::fs::create_dir_all(&deny_dir);
        }
        for target in denied_targets {
            if !target.exists() {
                continue;
            }
            let placeholder = if target.is_dir() {
                &deny_dir
            } else {
                &deny_file
            };
            args.push(OsString::from("--ro-bind"));
            args.push(placeholder.as_os_str().to_os_string());
            args.push(target.as_os_str().to_os_string());
        }
    }

    args.push(OsString::from("--"));
    args.push(program.to_os_string());
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_git_common_dirs_finds_linked_worktree_gitdir_and_commondir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = config::canonicalize_grow_path(tmp.path());
        let main_git = root.join("main-repo/.git");
        let wt_gitdir = main_git.join("worktrees/wt1");
        let wt_checkout = root.join("wt1/sub");
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::create_dir_all(&wt_checkout).unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            root.join("wt1/.git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();

        let dirs = resolve_git_common_dirs(&wt_checkout);
        assert!(dirs.contains(&wt_gitdir), "missing gitdir in {dirs:?}");
        assert!(dirs.contains(&main_git), "missing commondir in {dirs:?}");
    }

    #[cfg(all(feature = "enforce", target_os = "macos"))]
    #[test]
    fn macos_subprocess_sandbox_protects_grow_home_and_allows_workspace_and_assigned_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = config::canonicalize_grow_path(tmp.path());
        let grow_home = root.join(".grow");
        let workspace = root.join("project");
        let wt1 = grow_home.join("state/worktrees/sessions/wt1");
        let wt2 = grow_home.join("state/worktrees/sessions/wt2");
        let sessions = grow_home.join("state/sessions/s1");
        let bin_dir = grow_home.join("bin");
        for d in [&workspace, &wt1, &wt2, &sessions, &bin_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(grow_home.join("config.toml"), "ok = true\n").unwrap();
        std::fs::write(grow_home.join("trust.toml"), "trusted = []\n").unwrap();
        std::fs::write(sessions.join("journal.jsonl"), "{}\n").unwrap();

        std::fs::create_dir_all(workspace.join(".git/hooks")).unwrap();

        // Always verify generated Seatbelt SBPL invariants directly (even when running inside
        // an already Seatbelt-sandboxed host runner where nested `sandbox_apply` is forbidden).
        let ws_spec =
            build_child_sandbox_spec(&ProfileName::Workspace, &workspace, &grow_home).unwrap();
        let ws_sbpl = render_macos_seatbelt_profile(&ws_spec).unwrap();
        assert!(
            ws_sbpl.contains("(allow signal (target same-sandbox))")
                && !ws_sbpl.contains("(allow signal)\n"),
            "Seatbelt profile must scope signal delivery to same-sandbox"
        );
        for expected_write_deny in [
            grow_home.display().to_string(),
            workspace.join(".grow").display().to_string(),
            workspace.join(".git/hooks").display().to_string(),
        ] {
            assert!(
                ws_sbpl.contains(&format!(
                    "(deny file-write* (subpath \"{expected_write_deny}\"))"
                )),
                "Seatbelt profile must write-deny {expected_write_deny}: {ws_sbpl}"
            );
        }
        let wt_spec = build_child_sandbox_spec(&ProfileName::Workspace, &wt1, &grow_home).unwrap();
        let wt_sbpl = render_macos_seatbelt_profile(&wt_spec).unwrap();
        let wt1_allow_pos = wt_sbpl
            .find(&format!("(allow file-write* (subpath \"{}\"))", wt1.display()))
            .expect("assigned worktree write allow rule");
        let wt1_grow_deny_pos = wt_sbpl
            .rfind(&format!(
                "(deny file-write* (subpath \"{}\"))",
                wt1.join(".grow").display()
            ))
            .expect("assigned worktree .grow write deny rule");
        assert!(
            wt1_grow_deny_pos > wt1_allow_pos,
            "worktree .grow write-deny must appear after assigned_worktree write-allow so last-match-wins enforces deny"
        );

        let run_sh = |profile: &ProfileName, cwd: &Path, script: &str| {
            let plan =
                plan_child_command_with_profile(profile, "/bin/sh", cwd, &grow_home).unwrap();
            let mut cmd = plan.into_std_command();
            cmd.arg("-c").arg(script).current_dir(cwd);
            cmd.output().unwrap()
        };

        // 1. Workspace profile: CAN read config.toml, CAN write workspace, DENIED writing $GROW_HOME.
        let out = run_sh(
            &ProfileName::Workspace,
            &workspace,
            &format!("cat '{}'", grow_home.join("config.toml").display()),
        );
        if !out.status.success()
            && String::from_utf8_lossy(&out.stderr)
                .contains("sandbox-exec: sandbox_apply: Operation not permitted")
        {
            // Host runner is already inside an outer Seatbelt sandbox; XNU forbids nested
            // `sandbox_apply`. SBPL invariants above have already been verified.
            return;
        }
        assert!(out.status.success(), "read failed: {:?}", out);
        assert!(String::from_utf8_lossy(&out.stdout).contains("ok = true"));

        let out = run_sh(
            &ProfileName::Workspace,
            &workspace,
            &format!("echo hi > '{}'", workspace.join("ok.txt").display()),
        );
        assert!(out.status.success(), "workspace write failed: {:?}", out);

        for protected in [
            grow_home.join("config.toml"),
            grow_home.join("trust.toml"),
            bin_dir.join("evil"),
            sessions.join("journal.jsonl"),
        ] {
            let out = run_sh(
                &ProfileName::Workspace,
                &workspace,
                &format!("echo pwn >> '{}'", protected.display()),
            );
            assert!(
                !out.status.success(),
                "expected kernel write-deny for {}",
                protected.display()
            );
        }

        // 2. Even if cwd IS the parent directory of $GROW_HOME (simulating cwd == $HOME),
        //    $GROW_HOME/config.toml stays strictly kernel write-denied!
        let out = run_sh(
            &ProfileName::Workspace,
            &root,
            &format!("echo pwn >> '{}'", grow_home.join("config.toml").display()),
        );
        assert!(
            !out.status.success(),
            "expected kernel write-deny on $GROW_HOME even when cwd is its parent"
        );

        // 3. Assigned worktree under state/worktrees/sessions/wt1: CAN write wt1,
        //    CANNOT write config.toml or sibling wt2!
        let out = run_sh(
            &ProfileName::Workspace,
            &wt1,
            &format!("echo wt > '{}'", wt1.join("file.txt").display()),
        );
        assert!(out.status.success(), "assigned worktree write failed: {:?}", out);

        let out = run_sh(
            &ProfileName::Workspace,
            &wt1,
            &format!("echo bad > '{}'", wt2.join("leak.txt").display()),
        );
        assert!(!out.status.success(), "sibling worktree must be write-denied");

        let out = run_sh(
            &ProfileName::Workspace,
            &wt1,
            &format!("echo bad >> '{}'", grow_home.join("config.toml").display()),
        );
        assert!(!out.status.success(), "config.toml must stay write-denied from worktree");

        // 4. ReadOnly profile blocks workspace writes too.
        let out = run_sh(
            &ProfileName::ReadOnly,
            &workspace,
            &format!("echo nope > '{}'", workspace.join("ro.txt").display()),
        );
        assert!(!out.status.success(), "read-only profile must block workspace writes");

        // 5. Custom profile with deny glob blocks reading .env inside workspace.
        std::fs::write(
            grow_home.join("config.toml"),
            "[sandbox.profiles.nosecret]\nextends = \"workspace\"\ndeny = [\"**/.env\"]\n",
        )
        .unwrap();
        std::fs::write(workspace.join(".env"), "SECRET=123\n").unwrap();
        let out = run_sh(
            &ProfileName::Custom("nosecret".into()),
            &workspace,
            &format!("cat '{}'", workspace.join(".env").display()),
        );
        assert!(!out.status.success(), "custom deny glob must block reading .env");

        // 6. Workspace `.grow` and `.git/hooks` are kernel write-denied (even before `.grow` exists),
        //    while non-hook `.git` metadata (`.git/index.lock`) remains writable for git commands.
        std::fs::create_dir_all(workspace.join(".git/hooks")).unwrap();
        let out = run_sh(
            &ProfileName::Workspace,
            &workspace,
            &format!("mkdir -p '{}'", workspace.join(".grow").display()),
        );
        assert!(!out.status.success(), "creating workspace .grow must be kernel write-denied");

        std::fs::create_dir_all(workspace.join(".grow")).unwrap();
        std::fs::write(workspace.join(".grow/config.toml"), "# readable\n").unwrap();
        let out = run_sh(
            &ProfileName::Workspace,
            &workspace,
            &format!("cat '{}'", workspace.join(".grow/config.toml").display()),
        );
        assert!(out.status.success(), "reading workspace .grow/config.toml must still succeed");

        for protected in [
            workspace.join(".grow/config.toml"),
            workspace.join(".git/hooks/pre-commit"),
            wt1.join(".grow/extra.toml"),
        ] {
            let out = run_sh(
                &ProfileName::Workspace,
                if protected.starts_with(&wt1) { &wt1 } else { &workspace },
                &format!("echo deny-check > '{}'", protected.display()),
            );
            assert!(
                !out.status.success(),
                "expected kernel write-deny for {}",
                protected.display()
            );
        }

        let out = run_sh(
            &ProfileName::Workspace,
            &workspace,
            &format!("echo lock > '{}'", workspace.join(".git/index.lock").display()),
        );
        assert!(out.status.success(), "non-hook .git metadata must remain writable");
    }
}
