//! Canonical session-selection CLI intent.
//!
//! Built once from CLI flags and consumed by interactive resolve, the event
//! loop, and headless mode so resume / new-with-id / fork are not re-derived
//! in three places.
use super::cli::PagerArgs;
use grow_runtime::storage::{
    SESSION_JOURNAL_FILENAME, list_sessions_in, read_session_meta_in, session_volume_dir_in,
};
use std::path::{Path, PathBuf};

/// Session-create intent deferred until [`AppView::session_startup_allowed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeferredSessionStartup {
    /// Strict resume (`-r` / `-c` / picker load).
    Load {
        session_id: String,
        session_cwd: Option<PathBuf>,
    },
    /// Client-chosen id (`--session-id`); also stashes preferred for picker.
    NewWithId { session_id: String },
    /// Startup `--fork-session` after parent resolve.
    Fork {
        parent_session_id: String,
        parent_cwd: Option<PathBuf>,
        new_session_id: Option<String>,
    },
}

/// One owner for every action deferred behind auth/folder-trust startup gates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeferredStartupActions {
    pub session: Option<DeferredSessionStartup>,
    pub preferred_session_id: Option<String>,
    pub worktree: bool,
    pub worktree_label: Option<String>,
    pub worktree_ref: Option<String>,
    pub new_session: bool,
    pub prompt: Option<String>,
    pub open_dashboard: bool,
}

impl DeferredStartupActions {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

/// Build `grow/session/fork` params shared by TUI effects and headless.
pub fn fork_session_params(
    parent_session_id: &str,
    parent_cwd: &Path,
    new_session_id: Option<&str>,
    parent_is_worktree: bool,
) -> serde_json::Value {
    let parent_cwd_str = parent_cwd.to_string_lossy().into_owned();
    let source_cwd = super::session_title_resolve::resolve_local_session_any_cwd(parent_session_id)
        .unwrap_or_else(|| parent_cwd_str.clone());
    let mut payload = serde_json::json!({
        "sourceSessionId": parent_session_id,
        "sourceCwd": source_cwd,
        "newCwd": parent_cwd_str.clone(),
        "sessionKind": "fork",
    });
    if let Some(nid) = new_session_id {
        payload["newSessionId"] = serde_json::Value::String(nid.to_string());
    }
    if parent_is_worktree {
        payload["sourceWorkspaceDir"] = serde_json::Value::String(parent_cwd_str);
    }
    payload
}

/// Whether a persisted session (or its cwd) is worktree-backed.
pub fn parent_session_is_worktree(session_id: &str, cwd: &Path) -> bool {
    if let Ok(meta) = read_session_meta_in(&config::grow_home(), session_id)
        && meta.worktree_path.is_some()
    {
        return true;
    }
    let mut cur = Some(cwd);
    while let Some(dir) = cur {
        let git = dir.join(".git");
        if git.is_file() {
            return true;
        }
        if git.is_dir() {
            return false;
        }
        cur = dir.parent();
    }
    false
}

/// Parse `newSessionId` from a fork response body.
pub fn fork_response_new_session_id(resp_json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(resp_json).unwrap_or_default();
    if v.get("error").is_some_and(|e| !e.is_null()) {
        return None;
    }
    v.get("newSessionId")
        .and_then(|x| x.as_str())
        .or_else(|| {
            v.get("result")
                .and_then(|r| r.get("newSessionId"))
                .and_then(|x| x.as_str())
        })
        .map(|s| s.to_string())
}

/// Error string from a fork response, if present.
pub fn fork_response_error(resp_json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(resp_json).ok()?;
    v.get("error")
        .filter(|e| !e.is_null())
        .map(|e| e.to_string())
}

/// Pure interpretation of session-selection CLI flags (no I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStartupIntent {
    NewAuto,
    NewWithId { session_id: String },
    Resume {
        session_id: Option<String>,
        most_recent_for_cwd: bool,
    },
    ForkFrom {
        source_session_id: Option<String>,
        most_recent_for_cwd: bool,
        new_session_id: Option<String>,
    },
}

/// Flag combinations that clap allows but we reject at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupFlagError {
    SessionIdRequiresFork,
    ForkRequiresResumeOrContinue,
    ForkWithWorktree,
}

impl std::fmt::Display for StartupFlagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionIdRequiresFork => {
                write!(
                    f,
                    "Error: --session-id can only be used with --continue or --resume if --fork-session is also specified."
                )
            }
            Self::ForkRequiresResumeOrContinue => {
                write!(f, "Error: --fork-session requires --resume or --continue.")
            }
            Self::ForkWithWorktree => {
                write!(
                    f,
                    "Error: --fork-session cannot be combined with --worktree."
                )
            }
        }
    }
}
impl std::error::Error for StartupFlagError {}

/// Inputs shared by interactive CLI and headless (no clap dependency).
#[derive(Debug, Clone, Copy)]
pub struct SessionStartupFlags<'a> {
    pub session_id: Option<&'a str>,
    pub resume_session_id: Option<&'a str>,
    pub resume_most_recent: bool,
    pub continue_last_session: bool,
    pub fork_session: bool,
    pub has_worktree: bool,
}

/// Classify session-selection flags into a single intent (no I/O).
pub fn session_startup_intent_from_flags(
    f: SessionStartupFlags<'_>,
) -> Result<SessionStartupIntent, StartupFlagError> {
    let has_resume_id = f.resume_session_id.is_some();
    let most_recent = f.resume_most_recent || f.continue_last_session;
    let has_resume_or_continue = has_resume_id || most_recent;
    if f.fork_session && f.has_worktree {
        return Err(StartupFlagError::ForkWithWorktree);
    }
    if f.fork_session && !has_resume_or_continue {
        return Err(StartupFlagError::ForkRequiresResumeOrContinue);
    }
    if let Some(sid) = f.session_id {
        if has_resume_or_continue && !f.fork_session {
            return Err(StartupFlagError::SessionIdRequiresFork);
        }
        if f.fork_session {
            return Ok(SessionStartupIntent::ForkFrom {
                source_session_id: f.resume_session_id.map(|s| s.to_owned()),
                most_recent_for_cwd: most_recent && !has_resume_id,
                new_session_id: Some(sid.to_owned()),
            });
        }
        return Ok(SessionStartupIntent::NewWithId {
            session_id: sid.to_owned(),
        });
    }
    if f.fork_session {
        return Ok(SessionStartupIntent::ForkFrom {
            source_session_id: f.resume_session_id.map(|s| s.to_owned()),
            most_recent_for_cwd: most_recent && !has_resume_id,
            new_session_id: None,
        });
    }
    if let Some(id) = f.resume_session_id {
        return Ok(SessionStartupIntent::Resume {
            session_id: Some(id.to_owned()),
            most_recent_for_cwd: false,
        });
    }
    if most_recent {
        return Ok(SessionStartupIntent::Resume {
            session_id: None,
            most_recent_for_cwd: true,
        });
    }
    Ok(SessionStartupIntent::NewAuto)
}

impl PagerArgs {
    /// Classify session-selection flags into a single intent (no I/O).
    pub fn session_startup_intent(&self) -> Result<SessionStartupIntent, StartupFlagError> {
        session_startup_intent_from_flags(SessionStartupFlags {
            session_id: self.session_id.as_deref(),
            resume_session_id: self.session_to_resume(),
            resume_most_recent: self.resume_most_recent(),
            continue_last_session: self.continue_last_session,
            fork_session: self.fork_session,
            has_worktree: self.worktree.is_some(),
        })
    }
}

/// Outcome of async materialization (local resolve / preflight).
#[derive(Debug, Clone)]
pub enum MaterializedStartup {
    NewAuto,
    NewWithId { session_id: String },
    Resume {
        session_id: String,
        original_cwd: Option<PathBuf>,
        title: Option<String>,
    },
    Fork {
        parent_session_id: String,
        parent_cwd: Option<PathBuf>,
        parent_title: Option<String>,
        new_session_id: Option<String>,
    },
}

/// Whether materialization may resolve a non-id resume arg by title locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleResolution {
    Allowed,
    PinnedPreSandbox,
}

/// Context for [`materialize_startup`] (interactive vs headless share this).
#[derive(Debug, Clone, Copy)]
pub struct MaterializeCtx {
    pub title_resolution: TitleResolution,
}

impl MaterializeCtx {
    pub fn from_pager_args(args: &PagerArgs) -> Self {
        Self {
            title_resolution: if args.resume_target_pinned {
                TitleResolution::PinnedPreSandbox
            } else {
                TitleResolution::Allowed
            },
        }
    }
}

/// Cwd where a forked child session is written.
pub fn effective_fork_new_cwd(process_cwd: &str, parent_cwd: Option<&Path>) -> String {
    parent_cwd
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| process_cwd.to_string())
}

/// Resolve most-recent session id strictly for `cwd`, or error.
async fn most_recent_session_id_in(
    grow_home: &Path,
    cwd: &str,
) -> anyhow::Result<(String, Option<String>)> {
    let home = grow_home.to_path_buf();
    let cwd_buf = PathBuf::from(cwd);
    let entries = tokio::task::spawn_blocking(move || {
        list_sessions_in(&home, Some(cwd_buf.as_path()))
    })
    .await
    .map_err(|e| anyhow::anyhow!("Session list task failed: {e}"))??;
    let first = entries.first().ok_or_else(|| {
        anyhow::anyhow!(
            "No session found for current directory. \
             Use 'grow' to start a new session."
        )
    })?;
    let title = first
        .meta
        .resolved_title()
        .and_then(crate::views::session_title::clean_single_line_session_title);
    Ok((first.meta.id.clone(), title))
}

/// Preflight: preferred id must be a UUID and not a persisted session.
pub fn ensure_session_id_available(session_id: &str, _cwd: &str) -> anyhow::Result<()> {
    ensure_session_id_available_in(&config::grow_home(), session_id)
}

/// Same as [`ensure_session_id_available`] against an explicit `grow_home` root.
pub fn ensure_session_id_available_in(grow_home: &Path, session_id: &str) -> anyhow::Result<()> {
    if uuid::Uuid::try_parse(session_id).is_err() {
        anyhow::bail!("Error: --session-id must be a valid UUID (got '{session_id}').");
    }
    let vol_dir = session_volume_dir_in(grow_home, session_id)?;
    if vol_dir.join(SESSION_JOURNAL_FILENAME).exists() {
        anyhow::bail!("Error: Session ID {session_id} is already in use.");
    }
    Ok(())
}

/// Materialize CLI intent into a concrete startup plan.
pub async fn materialize_startup(
    ctx: MaterializeCtx,
    intent: SessionStartupIntent,
) -> anyhow::Result<MaterializedStartup> {
    let cwd = std::env::current_dir()
        .map_err(|e| anyhow::anyhow!("Failed to get cwd: {e}"))?
        .to_string_lossy()
        .to_string();
    materialize_startup_for_cwd(ctx, intent, &cwd).await
}

/// Same as [`materialize_startup`] but with an explicit process cwd (tests / headless).
pub async fn materialize_startup_for_cwd(
    ctx: MaterializeCtx,
    intent: SessionStartupIntent,
    cwd: &str,
) -> anyhow::Result<MaterializedStartup> {
    let grow_home = config::grow_home();
    materialize_startup_for_cwd_in(&grow_home, ctx, intent, cwd).await
}

/// Same as [`materialize_startup_for_cwd`] against an explicit `grow_home` root.
pub async fn materialize_startup_for_cwd_in(
    grow_home: &Path,
    ctx: MaterializeCtx,
    intent: SessionStartupIntent,
    cwd: &str,
) -> anyhow::Result<MaterializedStartup> {
    match intent {
        SessionStartupIntent::NewAuto => Ok(MaterializedStartup::NewAuto),
        SessionStartupIntent::NewWithId { session_id } => {
            ensure_session_id_available_in(grow_home, &session_id)?;
            Ok(MaterializedStartup::NewWithId { session_id })
        }
        SessionStartupIntent::Resume {
            session_id: None,
            most_recent_for_cwd: true,
        } => {
            let started = std::time::Instant::now();
            let (id, title) = most_recent_session_id_in(grow_home, cwd).await?;
            tracing::info!(
                source = "local",
                elapsed_ms = started.elapsed().as_millis() as u64,
                "startup.continue.resolve"
            );
            Ok(MaterializedStartup::Resume {
                session_id: id,
                original_cwd: None,
                title,
            })
        }
        SessionStartupIntent::ForkFrom {
            source_session_id: None,
            most_recent_for_cwd: true,
            new_session_id,
        } => {
            if let Some(ref nid) = new_session_id {
                ensure_session_id_available_in(grow_home, nid)?;
            }
            let (id, title) = most_recent_session_id_in(grow_home, cwd).await?;
            Ok(MaterializedStartup::Fork {
                parent_session_id: id,
                parent_cwd: None,
                parent_title: title,
                new_session_id,
            })
        }
        SessionStartupIntent::Resume {
            session_id: Some(session_id),
            ..
        } => {
            let r = resolve_existing_session_in(grow_home, ctx, &session_id, cwd).await?;
            Ok(MaterializedStartup::Resume {
                session_id: r.id,
                original_cwd: r.original_cwd,
                title: r.title,
            })
        }
        SessionStartupIntent::ForkFrom {
            source_session_id: Some(session_id),
            new_session_id,
            ..
        } => {
            let r = resolve_existing_session_in(grow_home, ctx, &session_id, cwd).await?;
            if let Some(ref nid) = new_session_id {
                ensure_session_id_available_in(grow_home, nid)?;
            }
            Ok(MaterializedStartup::Fork {
                parent_session_id: r.id,
                parent_cwd: r.original_cwd,
                parent_title: r.title,
                new_session_id,
            })
        }
        SessionStartupIntent::Resume {
            session_id: None,
            most_recent_for_cwd: false,
        }
        | SessionStartupIntent::ForkFrom {
            source_session_id: None,
            most_recent_for_cwd: false,
            ..
        } => {
            anyhow::bail!("internal: invalid session startup intent (unreachable from CLI flags)")
        }
    }
}

struct ResolvedExisting {
    id: String,
    original_cwd: Option<PathBuf>,
    title: Option<String>,
}

async fn resolve_existing_session_in(
    grow_home: &Path,
    ctx: MaterializeCtx,
    session_id: &str,
    cwd: &str,
) -> anyhow::Result<ResolvedExisting> {
    let home_for_id = grow_home.to_path_buf();
    let sid_owned = session_id.to_owned();
    let cwd_owned = cwd.to_owned();
    let id_match = tokio::task::spawn_blocking(move || {
        super::session_title_resolve::resolve_local_session_by_id_in(
            &home_for_id,
            &sid_owned,
            &cwd_owned,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("Session lookup task failed: {e}"))?;

    match id_match {
        Some(super::session_title_resolve::LocalSessionIdMatch::InCwd(meta)) => {
            tracing::info!(session_id = %session_id, local_id = %meta.id, "Session found locally");
            let title = meta
                .resolved_title()
                .and_then(crate::views::session_title::clean_single_line_session_title);
            return Ok(ResolvedExisting {
                id: meta.id,
                original_cwd: None,
                title,
            });
        }
        Some(super::session_title_resolve::LocalSessionIdMatch::OtherCwd(meta)) => {
            tracing::info!(
                session_id = %meta.id,
                original_cwd = %meta.cwd,
                "Session found locally under different CWD"
            );
            eprintln!(
                "Session {} found locally (originally in {})",
                meta.id, meta.cwd
            );
            let title = meta
                .resolved_title()
                .and_then(crate::views::session_title::clean_single_line_session_title);
            return Ok(ResolvedExisting {
                id: meta.id,
                original_cwd: Some(PathBuf::from(meta.cwd)),
                title,
            });
        }
        None => {}
    }

    let arg_is_uuid = super::session_title_resolve::is_uuid_shaped(session_id);
    if !arg_is_uuid
        && ctx.title_resolution == TitleResolution::Allowed
        && let Some(resolved) = resolve_session_by_title_in(grow_home, session_id, cwd).await?
    {
        return Ok(resolved);
    }
    if !arg_is_uuid {
        anyhow::bail!(
            "Session does not exist: {}",
            super::session_title_resolve::title_miss_hint(session_id)
        );
    } else {
        anyhow::bail!("Session does not exist")
    }
}

async fn resolve_session_by_title_in(
    grow_home: &Path,
    arg: &str,
    cwd: &str,
) -> anyhow::Result<Option<ResolvedExisting>> {
    let home = grow_home.to_path_buf();
    let cwd_buf = PathBuf::from(cwd);
    let entries = tokio::task::spawn_blocking(move || {
        list_sessions_in(&home, Some(cwd_buf.as_path()))
    })
    .await
    .map_err(|e| anyhow::anyhow!("Session list task failed: {e}"))??;
    let Some(chosen) = super::session_title_resolve::select_by_title(arg, &entries)? else {
        return Ok(None);
    };
    let id = chosen.meta.id.clone();
    let title = chosen
        .meta
        .resolved_title()
        .and_then(crate::views::session_title::clean_single_line_session_title);
    tracing::info!(session_id = %id, "Session resolved by title");
    eprintln!("Resuming session {} (matched by title)", id);
    Ok(Some(ResolvedExisting {
        id,
        original_cwd: None,
        title,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> PagerArgs {
        PagerArgs::try_parse_from(args).unwrap()
    }

    #[test]
    fn deferred_startup_owner_take_is_atomic() {
        let mut actions = DeferredStartupActions {
            session: Some(DeferredSessionStartup::NewWithId {
                session_id: "session-id".into(),
            }),
            prompt: Some("prompt".into()),
            ..Default::default()
        };
        assert!(!actions.is_empty());
        let snapshot = actions.take();
        assert!(actions.is_empty());
        assert!(snapshot.session.is_some());
        assert_eq!(snapshot.prompt.as_deref(), Some("prompt"));
    }

    #[test]
    fn intent_default_is_new_auto() {
        assert_eq!(
            parse(&["grow"]).session_startup_intent().unwrap(),
            SessionStartupIntent::NewAuto
        );
    }

    #[test]
    fn intent_resume_id() {
        assert_eq!(
            parse(&["grow", "--resume", "abc"])
                .session_startup_intent()
                .unwrap(),
            SessionStartupIntent::Resume {
                session_id: Some("abc".into()),
                most_recent_for_cwd: false,
            }
        );
    }

    #[test]
    fn intent_resume_empty_is_most_recent() {
        assert_eq!(
            parse(&["grow", "--resume"])
                .session_startup_intent()
                .unwrap(),
            SessionStartupIntent::Resume {
                session_id: None,
                most_recent_for_cwd: true,
            }
        );
    }

    #[test]
    fn intent_continue() {
        assert_eq!(
            parse(&["grow", "-c"]).session_startup_intent().unwrap(),
            SessionStartupIntent::Resume {
                session_id: None,
                most_recent_for_cwd: true,
            }
        );
    }

    #[test]
    fn intent_session_id_alone_is_new_with_id() {
        assert_eq!(
            parse(&["grow", "--session-id", "my-id"])
                .session_startup_intent()
                .unwrap(),
            SessionStartupIntent::NewWithId {
                session_id: "my-id".into(),
            }
        );
    }

    #[test]
    fn intent_session_id_with_resume_without_fork_errors() {
        let err = parse(&["grow", "-r", "a", "-s", "b"])
            .session_startup_intent()
            .unwrap_err();
        assert_eq!(err, StartupFlagError::SessionIdRequiresFork);
    }

    #[test]
    fn intent_fork_with_resume() {
        assert_eq!(
            parse(&["grow", "-r", "old", "--fork-session"])
                .session_startup_intent()
                .unwrap(),
            SessionStartupIntent::ForkFrom {
                source_session_id: Some("old".into()),
                most_recent_for_cwd: false,
                new_session_id: None,
            }
        );
    }

    #[test]
    fn intent_fork_with_resume_and_new_id() {
        assert_eq!(
            parse(&["grow", "-r", "old", "--fork-session", "-s", "new"])
                .session_startup_intent()
                .unwrap(),
            SessionStartupIntent::ForkFrom {
                source_session_id: Some("old".into()),
                most_recent_for_cwd: false,
                new_session_id: Some("new".into()),
            }
        );
    }

    #[test]
    fn intent_fork_alone_errors() {
        let err = parse(&["grow", "--fork-session"])
            .session_startup_intent()
            .unwrap_err();
        assert_eq!(err, StartupFlagError::ForkRequiresResumeOrContinue);
    }

    #[test]
    fn intent_fork_with_worktree_errors() {
        let err = parse(&["grow", "-r", "a", "--fork-session", "-w"])
            .session_startup_intent()
            .unwrap_err();
        assert_eq!(err, StartupFlagError::ForkWithWorktree);
    }

    #[test]
    fn intent_from_flags_matches_pager_args() {
        let args = parse(&["grow", "-r", "old", "--fork-session", "-s", "new"]);
        let from_flags = session_startup_intent_from_flags(SessionStartupFlags {
            session_id: Some("new"),
            resume_session_id: Some("old"),
            resume_most_recent: false,
            continue_last_session: false,
            fork_session: true,
            has_worktree: false,
        })
        .unwrap();
        assert_eq!(from_flags, args.session_startup_intent().unwrap());
    }

    #[test]
    fn ensure_rejects_non_uuid() {
        let err = ensure_session_id_available("my-run-1", "/tmp/does-not-matter").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("must be a valid UUID"),
            "unexpected message: {msg}"
        );
    }

    #[test]
    fn effective_fork_new_cwd_prefers_parent() {
        let parent = PathBuf::from("/proj-a");
        assert_eq!(
            effective_fork_new_cwd("/proj-b", Some(parent.as_path())),
            "/proj-a"
        );
        assert_eq!(effective_fork_new_cwd("/proj-b", None), "/proj-b");
    }

    #[test]
    fn fork_session_params_sets_new_session_id_and_workspace_dir() {
        let cwd = PathBuf::from("/wt");
        let p = fork_session_params("parent-1", &cwd, Some("child-uuid"), true);
        assert_eq!(p["sourceSessionId"], "parent-1");
        assert_eq!(p["newCwd"], "/wt");
        assert_eq!(p["newSessionId"], "child-uuid");
        assert_eq!(p["sourceWorkspaceDir"], "/wt");
        assert_eq!(p["sessionKind"], "fork");
    }

    #[test]
    fn fork_session_params_omits_workspace_dir_when_not_worktree() {
        let cwd = PathBuf::from("/proj");
        let p = fork_session_params("parent-1", &cwd, None, false);
        assert!(p.get("sourceWorkspaceDir").is_none());
        assert!(p.get("newSessionId").is_none());
    }

    #[test]
    fn fork_response_parses_nested_and_top_level_id() {
        assert_eq!(
            fork_response_new_session_id(r#"{"newSessionId":"a"}"#).as_deref(),
            Some("a")
        );
        assert_eq!(
            fork_response_new_session_id(r#"{"result":{"newSessionId":"b"}}"#).as_deref(),
            Some("b")
        );
        assert!(fork_response_new_session_id(r#"{"error":"nope"}"#).is_none());
        assert_eq!(
            fork_response_error(r#"{"error":"boom"}"#).as_deref(),
            Some("\"boom\"")
        );
    }

    #[test]
    fn deferred_session_intent_variants_are_distinct() {
        let load = DeferredSessionStartup::Load {
            session_id: "s".into(),
            session_cwd: None,
        };
        let nid = DeferredSessionStartup::NewWithId {
            session_id: "s".into(),
        };
        assert_ne!(load, nid);
    }

    async fn persist_session(
        grow_home: &Path,
        id: &str,
        cwd: &Path,
        title: Option<&str>,
        manual_title: bool,
    ) {
        let srv = grow_runtime::storage::open_maintenance_server(grow_home).unwrap();
        let mut meta = grow_runtime::storage::GrowSessionMeta::new(id, cwd);
        meta.title = title.map(str::to_owned);
        meta.manual_title = manual_title;
        let mut opts = solaris_agent::CreateSessionOptions::new("maintenance");
        opts.session_id = Some(id.to_owned());
        opts.metadata = Some(meta.to_metadata_value());
        let sess = srv.create_session(opts).await.unwrap();
        sess.close().await;
        srv.close().await;
    }

    #[tokio::test]
    async fn materialize_resume_isolates_worktree_titles_and_bare_resume_while_keeping_explicit_id() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wt_a = tmp.path().join("wt-a");
        let wt_b = tmp.path().join("wt-b");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&wt_a).unwrap();
        std::fs::create_dir_all(&wt_b).unwrap();

        let sid_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        persist_session(&home, sid_a, &wt_a, Some("Only In A"), true).await;

        let wt_a_str = wt_a.to_str().unwrap();
        let wt_b_str = wt_b.to_str().unwrap();

        // 1. Title only in worktree A fails closed from worktree B (both Allowed and PinnedPreSandbox).
        for title_resolution in [TitleResolution::Allowed, TitleResolution::PinnedPreSandbox] {
            let err = materialize_startup_for_cwd_in(
                &home,
                MaterializeCtx { title_resolution },
                SessionStartupIntent::Resume {
                    session_id: Some("Only In A".into()),
                    most_recent_for_cwd: false,
                },
                wt_b_str,
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("no session id or title matched") && err.contains("Only In A"),
                "expected title miss hint for {title_resolution:?}, got: {err}"
            );
        }

        // 2. End-to-end two-phase pin + materialize from worktree B also fails closed on A's title.
        let mut args = parse(&["grow", "-r", "Only In A"]);
        args.pin_local_resume_target_for_cwd_in(&home, Some(wt_b_str))
            .unwrap();
        assert!(args.resume_target_pinned);
        assert_eq!(args.resume_session.as_deref(), Some("Only In A"));
        let intent = args.session_startup_intent().unwrap();
        let err = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx::from_pager_args(&args),
            intent,
            wt_b_str,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("no session id or title matched"), "got: {err}");

        // 3. Bare `--resume` / `-c` in empty worktree B fails closed (never falls back to A).
        let bare_err = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::Allowed,
            },
            SessionStartupIntent::Resume {
                session_id: None,
                most_recent_for_cwd: true,
            },
            wt_b_str,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            bare_err.contains("No session found for current directory"),
            "unexpected bare resume error: {bare_err}"
        );

        // 4. `--fork-session` with title only in A fails closed from B.
        let fork_err = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::Allowed,
            },
            SessionStartupIntent::ForkFrom {
                source_session_id: Some("Only In A".into()),
                most_recent_for_cwd: false,
                new_session_id: None,
            },
            wt_b_str,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            fork_err.contains("no session id or title matched"),
            "unexpected fork title miss error: {fork_err}"
        );

        // 5. Explicit session ID of A resolves cross-directory from B and preserves A's original_cwd.
        let resolved_id = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::PinnedPreSandbox,
            },
            SessionStartupIntent::Resume {
                session_id: Some(sid_a.into()),
                most_recent_for_cwd: false,
            },
            wt_b_str,
        )
        .await
        .unwrap();
        match resolved_id {
            MaterializedStartup::Resume {
                session_id,
                original_cwd,
                title,
            } => {
                assert_eq!(session_id, sid_a);
                assert_eq!(original_cwd.as_deref(), Some(wt_a.as_path()));
                assert_eq!(title.as_deref(), Some("Only In A"));
            }
            other => panic!("expected Resume for explicit id, got {other:?}"),
        }

        // 6. Title in worktree A resolves when invoked in worktree A (case-insensitive).
        let resolved_title = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::Allowed,
            },
            SessionStartupIntent::Resume {
                session_id: Some("  only in a ".into()),
                most_recent_for_cwd: false,
            },
            wt_a_str,
        )
        .await
        .unwrap();
        match resolved_title {
            MaterializedStartup::Resume {
                session_id,
                original_cwd,
                ..
            } => {
                assert_eq!(session_id, sid_a);
                assert!(original_cwd.is_none());
            }
            other => panic!("expected Resume in wt_a, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn materialize_enforces_uuid_title_guard_and_global_session_id_uniqueness() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wt_a = tmp.path().join("wt-a");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&wt_a).unwrap();

        let existing_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let uuid_as_title = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        persist_session(&home, existing_id, &wt_a, Some(uuid_as_title), true).await;

        let wt_a_str = wt_a.to_str().unwrap();

        // Non-existent UUID matching a session's title MUST NOT match by title.
        let uuid_err = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::Allowed,
            },
            SessionStartupIntent::Resume {
                session_id: Some(uuid_as_title.into()),
                most_recent_for_cwd: false,
            },
            wt_a_str,
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(uuid_err, "Session does not exist");

        // Reusing an existing session UUID via NewWithId fails closed globally.
        let dup_err = materialize_startup_for_cwd_in(
            &home,
            MaterializeCtx {
                title_resolution: TitleResolution::Allowed,
            },
            SessionStartupIntent::NewWithId {
                session_id: existing_id.into(),
            },
            wt_a_str,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(dup_err.contains("already in use"), "got: {dup_err}");
    }
}
