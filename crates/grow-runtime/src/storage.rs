//! Declarative engine `PerSessionDir` storage integration, separated Grow host session files,
//! and locked session deletion.
//!
//! Pure engine volume under `$GROW_HOME/state/sessions/<session_id>/`
//! (`StorageLayout::PerSessionDir`, `StorageLockScope::Session`, `sessions_dir = ""`):
//! - `journal.jsonl` — single-writer orthogonal journal (sole authority for `session:meta.metadata`)
//! - `artifacts/` — unified content-addressed blobs
//! - `index/` — derived read index bound to `<session_id>`
//! - `.lock` — internal per-session OS lock (never opened directly by host code)
//!
//! Separated Grow host/tool files under `$GROW_HOME/state/session-files/<session_id>/`:
//! - `resources.json`, `terminal/`, `mcp/`, `web_fetch/`, `images/`, `mermaid/`

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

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
        "session-schema-unsupported" => {
            let found = err
                .details
                .as_ref()
                .and_then(|d| d.get("found"))
                .and_then(Value::as_u64);
            let supported = err
                .details
                .as_ref()
                .and_then(|d| d.get("supported"))
                .and_then(Value::as_u64)
                .unwrap_or(solaris_agent::SESSION_SCHEMA_VERSION);
            match found {
                Some(found_ver) => StorageError::Backend(format!(
                    "session-schema-unsupported: session '{session_id}' uses unsupported storage schema v{found_ver} (v{supported} required)"
                )),
                None => StorageError::Backend(format!(
                    "session-schema-unsupported: session '{session_id}' uses an unsupported storage schema version (v{supported} required)"
                )),
            }
        }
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
                    crate::controller::read_all_messages_with_last_model_indexed(
                        &inspector, &cid, None,
                    )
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
    let filter_pair = filter_cwd.map(|p| {
        let raw = p.to_string_lossy().into_owned();
        let canon = dunce::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .into_owned();
        (raw, canon)
    });
    let mut cwd_canon_cache: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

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
        if let Some((ref wanted_raw, ref wanted_canon)) = filter_pair
            && &meta.cwd != wanted_raw
            && &meta.cwd != wanted_canon
        {
            let meta_canon = cwd_canon_cache
                .entry(meta.cwd.clone())
                .or_insert_with(|| {
                    dunce::canonicalize(&meta.cwd)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| meta.cwd.clone())
                });
            if meta_canon != wanted_canon {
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

/// Zero-allocation ASCII case-insensitive substring search (`needle_lower` MUST already be ASCII lowercased).
#[inline]
pub(crate) fn contains_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first_lo = needle_lower[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let tail = &needle_lower[1..];
    let limit = haystack.len() - n;
    let mut i = 0;
    while i <= limit {
        let b = haystack[i];
        if (b == first_lo || b == first_hi)
            && haystack[i + 1..i + n]
                .iter()
                .zip(tail)
                .all(|(h, &nl)| h.to_ascii_lowercase() == nl)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Match a `journal.jsonl` line against a lowercased search needle while stripping
/// `session:meta` payloads and mirrored `conversation:main.metadata` objects (which are
/// already evaluated cleanly in the metadata fast path, preventing poisoned placeholder
/// metadata like `"title":"Untitled session"` from false-matching).
fn journal_line_matches_non_meta(line: &str, needle_lower: &[u8]) -> bool {
    if !contains_ascii_case_insensitive(line.as_bytes(), needle_lower) {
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
        .map(|s| contains_ascii_case_insensitive(s.as_bytes(), needle_lower))
        .unwrap_or(false)
}

fn journal_file_matches_needle(journal: &Path, needle_lower: &[u8]) -> bool {
    let Ok(file) = std::fs::File::open(journal) else {
        return false;
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut line_buf = String::with_capacity(4096);
    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {
                let line = line_buf.trim_end_matches(['\r', '\n']);
                if !line.is_empty() && journal_line_matches_non_meta(line, needle_lower) {
                    return true;
                }
            }
        }
    }
}

/// Filter pre-enumerated `SessionListEntry` rows against `query` using zero-allocation
/// metadata matching followed by bounded-parallel `journal.jsonl` streaming scans,
/// preserving the input ordering (`updated_at_ms` descending).
pub(crate) fn search_sessions_from_entries(
    all: Vec<SessionListEntry>,
    query: &str,
) -> Vec<SessionListEntry> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return all;
    }
    let needle_bytes = needle.as_bytes();
    let total = all.len();
    let mut keep = vec![false; total];
    let mut journal_candidates: Vec<(usize, PathBuf)> = Vec::new();

    for (idx, entry) in all.iter().enumerate() {
        if contains_ascii_case_insensitive(entry.meta.id.as_bytes(), needle_bytes)
            || usable_title_str(entry.meta.title.as_deref())
                .is_some_and(|t| contains_ascii_case_insensitive(t.as_bytes(), needle_bytes))
            || usable_title_str(
                entry
                    .meta
                    .goal_state
                    .as_ref()
                    .map(|g| g.objective.as_str()),
            )
            .is_some_and(|g| contains_ascii_case_insensitive(g.as_bytes(), needle_bytes))
            || usable_title_str(entry.meta.last_prompt.as_deref())
                .is_some_and(|p| contains_ascii_case_insensitive(p.as_bytes(), needle_bytes))
        {
            keep[idx] = true;
            continue;
        }
        let journal = entry.volume_dir.join(SESSION_JOURNAL_FILENAME);
        if journal.is_file() {
            journal_candidates.push((idx, journal));
        }
    }

    if journal_candidates.len() < 4 {
        for (idx, journal) in &journal_candidates {
            if journal_file_matches_needle(journal, needle_bytes) {
                keep[*idx] = true;
            }
        }
    } else {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let worker_count = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .clamp(1, 4)
            .min(journal_candidates.len());
        let next_task = AtomicUsize::new(0);
        let hits: Vec<AtomicBool> = (0..journal_candidates.len())
            .map(|_| AtomicBool::new(false))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    loop {
                        let slot = next_task.fetch_add(1, Ordering::Relaxed);
                        if slot >= journal_candidates.len() {
                            break;
                        }
                        if journal_file_matches_needle(&journal_candidates[slot].1, needle_bytes) {
                            hits[slot].store(true, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        for (slot, (idx, _)) in journal_candidates.iter().enumerate() {
            if hits[slot].load(Ordering::Relaxed) {
                keep[*idx] = true;
            }
        }
    }

    all.into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| keep[idx].then_some(entry))
        .collect()
}

/// Case-insensitive content search across Solaris `session:meta.metadata` and `journal.jsonl`.
pub fn search_sessions_in(
    grow_home: &Path,
    query: &str,
) -> Result<Vec<SessionListEntry>, StorageError> {
    let all = list_sessions_in(grow_home, None)?;
    Ok(search_sessions_from_entries(all, query))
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
/// and remove Grow's separated `$GROW_HOME/state/session-files/<id>/`.
pub async fn delete_session_via_server(
    server: &AgentServer,
    grow_home: &Path,
    session_id: &str,
) -> Result<(), StorageError> {
    let dir = session_volume_dir_in(grow_home, session_id)?;
    let files_dir = session_files_dir_in(grow_home, session_id)?;
    match server.delete_session(session_id).await {
        Ok(()) => {
            if files_dir.exists() {
                let _ = std::fs::remove_dir_all(&files_dir);
            }
            Ok(())
        }
        Err(err) if err.code == "session-not-found" => {
            if dir.is_dir() && !dir.join(SESSION_JOURNAL_FILENAME).exists() {
                std::fs::remove_dir_all(&dir)?;
                if files_dir.exists() {
                    let _ = std::fs::remove_dir_all(&files_dir);
                }
                Ok(())
            } else if files_dir.exists() && !dir.exists() {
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

    #[tokio::test]
    async fn parallel_search_and_symlink_cwd_filter_preserve_order_and_strip_meta_noise() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        let real_ws = tmp.path().join("real-workspace");
        let other_ws = tmp.path().join("other-workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&real_ws).unwrap();
        std::fs::create_dir_all(&other_ws).unwrap();

        #[cfg(unix)]
        let link_ws = {
            let link = tmp.path().join("symlink-workspace");
            std::os::unix::fs::symlink(&real_ws, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let link_ws = real_ws.clone();

        let server = open_maintenance_server(&home).unwrap();
        // Create 6 sessions (>= 4 journal candidates) to exercise parallel journal scanning
        // and deduplicated cwd canonicalization.
        for i in 0..6 {
            let sid = format!("sess-par-{i}");
            let cwd = if i % 2 == 0 { &real_ws } else { &other_ws };
            let mut meta = GrowSessionMeta::new(&sid, cwd);
            meta.title = Some("Untitled session".to_owned());
            let mut opts = solaris_agent::CreateSessionOptions::new("maintenance");
            opts.session_id = Some(sid.clone());
            opts.metadata = Some(meta.to_metadata_value());
            let s = server.create_session(opts).await.unwrap();
            if i == 1 || i == 4 {
                let mut inbox_opts = solaris_agent::PostToInboxOptions::new(
                    "test",
                    format!("Investigate QuAnTuM_Needle_{i} bottleneck"),
                );
                inbox_opts.wake = Some("never".to_owned());
                s.post_to_inbox(inbox_opts).await.unwrap();
            }
            s.close().await;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        // Filtering via symlinked path matches all 3 `real_ws` sessions cleanly.
        let filtered = list_sessions_via_server(&server, &home, Some(&link_ws))
            .await
            .unwrap();
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].meta.id, "sess-par-4");
        assert_eq!(filtered[1].meta.id, "sess-par-2");
        assert_eq!(filtered[2].meta.id, "sess-par-0");
        server.close().await;

        // Parallel journal search (>= 4 candidates) finds case-insensitive matches in descending order
        // and never false-matches poisoned `"Untitled session"` metadata.
        let hits = search_sessions_in(&home, "quantum_needle").unwrap();
        let hit_ids: Vec<&str> = hits.iter().map(|e| e.meta.id.as_str()).collect();
        assert_eq!(hit_ids, vec!["sess-par-4", "sess-par-1"]);
        assert!(search_sessions_in(&home, "UNTITLED").unwrap().is_empty());
    }

    #[tokio::test]
    async fn schema_v8_skips_legacy_v7_in_listings_reports_v8_diagnostic_and_survives_fork_exec_reopen() {
        assert_eq!(solaris_agent::SESSION_SCHEMA_VERSION, 8);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("grow-home");
        std::fs::create_dir_all(&home).unwrap();

        // 1. Seed a valid Schema v8 session via maintenance server.
        let mut v8_meta = GrowSessionMeta::new("sess-v8", Path::new("/ws"));
        v8_meta.title = Some("Schema v8 session".to_owned());
        create_metadata_only_session_in(&home, &v8_meta).unwrap();

        // 2. Seed a legacy Schema v7 session journal manually.
        let v7_dir = session_volume_dir_in(&home, "sess-legacy-v7").unwrap();
        std::fs::create_dir_all(&v7_dir).unwrap();
        std::fs::write(
            v7_dir.join(SESSION_JOURNAL_FILENAME),
            "{\"version\":1,\"seq\":1,\"changes\":[{\"id\":\"session:meta\",\"value\":{\"sessionId\":\"sess-legacy-v7\",\"schemaVersion\":7,\"createdAt\":\"2026-12-18T00:00:00Z\",\"updatedAt\":\"2026-12-18T00:00:00Z\",\"rootConversationId\":\"main\",\"foregroundConversationId\":\"main\"}}]}\n",
        )
        .unwrap();

        // Listings skip `UnsupportedSchema` (v7) cleanly and return only v8.
        let listed = list_sessions_in(&home, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].meta.id, "sess-v8");

        // Direct metadata / transcript inspection on legacy v7 reports dynamic `v7 (v8 required)`.
        let err = read_session_meta_in(&home, "sess-legacy-v7")
            .expect_err("legacy Schema v7 session must fail closed with schema diagnostic");
        let msg = err.to_string();
        assert!(
            msg.contains("session-schema-unsupported")
                && msg.contains("v7")
                && msg.contains("(v8 required)"),
            "expected dynamic Schema v8 diagnostic, got: {msg}"
        );

        // 3. Verify Solaris v2.0.1 VolumeLock explicit unlock under concurrent child `fork/exec`.
        let srv = open_maintenance_server(&home).unwrap();
        for round in 0..8 {
            let sess = srv.open_session("sess-v8").await.unwrap();
            let child = std::process::Command::new("/bin/sh")
                .args(["-c", "sleep 0.02"])
                .spawn();
            sess.close().await;
            let reopened = srv
                .open_session("sess-v8")
                .await
                .unwrap_or_else(|e| panic!("round {round} reopen raced with fork/exec: {e}"));
            reopened.close().await;
            if let Ok(mut c) = child {
                let _ = c.wait();
            }
        }
        srv.close().await;
    }
}
