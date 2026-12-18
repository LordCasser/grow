//! Shared, observational projection for offline export, replay, and history views
//! over Grow v3 Solaris session volumes (`$GROW_HOME/state/sessions/<id>/`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
#[cfg(test)]
use std::time::Duration;

use anyhow::{Context, Result};
use grow_runtime::BehaviorId;
#[cfg(test)]
use grow_runtime::events::TranscriptToolCall;
use grow_runtime::events::TranscriptMessage;
#[cfg(test)]
use grow_runtime::storage::{
    SESSION_JOURNAL_FILENAME, SessionTraceSnapshot, extract_session_meta_from_journal_bytes,
    load_session_trace_in,
};
use grow_runtime::storage::{
    GrowSessionMeta, InspectedSessionTranscript, StorageError, inspect_session_transcript_in,
};
use serde_json::{Value, json};

use crate::stream::meta::NotificationMeta;
use crate::stream::tracker::StreamUpdateTracker;
use crate::event_model;
use crate::scrollback::block::RenderBlock;
use crate::scrollback::blocks::{NoticeCategory, NoticeTone, SubagentBlock};
use crate::scrollback::entry::EntryId;
use crate::scrollback::state::ScrollbackState;

mod surfaces;

pub(crate) fn delegated_prompt_message_id(conversation_id: &str) -> String {
    format!("delegated-prompt:{conversation_id}")
}

pub(crate) fn assistant_message_text(
    scrollback: &ScrollbackState,
    n: usize,
) -> Result<String, String> {
    let mut available = 0;
    for index in (0..scrollback.len()).rev() {
        if let Some(entry) = scrollback.entry(index)
            && let RenderBlock::AgentMessage(message) = &entry.block
            && !message.is_partial_cancelled()
        {
            available += 1;
            if available == n {
                return Ok(message.copy_text(false));
            }
        }
    }
    let error = match available {
        0 => "No assistant messages to copy".into(),
        1 => "Only 1 assistant message available to copy".into(),
        count => format!("Only {count} assistant messages available to copy"),
    };
    Err(error)
}

#[derive(Debug, Clone)]
pub struct TranscriptNode {
    pub session_id: String,
    pub title: Option<String>,
    pub parent_id: Option<String>,
    pub children: Vec<String>,
    pub spawn_at_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum ProjectedUpdate {
    SessionUpdate(Box<event_model::SessionNotification>),
    SubagentSpawned {
        subagent_id: String,
        child_session_id: String,
        subagent_type: String,
        description: String,
        model: Option<String>,
    },
    #[cfg(test)]
    SubagentFinished {
        child_session_id: String,
        status: String,
        duration_ms: u64,
        error: Option<String>,
    },
    #[cfg(test)]
    GoalUpdated {
        goal_id: String,
        objective: String,
        status: String,
        tokens_used: u64,
        token_budget: Option<u64>,
        status_message: Option<String>,
    },
    TurnCompleted {
        prompt_id: String,
        stop_reason: String,
        agent_result: Option<String>,
    },
    Notice {
        message: String,
        details: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct TranscriptEvent {
    pub update: ProjectedUpdate,
    pub timestamp_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct TranscriptSession {
    pub messages: Vec<TranscriptMessage>,
    pub events: Vec<TranscriptEvent>,
    pub activity: Vec<Range<u64>>,
    pub recovery_gaps: Vec<Range<u64>>,
    pub offline_gaps: Vec<Range<u64>>,
    pub open_activity: Vec<u64>,
    pub unknown_activity: bool,
}

#[derive(Debug, Clone)]
pub struct TranscriptSnapshot {
    pub nodes: Vec<TranscriptNode>,
    sessions: BTreeMap<String, TranscriptSession>,
}

impl TranscriptSnapshot {
    /// Capture a session volume from `$GROW_HOME/state/sessions/<session_id>/`
    /// via lock-free Solaris `SessionInspector` hydration (resolving `responseRef`
    /// assistant replies, `blocks` reasoning, active-branch rewinds, and read-artifact
    /// sources authoritatively). Fails closed on missing, corrupted, or unsupported
    /// Solaris volumes.
    pub fn capture_in(grow_home: &Path, session_id: &str) -> Result<Self> {
        match inspect_session_transcript_in(grow_home, session_id) {
            Ok(inspected) => Ok(Self::from_inspected(inspected)),
            Err(StorageError::NotFound(_)) => {
                anyhow::bail!("session '{session_id}' not found")
            }
            Err(inspect_err) => {
                #[cfg(test)]
                if let Some(snapshot) =
                    try_capture_synthetic_test_fixture(grow_home, session_id, &inspect_err)?
                {
                    return Ok(snapshot);
                }
                Err(inspect_err)
                    .with_context(|| format!("failed to inspect session '{session_id}'"))
            }
        }
    }

    fn from_inspected(inspected: InspectedSessionTranscript) -> Self {
        let mut parsed: BTreeMap<String, ParsedConversation> = BTreeMap::new();
        parsed.insert("main".to_owned(), ParsedConversation::default());
        for conv in inspected.conversations {
            let entry = parsed.entry(conv.conversation_id).or_default();
            entry.parent_id = conv.parent_id;
            entry.profile_id = conv.profile_id;
            entry.title = conv.title.and_then(|s| preview_single_line(&s, 120));
            entry.model = conv.model;
            entry.spawn_at_ms = parse_rfc3339_ms(conv.created_at.as_deref());
            entry.messages = conv.messages;
        }
        finalize_parsed_conversations(&mut parsed, inspected.meta.as_ref());
        Self::build_snapshot(inspected.session_id, inspected.meta, parsed)
    }

    /// Reconstruct conversation nodes, `TranscriptMessage`s, and replay events from a Solaris trace.
    #[cfg(test)]
    pub fn from_trace(trace: &SessionTraceSnapshot) -> Result<Self> {
        let (meta, parsed) = parse_trace_components(trace);
        Ok(Self::build_snapshot(trace.session_id.clone(), meta, parsed))
    }

    fn build_snapshot(
        root_id: String,
        meta: Option<GrowSessionMeta>,
        parsed: BTreeMap<String, ParsedConversation>,
    ) -> Self {
        let root_title = meta
            .as_ref()
            .and_then(|m| m.resolved_title().map(str::to_owned));

        let mut children_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (cid, conv) in &parsed {
            if cid == "main" {
                continue;
            }
            let parent_key = match conv.parent_id.as_deref() {
                None | Some("main") => root_id.clone(),
                Some(other) => other.to_owned(),
            };
            children_by_parent
                .entry(parent_key)
                .or_default()
                .push(cid.clone());
        }

        let mut nodes = Vec::new();
        let mut sessions = BTreeMap::new();

        // BFS / parent-first traversal starting at root ("main").
        let mut queue = std::collections::VecDeque::new();
        queue.push_back((root_id.clone(), "main".to_owned(), None::<String>, 0usize));

        while let Some((node_id, conv_key, parent_id, depth)) = queue.pop_front() {
            let children = children_by_parent.remove(&node_id).unwrap_or_default();
            let conv = parsed.get(&conv_key);
            let title = if conv_key == "main" {
                root_title.clone()
            } else {
                conv.and_then(|c| c.title.clone())
                    .or_else(|| Some(node_id.clone()))
            };
            let spawn_at_ms = if conv_key == "main" {
                meta.as_ref()
                    .and_then(|m| u64::try_from(m.created_at_ms).ok())
            } else {
                conv.and_then(|c| c.spawn_at_ms)
            };

            let messages = conv.map(|c| c.messages.clone()).unwrap_or_default();
            let delegated_from = if conv_key == "main" {
                None
            } else {
                Some(
                    conv.and_then(|c| c.parent_id.as_deref())
                        .unwrap_or("main"),
                )
            };
            let main_agent_name = meta
                .as_ref()
                .and_then(|m| {
                    if m.behavior == BehaviorId::Orchestrator {
                        Some("orchestrator")
                    } else {
                        m.agent_name.as_deref()
                    }
                })
                .or_else(|| parsed.get("main").and_then(|c| c.profile_id.as_deref()))
                .unwrap_or("grow");
            let delegated_agent_owned = if conv_key == "main" {
                None
            } else {
                conv.and_then(|c| c.profile_id.as_deref())
                    .map(|p| p.trim().strip_prefix("agent:").unwrap_or(p.trim()).replace("__", "/"))
                    .filter(|p| {
                        !p.is_empty()
                            && !p.eq_ignore_ascii_case("subagent")
                            && !p.eq_ignore_ascii_case(main_agent_name)
                    })
            };
            let mut events = build_events_from_messages(
                &node_id,
                &messages,
                if conv_key == "main" {
                    meta.as_ref()
                } else {
                    None
                },
                delegated_from,
                delegated_agent_owned.as_deref(),
            );

            // Emit `SubagentSpawned` events in parent so replay/export links children cleanly.
            for child_id in &children {
                let child_conv = parsed.get(child_id);
                let subagent_type = child_conv
                    .and_then(|c| c.profile_id.clone())
                    .unwrap_or_else(|| "subagent".to_owned());
                let description = child_conv
                    .and_then(|c| c.title.clone())
                    .unwrap_or_else(|| child_id.clone());
                let model = child_conv.and_then(|c| c.model.clone());
                let child_ts = child_conv.and_then(|c| c.spawn_at_ms);
                events.push(TranscriptEvent {
                    update: ProjectedUpdate::SubagentSpawned {
                        subagent_id: child_id.clone(),
                        child_session_id: child_id.clone(),
                        subagent_type,
                        description,
                        model,
                    },
                    timestamp_ms: child_ts,
                });
                queue.push_back((child_id.clone(), child_id.clone(), Some(node_id.clone()), depth + 1));
            }

            // Sort events chronologically when timestamps exist while preserving relative order.
            if events.iter().any(|e| e.timestamp_ms.is_some()) {
                let mut last_seen = spawn_at_ms;
                for ev in &mut events {
                    if ev.timestamp_ms.is_none() {
                        ev.timestamp_ms = last_seen;
                    } else {
                        last_seen = ev.timestamp_ms;
                    }
                }
            }

            nodes.push(TranscriptNode {
                session_id: node_id.clone(),
                title: title.clone(),
                parent_id,
                children,
                spawn_at_ms,
            });
            sessions.insert(
                node_id.clone(),
                TranscriptSession {
                    messages,
                    events,
                    activity: Vec::new(),
                    recovery_gaps: Vec::new(),
                    offline_gaps: Vec::new(),
                    open_activity: Vec::new(),
                    unknown_activity: false,
                },
            );
        }

        Self {
            nodes,
            sessions,
        }
    }

    pub fn read_session(&mut self, session_id: &str) -> Result<TranscriptSession> {
        self.sessions
            .get(session_id)
            .cloned()
            .with_context(|| format!("transcript node '{session_id}' not found"))
    }
}

#[derive(Default)]
struct ParsedConversation {
    parent_id: Option<String>,
    profile_id: Option<String>,
    title: Option<String>,
    model: Option<String>,
    spawn_at_ms: Option<u64>,
    messages: Vec<TranscriptMessage>,
}

fn preview_single_line(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim_start_matches(|c: char| c.is_whitespace() || c == '#');
    let mut out = String::new();
    let mut last_ws = true;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !last_ws && count < max_chars {
                out.push(' ');
                count += 1;
            }
            last_ws = true;
        } else {
            if count >= max_chars {
                out.push('\u{2026}');
                break;
            }
            out.push(ch);
            count += 1;
            last_ws = false;
        }
    }
    let out = out.trim_end().to_owned();
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
fn try_capture_synthetic_test_fixture(
    grow_home: &Path,
    session_id: &str,
    inspect_err: &StorageError,
) -> Result<Option<TranscriptSnapshot>> {
    if inspect_err
        .to_string()
        .contains("session-schema-unsupported")
    {
        return Ok(None);
    }
    let Some(trace) = load_session_trace_in(grow_home, session_id)? else {
        return Ok(None);
    };
    let is_solaris_v1_journal = trace
        .files
        .iter()
        .find(|f| {
            f.relative_path == Path::new(SESSION_JOURNAL_FILENAME)
                || f.relative_path.file_name().and_then(|n| n.to_str())
                    == Some(SESSION_JOURNAL_FILENAME)
        })
        .and_then(|f| std::str::from_utf8(&f.bytes).ok())
        .and_then(|raw| raw.lines().find(|line| !line.trim().is_empty()))
        .and_then(|first| serde_json::from_str::<Value>(first.trim()).ok())
        .is_some_and(|v| {
            v.get("version").and_then(Value::as_u64) == Some(1) && v.get("seq").is_some()
        });
    if is_solaris_v1_journal {
        return Ok(None);
    }
    let (meta, parsed) = parse_trace_components(&trace);
    let has_recoverable = meta.is_some()
        || parsed.len() > 1
        || parsed
            .get("main")
            .is_some_and(|conv| !conv.messages.is_empty());
    Ok(has_recoverable.then(|| TranscriptSnapshot::build_snapshot(trace.session_id, meta, parsed)))
}

#[cfg(test)]
fn upsert_parsed_message(messages: &mut Vec<TranscriptMessage>, msg: TranscriptMessage) {
    if let Some(existing) = messages.iter_mut().find(|m| m.index == msg.index) {
        *existing = msg;
    } else {
        messages.push(msg);
    }
}

#[cfg(test)]
fn parse_message_object_into(
    conv: &mut ParsedConversation,
    m: &Value,
    default_index: Option<u64>,
    fallback_ts: Option<String>,
    artifacts: &HashMap<String, String>,
) {
    let Some(role) = m.get("role").and_then(Value::as_str) else {
        return;
    };
    if role == "tool" {
        let call_id = m
            .get("callId")
            .or_else(|| m.get("callRef"))
            .or_else(|| m.get("toolCallId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (res_text, _) = extract_text_from_msg_obj(m, artifacts);
        let is_err = m.get("isError").and_then(Value::as_bool).unwrap_or(false);
        attach_tool_result(&mut conv.messages, call_id, res_text, is_err);
        return;
    }

    let (text, images_count) = extract_text_from_msg_obj(m, artifacts);
    let reasoning = m
        .get("thinking")
        .or_else(|| m.get("reasoning"))
        .and_then(Value::as_str)
        .map(|s| resolve_artifact_str(s, artifacts));
    let tool_calls = m
        .get("toolCalls")
        .or_else(|| m.get("tool_calls"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|tc| TranscriptToolCall {
                    call_id: tc
                        .get("id")
                        .or_else(|| tc.get("callId"))
                        .or_else(|| tc.get("callRef"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    name: tc
                        .get("name")
                        .or_else(|| tc.pointer("/function/name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: tc
                        .get("arguments")
                        .or_else(|| tc.get("input"))
                        .or_else(|| tc.pointer("/function/arguments"))
                        .cloned()
                        .unwrap_or(Value::Null),
                    result_text: tc
                        .get("resultText")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    is_error: tc
                        .get("isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    let created_at = m
        .get("createdAt")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(fallback_ts);
    let fallback_idx = default_index.unwrap_or(conv.messages.len() as u64);
    let index = m
        .get("index")
        .and_then(Value::as_u64)
        .unwrap_or(fallback_idx);
    upsert_parsed_message(
        &mut conv.messages,
        TranscriptMessage {
            index,
            role: role.to_owned(),
            text,
            reasoning,
            images_count,
            tool_calls,
            synthetic: m
                .get("synthetic")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            created_at,
        },
    );
}

fn parse_rfc3339_ms(raw: Option<&str>) -> Option<u64> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ms) = s.parse::<u64>() {
        return Some(ms);
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .and_then(|dt| u64::try_from(dt.timestamp_millis()).ok())
}

#[cfg(test)]
fn resolve_artifact_str(raw: &str, artifacts: &HashMap<String, String>) -> String {
    let trimmed = raw.trim();
    if let Some(hash) = trimmed.strip_prefix("p1.")
        && let Some(resolved) = artifacts.get(hash).or_else(|| artifacts.get(trimmed))
    {
        return resolved.clone();
    }
    raw.to_owned()
}

#[cfg(test)]
fn extract_text_from_msg_obj(obj: &Value, artifacts: &HashMap<String, String>) -> (String, usize) {
    let mut images_count = 0usize;
    if let Some(parts) = obj.get("parts").and_then(Value::as_array) {
        let mut texts = Vec::new();
        for part in parts {
            match part.get("type").and_then(Value::as_str) {
                Some("image") => images_count += 1,
                Some("text") | None => {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        texts.push(resolve_artifact_str(t, artifacts));
                    }
                }
                _ => {}
            }
        }
        if !texts.is_empty() || images_count > 0 {
            return (texts.join("\n"), images_count);
        }
    }
    if let Some(s) = obj.get("text").and_then(Value::as_str) {
        let imgs = obj
            .get("imagesCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        return (resolve_artifact_str(s, artifacts), imgs);
    }
    match obj.get("content") {
        Some(Value::String(s)) => (resolve_artifact_str(s, artifacts), images_count),
        Some(Value::Array(arr)) => {
            let mut texts = Vec::new();
            for item in arr {
                match item.get("type").and_then(Value::as_str) {
                    Some("image" | "image_url") => images_count += 1,
                    _ => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            texts.push(resolve_artifact_str(t, artifacts));
                        }
                    }
                }
            }
            (texts.join("\n"), images_count)
        }
        _ => (String::new(), images_count),
    }
}

#[cfg(test)]
fn parse_trace_components(
    trace: &SessionTraceSnapshot,
) -> (Option<GrowSessionMeta>, BTreeMap<String, ParsedConversation>) {
    let meta: Option<GrowSessionMeta> = trace
        .files
        .iter()
        .find(|f| {
            f.relative_path == Path::new(SESSION_JOURNAL_FILENAME)
                || f.relative_path.file_name().and_then(|n| n.to_str())
                    == Some(SESSION_JOURNAL_FILENAME)
        })
        .and_then(|f| extract_session_meta_from_journal_bytes(&trace.session_id, &f.bytes));

    let artifacts: HashMap<String, String> = trace
        .files
        .iter()
        .filter_map(|f| {
            let rel = f.relative_path.to_string_lossy().replace('\\', "/");
            if rel.starts_with("artifacts/")
                || rel.contains("/artifacts/")
                || rel.contains(".artifacts/")
            {
                let stem = f.relative_path.file_stem()?.to_str()?.to_owned();
                let text = String::from_utf8(f.bytes.clone()).ok()?;
                Some((stem, text))
            } else {
                None
            }
        })
        .collect();

    let parsed = parse_session_trace(trace, meta.as_ref(), &artifacts);
    (meta, parsed)
}

#[cfg(test)]
fn parse_session_trace(
    trace: &SessionTraceSnapshot,
    meta: Option<&GrowSessionMeta>,
    artifacts: &HashMap<String, String>,
) -> BTreeMap<String, ParsedConversation> {
    let mut convs: BTreeMap<String, ParsedConversation> = BTreeMap::new();
    convs.insert("main".to_owned(), ParsedConversation::default());

    let mut journal_files: Vec<_> = trace
        .files
        .iter()
        .filter(|f| {
            let rel = f.relative_path.to_string_lossy().replace('\\', "/");
            rel == "journal.jsonl"
                || rel == "sessions/main.jsonl"
                || (rel.starts_with("sessions/") && rel.ends_with(".jsonl"))
                || rel == "messages.json"
                || rel == "transcript.json"
        })
        .collect();
    journal_files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    for file in journal_files {
        let rel = file.relative_path.to_string_lossy();
        if rel.ends_with(".json") {
            if let Ok(msgs) = serde_json::from_slice::<Vec<TranscriptMessage>>(&file.bytes) {
                convs.entry("main".to_owned()).or_default().messages.extend(msgs);
            }
            continue;
        }

        let Ok(raw_str) = std::str::from_utf8(&file.bytes) else {
            continue;
        };
        for line in raw_str.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };

            // Solaris v1 KV journal batch (`{"version":1,"seq":...,"changes":[{"id":...,"value":...}]}`).
            if let Some(changes) = val.get("changes").and_then(Value::as_array) {
                for change in changes {
                    let Some(id) = change.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(cval) = change.get("value").filter(|v| v.is_object()) else {
                        continue;
                    };
                    if let Some(cid_suffix) = id.strip_prefix("conversation:") {
                        let cid = cval
                            .get("conversationId")
                            .and_then(Value::as_str)
                            .unwrap_or(cid_suffix)
                            .to_owned();
                        let entry = convs.entry(cid).or_default();
                        if entry.spawn_at_ms.is_none() {
                            entry.spawn_at_ms = parse_rfc3339_ms(
                                cval.get("createdAt").and_then(Value::as_str),
                            );
                        }
                        if let Some(pid) = cval.get("parentId").and_then(Value::as_str) {
                            entry.parent_id = Some(pid.to_owned());
                        }
                        if let Some(prof) = cval
                            .pointer("/metadata/agentName")
                            .or_else(|| cval.get("profileKey"))
                            .or_else(|| cval.get("profileId"))
                            .or_else(|| cval.pointer("/metadata/profileId"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            entry.profile_id = Some(prof.to_owned());
                        }
                        if let Some(model) = cval
                            .pointer("/activeBinding/model")
                            .or_else(|| cval.pointer("/binding/model"))
                            .or_else(|| cval.pointer("/metadata/model"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            entry.model = Some(model.to_owned());
                        }
                        if let Some(desc) = cval
                            .pointer("/metadata/title")
                            .or_else(|| cval.pointer("/metadata/description"))
                            .or_else(|| cval.get("title"))
                            .or_else(|| cval.get("description"))
                            .and_then(Value::as_str)
                            .and_then(|s| preview_single_line(s, 120))
                        {
                            entry.title = Some(desc);
                        }
                        continue;
                    }
                    if let Some(rest) = id.strip_prefix("conv:")
                        && let Some((cid, idx_str)) = rest.rsplit_once(":msg:")
                    {
                        let conv = convs.entry(cid.to_owned()).or_default();
                        let parsed_idx = idx_str.parse::<u64>().ok();
                        let fallback_ts = cval
                            .get("createdAt")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        parse_message_object_into(conv, cval, parsed_idx, fallback_ts, artifacts);
                    }
                }
                continue;
            }

            // Fast path: serialized `TranscriptMessage` line.
            if val.get("role").is_some()
                && val.get("text").is_some()
                && val.get("toolCalls").is_some()
                && let Ok(tm) = serde_json::from_value::<TranscriptMessage>(val.clone())
            {
                let cid = val
                    .get("conversationId")
                    .and_then(Value::as_str)
                    .unwrap_or("main")
                    .to_owned();
                convs.entry(cid).or_default().messages.push(tm);
                continue;
            }

            let cid = val
                .get("conversationId")
                .or_else(|| val.pointer("/payload/conversationId"))
                .and_then(Value::as_str)
                .unwrap_or("main")
                .to_owned();
            let line_ts_str = val
                .get("createdAt")
                .or_else(|| val.get("timestamp"))
                .or_else(|| val.get("ts"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let line_ts_ms = parse_rfc3339_ms(line_ts_str.as_deref()).or_else(|| {
                val.get("timestampMs")
                    .or_else(|| val.get("ts"))
                    .and_then(Value::as_u64)
            });

            let kind = val
                .get("type")
                .or_else(|| val.get("kind"))
                .or_else(|| val.get("event"))
                .and_then(Value::as_str)
                .unwrap_or_default();

            if matches!(kind, "conversation_created" | "subagent_spawned") || cid != "main" {
                let entry = convs.entry(cid.clone()).or_default();
                if entry.spawn_at_ms.is_none() {
                    entry.spawn_at_ms = line_ts_ms;
                }
                if let Some(pid) = val
                    .get("parentId")
                    .or_else(|| val.pointer("/payload/parentId"))
                    .and_then(Value::as_str)
                {
                    entry.parent_id = Some(pid.to_owned());
                }
                if let Some(prof) = val
                    .get("profileId")
                    .or_else(|| val.pointer("/payload/profileId"))
                    .and_then(Value::as_str)
                {
                    entry.profile_id = Some(prof.to_owned());
                }
                if let Some(desc) = val
                    .get("description")
                    .or_else(|| val.pointer("/metadata/description"))
                    .or_else(|| val.pointer("/payload/description"))
                    .and_then(Value::as_str)
                {
                    entry.title = Some(desc.to_owned());
                }
            }

            if matches!(kind, "rewound" | "rewind" | "conversation_rewound") {
                if let Some(keep) = val
                    .get("messageCount")
                    .or_else(|| val.get("targetMessageCount"))
                    .and_then(Value::as_u64)
                {
                    convs
                        .entry(cid)
                        .or_default()
                        .messages
                        .truncate(keep as usize);
                }
                continue;
            }

            // Locate message-bearing object if present.
            let msg_obj = val
                .get("message")
                .filter(|v| v.is_object())
                .or_else(|| val.get("entry").filter(|v| v.is_object()))
                .or_else(|| {
                    val.get("payload")
                        .filter(|v| v.is_object() && v.get("role").is_some())
                })
                .or_else(|| val.get("role").is_some().then_some(&val));

            if let Some(m) = msg_obj
                && let Some(role) = m.get("role").and_then(Value::as_str)
            {
                let conv = convs.entry(cid).or_default();
                if role == "tool" {
                    let call_id = m
                        .get("callId")
                        .or_else(|| m.get("callRef"))
                        .or_else(|| m.get("toolCallId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (res_text, _) = extract_text_from_msg_obj(m, artifacts);
                    let is_err = m.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    attach_tool_result(&mut conv.messages, call_id, res_text, is_err);
                    continue;
                }

                let (text, images_count) = extract_text_from_msg_obj(m, artifacts);
                let reasoning = m
                    .get("thinking")
                    .or_else(|| m.get("reasoning"))
                    .and_then(Value::as_str)
                    .map(|s| resolve_artifact_str(s, artifacts));
                let tool_calls = m
                    .get("toolCalls")
                    .or_else(|| m.get("tool_calls"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|tc| TranscriptToolCall {
                                call_id: tc
                                    .get("id")
                                    .or_else(|| tc.get("callId"))
                                    .or_else(|| tc.get("callRef"))
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                name: tc
                                    .get("name")
                                    .or_else(|| tc.pointer("/function/name"))
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                arguments: tc
                                    .get("arguments")
                                    .or_else(|| tc.get("input"))
                                    .or_else(|| tc.pointer("/function/arguments"))
                                    .cloned()
                                    .unwrap_or(Value::Null),
                                result_text: tc
                                    .get("resultText")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                is_error: tc
                                    .get("isError")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let created_at = m
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(line_ts_str);
                let idx = conv.messages.len() as u64;
                conv.messages.push(TranscriptMessage {
                    index: m.get("index").and_then(Value::as_u64).unwrap_or(idx),
                    role: role.to_owned(),
                    text,
                    reasoning,
                    images_count,
                    tool_calls,
                    synthetic: m
                        .get("synthetic")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    created_at,
                });
                continue;
            }

            // Handle standalone Solaris tool completion records if emitted separately.
            if matches!(kind, "tool" | "tool_result" | "tool_settled" | "tool_completed") {
                let status = val.get("status").and_then(Value::as_str).unwrap_or("completed");
                if matches!(status, "succeeded" | "completed" | "failed" | "denied") {
                    let call_id = val
                        .get("callRef")
                        .or_else(|| val.get("callId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let out_txt = val
                        .get("promptText")
                        .or_else(|| val.get("output"))
                        .or_else(|| val.get("result"))
                        .and_then(Value::as_str)
                        .map(|s| resolve_artifact_str(s, artifacts))
                        .unwrap_or_default();
                    let is_err = matches!(status, "failed" | "denied")
                        || val.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    let conv = convs.entry(cid).or_default();
                    attach_tool_result(&mut conv.messages, call_id, out_txt, is_err);
                }
            }
        }
    }

    finalize_parsed_conversations(&mut convs, meta);
    convs
}

fn finalize_parsed_conversations(
    convs: &mut BTreeMap<String, ParsedConversation>,
    meta: Option<&GrowSessionMeta>,
) {
    // Fallback: if `"main"` has no journal messages yet, seed from session metadata summary fields.
    if let Some(m) = meta {
        let main_conv = convs.entry("main".to_owned()).or_default();
        if main_conv.messages.is_empty() {
            let created_iso = chrono::DateTime::from_timestamp_millis(m.created_at_ms)
                .map(|dt| dt.to_rfc3339());
            if let Some(ref prompt) = m.last_prompt {
                main_conv.messages.push(TranscriptMessage {
                    index: 0,
                    role: "user".to_owned(),
                    text: prompt.clone(),
                    reasoning: None,
                    images_count: 0,
                    tool_calls: Vec::new(),
                    synthetic: false,
                    created_at: created_iso,
                });
            }
        }
    }

    // Normalize message ordering and derive child fallback titles from their opening delegated prompt.
    for (cid, conv) in convs.iter_mut() {
        conv.messages.sort_by_key(|m| m.index);
        if cid != "main" && conv.title.is_none() {
            conv.title = conv
                .messages
                .iter()
                .find(|m| m.role == "user" && !m.synthetic && !m.text.trim().is_empty())
                .and_then(|m| preview_single_line(&m.text, 120));
        }
    }
}

#[cfg(test)]
fn attach_tool_result(
    messages: &mut [TranscriptMessage],
    call_id: &str,
    result_text: String,
    is_error: bool,
) {
    if call_id.is_empty() {
        return;
    }
    for msg in messages.iter_mut().rev() {
        for tc in &mut msg.tool_calls {
            if tc.call_id == call_id {
                tc.result_text = Some(result_text);
                tc.is_error = is_error;
                return;
            }
        }
    }
}

fn infer_protocol_tool_kind(name: &str) -> event_model::ToolKind {
    let normalized = name
        .strip_prefix("Grow:")
        .or_else(|| name.strip_prefix("GrowHashline:"))
        .unwrap_or(name);
    match normalized {
        "read_file" | "hashline_read" => event_model::ToolKind::Read,
        "write_file" | "write" | "search_replace" | "edit_file" | "apply_patch"
        | "hashline_edit" => event_model::ToolKind::Edit,
        "grep" | "hashline_grep" | "glob" => event_model::ToolKind::Search,
        "bash" | "run_terminal_command" => event_model::ToolKind::Execute,
        "web_fetch" | "web_search" => event_model::ToolKind::Fetch,
        "switch_mode" => event_model::ToolKind::SwitchMode,
        _ => event_model::ToolKind::Other,
    }
}

fn build_events_from_messages(
    session_id: &str,
    messages: &[TranscriptMessage],
    meta: Option<&GrowSessionMeta>,
    delegated_from: Option<&str>,
    delegated_agent: Option<&str>,
) -> Vec<TranscriptEvent> {
    let mut events = Vec::new();
    let sid = event_model::SessionId::new(session_id.to_owned());

    if let Some(m) = meta {
        let created_ms = u64::try_from(m.created_at_ms).ok();
        if m.behavior != BehaviorId::Normal {
            events.push(TranscriptEvent {
                update: ProjectedUpdate::SessionUpdate(Box::new(event_model::SessionNotification::new(
                    sid.clone(),
                    event_model::SessionUpdate::CurrentModeUpdate(event_model::CurrentModeUpdate::new(
                        event_model::SessionModeId::new(m.behavior.as_id()),
                    )),
                ))),
                timestamp_ms: created_ms,
            });
        }
    }

    let mut prompt_seq = 0u64;
    let mut active_prompt_id = "turn-0".to_owned();

    for (msg_pos, msg) in messages.iter().enumerate() {
        let ts_ms = parse_rfc3339_ms(msg.created_at.as_deref());
        let make_notif = |update: event_model::SessionUpdate, prompt_id: &str| -> TranscriptEvent {
            let mut m = event_model::Meta::new();
            m.insert("promptId".into(), Value::String(prompt_id.to_owned()));
            if let Some(ms) = ts_ms {
                m.insert("agentTimestampMs".into(), json!(ms));
            }
            TranscriptEvent {
                update: ProjectedUpdate::SessionUpdate(Box::new(
                    event_model::SessionNotification::new(sid.clone(), update).meta(Some(m)),
                )),
                timestamp_ms: ts_ms,
            }
        };

        match msg.role.as_str() {
            "user" => {
                prompt_seq += 1;
                active_prompt_id = format!("turn-{prompt_seq}");
                let mut chunk_meta = event_model::Meta::new();
                let is_initial_delegated = prompt_seq == 1 && delegated_from.is_some();
                let msg_id = if is_initial_delegated {
                    delegated_prompt_message_id(session_id)
                } else {
                    format!("user-{}", msg.index)
                };
                chunk_meta.insert(
                    crate::stream::meta::user_message_chunk_meta::MESSAGE_ID.into(),
                    Value::String(msg_id),
                );
                if let Some(parent) = delegated_from.filter(|_| is_initial_delegated) {
                    chunk_meta.insert(
                        crate::stream::meta::user_message_chunk_meta::DELEGATED_FROM.into(),
                        Value::String(parent.to_owned()),
                    );
                    if let Some(agent) = delegated_agent {
                        chunk_meta.insert(
                            crate::stream::meta::user_message_chunk_meta::DELEGATED_AGENT.into(),
                            Value::String(agent.to_owned()),
                        );
                    }
                }
                if msg.synthetic {
                    chunk_meta.insert("hideFromScrollback".into(), Value::Bool(true));
                }
                let text = if msg.text.is_empty() && msg.images_count > 0 {
                    format!("[{} attached image(s)]", msg.images_count)
                } else {
                    msg.text.clone()
                };
                events.push(make_notif(
                    event_model::SessionUpdate::UserMessageChunk(
                        event_model::ContentChunk::new(event_model::ContentBlock::Text(event_model::TextContent::new(
                            text,
                        )))
                        .meta(Some(chunk_meta)),
                    ),
                    &active_prompt_id,
                ));
            }
            "assistant" => {
                if prompt_seq == 0 {
                    prompt_seq = 1;
                    active_prompt_id = "turn-1".to_owned();
                }
                if let Some(ref reasoning) = msg.reasoning
                    && !reasoning.is_empty()
                {
                    events.push(make_notif(
                        event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(
                            event_model::ContentBlock::Text(event_model::TextContent::new(reasoning.clone())),
                        )),
                        &active_prompt_id,
                    ));
                }
                if !msg.text.is_empty() {
                    events.push(make_notif(
                        event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(
                            event_model::ContentBlock::Text(event_model::TextContent::new(msg.text.clone())),
                        )),
                        &active_prompt_id,
                    ));
                }
                for (tc_idx, tc) in msg.tool_calls.iter().enumerate() {
                    let call_id = if tc.call_id.is_empty() {
                        format!("call-{}-{tc_idx}", msg.index)
                    } else {
                        tc.call_id.clone()
                    };
                    let kind = infer_protocol_tool_kind(&tc.name);
                    let mut tool_meta = event_model::Meta::new();
                    tool_meta.insert("grow/tool".into(), json!({ "name": tc.name }));
                    let normalized_args = match &tc.arguments {
                        Value::String(raw) => serde_json::from_str::<Value>(raw)
                            .ok()
                            .filter(|v| matches!(v, Value::Object(_) | Value::Array(_)))
                            .unwrap_or_else(|| tc.arguments.clone()),
                        other => other.clone(),
                    };
                    let call = event_model::ToolCall::new(call_id.clone(), tc.name.clone())
                        .kind(kind)
                        .status(event_model::ToolCallStatus::Pending)
                        .raw_input(Some(normalized_args))
                        .meta(Some(tool_meta));
                    events.push(make_notif(
                        event_model::SessionUpdate::ToolCall(call),
                        &active_prompt_id,
                    ));

                    if tc.result_text.is_some() || tc.is_error {
                        let status = if tc.is_error {
                            event_model::ToolCallStatus::Failed
                        } else {
                            event_model::ToolCallStatus::Completed
                        };
                        let content = tc
                            .result_text
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(|s| vec![event_model::ToolCallContent::from(s)])
                            .unwrap_or_default();
                        let raw_output = tc.result_text.as_ref().map(|text| {
                            serde_json::from_str::<Value>(text)
                                .ok()
                                .filter(|v| matches!(v, Value::Object(_) | Value::Array(_)))
                                .unwrap_or_else(|| Value::String(text.clone()))
                        });
                        let update = event_model::ToolCallUpdate::new(
                            call_id,
                            event_model::ToolCallUpdateFields::new()
                                .status(Some(status))
                                .content(Some(content))
                                .raw_output(raw_output),
                        );
                        events.push(make_notif(
                            event_model::SessionUpdate::ToolCallUpdate(update),
                            &active_prompt_id,
                        ));
                    }
                }
                if msg.synthetic {
                    let next_continues_same_cancelled = messages
                        .get(msg_pos + 1)
                        .is_some_and(|next| {
                            next.role == "assistant"
                                && next.synthetic
                                && next.index == msg.index
                                && next.created_at == msg.created_at
                        });
                    if !next_continues_same_cancelled {
                        let finished_prompt = active_prompt_id.clone();
                        events.push(TranscriptEvent {
                            update: ProjectedUpdate::TurnCompleted {
                                prompt_id: finished_prompt,
                                stop_reason: "cancelled".to_owned(),
                                agent_result: None,
                            },
                            timestamp_ms: ts_ms,
                        });
                        prompt_seq += 1;
                        active_prompt_id = format!("turn-{prompt_seq}");
                    }
                }
            }
            "system" if !msg.synthetic && !msg.text.is_empty() => {
                events.push(TranscriptEvent {
                    update: ProjectedUpdate::Notice {
                        message: msg.text.clone(),
                        details: None,
                    },
                    timestamp_ms: ts_ms,
                });
            }
            _ => {}
        }
    }

    events
}

pub struct TranscriptProjection {
    pub(crate) surfaces: surfaces::RecordedSurfaces,
    pub scrollback: ScrollbackState,
    tracker: StreamUpdateTracker,
    subagents: HashMap<String, (String, String, Option<String>)>,
    finished_subagents: HashSet<String>,
    goal: Option<(String, EntryId, String)>,
    #[cfg(test)]
    retired_goals: HashSet<String>,
    behavior: Option<(BehaviorId, Option<String>)>,
    user_messages: HashSet<String>,
    current_prompt: Option<String>,
    terminal_prompts: HashSet<String>,
}

impl Default for TranscriptProjection {
    fn default() -> Self {
        let mut scrollback = ScrollbackState::new();
        let mut appearance = scrollback.appearance().clone();
        appearance.show_timestamps = false;
        scrollback.set_appearance(appearance);
        let mut tracker = StreamUpdateTracker::new();
        tracker.include_historical_thinking();
        Self {
            surfaces: Default::default(),
            scrollback,
            tracker,
            subagents: HashMap::new(),
            finished_subagents: HashSet::new(),
            goal: None,
            #[cfg(test)]
            retired_goals: HashSet::new(),
            behavior: None,
            user_messages: HashSet::new(),
            current_prompt: None,
            terminal_prompts: HashSet::new(),
        }
    }
}

impl TranscriptProjection {
    /// Project a slice of [`TranscriptMessage`]s into a [`ScrollbackState`] via [`StreamUpdateTracker`].
    pub fn from_messages(messages: &[TranscriptMessage]) -> Self {
        let mut projection = Self::default();
        for event in build_events_from_messages("session", messages, None, None, None) {
            projection.apply(event);
        }
        projection.finish_snapshot();
        projection
    }

    /// Project a [`SessionTraceSnapshot`] (`$GROW_HOME/state/sessions/<id>/`) into a [`ScrollbackState`].
    #[cfg(test)]
    pub fn from_trace(trace: &SessionTraceSnapshot) -> Self {
        let mut projection = Self::default();
        if let Ok(mut snap) = TranscriptSnapshot::from_trace(trace)
            && let Ok(root) = snap.read_session(&trace.session_id)
        {
            for event in root.events {
                projection.apply(event);
            }
        }
        projection.finish_snapshot();
        projection
    }

    pub fn finish_snapshot(&mut self) {
        self.tracker.finish_transcript_turn(&mut self.scrollback);
        self.surfaces.turn_active = false;
    }

    pub fn behavior_label(&self) -> Option<String> {
        self.behavior.as_ref().map(|(mode, phase)| {
            format!(
                "{}{}",
                mode.as_id(),
                phase
                    .as_ref()
                    .map_or(String::new(), |phase| format!(" / {phase}"))
            )
        })
    }

    pub fn goal_status(&self) -> Option<&str> {
        self.goal.as_ref().map(|(_, _, status)| status.as_str())
    }

    pub fn has_subagent(&self, child_session_id: &str) -> bool {
        self.subagents.contains_key(child_session_id)
    }

    pub fn unresolved_tools(&self) -> usize {
        self.tracker.unresolved_transcript_tools()
    }

    pub(crate) fn activity(&self) -> Option<crate::stream::tracker::TurnActivity> {
        self.tracker.activity()
    }

    fn apply_behavior(&mut self, update: &event_model::CurrentModeUpdate) {
        let Some(mode) = BehaviorId::try_from_id(update.current_mode_id.0.as_ref())
        else {
            return;
        };
        let phase = update
            .meta
            .as_ref()
            .and_then(|meta| meta.get("grow/planPhase"))
            .and_then(Value::as_str)
            .filter(|_| mode == BehaviorId::Plan)
            .map(str::to_owned);
        let next = (mode, phase);
        if self.behavior.as_ref() != Some(&next) {
            self.behavior = Some(next);
            self.scrollback.push_block(RenderBlock::typed_notice(
                NoticeTone::Info,
                NoticeCategory::Control,
                format!(
                    "Switched to {} mode",
                    self.behavior_label().expect("set above")
                ),
                None,
            ));
        }
    }

    #[cfg(test)]
    fn clear_goal(&mut self) {
        if let Some((goal_id, entry_id, _)) = self.goal.take() {
            if !goal_id.is_empty() {
                self.retired_goals.insert(goal_id);
            }
            self.scrollback.remove_entry(entry_id);
        }
    }

    pub fn apply(&mut self, event: TranscriptEvent) {
        let at = match &event.update {
            ProjectedUpdate::SessionUpdate(n) => NotificationMeta::from_json(n.meta.as_ref())
                .agent_timestamp_ms
                .and_then(|ts| u64::try_from(ts).ok())
                .or(event.timestamp_ms),
            _ => event.timestamp_ms,
        };
        self.surfaces.observe_time(at);

        match event.update {
            ProjectedUpdate::SessionUpdate(notification) => {
                if let event_model::SessionUpdate::CurrentModeUpdate(update) = &notification.update {
                    self.apply_behavior(update);
                    return;
                }
                if let event_model::SessionUpdate::UserMessageChunk(chunk) = &notification.update
                    && let Some(message_id) = chunk
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get("messageId"))
                        .and_then(Value::as_str)
                    && !self.user_messages.insert(message_id.to_owned())
                {
                    return;
                }

                let mut meta = NotificationMeta::from_json(notification.meta.as_ref());
                meta.is_replay = true;
                if let Some(tokens) = meta.context_used_tokens {
                    self.surfaces.total_tokens = Some(tokens);
                }

                let prompt = meta.prompt_id.clone().or_else(|| match &notification.update {
                    event_model::SessionUpdate::UserMessageChunk(chunk) => chunk
                        .meta
                        .as_ref()
                        .and_then(|m| m.get("messageId"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    _ => None,
                });

                let starts_activity = matches!(
                    &notification.update,
                    event_model::SessionUpdate::UserMessageChunk(_)
                        | event_model::SessionUpdate::AgentMessageChunk(_)
                        | event_model::SessionUpdate::AgentThoughtChunk(_)
                        | event_model::SessionUpdate::ToolCall(_)
                );
                if starts_activity
                    && !prompt
                        .as_ref()
                        .is_some_and(|id| self.terminal_prompts.contains(id))
                {
                    if !self.surfaces.turn_active
                        || prompt
                            .as_ref()
                            .is_some_and(|id| self.current_prompt.as_ref() != Some(id))
                        || matches!(&notification.update, event_model::SessionUpdate::UserMessageChunk(_))
                    {
                        self.surfaces.turn_started_ms = meta
                            .turn_start_ms
                            .and_then(|ts| u64::try_from(ts).ok())
                            .or(at);
                    }
                    self.surfaces.turn_active = true;
                }

                if matches!(
                    &notification.update,
                    event_model::SessionUpdate::UserMessageChunk(_)
                        | event_model::SessionUpdate::AgentMessageChunk(_)
                        | event_model::SessionUpdate::AgentThoughtChunk(_)
                ) && let Some(prompt) = prompt
                {
                    if self
                        .current_prompt
                        .as_ref()
                        .is_some_and(|current| *current != prompt)
                    {
                        self.tracker.finish_transcript_turn(&mut self.scrollback);
                        self.scrollback.seal_subagent_permission_group();
                    }
                    self.current_prompt = Some(prompt);
                }

                self.tracker.handle_transcript_update(
                    notification.update,
                    &meta,
                    &mut self.scrollback,
                );
            }
            ProjectedUpdate::SubagentSpawned {
                subagent_id,
                child_session_id,
                subagent_type,
                description,
                model,
            } => {
                if self.subagents.contains_key(&child_session_id)
                    || self.finished_subagents.contains(&child_session_id)
                {
                    return;
                }
                self.surfaces.record_subagent_spawned(
                    &subagent_id,
                    &child_session_id,
                    &description,
                    &subagent_type,
                    model.as_deref(),
                );
                self.subagents.insert(
                    child_session_id.clone(),
                    (
                        description.clone(),
                        subagent_type.clone(),
                        model.clone(),
                    ),
                );
                self.scrollback.push_block(RenderBlock::Subagent(
                    SubagentBlock::started(
                        description,
                        child_session_id,
                        subagent_type,
                        model,
                    ),
                ));
            }
            #[cfg(test)]
            ProjectedUpdate::SubagentFinished {
                child_session_id,
                status,
                duration_ms,
                error,
            } => {
                if !self.finished_subagents.insert(child_session_id.clone()) {
                    return;
                }
                self.surfaces.record_subagent_finished(
                    &child_session_id,
                    &status,
                    duration_ms,
                    error.as_deref(),
                );
                let (description, kind, model) = self
                    .subagents
                    .get(&child_session_id)
                    .cloned()
                    .unwrap_or_else(|| (String::new(), "subagent".into(), None));
                let elapsed = Duration::from_millis(duration_ms);
                let block = match status.as_str() {
                    "completed" => {
                        SubagentBlock::completed(&description, &child_session_id, elapsed)
                    }
                    "cancelled" => {
                        SubagentBlock::cancelled(&description, &child_session_id, elapsed)
                    }
                    _ => SubagentBlock::failed(&description, &child_session_id, elapsed, error),
                };
                self.scrollback
                    .push_block(RenderBlock::Subagent(block.with_identity(&kind, model)));
            }
            #[cfg(test)]
            ProjectedUpdate::GoalUpdated {
                goal_id,
                objective,
                status,
                tokens_used,
                token_budget,
                status_message,
            } => {
                if status == "cleared" {
                    if goal_id.is_empty()
                        || self
                            .goal
                            .as_ref()
                            .is_some_and(|(current, _, _)| *current == goal_id)
                    {
                        self.clear_goal();
                    }
                    return;
                }
                if goal_id.is_empty() || self.retired_goals.contains(&goal_id) {
                    return;
                }
                if self
                    .goal
                    .as_ref()
                    .is_some_and(|(current, _, _)| *current != goal_id)
                {
                    self.clear_goal();
                }
                let message = format!(
                    "Goal · {objective} · {status} · {tokens_used} tokens{}{}",
                    token_budget.map_or_else(
                        || " · no token budget".to_owned(),
                        |b| format!(" / {b}"),
                    ),
                    status_message
                        .as_deref()
                        .map_or(String::new(), |s| format!(" · {s}")),
                );
                match self.goal.as_ref().map(|(_, id, _)| *id) {
                    Some(id) => {
                        if let Some((_, _, cur_status)) = &mut self.goal {
                            *cur_status = status;
                        }
                        if let Some(entry) = self.scrollback.get_by_id_mut(id)
                            && let RenderBlock::Notice(block) = &mut entry.block
                        {
                            block.text = message;
                            entry.invalidate_cache();
                        }
                    }
                    None => {
                        let id = self.scrollback.push_block(RenderBlock::typed_notice(
                            NoticeTone::Info,
                            NoticeCategory::Control,
                            message,
                            None,
                        ));
                        self.goal = Some((goal_id, id, status));
                    }
                }
            }
            ProjectedUpdate::TurnCompleted {
                prompt_id,
                stop_reason,
                agent_result,
            } => {
                if !self.terminal_prompts.insert(prompt_id.clone()) {
                    return;
                }
                if self
                    .current_prompt
                    .as_ref()
                    .is_none_or(|current| current == &prompt_id)
                {
                    if matches!(stop_reason.as_str(), "cancelled" | "interrupted") {
                        for idx in (0..self.scrollback.len()).rev() {
                            match self.scrollback.entry_mut(idx).map(|e| &mut e.block) {
                                Some(RenderBlock::AgentMessage(m)) => {
                                    m.mark_partial_cancelled();
                                    break;
                                }
                                Some(RenderBlock::UserPrompt(_)) => break,
                                _ => {}
                            }
                        }
                    }
                    self.surfaces.turn_active = false;
                    self.tracker.finish_transcript_turn(&mut self.scrollback);
                    self.scrollback.seal_subagent_permission_group();
                    self.current_prompt = None;
                }
                let (tone, mut text) = match stop_reason.as_str() {
                    "error" => (NoticeTone::Error, "Turn failed".to_string()),
                    "rate_limit" => (NoticeTone::Warning, "Turn rate-limited".to_string()),
                    "cancelled" | "interrupted" => (NoticeTone::Info, "Turn cancelled".to_string()),
                    "" | "end_turn" => (NoticeTone::Info, "Turn completed".to_string()),
                    other => (NoticeTone::Info, format!("Turn ended ({other})")),
                };
                if matches!(stop_reason.as_str(), "error" | "rate_limit")
                    && let Some(result) = agent_result.filter(|v| !v.is_empty())
                {
                    text.push_str(&format!(": {result}"));
                }
                self.scrollback.push_block(RenderBlock::typed_notice(
                    tone,
                    NoticeCategory::Control,
                    text,
                    None,
                ));
            }
            ProjectedUpdate::Notice { message, details } => {
                self.scrollback.push_block(RenderBlock::typed_notice(
                    NoticeTone::Info,
                    NoticeCategory::Lifecycle,
                    message,
                    details,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests;
