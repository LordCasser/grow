//! Resume-by-title selection shared by startup paths.
//!
//! The composition root pins an explicit non-id resume target to its
//! canonical session id BEFORE the irreversible OS sandbox
//! ([`super::cli::PagerArgs::pin_local_resume_target`]), so the saved-profile
//! peek and materialization act on one immutable target instead of racing a
//! concurrent rename between two title lookups.

use std::path::Path;

use grow_runtime::storage::{SessionListEntry, list_sessions_in, read_session_meta_in};

/// UUID-shaped resume args always take the id path, even when no such id
/// exists and a session is titled with that exact UUID.
pub(crate) fn is_uuid_shaped(arg: &str) -> bool {
    uuid::Uuid::try_parse(arg).is_ok()
}

/// Canonical key for title equality: trimmed `str::to_lowercase`. Plain
/// case-insensitive equality, not full Unicode caseless matching.
fn title_key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn entry_display_title(entry: &SessionListEntry) -> &str {
    entry
        .meta
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| entry.meta.last_prompt.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("")
}

/// Hint appended to every terminal failure for a non-id resume target.
pub(crate) fn title_miss_hint(arg: &str) -> String {
    format!(
        "no session id or title matched {arg:?} for this directory; \
         try `grow sessions search {arg:?}`"
    )
}

/// Select the local session a resume arg names by title.
pub(crate) fn select_by_title<'a>(
    arg: &str,
    entries: &'a [SessionListEntry],
) -> anyhow::Result<Option<&'a SessionListEntry>> {
    if is_uuid_shaped(arg) {
        return Ok(None);
    }
    let needle = title_key(arg);
    if needle.is_empty() {
        return Ok(None);
    }
    let matches: Vec<&SessionListEntry> = entries
        .iter()
        .filter(|e| title_key(entry_display_title(e)) == needle)
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(*only)),
        _ => {
            let explicit: Vec<&&SessionListEntry> = matches
                .iter()
                .filter(|e| {
                    e.meta.manual_title
                        && e.meta
                            .title
                            .as_deref()
                            .is_some_and(|t| title_key(t) == needle)
                })
                .collect();
            if let [only] = explicit.as_slice() {
                return Ok(Some(**only));
            }
            let listing = matches
                .iter()
                .map(|e| format!("  {}  {:?}", e.meta.id, entry_display_title(e)))
                .collect::<Vec<_>>()
                .join("\n");
            anyhow::bail!(
                "Multiple sessions match title {:?}:\n{listing}\n\
                 Resume by session id instead: grow --resume <session-id>",
                arg.trim()
            );
        }
    }
}

/// Outcome of the pre-sandbox resolution of an explicit resume arg.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PinnedResumeTarget {
    Unresolved,
    Id(String),
    Title {
        id: String,
        sandbox_profile: Option<String>,
    },
}

impl PinnedResumeTarget {
    pub(crate) fn id(self) -> Option<String> {
        match self {
            Self::Unresolved => None,
            Self::Id(id) | Self::Title { id, .. } => Some(id),
        }
    }
}

/// Resolve a local session id under `cwd`, if a Solaris session exists and matches `cwd`.
pub(crate) fn resolve_local_session_in_cwd(session_id: &str, cwd: &str) -> Option<String> {
    let grow_home = config::grow_home();
    let meta = read_session_meta_in(&grow_home, session_id).ok()?;
    let target_cwd =
        dunce::canonicalize(Path::new(cwd)).unwrap_or_else(|_| Path::new(cwd).to_path_buf());
    let meta_cwd =
        dunce::canonicalize(Path::new(&meta.cwd)).unwrap_or_else(|_| Path::new(&meta.cwd).to_path_buf());
    if meta_cwd == target_cwd {
        Some(meta.id)
    } else {
        None
    }
}

/// Resolve a local session id across any cwd, returning its original `cwd` string.
pub(crate) fn resolve_local_session_any_cwd(session_id: &str) -> Option<String> {
    let grow_home = config::grow_home();
    let meta = read_session_meta_in(&grow_home, session_id).ok()?;
    Some(meta.cwd)
}

/// Resolve an explicit resume arg to a pinned local session id before the
/// (irreversible) OS sandbox.
pub(crate) fn presandbox_resume_target(
    arg: &str,
    cwd: Option<&str>,
) -> anyhow::Result<PinnedResumeTarget> {
    if is_uuid_shaped(arg) {
        return Ok(PinnedResumeTarget::Unresolved);
    }
    let Some(cwd) = cwd else {
        return Ok(PinnedResumeTarget::Unresolved);
    };
    if let Some(local_id) = resolve_local_session_in_cwd(arg, cwd) {
        return Ok(PinnedResumeTarget::Id(local_id));
    }
    if resolve_local_session_any_cwd(arg).is_some() {
        return Ok(PinnedResumeTarget::Id(arg.to_string()));
    }
    let grow_home = config::grow_home();
    let entries = list_sessions_in(&grow_home, Some(Path::new(cwd))).map_err(|e| {
        anyhow::anyhow!("failed to list local sessions while resolving --resume {arg:?}: {e}")
    })?;
    Ok(select_by_title(arg, &entries)?
        .map(|e| PinnedResumeTarget::Title {
            id: e.meta.id.clone(),
            sandbox_profile: e.meta.sandbox_profile.clone(),
        })
        .unwrap_or(PinnedResumeTarget::Unresolved))
}

/// Failure message for a worktree resume.
pub(crate) fn worktree_resume_failure_message(
    local_miss_target: Option<&str>,
    detail: &str,
) -> String {
    let msg = format!("couldn't resume worktree session: {detail}");
    match local_miss_target {
        Some(target) => format!("{msg}; {}", title_miss_hint(target)),
        None => msg,
    }
}

#[cfg(test)]
#[path = "session_title_resolve_tests.rs"]
mod tests;
