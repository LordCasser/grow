//! Declarative engine `PerSessionDir` storage integration, separated Grow host session files,
//! locked session deletion, and `/rewind` workspace file baseline snapshots.
//!
//! Pure engine volume under `$GROW_HOME/state/sessions/<session_id>/`
//! (`StorageLayout::PerSessionDir`, `StorageLockScope::Session`, `sessions_dir = ""`):
//! - `journal.jsonl` — single-writer orthogonal journal (sole authority for `session:meta.metadata`)
//! - `artifacts/` — unified content-addressed blobs
//! - `index/` — derived read index bound to `<session_id>`
//! - `.lock` — internal per-session OS lock (never opened directly by host code)
//!
//! Separated Grow host/tool files under `$GROW_HOME/state/session-files/<session_id>/`:
//! - `checkpoint.index` — per-session private `GIT_INDEX_FILE` for shadow-git `/rewind`
//! - `resources.json`, `terminal/`, `mcp/`, `web_fetch/`, `images/`, `mermaid/`
//!
//! Per-workspace shadow-git `/rewind` checkpoint repos live under
//! `$GROW_HOME/state/checkpoints/<ws-hash>.git` with refs `refs/grow/<sid>/<point_id>`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::Utc;
use config::GrowPaths;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use solaris_agent::{
    AgentServer, AgentServerOptions, DEFAULT_JOURNAL_FILE, DEFAULT_LOCK_FILE, ProfileOptions,
    SessionSummaryStatus, StorageLayout, StorageLockScope, StorageOptions, UpdateMetadataOptions,
    create_agent_server, define_profile,
};
use tool_types::{BehaviorId, ReasoningEffort};

use crate::config::PermissionMode;
use crate::goal::GoalState;

pub const SESSION_LOCK_FILENAME: &str = DEFAULT_LOCK_FILE;
pub const SESSION_JOURNAL_FILENAME: &str = DEFAULT_JOURNAL_FILE;
/// Maximum UTF-8 byte budget enforced by Solaris `Session::update_metadata`.
pub const MAX_SESSION_METADATA_BYTES: usize = 16_384;

const MAX_LAST_PROMPT_BYTES: usize = 1024;
const MAX_GOAL_TEXT_BYTES: usize = 2048;
const MAX_GOAL_CRITERIA_BYTES: usize = 2048;

/// Canonical Grow v3 storage options: cohesive `PerSessionDir` with per-session locks
/// directly under `$GROW_HOME/state/sessions/` (`sessions_dir = ""`).
pub fn grow_storage_options() -> StorageOptions {
    StorageOptions::new()
        .with_lock_scope(StorageLockScope::Session)
        .with_layout(StorageLayout::PerSessionDir)
        .with_sessions_dir("")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrowSessionMeta {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub manual_title: bool,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
    #[serde(default)]
    pub behavior: BehaviorId,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_state: Option<GoalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt: Option<String>,
    /// Durable mirror of Solaris `session:meta.limitOverrides` (`>= 1` hard ceilings).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limit_overrides: BTreeMap<String, u64>,
    /// Last main user turn count covered by a committed recap (prevents duplicate auto-recaps after `--resume`).
    #[serde(default)]
    pub last_recap_main_turn: usize,
    /// Summarized or explicit short titles for child conversations (`conversation_id -> title`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_titles: BTreeMap<String, String>,
}

pub(crate) fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn clamp_goal_state(goal: &GoalState) -> GoalState {
    let mut clamped = goal.clone();
    clamped.objective = clamp_utf8_bytes(&clamped.objective, MAX_GOAL_TEXT_BYTES);
    clamped.summary = clamped
        .summary
        .as_deref()
        .map(|s| clamp_utf8_bytes(s, MAX_GOAL_TEXT_BYTES));
    clamped.blocker = clamped
        .blocker
        .as_deref()
        .map(|s| clamp_utf8_bytes(s, MAX_GOAL_TEXT_BYTES));
    let mut remaining = MAX_GOAL_CRITERIA_BYTES;
    let mut bounded_criteria = Vec::new();
    for item in &clamped.criteria {
        if remaining == 0 {
            break;
        }
        let piece = clamp_utf8_bytes(item, remaining.min(512));
        if piece.is_empty() {
            continue;
        }
        remaining = remaining.saturating_sub(piece.len());
        bounded_criteria.push(piece);
    }
    clamped.criteria = bounded_criteria;
    clamped
}

fn parse_rfc3339_ms(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
}

/// Return `s` when its trimmed form is non-empty and not the internal `"Untitled session"`
/// placeholder. Preserves the raw borrowed slice (including newlines) for exact-match callers.
pub(crate) fn usable_title_str(s: Option<&str>) -> Option<&str> {
    s.filter(|t| {
        let trimmed = t.trim();
        !trimmed.is_empty() && trimmed != "Untitled session"
    })
}

impl GrowSessionMeta {
    pub fn new(id: impl Into<String>, cwd: &Path) -> Self {
        let now = Utc::now().timestamp_millis();
        Self {
            id: id.into(),
            title: None,
            manual_title: false,
            cwd: cwd.to_string_lossy().into_owned(),
            worktree_branch: None,
            worktree_path: None,
            forked_from: None,
            created_at_ms: now,
            updated_at_ms: now,
            model: None,
            reasoning_effort: None,
            agent_name: None,
            sandbox_profile: None,
            git_head: None,
            behavior: BehaviorId::Normal,
            permission_mode: PermissionMode::Ask,
            goal_state: None,
            last_prompt: None,
            limit_overrides: BTreeMap::new(),
            last_recap_main_turn: 0,
            child_titles: BTreeMap::new(),
        }
    }

    /// Single authoritative session title resolution across runtime snapshots, listings,
    /// search, CLI `--resume` / `--continue`, and export projections.
    ///
    /// Precedence: persisted `title` -> `goal_state.objective` -> `last_prompt`, skipping
    /// blank strings and the internal `"Untitled session"` placeholder while preserving raw
    /// borrowed content (newlines intact for exact-match/Debug-escape callers).
    pub fn resolved_title(&self) -> Option<&str> {
        usable_title_str(self.title.as_deref())
            .or_else(|| usable_title_str(self.goal_state.as_ref().map(|g| g.objective.as_str())))
            .or_else(|| usable_title_str(self.last_prompt.as_deref()))
    }

    /// True when the session has an explicit manual rename with a usable title.
    pub fn has_manual_title(&self) -> bool {
        self.manual_title && usable_title_str(self.title.as_deref()).is_some()
    }

    pub fn display_title(&self) -> &str {
        self.resolved_title().unwrap_or("New session")
    }

    /// Build the compact engine metadata payload for `CreateSessionOptions` / `ForkSessionOptions`,
    /// guaranteed to fit within Solaris's 16 KiB `session:meta.metadata` UTF-8 byte limit.
    pub fn to_metadata_value(&self) -> Value {
        self.build_metadata_object(false, true)
    }

    /// Build a top-level merge-patch JSON object for non-title `Session::update_metadata` writes,
    /// explicitly emitting `null` for cleared optional keys while **omitting** `"title"` and
    /// `"manualTitle"` so non-title metadata updates can never revert concurrent auto/manual titles.
    pub fn to_non_title_update_patch(&self) -> Value {
        self.build_metadata_object(true, false)
    }

    fn build_metadata_object(&self, emit_nulls: bool, include_title: bool) -> Value {
        let mut map = Map::new();
        map.insert("growSessionId".to_owned(), Value::String(self.id.clone()));
        map.insert("cwd".to_owned(), Value::String(self.cwd.clone()));
        if include_title {
            map.insert("manualTitle".to_owned(), Value::Bool(self.manual_title));
        }
        map.insert(
            "behavior".to_owned(),
            serde_json::to_value(self.behavior).unwrap_or_else(|_| json!("normal")),
        );
        map.insert(
            "permissionMode".to_owned(),
            serde_json::to_value(self.permission_mode).unwrap_or_else(|_| json!("ask")),
        );

        let mut insert_opt = |key: &str, val: Option<Value>| match val {
            Some(v) => {
                map.insert(key.to_owned(), v);
            }
            None if emit_nulls => {
                map.insert(key.to_owned(), Value::Null);
            }
            None => {}
        };

        if include_title {
            insert_opt(
                "title",
                self.title
                    .as_deref()
                    .map(|t| Value::String(clamp_utf8_bytes(t, 512))),
            );
        }
        insert_opt(
            "worktreeBranch",
            self.worktree_branch
                .as_deref()
                .map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "worktreePath",
            self.worktree_path
                .as_deref()
                .map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "forkedFrom",
            self.forked_from
                .as_deref()
                .map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "model",
            self.model.as_deref().map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "reasoningEffort",
            self.reasoning_effort
                .and_then(|e| serde_json::to_value(e).ok()),
        );
        insert_opt(
            "agentName",
            self.agent_name
                .as_deref()
                .map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "sandboxProfile",
            self.sandbox_profile
                .as_deref()
                .map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "gitHead",
            self.git_head.as_deref().map(|s| Value::String(s.to_owned())),
        );
        insert_opt(
            "lastPrompt",
            self.last_prompt
                .as_deref()
                .map(|p| Value::String(clamp_utf8_bytes(p, MAX_LAST_PROMPT_BYTES))),
        );
        insert_opt(
            "goalState",
            self.goal_state
                .as_ref()
                .map(clamp_goal_state)
                .and_then(|g| serde_json::to_value(g).ok()),
        );
        insert_opt(
            "limitOverrides",
            (!self.limit_overrides.is_empty())
                .then(|| serde_json::to_value(&self.limit_overrides).ok())
                .flatten(),
        );
        insert_opt(
            "lastRecapMainTurn",
            (self.last_recap_main_turn > 0)
                .then(|| Value::from(self.last_recap_main_turn as u64)),
        );
        insert_opt(
            "childTitles",
            (!self.child_titles.is_empty())
                .then(|| {
                    let bounded: BTreeMap<String, String> = self
                        .child_titles
                        .iter()
                        .take(32)
                        .map(|(k, v)| (k.clone(), clamp_utf8_bytes(v, 160)))
                        .collect();
                    serde_json::to_value(bounded).ok()
                })
                .flatten(),
        );

        let mut val = Value::Object(map);
        // Final fail-safe guard against Solaris's 16_384 UTF-8 byte ceiling.
        if serde_json::to_vec(&val).map_or(0, |b| b.len()) > MAX_SESSION_METADATA_BYTES
            && let Value::Object(ref mut obj) = val
        {
            if emit_nulls {
                obj.insert("childTitles".to_owned(), Value::Null);
            } else {
                obj.remove("childTitles");
            }
        }
        if serde_json::to_vec(&val).map_or(0, |b| b.len()) > MAX_SESSION_METADATA_BYTES
            && let Value::Object(ref mut obj) = val
        {
            if emit_nulls {
                obj.insert("lastPrompt".to_owned(), Value::Null);
            } else {
                obj.remove("lastPrompt");
            }
        }
        if serde_json::to_vec(&val).map_or(0, |b| b.len()) > MAX_SESSION_METADATA_BYTES
            && let Value::Object(obj) = &mut val
            && let Some(Value::Object(gs)) = obj.get_mut("goalState")
        {
            gs.remove("summary");
            gs.remove("blocker");
            gs.remove("criteria");
            if let Some(Value::String(obj_text)) = gs.get_mut("objective") {
                *obj_text = clamp_utf8_bytes(obj_text, 512);
            }
        }
        val
    }

    /// Reconstruct [`GrowSessionMeta`] from Solaris `SessionSummary` / `InspectorSessionView` /
    /// `Session::view()` / `journal.jsonl` `session:meta` fields.
    pub fn from_session_metadata(
        session_id: &str,
        created_at: Option<&str>,
        updated_at: Option<&str>,
        metadata: Option<&Value>,
    ) -> Option<Self> {
        let obj = metadata?.as_object()?;
        let cwd = obj
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let now = Utc::now().timestamp_millis();
        let created_at_ms = parse_rfc3339_ms(created_at).unwrap_or(now);
        let updated_at_ms = parse_rfc3339_ms(updated_at).unwrap_or(created_at_ms);

        let opt_str = |key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let behavior = obj
            .get("behavior")
            .cloned()
            .and_then(|v| serde_json::from_value::<BehaviorId>(v).ok())
            .unwrap_or(BehaviorId::Normal);
        let permission_mode = obj
            .get("permissionMode")
            .cloned()
            .and_then(|v| serde_json::from_value::<PermissionMode>(v).ok())
            .unwrap_or(PermissionMode::Ask);
        let reasoning_effort = obj
            .get("reasoningEffort")
            .cloned()
            .and_then(|v| serde_json::from_value::<ReasoningEffort>(v).ok());
        let goal_state = obj
            .get("goalState")
            .cloned()
            .and_then(|v| serde_json::from_value::<GoalState>(v).ok());
        let limit_overrides = obj
            .get("limitOverrides")
            .and_then(Value::as_object)
            .map(|lo| {
                lo.iter()
                    .filter_map(|(k, v)| v.as_u64().filter(|&n| n >= 1).map(|n| (k.clone(), n)))
                    .collect::<BTreeMap<String, u64>>()
            })
            .unwrap_or_default();

        let child_titles = obj
            .get("childTitles")
            .and_then(Value::as_object)
            .map(|ct| {
                ct.iter()
                    .filter_map(|(k, v)| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| (k.clone(), s.to_owned()))
                    })
                    .collect::<BTreeMap<String, String>>()
            })
            .unwrap_or_default();

        Some(Self {
            id: session_id.to_owned(),
            title: opt_str("title"),
            manual_title: obj
                .get("manualTitle")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cwd,
            worktree_branch: opt_str("worktreeBranch"),
            worktree_path: opt_str("worktreePath"),
            forked_from: opt_str("forkedFrom"),
            created_at_ms,
            updated_at_ms,
            model: opt_str("model"),
            reasoning_effort,
            agent_name: opt_str("agentName"),
            sandbox_profile: opt_str("sandboxProfile"),
            git_head: opt_str("gitHead"),
            behavior,
            permission_mode,
            goal_state,
            last_prompt: opt_str("lastPrompt"),
            limit_overrides,
            last_recap_main_turn: obj
                .get("lastRecapMainTurn")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0),
            child_titles,
        })
    }
}

/// Extract the latest [`GrowSessionMeta`] directly from raw `journal.jsonl` bytes
/// (used by offline trace / export projections without any separate `meta.json` file).
pub fn extract_session_meta_from_journal_bytes(
    session_id: &str,
    journal_bytes: &[u8],
) -> Option<GrowSessionMeta> {
    let mut latest_meta_record: Option<Value> = None;
    for line in BufReader::new(journal_bytes).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(ws_meta) = parsed
            .get("workingSet")
            .and_then(|ws| ws.get("session:meta"))
            .filter(|v| v.is_object())
        {
            latest_meta_record = Some(ws_meta.clone());
        }
        if let Some(changes) = parsed.get("changes").and_then(Value::as_array) {
            for ch in changes {
                if ch.get("id").and_then(Value::as_str) == Some("session:meta")
                    && let Some(val) = ch.get("value").filter(|v| v.is_object())
                {
                    latest_meta_record = Some(val.clone());
                }
            }
        }
    }
    let rec = latest_meta_record?;
    GrowSessionMeta::from_session_metadata(
        session_id,
        rec.get("createdAt").and_then(Value::as_str),
        rec.get("updatedAt").and_then(Value::as_str),
        rec.get("metadata"),
    )
}

/// Summary row returned to `/dashboard`, `/sessions`, and `--continue`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionListEntry {
    pub meta: GrowSessionMeta,
    pub volume_dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("session '{0}' not found")]
    NotFound(String),
    #[error("session '{0}' is currently active in another terminal")]
    VolumeLocked(String),
    #[error("invalid session id '{0}'")]
    InvalidSessionId(String),
    #[error("storage error: {0}")]
    Backend(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("metadata serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Map a Solaris SDK storage/session error into a typed [`StorageError`].
pub fn map_runtime_storage_error(session_id: &str, err: solaris_agent::Error) -> StorageError {
    match err.code.as_str() {
        "session-already-open" | "volume-already-open" | "session-busy" => {
            StorageError::VolumeLocked(session_id.to_owned())
        }
        "session-not-found" => StorageError::NotFound(session_id.to_owned()),
        "invalid-session-id" => StorageError::InvalidSessionId(session_id.to_owned()),
        "session-schema-unsupported" => StorageError::Backend(format!(
            "session-schema-unsupported: session '{session_id}' uses an unsupported storage schema version (v7 required)"
        )),
        _ => StorageError::Backend(format!("{} ({}): {}", err.code, err.status, err)),
    }
}

pub fn validate_session_id(id: &str) -> Result<(), StorageError> {
    if id.is_empty()
        || id.len() > 128
        || id.contains('/')
        || id.contains('\\')
        || id == "."
        || id == ".."
    {
        return Err(StorageError::InvalidSessionId(id.to_owned()));
    }
    Ok(())
}

pub fn sessions_root_in(grow_home: &Path) -> PathBuf {
    GrowPaths::from_root(grow_home).sessions_dir()
}

pub fn session_volume_dir_in(grow_home: &Path, session_id: &str) -> Result<PathBuf, StorageError> {
    validate_session_id(session_id)?;
    Ok(GrowPaths::from_root(grow_home).session_volume_dir(session_id))
}

/// Host/tool artifact directory for `session_id` (`$GROW_HOME/state/session-files/<id>/`),
/// kept strictly outside the engine-owned `$GROW_HOME/state/sessions/` volume.
pub fn session_files_dir_in(grow_home: &Path, session_id: &str) -> Result<PathBuf, StorageError> {
    validate_session_id(session_id)?;
    Ok(GrowPaths::from_root(grow_home).session_files_dir(session_id))
}

fn run_maintenance_async<F, Fut, T>(work: F) -> Result<T, StorageError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T, StorageError>>,
    T: Send + 'static,
{
    let handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(work())
    });
    handle
        .join()
        .map_err(|_| StorageError::Backend("maintenance storage worker panicked".to_owned()))?
}

/// Lock-free session metadata lookup via Solaris `AgentServer::inspect_session`.
pub async fn read_session_meta_via_server(
    server: &AgentServer,
    session_id: &str,
) -> Result<GrowSessionMeta, StorageError> {
    validate_session_id(session_id)?;
    let inspector = server
        .inspect_session(session_id)
        .await
        .map_err(|e| map_runtime_storage_error(session_id, e))?;
    let view_res = inspector
        .view()
        .map_err(|e| map_runtime_storage_error(session_id, e));
    inspector.close();
    let view = view_res?;
    GrowSessionMeta::from_session_metadata(
        &view.session_id,
        view.created_at.as_deref(),
        view.updated_at.as_deref(),
        view.metadata.as_ref(),
    )
    .ok_or_else(|| StorageError::NotFound(session_id.to_owned()))
}

/// Hydrated active-branch conversation transcript inspected lock-free from Solaris storage.
#[derive(Debug, Clone)]
pub struct InspectedConversationTranscript {
    pub conversation_id: String,
    pub parent_id: Option<String>,
    pub profile_id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub created_at: Option<String>,
    pub messages: Vec<crate::events::TranscriptMessage>,
}

/// Complete lock-free point-in-time transcript snapshot of a persisted Solaris session.
#[derive(Debug, Clone)]
pub struct InspectedSessionTranscript {
    pub session_id: String,
    pub meta: Option<GrowSessionMeta>,
    pub conversations: Vec<InspectedConversationTranscript>,
}

/// Lock-free inspection of a persisted Solaris session's active-branch conversations
/// and hydrated messages (resolving `responseRef`, `blocks` reasoning, tool calls/results,
/// and offloaded read-artifact sources via `SessionInspector`).
pub async fn inspect_session_transcript_via_server(
    server: &AgentServer,
    session_id: &str,
) -> Result<InspectedSessionTranscript, StorageError> {
    validate_session_id(session_id)?;
    let inspector = server
        .inspect_session(session_id)
        .await
        .map_err(|e| map_runtime_storage_error(session_id, e))?;
    let sid = session_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let res = (|| -> Result<InspectedSessionTranscript, StorageError> {
            let view = inspector
                .view()
                .map_err(|e| map_runtime_storage_error(&sid, e))?;
            let meta = GrowSessionMeta::from_session_metadata(
                &view.session_id,
                view.created_at.as_deref(),
                view.updated_at.as_deref(),
                view.metadata.as_ref(),
            );
            let raw_convs = inspector
                .conversations()
                .map_err(|e| map_runtime_storage_error(&sid, e))?;
            let mut conversations = Vec::with_capacity(raw_convs.len());
            for c in raw_convs {
                let Some(cid) = c
                    .get("conversationId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                else {
                    continue;
                };
                let (messages, last_model) =
                    crate::controller::read_all_messages_with_last_model_indexed(&inspector, &cid)
                        .map_err(|e| StorageError::Backend(e.to_string()))?;
                let parent_id = c
                    .get("parentId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let profile_id = c
                    .pointer("/metadata/agentName")
                    .or_else(|| c.get("profileKey"))
                    .or_else(|| c.get("profileId"))
                    .or_else(|| c.pointer("/metadata/profileId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let title = c
                    .pointer("/metadata/title")
                    .or_else(|| c.pointer("/metadata/description"))
                    .or_else(|| c.get("title"))
                    .or_else(|| c.get("description"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        meta.as_ref()
                            .and_then(|m| m.child_titles.get(&cid))
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                    });
                let model = c
                    .pointer("/activeBinding/model")
                    .or_else(|| c.pointer("/binding/model"))
                    .or_else(|| c.pointer("/metadata/model"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or(last_model);
                let created_at = c
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| messages.first().and_then(|m| m.created_at.clone()));
                conversations.push(InspectedConversationTranscript {
                    conversation_id: cid,
                    parent_id,
                    profile_id,
                    title,
                    model,
                    created_at,
                    messages,
                });
            }
            Ok(InspectedSessionTranscript {
                session_id: sid,
                meta,
                conversations,
            })
        })();
        inspector.close();
        res
    })
    .await
    .map_err(|_| StorageError::Backend("inspect_session_transcript worker panicked".to_owned()))?
}

/// Synchronously inspect one persisted session's active-branch transcript lock-free via
/// Solaris `AgentServer::inspect_session`.
pub fn inspect_session_transcript_in(
    grow_home: &Path,
    session_id: &str,
) -> Result<InspectedSessionTranscript, StorageError> {
    validate_session_id(session_id)?;
    let vol = session_volume_dir_in(grow_home, session_id)?;
    if !vol.is_dir() {
        return Err(StorageError::NotFound(session_id.to_owned()));
    }
    let home = grow_home.to_path_buf();
    let sid = session_id.to_owned();
    run_maintenance_async(move || async move {
        let server = open_maintenance_server(&home)?;
        let res = inspect_session_transcript_via_server(&server, &sid).await;
        server.close().await;
        res
    })
}

/// Synchronously read one session's metadata lock-free via Solaris `inspect_session`.
pub fn read_session_meta_in(
    grow_home: &Path,
    session_id: &str,
) -> Result<GrowSessionMeta, StorageError> {
    validate_session_id(session_id)?;
    let vol = session_volume_dir_in(grow_home, session_id)?;
    if !vol.is_dir() {
        return Err(StorageError::NotFound(session_id.to_owned()));
    }
    let home = grow_home.to_path_buf();
    let sid = session_id.to_owned();
    run_maintenance_async(move || async move {
        let server = open_maintenance_server(&home)?;
        let res = read_session_meta_via_server(&server, &sid).await;
        server.close().await;
        res
    })
}

/// Lock-free O(1) enumeration of all v3 sessions via Solaris `list_session_summaries()`,
/// sorted newest `updated_at_ms` first.
pub async fn list_sessions_via_server(
    server: &AgentServer,
    grow_home: &Path,
    filter_cwd: Option<&Path>,
) -> Result<Vec<SessionListEntry>, StorageError> {
    let paths = GrowPaths::from_root(grow_home);
    let summaries = server
        .list_session_summaries()
        .await
        .map_err(|e| StorageError::Backend(format!("list_session_summaries ({}): {e}", e.code)))?;
    let filter_str = filter_cwd.map(|p| {
        dunce::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .into_owned()
    });

    let mut entries = Vec::new();
    for summary in summaries {
        if summary.status != SessionSummaryStatus::Ok {
            continue;
        }
        let Some(meta) = GrowSessionMeta::from_session_metadata(
            &summary.session_id,
            summary.created_at.as_deref(),
            summary.updated_at.as_deref(),
            summary.metadata.as_ref(),
        ) else {
            continue;
        };
        if let Some(ref wanted_cwd) = filter_str {
            let meta_cwd = dunce::canonicalize(&meta.cwd)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| meta.cwd.clone());
            if &meta_cwd != wanted_cwd {
                continue;
            }
        }
        let volume_dir = paths.session_volume_dir(&summary.session_id);
        entries.push(SessionListEntry { meta, volume_dir });
    }

    entries.sort_by(|a, b| {
        b.meta
            .updated_at_ms
            .cmp(&a.meta.updated_at_ms)
            .then_with(|| a.meta.id.cmp(&b.meta.id))
    });
    Ok(entries)
}

/// Enumerate all v3 session volumes under `$GROW_HOME/state/sessions/`, sorted newest `updated_at_ms` first.
pub fn list_sessions_in(
    grow_home: &Path,
    filter_cwd: Option<&Path>,
) -> Result<Vec<SessionListEntry>, StorageError> {
    let root = sessions_root_in(grow_home);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let home = grow_home.to_path_buf();
    let filter = filter_cwd.map(Path::to_path_buf);
    run_maintenance_async(move || async move {
        let server = open_maintenance_server(&home)?;
        let res = list_sessions_via_server(&server, &home, filter.as_deref()).await;
        server.close().await;
        res
    })
}

/// Match a `journal.jsonl` line against a lowercased search needle while stripping
/// `session:meta` payloads and mirrored `conversation:main.metadata` objects (which are
/// already evaluated cleanly in the metadata fast path, preventing poisoned placeholder
/// metadata like `"title":"Untitled session"` from false-matching).
fn journal_line_matches_non_meta(line: &str, needle: &str) -> bool {
    if !line.to_ascii_lowercase().contains(needle) {
        return false;
    }
    if !line.contains("\"session:meta\"") && !line.contains("\"conversation:main\"") {
        return true;
    }
    let Ok(mut val) = serde_json::from_str::<Value>(line) else {
        return true;
    };
    let strip_conv_meta = |v: &mut Value| {
        if let Some(obj) = v.as_object_mut() {
            obj.remove("metadata");
        }
    };
    if let Some(ws) = val.get_mut("workingSet").and_then(Value::as_object_mut) {
        ws.remove("session:meta");
        if let Some(main_conv) = ws.get_mut("conversation:main") {
            strip_conv_meta(main_conv);
        }
    }
    if let Some(changes) = val.get_mut("changes").and_then(Value::as_array_mut) {
        changes.retain(|ch| ch.get("id").and_then(Value::as_str) != Some("session:meta"));
        for ch in changes.iter_mut() {
            if ch.get("id").and_then(Value::as_str) == Some("conversation:main")
                && let Some(v) = ch.get_mut("value")
            {
                strip_conv_meta(v);
            }
        }
    }
    serde_json::to_string(&val)
        .map(|s| s.to_ascii_lowercase().contains(needle))
        .unwrap_or(false)
}

/// Case-insensitive content search across Solaris `session:meta.metadata` and `journal.jsonl`.
pub fn search_sessions_in(
    grow_home: &Path,
    query: &str,
) -> Result<Vec<SessionListEntry>, StorageError> {
    let all = list_sessions_in(grow_home, None)?;
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Ok(all);
    }

    let mut matched = Vec::new();
    for entry in all {
        if entry.meta.id.to_ascii_lowercase().contains(&needle)
            || usable_title_str(entry.meta.title.as_deref())
                .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
            || usable_title_str(
                entry
                    .meta
                    .goal_state
                    .as_ref()
                    .map(|g| g.objective.as_str()),
            )
            .is_some_and(|g| g.to_ascii_lowercase().contains(&needle))
            || usable_title_str(entry.meta.last_prompt.as_deref())
                .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
        {
            matched.push(entry);
            continue;
        }
        let journal = entry.volume_dir.join(SESSION_JOURNAL_FILENAME);
        if journal.is_file()
            && let Ok(file) = std::fs::File::open(&journal)
        {
            let reader = BufReader::new(file);
            let mut hit = false;
            for line in reader.lines().map_while(Result::ok) {
                if journal_line_matches_non_meta(&line, &needle) {
                    hit = true;
                    break;
                }
            }
            if hit {
                matched.push(entry);
            }
        }
    }
    Ok(matched)
}

/// Rename an offline session under Solaris per-session `.lock` via `Session::update_metadata`.
/// Returns [`StorageError::VolumeLocked`] if another process holds the session open.
pub async fn rename_session_via_server(
    server: &AgentServer,
    session_id: &str,
    title: &str,
) -> Result<(), StorageError> {
    validate_session_id(session_id)?;
    let session = server
        .open_session(session_id)
        .await
        .map_err(|e| map_runtime_storage_error(session_id, e))?;
    let clamped = clamp_utf8_bytes(title, 512);
    let patch = json!({
        "title": clamped,
        "manualTitle": true,
    });
    let res = session
        .update_metadata(patch, UpdateMetadataOptions::default())
        .await
        .map_err(|e| map_runtime_storage_error(session_id, e))
        .map(|_| ());
    session.close().await;
    res
}

/// Synchronously rename an offline session under Solaris per-session locking.
pub fn rename_session_in(
    grow_home: &Path,
    session_id: &str,
    title: &str,
) -> Result<(), StorageError> {
    validate_session_id(session_id)?;
    let home = grow_home.to_path_buf();
    let sid = session_id.to_owned();
    let title_owned = title.to_owned();
    run_maintenance_async(move || async move {
        let server = open_maintenance_server(&home)?;
        let res = rename_session_via_server(&server, &sid, &title_owned).await;
        server.close().await;
        res
    })
}

/// Seed a minimal persisted Solaris session carrying `meta` in `session:meta.metadata`
/// (used by integration tests and CLI fixtures without writing any legacy `meta.json`).
pub fn create_metadata_only_session_in(
    grow_home: &Path,
    meta: &GrowSessionMeta,
) -> Result<(), StorageError> {
    validate_session_id(&meta.id)?;
    let home = grow_home.to_path_buf();
    let sid = meta.id.clone();
    let metadata_val = meta.to_metadata_value();
    run_maintenance_async(move || async move {
        let server = open_maintenance_server(&home)?;
        let mut opts = solaris_agent::CreateSessionOptions::new("maintenance");
        opts.session_id = Some(sid.clone());
        opts.metadata = Some(metadata_val);
        let res = match server.create_session(opts).await {
            Ok(sess) => {
                sess.close().await;
                Ok(())
            }
            Err(err) => Err(map_runtime_storage_error(&sid, err)),
        };
        server.close().await;
        res
    })
}

/// Delete a session through engine `AgentServer::delete_session` so per-session locking,
/// quiescence verification, and atomic directory removal happen without race windows, then
/// prune shadow-git checkpoints and remove Grow's separated `$GROW_HOME/state/session-files/<id>/`.
pub async fn delete_session_via_server(
    server: &AgentServer,
    grow_home: &Path,
    session_id: &str,
) -> Result<(), StorageError> {
    let dir = session_volume_dir_in(grow_home, session_id)?;
    let files_dir = session_files_dir_in(grow_home, session_id)?;
    // Read `cwd` lock-free BEFORE engine deletes the session directory so shadow-git refs can be pruned.
    let saved_cwd = read_session_meta_via_server(server, session_id)
        .await
        .ok()
        .map(|m| m.cwd)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    match server.delete_session(session_id).await {
        Ok(()) => {
            if let Some(ref cwd) = saved_cwd {
                let _ = delete_session_checkpoints(grow_home, cwd, session_id);
            }
            if files_dir.exists() {
                let _ = std::fs::remove_dir_all(&files_dir);
            }
            Ok(())
        }
        Err(err) if err.code == "session-not-found" => {
            if dir.is_dir() && !dir.join(SESSION_JOURNAL_FILENAME).exists() {
                std::fs::remove_dir_all(&dir)?;
                if let Some(ref cwd) = saved_cwd {
                    let _ = delete_session_checkpoints(grow_home, cwd, session_id);
                }
                if files_dir.exists() {
                    let _ = std::fs::remove_dir_all(&files_dir);
                }
                Ok(())
            } else if files_dir.exists() && !dir.exists() {
                if let Some(ref cwd) = saved_cwd {
                    let _ = delete_session_checkpoints(grow_home, cwd, session_id);
                }
                let _ = std::fs::remove_dir_all(&files_dir);
                Ok(())
            } else {
                Err(StorageError::NotFound(session_id.to_owned()))
            }
        }
        Err(err) => Err(map_runtime_storage_error(session_id, err)),
    }
}

/// Construct a minimal session-scoped maintenance `AgentServer` over `$GROW_HOME/state/sessions/`
/// for offline storage mutations (`grow sessions delete`, cross-session operations).
pub fn open_maintenance_server(grow_home: &Path) -> Result<AgentServer, StorageError> {
    let provider = json!({
        "id": "maintenance",
        "type": "chat-completions",
        "baseUrl": "http://127.0.0.1:1/v1",
        "auth": { "scheme": "bearer", "credentialRef": "maintenance/noop" },
        "models": [{
            "id": "noop",
            "wireModelId": "noop",
            "contextTokens": 8192,
            "maxOutputTokens": 1024,
            "inputModalities": ["text"]
        }]
    });
    let profile = define_profile(ProfileOptions::new(
        "maintenance",
        "maintenance",
        "maintenance/noop",
    ))
    .map_err(|e| StorageError::Backend(format!("maintenance profile: {e}")))?;

    let sessions_root = sessions_root_in(grow_home);
    let opts = AgentServerOptions::new(sessions_root, vec![profile], vec![provider])
        .with_storage(grow_storage_options());
    create_agent_server(opts)
        .map_err(|e| StorageError::Backend(format!("maintenance server ({}): {e}", e.code)))
}

/// Synchronously delete a session on disk via Solaris `StorageLockScope::Session` locking.
pub fn delete_session_in(grow_home: &Path, session_id: &str) -> Result<(), StorageError> {
    validate_session_id(session_id)?;
    let home = grow_home.to_path_buf();
    let sid = session_id.to_owned();
    let handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async move {
            let server = open_maintenance_server(&home)?;
            let res = delete_session_via_server(&server, &home, &sid).await;
            server.close().await;
            res
        })
    });
    handle
        .join()
        .map_err(|_| StorageError::Backend("delete_session worker panicked".to_owned()))?
}

// ── Shadow-Git `/rewind` Checkpoints ─────────────────────────────────────────
//
// Per-workspace bare shadow git repo: `$GROW_HOME/state/checkpoints/<ws-hash>.git`
// Per-session private index file:     `$GROW_HOME/state/session-files/<sid>/checkpoint.index`
// Checkpoint ref per safe point:      `refs/grow/<sid>/<sanitized_point_id>`
//
// Single-writer per session (enforced by engine `.lock`). Never modifies the
// user's `.git` repository, respects `.gitignore`, captures both file-edit and
// `bash` mutations, preserves executable permissions and symlinks without
// dereferencing, and shares blobs across `/fork` via ref copy/fetch.

/// Deterministic 32-hex-char identifier for a canonical workspace path.
pub fn workspace_checkpoint_hash(workspace: &Path) -> String {
    let canonical = dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let hash = blake3::hash(canonical.to_string_lossy().as_bytes());
    let hex = hash.to_hex();
    hex.as_str()[..32].to_owned()
}

/// Sanitize a session ID or safe-point ID into a valid, collision-free git ref component.
fn sanitize_ref_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(b as char);
        } else {
            out.push_str(&format!("_{b:02x}_"));
        }
    }
    if out.is_empty() || out.starts_with('-') {
        format!("p_{out}")
    } else {
        out
    }
}

fn checkpoint_ref_prefix(session_id: &str) -> String {
    format!("refs/grow/{}", sanitize_ref_component(session_id))
}

fn checkpoint_ref_name(session_id: &str, point_id: &str) -> String {
    format!(
        "{}/{}",
        checkpoint_ref_prefix(session_id),
        sanitize_ref_component(point_id)
    )
}

fn build_shadow_git_cmd(repo_dir: &Path, workspace: &Path, index_file: Option<&Path>) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("tag.gpgSign=false")
        .arg("-c")
        .arg("core.autocrlf=false")
        .arg("-c")
        .arg("core.quotepath=false")
        .arg("-c")
        .arg("core.precomposeUnicode=true")
        .arg("-c")
        .arg("gc.auto=0")
        .arg("--git-dir")
        .arg(repo_dir)
        .arg("--work-tree")
        .arg(workspace)
        .env("GIT_AUTHOR_NAME", "Grow")
        .env("GIT_AUTHOR_EMAIL", "grow@local")
        .env("GIT_COMMITTER_NAME", "Grow")
        .env("GIT_COMMITTER_EMAIL", "grow@local")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR");
    if let Some(idx) = index_file {
        cmd.env("GIT_INDEX_FILE", idx);
    } else {
        cmd.env_remove("GIT_INDEX_FILE");
    }
    cmd
}

fn run_git_checked(mut cmd: Command, context: &str) -> std::io::Result<Vec<u8>> {
    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(std::io::Error::other(format!(
            "shadow git {context} failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(output.stdout)
}

fn ensure_shadow_repo_initialized(repo_dir: &Path, workspace: &Path) -> std::io::Result<()> {
    if !repo_dir.join("HEAD").is_file() {
        if let Some(parent) = repo_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut init = Command::new("git");
        init.arg("init")
            .arg("--bare")
            .arg("--quiet")
            .arg(repo_dir)
            .env("GIT_TERMINAL_PROMPT", "0");
        run_git_checked(init, "init --bare")?;
    }
    // Always exclude `.git` and mirror the workspace's `.git/info/exclude` if present.
    let info_dir = repo_dir.join("info");
    std::fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let mut exclude_body = String::from(".git\n.git/\n");
    let ws_exclude = workspace.join(".git").join("info").join("exclude");
    if let Ok(extra) = std::fs::read_to_string(&ws_exclude) {
        exclude_body.push('\n');
        exclude_body.push_str(&extra);
    }
    let needs_write = std::fs::read_to_string(&exclude_path)
        .map(|cur| cur != exclude_body)
        .unwrap_or(true);
    if needs_write {
        let _ = config::fs_atomic::write_atomically(&exclude_path, &exclude_body, Some(0o600));
    }
    Ok(())
}

/// Manages per-workspace shadow-git `/rewind` checkpoints for one session.
pub struct ShadowGitCheckpoints {
    repo_dir: PathBuf,
    workspace: PathBuf,
    grow_paths: GrowPaths,
    session_id: String,
    index_file: PathBuf,
    ready: bool,
    captured_points: HashSet<String>,
}

impl ShadowGitCheckpoints {
    /// Construct a deferred handle before engine `.lock` acquisition so rejected
    /// duplicate opens (`409 session-already-open`) perform zero disk writes.
    pub fn open_deferred(
        grow_home: &Path,
        workspace: &Path,
        session_id: &str,
        session_files_dir: &Path,
    ) -> Self {
        let ws_hash = workspace_checkpoint_hash(workspace);
        let paths = GrowPaths::from_root(grow_home);
        Self {
            repo_dir: paths.checkpoint_repo_dir(&ws_hash),
            workspace: dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()),
            grow_paths: paths,
            session_id: session_id.to_owned(),
            index_file: session_files_dir.join("checkpoint.index"),
            ready: false,
            captured_points: HashSet::new(),
        }
    }

    /// Activate checkpoint capture/rewind after the session `.lock` is owned.
    /// Does not create the bare shadow repo until the first mutating tool runs.
    pub fn open(
        grow_home: &Path,
        workspace: &Path,
        session_id: &str,
        session_files_dir: &Path,
    ) -> std::io::Result<Self> {
        let mut handle = Self::open_deferred(grow_home, workspace, session_id, session_files_dir);
        handle.ready = true;
        Ok(handle)
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    fn scope_workspace_tree(&self, cmd: &mut Command) {
        cmd.arg("--").arg(":(top)");
        let paths = &self.grow_paths;
        if !paths.root().starts_with(&self.workspace) {
            return;
        }
        for dir in [
            paths.state_dir(),
            paths.cache_dir(),
            paths.logs_dir(),
            paths.bin_dir(),
        ] {
            let relative = dir
                .strip_prefix(&self.workspace)
                .expect("Grow home is in workspace");
            let mut exclude = OsString::from(":(top,exclude,literal)");
            // Git pathspecs use '/' on every platform.
            exclude.push(relative.iter().collect::<Vec<_>>().join(OsStr::new("/")));
            cmd.arg(exclude);
        }
    }

    fn can_rewind_path(&self, rel_path: &str) -> bool {
        !rel_path.is_empty()
            && rel_path != ".git"
            && !rel_path.starts_with(".git/")
            && !rel_path.starts_with('/')
            && !Path::new(rel_path)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            // A file or symlink in an old tree may now be a directory containing Grow state.
            && !self.grow_paths.root().starts_with(self.workspace.join(rel_path))
    }

    fn ref_exists(&self, full_ref: &str) -> bool {
        if !self.repo_dir.join("HEAD").is_file() {
            return false;
        }
        let mut cmd = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        cmd.arg("rev-parse")
            .arg("--verify")
            .arg("--quiet")
            .arg(full_ref);
        cmd.output().is_ok_and(|o| o.status.success())
    }

    fn snapshot_current_tree(&self) -> std::io::Result<String> {
        if let Some(parent) = self.index_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Reset per-session index to empty, then stage current non-ignored workspace tree.
        let mut reset = build_shadow_git_cmd(&self.repo_dir, &self.workspace, Some(&self.index_file));
        reset.arg("read-tree").arg("--empty");
        run_git_checked(reset, "read-tree --empty")?;

        let mut add = build_shadow_git_cmd(&self.repo_dir, &self.workspace, Some(&self.index_file));
        add.arg("add").arg("-A");
        self.scope_workspace_tree(&mut add);
        run_git_checked(add, "add -A")?;

        let mut write_tree =
            build_shadow_git_cmd(&self.repo_dir, &self.workspace, Some(&self.index_file));
        write_tree.arg("write-tree");
        let stdout = run_git_checked(write_tree, "write-tree")?;
        let tree_oid = String::from_utf8_lossy(&stdout).trim().to_owned();
        if tree_oid.is_empty() {
            return Err(std::io::Error::other("shadow git write-tree returned empty OID"));
        }
        Ok(tree_oid)
    }

    /// Idempotently capture the current workspace tree for `point_id` if no
    /// checkpoint exists for this safe point yet (at most once per turn/safe point).
    pub fn capture_point_if_missing(&mut self, point_id: &str) -> std::io::Result<()> {
        if !self.ready || !self.workspace.is_dir() {
            return Ok(());
        }
        if self.captured_points.contains(point_id) {
            return Ok(());
        }
        let full_ref = checkpoint_ref_name(&self.session_id, point_id);
        if self.ref_exists(&full_ref) {
            self.captured_points.insert(point_id.to_owned());
            return Ok(());
        }

        ensure_shadow_repo_initialized(&self.repo_dir, &self.workspace)?;
        let tree_oid = self.snapshot_current_tree()?;

        let mut commit_tree = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        commit_tree
            .arg("commit-tree")
            .arg(&tree_oid)
            .arg("-m")
            .arg(format!("grow-checkpoint {} {}", self.session_id, point_id));
        let commit_out = run_git_checked(commit_tree, "commit-tree")?;
        let commit_oid = String::from_utf8_lossy(&commit_out).trim().to_owned();

        let mut update_ref = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        update_ref.arg("update-ref").arg(&full_ref).arg(&commit_oid);
        run_git_checked(update_ref, "update-ref")?;

        self.captured_points.insert(point_id.to_owned());
        Ok(())
    }

    /// Compute the exact set of non-ignored workspace paths that would be added, deleted,
    /// or modified by rewinding to `target_point_id` WITHOUT mutating workspace files.
    pub fn preview_rewind_to_point(&mut self, target_point_id: &str) -> std::io::Result<Vec<PathBuf>> {
        if !self.ready || !self.repo_dir.join("HEAD").is_file() {
            return Ok(Vec::new());
        }
        let full_ref = checkpoint_ref_name(&self.session_id, target_point_id);
        let mut rev = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        rev.arg("rev-parse")
            .arg("--verify")
            .arg("--quiet")
            .arg(format!("{full_ref}^{{tree}}"));
        let rev_out = rev.output()?;
        if !rev_out.status.success() {
            return Ok(Vec::new());
        }
        let target_tree = String::from_utf8_lossy(&rev_out.stdout).trim().to_owned();
        let current_tree = self.snapshot_current_tree()?;
        if target_tree == current_tree {
            return Ok(Vec::new());
        }
        let mut diff = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        diff.arg("diff-tree")
            .arg("-r")
            .arg("--no-renames")
            .arg("--name-status")
            .arg("-z")
            .arg(&target_tree)
            .arg(&current_tree);
        self.scope_workspace_tree(&mut diff);
        let diff_bytes = run_git_checked(diff, "diff-tree")?;

        let mut affected: BTreeSet<PathBuf> = BTreeSet::new();
        let mut tokens = diff_bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
        while let Some(_status_bytes) = tokens.next() {
            let Some(path_bytes) = tokens.next() else {
                break;
            };
            let rel_path = String::from_utf8_lossy(path_bytes).into_owned();
            if !self.can_rewind_path(&rel_path) {
                continue;
            }
            affected.insert(self.workspace.join(rel_path));
        }
        Ok(affected.into_iter().collect())
    }

    /// Rewind the workspace back to the exact non-ignored tree recorded at `target_point_id`.
    ///
    /// - Removes non-ignored files created after `target_point_id` (and prunes now-empty dirs).
    /// - Restores modified, deleted, or type-changed paths (including executable permissions
    ///   and symlinks; replaces adversarial symlinks without writing through them).
    /// - Never modifies `.git/` or gitignored artifacts (`target/`, `node_modules/`, etc.).
    pub fn rewind_to_point(&mut self, target_point_id: &str) -> std::io::Result<Vec<PathBuf>> {
        if !self.ready || !self.repo_dir.join("HEAD").is_file() {
            return Ok(Vec::new());
        }
        let full_ref = checkpoint_ref_name(&self.session_id, target_point_id);
        let mut rev = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        rev.arg("rev-parse")
            .arg("--verify")
            .arg("--quiet")
            .arg(format!("{full_ref}^{{tree}}"));
        let rev_out = rev.output()?;
        if !rev_out.status.success() {
            return Ok(Vec::new());
        }
        let target_tree = String::from_utf8_lossy(&rev_out.stdout).trim().to_owned();

        let current_tree = self.snapshot_current_tree()?;
        if target_tree == current_tree {
            return Ok(Vec::new());
        }

        // Compare target_tree -> current_tree:
        //   'A': added since checkpoint -> delete from workspace
        //   'M' | 'D' | 'T': modified/deleted/type-changed -> restore from target_tree
        let mut diff = build_shadow_git_cmd(&self.repo_dir, &self.workspace, None);
        diff.arg("diff-tree")
            .arg("-r")
            .arg("--no-renames")
            .arg("--name-status")
            .arg("-z")
            .arg(&target_tree)
            .arg(&current_tree);
        self.scope_workspace_tree(&mut diff);
        let diff_bytes = run_git_checked(diff, "diff-tree")?;

        let mut added_paths: Vec<String> = Vec::new();
        let mut restore_paths: Vec<String> = Vec::new();
        let mut tokens = diff_bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
        while let Some(status_bytes) = tokens.next() {
            let Some(path_bytes) = tokens.next() else {
                break;
            };
            let status = std::str::from_utf8(status_bytes).unwrap_or("");
            let rel_path = String::from_utf8_lossy(path_bytes).into_owned();
            if !self.can_rewind_path(&rel_path) {
                continue;
            }
            if status.starts_with('A') {
                added_paths.push(rel_path);
            } else {
                restore_paths.push(rel_path);
            }
        }

        let mut affected: BTreeSet<PathBuf> = BTreeSet::new();

        // 1. Delete newly added non-ignored files and prune empty parent directories.
        for rel in &added_paths {
            let abs = self.workspace.join(rel);
            if let Ok(meta) = std::fs::symlink_metadata(&abs) {
                if meta.file_type().is_dir() {
                    let _ = std::fs::remove_dir_all(&abs);
                } else {
                    std::fs::remove_file(&abs)?;
                }
                prune_empty_parents(abs.parent(), &self.workspace);
            }
            affected.insert(abs);
        }

        // 2. Restore modified/deleted/type-changed paths from `target_tree`.
        if !restore_paths.is_empty() {
            // If a regular file/symlink in target_tree was replaced by a directory on disk,
            // remove that directory first (using symlink_metadata so we never follow symlinks).
            for rel in &restore_paths {
                let abs = self.workspace.join(rel);
                if let Ok(meta) = std::fs::symlink_metadata(&abs)
                    && meta.file_type().is_dir()
                {
                    std::fs::remove_dir_all(&abs)?;
                }
            }

            let mut load_tree =
                build_shadow_git_cmd(&self.repo_dir, &self.workspace, Some(&self.index_file));
            load_tree.arg("read-tree").arg("--reset").arg(&target_tree);
            run_git_checked(load_tree, "read-tree --reset")?;

            let mut checkout =
                build_shadow_git_cmd(&self.repo_dir, &self.workspace, Some(&self.index_file));
            checkout
                .current_dir(&self.workspace)
                .arg("checkout-index")
                .arg("-f")
                .arg("-z")
                .arg("--stdin")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = checkout.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                for rel in &restore_paths {
                    stdin.write_all(rel.as_bytes())?;
                    stdin.write_all(&[0])?;
                }
            }
            let out = child.wait_with_output()?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(std::io::Error::other(format!(
                    "shadow git checkout-index failed ({}): {}",
                    out.status,
                    stderr.trim()
                )));
            }
            for rel in &restore_paths {
                affected.insert(self.workspace.join(rel));
            }
        }

        Ok(affected.into_iter().collect())
    }
}

fn prune_empty_parents(mut dir: Option<&Path>, stop_at: &Path) {
    while let Some(d) = dir {
        if d == stop_at || !d.starts_with(stop_at) {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// Share checkpoint refs from `parent_id` to `child_id` during `/fork`.
///
/// - Same workspace: copies `refs/grow/<parent>/*` to `refs/grow/<child>/*` in place (zero blob copy).
/// - Different workspace (e.g. forked into a new worktree): fetches refs into the child
///   workspace's shadow repo.
pub fn fork_session_checkpoints(
    grow_home: &Path,
    parent_workspace: &Path,
    parent_id: &str,
    child_workspace: &Path,
    child_id: &str,
) -> std::io::Result<()> {
    let paths = GrowPaths::from_root(grow_home);
    let parent_hash = workspace_checkpoint_hash(parent_workspace);
    let parent_repo = paths.checkpoint_repo_dir(&parent_hash);
    if !parent_repo.join("HEAD").is_file() {
        return Ok(());
    }
    let parent_prefix = format!("{}/", checkpoint_ref_prefix(parent_id));
    let child_prefix = format!("{}/", checkpoint_ref_prefix(child_id));

    let mut list = Command::new("git");
    list.arg("--git-dir")
        .arg(&parent_repo)
        .arg("for-each-ref")
        .arg("--format=%(refname) %(objectname)")
        .arg(&parent_prefix)
        .env("GIT_TERMINAL_PROMPT", "0");
    let stdout = run_git_checked(list, "for-each-ref (fork)")?;
    let listing = String::from_utf8_lossy(&stdout);
    let mut pairs: Vec<(String, String)> = Vec::new();
    for line in listing.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(refname), Some(oid)) = (parts.next(), parts.next())
            && let Some(suffix) = refname.strip_prefix(&parent_prefix)
        {
            pairs.push((format!("{child_prefix}{suffix}"), oid.to_owned()));
        }
    }
    if pairs.is_empty() {
        return Ok(());
    }

    let child_hash = workspace_checkpoint_hash(child_workspace);
    if parent_hash == child_hash {
        let mut update = Command::new("git");
        update
            .arg("--git-dir")
            .arg(&parent_repo)
            .arg("update-ref")
            .arg("--stdin")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = update.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            for (new_ref, oid) in &pairs {
                writeln!(stdin, "update {new_ref} {oid}")?;
            }
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(std::io::Error::other(format!(
                "shadow git fork update-ref failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
    } else {
        let child_repo = paths.checkpoint_repo_dir(&child_hash);
        ensure_shadow_repo_initialized(&child_repo, child_workspace)?;
        let refspec = format!("+{parent_prefix}*:{child_prefix}*");
        let mut fetch = Command::new("git");
        fetch
            .arg("--git-dir")
            .arg(&child_repo)
            .arg("fetch")
            .arg("--quiet")
            .arg("--no-tags")
            .arg(&parent_repo)
            .arg(&refspec)
            .env("GIT_TERMINAL_PROMPT", "0");
        run_git_checked(fetch, "fetch (fork)")?;
    }
    Ok(())
}

/// Remove all `refs/grow/<session_id>/*` checkpoint refs from the session's workspace
/// shadow repo during session deletion.
pub fn delete_session_checkpoints(
    grow_home: &Path,
    workspace: &Path,
    session_id: &str,
) -> std::io::Result<()> {
    let paths = GrowPaths::from_root(grow_home);
    let repo_dir = paths.checkpoint_repo_dir(&workspace_checkpoint_hash(workspace));
    if !repo_dir.join("HEAD").is_file() {
        return Ok(());
    }
    let prefix = format!("{}/", checkpoint_ref_prefix(session_id));
    let mut list = Command::new("git");
    list.arg("--git-dir")
        .arg(&repo_dir)
        .arg("for-each-ref")
        .arg("--format=%(refname)")
        .arg(&prefix)
        .env("GIT_TERMINAL_PROMPT", "0");
    let stdout = run_git_checked(list, "for-each-ref (delete)")?;
    let refs: Vec<&str> = std::str::from_utf8(&stdout)
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if refs.is_empty() {
        return Ok(());
    }
    let mut update = Command::new("git");
    update
        .arg("--git-dir")
        .arg(&repo_dir)
        .arg("update-ref")
        .arg("--stdin")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = update.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        for r in refs {
            writeln!(stdin, "delete {r}")?;
        }
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "shadow git delete update-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

// ── Session Trace Snapshot (`grow trace <session_id>`) ───────────────────────

#[derive(Debug, Clone)]
pub struct SessionTraceFile {
    pub relative_path: PathBuf,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SessionTraceSnapshot {
    pub session_id: String,
    pub files: Vec<SessionTraceFile>,
}

pub fn load_session_trace(session_id: &str) -> Result<Option<SessionTraceSnapshot>, StorageError> {
    load_session_trace_in(&config::grow_home(), session_id)
}

pub fn load_session_trace_in(
    grow_home: &Path,
    session_id: &str,
) -> Result<Option<SessionTraceSnapshot>, StorageError> {
    let volume_dir = session_volume_dir_in(grow_home, session_id)?;
    if !volume_dir.is_dir() {
        return Ok(None);
    }
    let mut files = Vec::new();
    collect_trace_files_recursive(&volume_dir, &volume_dir, &mut files)?;
    Ok(Some(SessionTraceSnapshot {
        session_id: session_id.to_owned(),
        files,
    }))
}

fn collect_trace_files_recursive(
    root: &Path,
    current: &Path,
    out: &mut Vec<SessionTraceFile>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(current)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == SESSION_LOCK_FILENAME {
            continue;
        }
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            // Engine session dir is pure: only skip derived rebuildable index caches.
            if name_str == "index" {
                continue;
            }
            collect_trace_files_recursive(root, &path, out)?;
        } else if ft.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(SessionTraceFile {
                relative_path: rel.to_path_buf(),
                bytes: std::fs::read(&path)?,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_agent::CreateSessionOptions;

    #[tokio::test]
    async fn per_session_dir_metadata_search_rename_trace_and_locked_delete_respect_solaris_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        let srv = open_maintenance_server(home).unwrap();
        let mut init_meta = GrowSessionMeta::new("sess-1", Path::new("/repo"));
        init_meta.title = Some("Fix parser".into());
        init_meta.sandbox_profile = Some("workspace".into());
        init_meta.last_recap_main_turn = 4;

        let mut opts = CreateSessionOptions::new("maintenance");
        opts.session_id = Some("sess-1".to_owned());
        opts.metadata = Some(init_meta.to_metadata_value());
        let sess = srv.create_session(opts).await.unwrap();

        let session_dir = session_volume_dir_in(home, "sess-1").unwrap();
        let files_dir = session_files_dir_in(home, "sess-1").unwrap();
        assert!(session_dir.join(SESSION_JOURNAL_FILENAME).is_file());
        assert!(session_dir.join(SESSION_LOCK_FILENAME).exists());
        // No legacy host meta.json anywhere (neither engine volume nor session-files dir).
        assert!(!session_dir.join("meta.json").exists());
        assert!(!files_dir.join("meta.json").exists());

        // Live lock-free inspection & listing work while the session is open.
        let read_back = read_session_meta_in(home, "sess-1").unwrap();
        assert_eq!(read_back.title.as_deref(), Some("Fix parser"));
        assert_eq!(read_back.sandbox_profile.as_deref(), Some("workspace"));
        assert_eq!(read_back.last_recap_main_turn, 4);
        assert_eq!(read_back.cwd, "/repo");

        // While `sess` is open in `srv`, offline delete & offline rename return VolumeLocked.
        assert!(matches!(
            delete_session_in(home, "sess-1"),
            Err(StorageError::VolumeLocked(_))
        ));
        assert!(matches!(
            rename_session_in(home, "sess-1", "Blocked rename"),
            Err(StorageError::VolumeLocked(_))
        ));

        // Trace loading skips `.lock` and carries `session:meta.metadata` directly in `journal.jsonl`.
        let trace = load_session_trace_in(home, "sess-1").unwrap().unwrap();
        assert!(
            !trace
                .files
                .iter()
                .any(|f| f.relative_path == Path::new(SESSION_LOCK_FILENAME))
        );
        let journal_file = trace
            .files
            .iter()
            .find(|f| f.relative_path == Path::new(SESSION_JOURNAL_FILENAME))
            .expect("journal.jsonl present in trace");
        let extracted = extract_session_meta_from_journal_bytes("sess-1", &journal_file.bytes)
            .expect("extract meta from journal.jsonl");
        assert_eq!(extracted.title.as_deref(), Some("Fix parser"));

        let hits = search_sessions_in(home, "parser").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].meta.id, "sess-1");

        // Live in-session update_metadata persists cleanly without meta.json.
        sess.update_metadata(
            json!({"title": "Live rename", "manualTitle": true}),
            UpdateMetadataOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            read_session_meta_in(home, "sess-1").unwrap().title.as_deref(),
            Some("Live rename")
        );

        // Closing releases `.lock`, enabling offline rename and atomic deletion.
        sess.close().await;
        srv.close().await;

        rename_session_in(home, "sess-1", "Offline rename").unwrap();
        let renamed = read_session_meta_in(home, "sess-1").unwrap();
        assert_eq!(renamed.title.as_deref(), Some("Offline rename"));
        assert!(renamed.manual_title);

        delete_session_in(home, "sess-1").unwrap();
        assert!(!session_dir.exists());
        assert!(!files_dir.exists());
    }

    #[test]
    fn metadata_serialization_clamps_within_solaris_16kib_limit() {
        let mut meta = GrowSessionMeta::new("sess-big", Path::new("/repo"));
        meta.last_prompt = Some("x".repeat(20_000));
        let mut goal = GoalState::new("g".repeat(20_000), Some(100_000));
        goal.summary = Some("s".repeat(20_000));
        goal.blocker = Some("b".repeat(20_000));
        goal.criteria = (0..50).map(|i| format!("criterion-{i}-{}", "c".repeat(400))).collect();
        meta.goal_state = Some(goal);

        let val = meta.to_metadata_value();
        let bytes = serde_json::to_vec(&val).unwrap();
        assert!(
            bytes.len() <= MAX_SESSION_METADATA_BYTES,
            "metadata exceeded 16 KiB: {} bytes",
            bytes.len()
        );
        let roundtrip =
            GrowSessionMeta::from_session_metadata("sess-big", None, None, Some(&val)).unwrap();
        assert!(roundtrip.goal_state.is_some());
    }

    #[test]
    fn shadow_git_checkpoints_rewind_multi_turn_edits_bash_and_preserve_gitignore() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        // Initialize a real user git repo inside `work` to verify user `.git/` stays untouched.
        let user_repo = gix::init(&work).unwrap();
        drop(user_repo);
        std::fs::write(work.join(".gitignore"), "target/\n*.log\n").unwrap();
        let existing = work.join("a.rs");
        let created_sub = work.join("sub/b.rs");
        let ignored_artifact = work.join("target/build.o");
        std::fs::write(&existing, "v0").unwrap();
        std::fs::create_dir_all(ignored_artifact.parent().unwrap()).unwrap();
        std::fs::write(&ignored_artifact, "cached-obj").unwrap();

        let files_dir = session_files_dir_in(&home, "sess-1").unwrap();
        let mut snaps = ShadowGitCheckpoints::open(&home, &work, "sess-1", &files_dir).unwrap();

        // Turn 1: capture sp1, edit a.rs
        snaps.capture_point_if_missing("sp1").unwrap();
        std::fs::write(&existing, "v1").unwrap();

        // Turn 2: capture sp2, edit a.rs, create sub/b.rs (like a bash/write tool), modify ignored file
        snaps.capture_point_if_missing("sp2").unwrap();
        std::fs::write(&existing, "v2").unwrap();
        std::fs::create_dir_all(created_sub.parent().unwrap()).unwrap();
        std::fs::write(&created_sub, "new-file").unwrap();
        std::fs::write(&ignored_artifact, "cached-obj-v2").unwrap();

        // Rewind to sp2: a.rs -> v1, sub/b.rs & empty sub/ removed, ignored target/ untouched!
        let restored_sp2 = snaps.rewind_to_point("sp2").unwrap();
        assert_eq!(restored_sp2.len(), 2);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "v1");
        assert!(!created_sub.exists());
        assert!(!work.join("sub").exists());
        assert_eq!(std::fs::read_to_string(&ignored_artifact).unwrap(), "cached-obj-v2");
        assert!(work.join(".git").is_dir());

        // Rewind to sp1: a.rs -> v0
        let restored_sp1 = snaps.rewind_to_point("sp1").unwrap();
        assert_eq!(restored_sp1.len(), 1);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "v0");
        assert!(snaps.repo_dir().join("HEAD").is_file());
    }

    #[test]
    fn shadow_git_checkpoints_omit_machine_data_and_restore_grow_config() {
        for nested_home in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let workspace = tmp.path().join("work");
            let home = if nested_home {
                workspace.join("grow [a]")
            } else {
                workspace.clone()
            };
            let paths = GrowPaths::from_root(&home);
            paths.ensure_layout().unwrap();
            let config = paths.config_file();
            std::fs::write(&config, "setting = 1").unwrap();
            let machine_files = [
                paths.state_dir(),
                paths.cache_dir(),
                paths.logs_dir(),
                paths.bin_dir(),
            ]
            .map(|dir| dir.join("data"));
            for file in &machine_files {
                std::fs::write(file, "old").unwrap();
            }
            let repo = tmp.path().join("old-home");
            let mut old = ShadowGitCheckpoints::open(&repo, &workspace, "old", &repo).unwrap();
            old.capture_point_if_missing("old").unwrap();

            let mut snaps = ShadowGitCheckpoints::open(
                &home,
                &workspace,
                "session",
                &paths.session_files_dir("session"),
            )
            .unwrap();
            snaps.capture_point_if_missing("new").unwrap();
            let mut ls = build_shadow_git_cmd(snaps.repo_dir(), &workspace, None);
            ls.args(["ls-tree", "-r", "--name-only", "refs/grow/session/new"]);
            let files = run_git_checked(ls, "list checkpoint").unwrap();
            let expected = config.strip_prefix(&snaps.workspace).unwrap();
            assert_eq!(
                Path::new(std::str::from_utf8(&files).unwrap().trim()),
                expected
            );

            // An earlier release captured these machine files as ordinary workspace content.
            let mut fetch = build_shadow_git_cmd(snaps.repo_dir(), &workspace, None);
            fetch
                .arg("fetch")
                .arg(old.repo_dir())
                .arg("refs/grow/old/old:refs/grow/session/old");
            run_git_checked(fetch, "import old checkpoint").unwrap();
            for file in &machine_files {
                std::fs::write(file, "live").unwrap();
            }
            std::fs::write(&config, "setting = 2").unwrap();
            assert_eq!(
                snaps.preview_rewind_to_point("old").unwrap(),
                vec![config.clone()]
            );
            assert_eq!(snaps.rewind_to_point("old").unwrap(), vec![config.clone()]);
            assert_eq!(std::fs::read_to_string(&config).unwrap(), "setting = 1");
            for file in machine_files {
                assert_eq!(std::fs::read_to_string(file).unwrap(), "live");
            }
        }
    }

    #[test]
    fn shadow_git_checkpoints_leave_grow_home_directory_when_old_tree_contains_a_file() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("project");
        let home = workspace.join("local-grow");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(&home, "old file").unwrap();
        let previous_home = tmp.path().join("previous");
        let mut old =
            ShadowGitCheckpoints::open(&previous_home, &workspace, "old", &previous_home).unwrap();
        old.capture_point_if_missing("point").unwrap();
        std::fs::remove_file(&home).unwrap();
        let paths = GrowPaths::from_root(&home);
        paths.ensure_layout().unwrap();
        let live = paths.state_dir().join("data");
        std::fs::write(&live, "live").unwrap();
        let mut snaps =
            ShadowGitCheckpoints::open(&home, &workspace, "now", &paths.session_files_dir("now"))
                .unwrap();
        snaps.capture_point_if_missing("now").unwrap();
        let mut fetch = build_shadow_git_cmd(snaps.repo_dir(), &workspace, None);
        fetch
            .arg("fetch")
            .arg(old.repo_dir())
            .arg("refs/grow/old/point:refs/grow/now/point");
        run_git_checked(fetch, "import old checkpoint").unwrap();

        assert!(snaps.preview_rewind_to_point("point").unwrap().is_empty());
        assert!(snaps.rewind_to_point("point").unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(live).unwrap(), "live");
    }

    #[test]
    fn shadow_git_checkpoints_capture_project_inside_managed_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = GrowPaths::from_root(tmp.path());
        let project = paths
            .worktrees_sessions_dir()
            .join("session")
            .join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("source");
        std::fs::write(&file, "original").unwrap();
        let mut snaps = ShadowGitCheckpoints::open(
            paths.root(),
            &project,
            "session",
            &paths.session_files_dir("session"),
        )
        .unwrap();
        snaps.capture_point_if_missing("point").unwrap();
        std::fs::write(&file, "changed").unwrap();
        assert_eq!(snaps.rewind_to_point("point").unwrap(), vec![file.clone()]);
        assert_eq!(std::fs::read_to_string(file).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn shadow_git_checkpoints_preserve_symlinks_executable_mode_and_defeat_symlink_swap() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        let work = tmp.path().join("work");
        let outside = tmp.path().join("outside-secret.txt");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&outside, "DO-NOT-TOUCH").unwrap();

        let script = work.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\necho v0\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let legit_link = work.join("link-to-script");
        symlink("run.sh", &legit_link).unwrap();

        let tracked = work.join("tracked.txt");
        std::fs::write(&tracked, "original").unwrap();

        let files_dir = session_files_dir_in(&home, "sess-sym").unwrap();
        let mut snaps = ShadowGitCheckpoints::open(&home, &work, "sess-sym", &files_dir).unwrap();
        snaps.capture_point_if_missing("sp1").unwrap();

        // Simulate mutating tools / bash: delete script, break legit symlink, replace tracked.txt
        // with a symlink pointing outside the workspace.
        std::fs::remove_file(&script).unwrap();
        std::fs::remove_file(&legit_link).unwrap();
        std::fs::remove_file(&tracked).unwrap();
        symlink(&outside, &tracked).unwrap();

        let restored = snaps.rewind_to_point("sp1").unwrap();
        assert_eq!(restored.len(), 3);

        // 1. Executable script restored with exact 0o755 bits.
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "#!/bin/sh\necho v0\n");
        assert_eq!(
            std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // 2. Genuine workspace symlink restored as a symlink.
        assert!(std::fs::symlink_metadata(&legit_link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&legit_link).unwrap(), PathBuf::from("run.sh"));

        // 3. Adversarial symlink replaced back with regular file; external target untouched!
        assert!(std::fs::symlink_metadata(&tracked).unwrap().file_type().is_file());
        assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "DO-NOT-TOUCH");
    }

    #[test]
    fn shadow_git_checkpoints_fork_shares_history_and_delete_prunes_only_target_session() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        let work = tmp.path().join("work");
        let wt_work = tmp.path().join("worktree-child");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&wt_work).unwrap();

        std::fs::write(work.join("file.txt"), "v0").unwrap();
        std::fs::write(wt_work.join("file.txt"), "modified-in-wt").unwrap();

        let parent_files = session_files_dir_in(&home, "parent").unwrap();
        let mut parent =
            ShadowGitCheckpoints::open(&home, &work, "parent", &parent_files).unwrap();
        parent.capture_point_if_missing("sp1").unwrap();
        std::fs::write(work.join("file.txt"), "v1").unwrap();

        // 1. Same-workspace fork shares refs.
        fork_session_checkpoints(&home, &work, "parent", &work, "child-same").unwrap();
        // 2. Cross-worktree fork fetches refs into child worktree shadow repo.
        fork_session_checkpoints(&home, &work, "parent", &wt_work, "child-wt").unwrap();

        // Deleting parent prunes refs/grow/parent/* without affecting children.
        delete_session_checkpoints(&home, &work, "parent").unwrap();
        assert!(parent.rewind_to_point("sp1").unwrap().is_empty());

        let child_same_files = session_files_dir_in(&home, "child-same").unwrap();
        let mut child_same =
            ShadowGitCheckpoints::open(&home, &work, "child-same", &child_same_files).unwrap();
        let restored = child_same.rewind_to_point("sp1").unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(std::fs::read_to_string(work.join("file.txt")).unwrap(), "v0");

        let child_wt_files = session_files_dir_in(&home, "child-wt").unwrap();
        let mut child_wt =
            ShadowGitCheckpoints::open(&home, &wt_work, "child-wt", &child_wt_files).unwrap();
        let restored_wt = child_wt.rewind_to_point("sp1").unwrap();
        assert_eq!(restored_wt.len(), 1);
        assert_eq!(std::fs::read_to_string(wt_work.join("file.txt")).unwrap(), "v0");
    }

    #[tokio::test]
    async fn resolved_title_display_title_non_title_patch_and_goal_search_contract() {
        let mut meta = GrowSessionMeta::new("s-title", Path::new("/ws"));
        assert_eq!(meta.resolved_title(), None);
        assert_eq!(meta.display_title(), "New session");
        assert!(!meta.has_manual_title());

        // Blank and "Untitled session" titles fall through to lower-precedence sources.
        meta.title = Some("   \t\n ".to_owned());
        meta.manual_title = true;
        assert_eq!(meta.resolved_title(), None);
        assert!(!meta.has_manual_title());

        meta.title = Some("Untitled session".to_owned());
        assert_eq!(meta.resolved_title(), None);
        assert!(!meta.has_manual_title());

        meta.last_prompt = Some("Fallback prompt\nline 2".to_owned());
        assert_eq!(meta.resolved_title(), Some("Fallback prompt\nline 2"));
        assert_eq!(meta.display_title(), "Fallback prompt\nline 2");
        meta.title = Some("   ".to_owned());
        assert_eq!(meta.resolved_title(), Some("Fallback prompt\nline 2"));

        // Goal objective takes precedence over last_prompt when title is absent/placeholder.
        meta.goal_state = Some(GoalState::new("Ship OpenSpec milestone\nphase 2", None));
        assert_eq!(
            meta.resolved_title(),
            Some("Ship OpenSpec milestone\nphase 2")
        );

        // Usable persisted title wins over Goal objective and last_prompt.
        meta.title = Some("Canonical Session Title".to_owned());
        assert_eq!(meta.resolved_title(), Some("Canonical Session Title"));
        assert!(meta.has_manual_title());

        // `to_metadata_value` includes title & manualTitle; `to_non_title_update_patch` omits both.
        let full = meta.to_metadata_value();
        assert_eq!(full.get("title").and_then(Value::as_str), Some("Canonical Session Title"));
        assert_eq!(full.get("manualTitle").and_then(Value::as_bool), Some(true));
        let non_title = meta.to_non_title_update_patch();
        assert!(non_title.get("title").is_none());
        assert!(non_title.get("manualTitle").is_none());

        // `search_sessions_in` matches Goal objective fast-path and does NOT false-match
        // a poisoned `"Untitled session"` title on query `"untitled"`.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        std::fs::create_dir_all(&home).unwrap();
        let server = open_maintenance_server(&home).unwrap();

        let mut goal_meta = GrowSessionMeta::new("sess-goal-only", Path::new("/ws"));
        goal_meta.goal_state = Some(GoalState::new("Audit solaris compaction order", None));
        let mut opts1 = solaris_agent::CreateSessionOptions::new("maintenance");
        opts1.session_id = Some("sess-goal-only".to_owned());
        opts1.metadata = Some(goal_meta.to_metadata_value());
        let s1 = server.create_session(opts1).await.unwrap();
        s1.close().await;

        let mut poisoned_meta = GrowSessionMeta::new("sess-poisoned", Path::new("/ws"));
        poisoned_meta.title = Some("Untitled session".to_owned());
        let mut opts2 = solaris_agent::CreateSessionOptions::new("maintenance");
        opts2.session_id = Some("sess-poisoned".to_owned());
        opts2.metadata = Some(poisoned_meta.to_metadata_value());
        let s2 = server.create_session(opts2).await.unwrap();
        s2.close().await;

        let mut poisoned_with_goal = GrowSessionMeta::new("sess-poisoned-goal", Path::new("/ws"));
        poisoned_with_goal.title = Some("Untitled session".to_owned());
        poisoned_with_goal.goal_state = Some(GoalState::new("Real goal behind placeholder", None));
        let mut opts3 = solaris_agent::CreateSessionOptions::new("maintenance");
        opts3.session_id = Some("sess-poisoned-goal".to_owned());
        opts3.metadata = Some(poisoned_with_goal.to_metadata_value());
        let s3 = server.create_session(opts3).await.unwrap();
        s3.close().await;
        server.close().await;

        let goal_hits = search_sessions_in(&home, "compaction order").unwrap();
        assert_eq!(goal_hits.len(), 1);
        assert_eq!(goal_hits[0].meta.id, "sess-goal-only");
        assert_eq!(
            goal_hits[0].meta.resolved_title(),
            Some("Audit solaris compaction order")
        );

        // Searching "untitled" must NOT false-match either pure or Goal-bearing poisoned
        // `"Untitled session"` records via metadata fast-path OR `journal.jsonl` scan!
        let untitled_hits = search_sessions_in(&home, "untitled").unwrap();
        assert!(
            untitled_hits.is_empty(),
            "search_sessions_in(\"untitled\") must not false-match poisoned placeholders: {:?}",
            untitled_hits
                .iter()
                .map(|e| &e.meta.id)
                .collect::<Vec<_>>()
        );
        // Goal objective behind the placeholder still resolves & matches cleanly.
        let behind_hits = search_sessions_in(&home, "behind placeholder").unwrap();
        assert_eq!(behind_hits.len(), 1);
        assert_eq!(behind_hits[0].meta.id, "sess-poisoned-goal");
        assert_eq!(
            behind_hits[0].meta.resolved_title(),
            Some("Real goal behind placeholder")
        );
    }
}
