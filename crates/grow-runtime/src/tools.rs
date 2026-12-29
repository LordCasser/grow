//! Domain tool, MCP pool, dynamic approval gate, multimodal projection, and
//! `ToolNotification` → Solaris `post_to_inbox` bridge for `grow-runtime`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Instant;

use agent::{Agent, AgentBuilder, AgentDefinition};
use hooks::result::HookDecision;
use mcp::{McpPool, McpToolDescriptor};
use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};
use solaris_agent::{
    ApprovalDecision, ApprovalEvaluationContext, ApprovalPolicy, ContentPart, PostToInboxOptions,
    RESERVED_TOOL_NAMES, Session, ToolContext, ToolDefinition, ToolDelivery, ToolGroupUpdate,
    ToolOptions, define_tool,
};
use tools::computer::local::terminal::LocalTerminalBackend;
use tools::computer::types::TerminalBackend;
use tools::implementations::grow_build::scheduler::types::ScheduledTask;
use tools::implementations::grow_build::web_fetch::WebFetchConfig;
use tools::implementations::lsp::config::{filter_project_lsp_when_untrusted, load_servers_sourced};
use tools::implementations::lsp::{LspBackendAdapter, LspManager};
use tools::notification::{AcknowledgedToolNotification, ToolNotification, ToolNotificationHandle};
use tools::persistence::ResourcesPersistence;
use tools::registry::types::ToolConfig;
use tools::types::output::{ReadFileOutput, ToolOutput};

use crate::auto_classifier::{
    AutoVerdict, auto_classifier_schema, build_auto_classifier_prompt, is_auto_fast_path_safe,
    parse_auto_probe_response,
};
use crate::bash_splitting::primary_command_from_script;
use crate::config::{FileToolsetMode, PermissionMode, PermissionRules, RuntimeConfig};
use crate::events::{MonitorTaskEntry, RuntimeEvent, RuntimeEventSender};
use crate::hooks_bridge::RuntimeHooks;
use crate::permission::{
    GateDisposition, ProtectedEditPermission, ProtectedPathDisposition,
    build_unified_diff_preview, decide_permission_disposition, evaluate_protected_edit_targets,
};

pub type ProgressCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Latest submitted/approved Plan artifact tracked by the host for `/plan` inspection and approval.
#[derive(Debug, Clone)]
pub struct RetainedPlanState {
    pub submission_id: u64,
    pub decision_id: String,
    pub artifact_revision: u64,
    pub artifact_hash: String,
    /// Solaris `callRef` of the originating `plan_control(submit|amend)` call.
    pub call_ref: String,
    pub plan_content: String,
    pub completion_report: Option<String>,
    pub approved: Option<bool>,
    pub feedback: Option<String>,
    pub accepted_decision: Option<crate::events::PlanDecisionReceipt>,
}

/// Runtime-owned review approval for a retained (deferred) Plan candidate.
/// It shares the retained artifact identity without creating a new submission.
#[derive(Debug, Clone)]
pub struct PendingPlanReview {
    pub interaction_id: String,
    pub request_decision_id: String,
    pub submission_id: u64,
    pub artifact_revision: u64,
    pub artifact_hash: String,
    pub tool_call_id: String,
    pub plan_content: String,
}

const MAX_CACHED_TOOL_CALL_IO: usize = 128;
/// Soft cumulative payload budget for `call_io_cache` so large text/byte outputs
/// cannot accumulate across 128 turns while keeping the latest concurrent batch intact.
const MAX_CACHED_TOOL_CALL_IO_BYTES: usize = 8 * 1024 * 1024;
const MIN_RETAINED_TOOL_CALL_IO: usize = 8;
const MAX_CACHED_MODEL_ERROR_DIAGS: usize = 64;

fn estimate_json_bytes(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) => 16,
        Value::String(s) => s.len(),
        Value::Array(arr) => {
            // Fast path for byte arrays (e.g. `BashOutput.output: Vec<u8>`), avoiding
            // O(N) traversal over hundreds of thousands of numeric JSON nodes under lock.
            if arr.first().is_some_and(Value::is_number) {
                return arr.len().saturating_mul(std::mem::size_of::<Value>());
            }
            arr.iter()
                .fold(0usize, |acc, item| acc.saturating_add(estimate_json_bytes(item)))
        }
        Value::Object(map) => map.iter().fold(0usize, |acc, (k, v)| {
            acc.saturating_add(k.len())
                .saturating_add(estimate_json_bytes(v))
        }),
    }
}

fn estimate_call_io_bytes(io: &CachedToolCallIo) -> usize {
    io.raw_input.as_ref().map_or(0, estimate_json_bytes)
        .saturating_add(io.raw_output.as_ref().map_or(0, estimate_json_bytes))
}

#[derive(Debug, Clone, Default)]
pub struct CachedToolCallIo {
    pub raw_input: Option<Value>,
    pub raw_output: Option<Value>,
    pub error: Option<solaris_agent::Error>,
}

/// Bounded in-memory upstream wire diagnostic captured via Solaris v1.4.0 `ModelErrorPolicy`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CachedModelErrorDiag {
    pub request_id: Option<String>,
    pub http_status: Option<u16>,
}

pub const AUTO_CLASSIFIER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Live mutable gate state shared across tool evaluations in one open session.
pub struct LiveToolGateState {
    pub permission_mode: RwLock<PermissionMode>,
    pub subagent_permission_mode: RwLock<Option<PermissionMode>>,
    pub permission_mode_epoch: std::sync::atomic::AtomicU64,
    pub permission_rules: RwLock<PermissionRules>,
    pub allow_all_edits_in_session: RwLock<bool>,
    pub classifier_model: RwLock<Option<String>>,
    pub session_weak: RwLock<Weak<Session>>,
    pub draft_queue_weak: RwLock<Weak<RwLock<crate::queue::DraftQueue>>>,
    pub session_event_tx: RwLock<Option<RuntimeEventSender>>,
    pub steered_tool_calls: Mutex<std::collections::VecDeque<String>>,
    pub progress_sinks: RwLock<HashMap<String, ProgressCallback>>,
    pub call_conversations: RwLock<HashMap<String, String>>,
    pub call_io_cache: Mutex<indexmap::IndexMap<String, CachedToolCallIo>>,
    pub model_error_diags: Mutex<indexmap::IndexMap<(String, String), CachedModelErrorDiag>>,
    pub turn_error_diags: Mutex<indexmap::IndexMap<(String, String), CachedModelErrorDiag>>,
    pub background_tasks: RwLock<HashMap<String, MonitorTaskEntry>>,
    pub pending_bg_wakes: std::sync::atomic::AtomicUsize,
    pub scheduled_tasks: RwLock<HashMap<String, ScheduledTask>>,
    pub retained_plan: RwLock<Option<RetainedPlanState>>,
    pub pending_plan_review: parking_lot::Mutex<Option<PendingPlanReview>>,
    pub root_tool_activity_seq: std::sync::atomic::AtomicU64,
    pub last_seen_goal_activity_seq: std::sync::atomic::AtomicU64,
    pub goal_verify_completion: std::sync::atomic::AtomicBool,
    pub combine_queued_prompts: std::sync::atomic::AtomicBool,
    /// Summarized or explicit short titles for child conversations (`conversation_id -> title`).
    pub child_titles: RwLock<HashMap<String, String>>,
    /// Guard set ensuring at most one background sideband title summary runs per child conversation.
    pub child_title_claimed: Mutex<std::collections::HashSet<String>>,
    /// Last published cumulative session total tokens (for step-level live usage throttling).
    pub last_published_usage_tokens: std::sync::atomic::AtomicU64,
    /// Last published main context estimated tokens (for step-level live context updates).
    pub last_published_context_tokens: std::sync::atomic::AtomicU64,
}

impl LiveToolGateState {
    pub fn new(
        mode: PermissionMode,
        subagent_mode: Option<PermissionMode>,
        rules: PermissionRules,
        classifier_model: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            permission_mode: RwLock::new(mode),
            subagent_permission_mode: RwLock::new(subagent_mode),
            permission_mode_epoch: std::sync::atomic::AtomicU64::new(0),
            permission_rules: RwLock::new(rules),
            allow_all_edits_in_session: RwLock::new(false),
            classifier_model: RwLock::new(classifier_model),
            session_weak: RwLock::new(Weak::new()),
            draft_queue_weak: RwLock::new(Weak::new()),
            session_event_tx: RwLock::new(None),
            steered_tool_calls: Mutex::new(std::collections::VecDeque::new()),
            progress_sinks: RwLock::new(HashMap::new()),
            call_conversations: RwLock::new(HashMap::new()),
            call_io_cache: Mutex::new(indexmap::IndexMap::new()),
            model_error_diags: Mutex::new(indexmap::IndexMap::new()),
            turn_error_diags: Mutex::new(indexmap::IndexMap::new()),
            background_tasks: RwLock::new(HashMap::new()),
            pending_bg_wakes: std::sync::atomic::AtomicUsize::new(0),
            scheduled_tasks: RwLock::new(HashMap::new()),
            retained_plan: RwLock::new(None),
            pending_plan_review: parking_lot::Mutex::new(None),
            root_tool_activity_seq: std::sync::atomic::AtomicU64::new(0),
            last_seen_goal_activity_seq: std::sync::atomic::AtomicU64::new(0),
            goal_verify_completion: std::sync::atomic::AtomicBool::new(false),
            combine_queued_prompts: std::sync::atomic::AtomicBool::new(false),
            child_titles: RwLock::new(HashMap::new()),
            child_title_claimed: Mutex::new(std::collections::HashSet::new()),
            last_published_usage_tokens: std::sync::atomic::AtomicU64::new(0),
            last_published_context_tokens: std::sync::atomic::AtomicU64::new(0),
        })
    }

    pub fn record_child_title(&self, cid: String, title: String) {
        if cid.is_empty() || title.trim().is_empty() {
            return;
        }
        self.child_titles.write().insert(cid, title);
    }

    pub fn get_child_title(&self, cid: &str) -> Option<String> {
        self.child_titles.read().get(cid).cloned()
    }

    pub fn claim_child_title_generation(&self, cid: &str) -> bool {
        self.child_title_claimed.lock().insert(cid.to_owned())
    }

    fn update_call_io(&self, call_ref: &str, update: impl FnOnce(&mut CachedToolCallIo)) {
        if call_ref.is_empty() {
            return;
        }
        let mut cache = self.call_io_cache.lock();
        if !cache.contains_key(call_ref) && cache.len() >= MAX_CACHED_TOOL_CALL_IO {
            cache.shift_remove_index(0);
        }
        update(cache.entry(call_ref.to_owned()).or_default());
        while cache.len() > MAX_CACHED_TOOL_CALL_IO {
            let Some(evict_idx) = cache.keys().position(|k| k != call_ref) else {
                break;
            };
            cache.shift_remove_index(evict_idx);
        }
        if cache.len() > MIN_RETAINED_TOOL_CALL_IO {
            let mut total_bytes: usize = cache
                .values()
                .fold(0usize, |acc, io| acc.saturating_add(estimate_call_io_bytes(io)));
            while cache.len() > MIN_RETAINED_TOOL_CALL_IO
                && total_bytes > MAX_CACHED_TOOL_CALL_IO_BYTES
            {
                let Some(evict_idx) = cache.keys().position(|k| k != call_ref) else {
                    break;
                };
                if let Some((_, removed)) = cache.shift_remove_index(evict_idx) {
                    total_bytes = total_bytes.saturating_sub(estimate_call_io_bytes(&removed));
                } else {
                    break;
                }
            }
        }
    }

    pub fn record_call_input(&self, call_ref: &str, raw_input: Value) {
        self.update_call_io(call_ref, |io| io.raw_input = Some(raw_input));
    }

    pub fn record_call_output(&self, call_ref: &str, raw_output: Option<Value>) {
        if raw_output.is_some() {
            self.update_call_io(call_ref, |io| io.raw_output = raw_output);
        }
    }

    // Solaris 1.3 projects a registered tool's error via Display (code only).
    // Retain the host details for the matching watch event before returning Err.
    fn track_execution(
        self: &Arc<Self>,
        call_ref: String,
        execution: impl Future<Output = solaris_agent::Result<Value>> + Send + 'static,
    ) -> solaris_agent::BoxFuture<solaris_agent::Result<Value>> {
        let gate = Arc::clone(self);
        Box::pin(async move {
            execution.await.inspect_err(|err| {
                gate.update_call_io(&call_ref, |io| io.error = Some(err.clone()));
            })
        })
    }

    pub fn get_call_io(&self, call_ref: &str) -> CachedToolCallIo {
        self.call_io_cache
            .lock()
            .get(call_ref)
            .cloned()
            .unwrap_or_default()
    }

    /// Take and release only `raw_output` for `call_ref` after terminal UI projection,
    /// retaining `raw_input` (used later by `read_artifact` source-label resolution) and
    /// `error` (used later by live transcript replay). Removes the map entry once empty.
    pub fn take_call_output(&self, call_ref: &str) -> Option<Value> {
        if call_ref.is_empty() {
            return None;
        }
        let mut cache = self.call_io_cache.lock();
        let entry = cache.get_mut(call_ref)?;
        let out = entry.raw_output.take();
        if entry.raw_input.is_none() && entry.error.is_none() {
            cache.shift_remove(call_ref);
        }
        out
    }

    /// Pop and return the complete cached I/O entry for `call_ref`, evicting it immediately.
    pub fn take_call_io(&self, call_ref: &str) -> CachedToolCallIo {
        if call_ref.is_empty() {
            return CachedToolCallIo::default();
        }
        self.call_io_cache
            .lock()
            .shift_remove(call_ref)
            .unwrap_or_default()
    }

    /// Record bounded upstream wire diagnostics strictly scoped by `(conversation_id, request_ref)`
    /// and, ONLY when `turn_id` is supplied (`ModelErrorPurpose::Turn`), by `(conversation_id, turn_id)`
    /// so non-turn probes/compactions and prior recovered turns can never leak stale `request_id`s.
    pub fn record_model_error_diag(
        &self,
        conversation_id: &str,
        turn_id: Option<&str>,
        request_ref: &str,
        diag: CachedModelErrorDiag,
    ) {
        if diag.request_id.is_none() && diag.http_status.is_none() {
            return;
        }
        if !conversation_id.is_empty()
            && let Some(tid) = turn_id.filter(|s| !s.is_empty())
        {
            let tkey = (conversation_id.to_owned(), tid.to_owned());
            let mut tmap = self.turn_error_diags.lock();
            if !tmap.contains_key(&tkey) && tmap.len() >= MAX_CACHED_MODEL_ERROR_DIAGS {
                tmap.shift_remove_index(0);
            }
            tmap.insert(tkey, diag.clone());
        }
        if request_ref.is_empty() {
            return;
        }
        let key = (conversation_id.to_owned(), request_ref.to_owned());
        let mut map = self.model_error_diags.lock();
        if !map.contains_key(&key) && map.len() >= MAX_CACHED_MODEL_ERROR_DIAGS {
            map.shift_remove_index(0);
        }
        map.insert(key, diag);
    }

    pub fn get_request_error_diag(
        &self,
        conversation_id: &str,
        request_ref: &str,
    ) -> Option<CachedModelErrorDiag> {
        if conversation_id.is_empty() || request_ref.is_empty() {
            return None;
        }
        self.model_error_diags
            .lock()
            .get(&(conversation_id.to_owned(), request_ref.to_owned()))
            .cloned()
    }

    pub fn take_turn_error_diag(
        &self,
        conversation_id: &str,
        turn_id: &str,
    ) -> Option<CachedModelErrorDiag> {
        if conversation_id.is_empty() || turn_id.is_empty() {
            return None;
        }
        self.turn_error_diags
            .lock()
            .shift_remove(&(conversation_id.to_owned(), turn_id.to_owned()))
    }

    pub fn clear_turn_error_diag(&self, conversation_id: &str, turn_id: &str) {
        if conversation_id.is_empty() || turn_id.is_empty() {
            return;
        }
        self.turn_error_diags
            .lock()
            .shift_remove(&(conversation_id.to_owned(), turn_id.to_owned()));
    }

    pub fn bind_session(&self, session: &Arc<Session>) {
        *self.session_weak.write() = Arc::downgrade(session);
    }

    pub fn bind_steer_context(
        &self,
        draft_queue: &Arc<RwLock<crate::queue::DraftQueue>>,
        event_tx: RuntimeEventSender,
    ) {
        *self.draft_queue_weak.write() = Arc::downgrade(draft_queue);
        *self.session_event_tx.write() = Some(event_tx);
    }

    pub fn mark_step_boundary_drained(&self, call_ref: &str) {
        if call_ref.is_empty() {
            return;
        }
        let mut q = self.steered_tool_calls.lock();
        if q.len() >= MAX_CACHED_TOOL_CALL_IO {
            q.pop_front();
        }
        q.push_back(call_ref.to_owned());
    }

    pub fn consume_step_boundary_drained(&self, call_ref: &str) -> bool {
        if call_ref.is_empty() {
            return false;
        }
        let mut q = self.steered_tool_calls.lock();
        if let Some(pos) = q.iter().position(|r| r == call_ref) {
            q.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn bump_permission_mode_epoch(&self) -> u64 {
        self.permission_mode_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1
    }

    /// Record concrete root-conversation tool activity for Goal stall detection.
    pub fn note_root_activity(&self) {
        self.root_tool_activity_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Snapshot current root activity as the baseline when a Goal starts or resumes.
    pub fn reset_goal_progress_baseline(&self) {
        let cur = self
            .root_tool_activity_seq
            .load(std::sync::atomic::Ordering::Relaxed);
        self.last_seen_goal_activity_seq
            .store(cur, std::sync::atomic::Ordering::Relaxed);
    }

    /// Return `true` iff concrete root-conversation tool activity occurred since the last check,
    /// advancing the baseline atomically.
    pub fn consume_goal_progress(&self) -> bool {
        let cur = self
            .root_tool_activity_seq
            .load(std::sync::atomic::Ordering::Relaxed);
        let prev = self
            .last_seen_goal_activity_seq
            .swap(cur, std::sync::atomic::Ordering::Relaxed);
        cur > prev
    }

    pub fn set_goal_verify_completion(&self, enabled: bool) {
        self.goal_verify_completion
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn goal_verify_completion_enabled(&self) -> bool {
        self.goal_verify_completion
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_combine_queued_prompts(&self, enabled: bool) {
        self.combine_queued_prompts
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn combine_queued_prompts_enabled(&self) -> bool {
        self.combine_queued_prompts
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

pub struct BuiltSessionToolset {
    pub agent: Agent,
    pub terminal_backend: Arc<dyn TerminalBackend>,
    pub notification_handle: ToolNotificationHandle,
    pub resources_persistence: Arc<ResourcesPersistence>,
    pub registered_tools: Vec<ToolDefinition>,
    pub all_tool_names: Vec<String>,
    pub read_only_tool_names: Vec<String>,
    pub serial_tool_names: Vec<String>,
    pub notification_rx: tokio::sync::mpsc::UnboundedReceiver<AcknowledgedToolNotification>,
}

fn hashline_file_tool_configs(
    params: &tools::implementations::grow_build_hashline::HashlineSchemeParams,
) -> Vec<ToolConfig> {
    let params_map = serde_json::to_value(params)
        .ok()
        .and_then(|v| v.as_object().cloned());
    [
        "GrowHashline:hashline_read",
        "GrowHashline:hashline_edit",
        "GrowHashline:hashline_grep",
    ]
    .into_iter()
    .map(|id| {
        let mut cfg = ToolConfig::from_id(id);
        cfg.params = params_map.clone();
        cfg
    })
    .collect()
}

/// Build the local coding `Agent` + `ToolBridge` and wrap static core built-in tools
/// (`group = "default"`) into Solaris `ToolDefinition`s.
///
/// Architectural boundary (audited 2026-12-29): we intentionally construct the local
/// `ToolBridge` via `agent::AgentBuilder` instead of calling `ToolBridge::finalize_builder`
/// directly here. `AgentBuilder::build()` is the single authority for preset toolset
/// assembly, conditional `WebFetchTool`/`LspTool`/`WriteTool`/`PlanControlTool` injection,
/// `web_fetch` parameter merging, `gate_background_bash_without_lifecycle`, provider tool-name
/// filtering, and worktree git-root `.gitignore` seeding; bypassing it would duplicate that
/// registration logic across `agent` and `grow-runtime`.
///
/// Dynamic MCP tools are registered separately per-server via [`build_mcp_tool_group_update`]
/// and `AgentServer::update_surface` under Solaris v0.8.0 `ToolPoolConfig::dynamic`.
#[allow(clippy::too_many_arguments)]
pub async fn build_session_toolset(
    cwd: &Path,
    volume_dir: &Path,
    session_id: &str,
    cfg: &RuntimeConfig,
    project_trusted: bool,
    context_window_tokens: Option<u64>,
    hooks: Arc<RuntimeHooks>,
    gate: Arc<LiveToolGateState>,
) -> anyhow::Result<BuiltSessionToolset> {
    let (notif_handle, notification_rx) = ToolNotificationHandle::acknowledged_channel();
    let terminal: Arc<dyn TerminalBackend> = Arc::new(LocalTerminalBackend::new());
    let _ = std::fs::create_dir_all(volume_dir);
    let resources_persistence = Arc::new(
        ResourcesPersistence::local(volume_dir.join("resources.json"))
            .unwrap_or_else(|_| ResourcesPersistence::noop()),
    );

    let mut base_def = match cfg.file_toolset {
        FileToolsetMode::Standard => AgentDefinition::default_grow_build(),
        FileToolsetMode::Concise => AgentDefinition::grow_build_concise(),
        FileToolsetMode::Hashline => {
            let mut def = AgentDefinition::default_grow_build();
            def.override_file_tools(hashline_file_tool_configs(&cfg.hashline_params));
            def
        }
    };
    // Runtime natively provides `load_skill`, `search_skills`, `recall_context`, `search_tools`,
    // direct `mcp__<server>__<tool>` groups, `task_board`, `ask_user`, and `conversation_*`.
    // Built-in presets from `agent` emit only wired v3 native tools + `kill_task` directly.
    base_def.discover_skills = false;

    let mut builder = AgentBuilder::new(cwd.to_path_buf(), Arc::clone(&terminal), notif_handle.clone())
        .from_definition(base_def)
        .with_owner_session_id(session_id.to_owned())
        .with_resources_persistence(Arc::clone(&resources_persistence))
        .with_write_file_enabled(true)
        .with_subagents_enabled(false);

    if let Some(tokens) = context_window_tokens {
        builder = builder.with_context_window(tokens);
    }

    if cfg.web_fetch_enabled {
        let mut wf = WebFetchConfig::Enabled {
            params: cfg.web_fetch_params.clone(),
        };
        if let Some(tokens) = context_window_tokens {
            wf = wf.with_context_window_tokens(tokens);
        }
        builder = builder.with_web_fetch_config(wf);
    }

    if cfg.lsp_enabled {
        let sourced = load_servers_sourced(cwd, true);
        let servers = filter_project_lsp_when_untrusted(sourced, project_trusted);
        if !servers.is_empty() {
            let mgr = Arc::new(tokio::sync::Mutex::new(LspManager::new(
                servers,
                cwd.to_path_buf(),
                true,
                notif_handle.clone(),
            )));
            let adapter = LspBackendAdapter::new(mgr);
            builder = builder.with_lsp(Arc::new(adapter));
        }
    }

    let agent = builder
        .build()
        .await
        .map_err(|e| anyhow::anyhow!("failed to build local coding agent: {e}"))?;

    let reserved: HashSet<&str> = RESERVED_TOOL_NAMES.iter().copied().collect();
    let bridge = Arc::clone(agent.tool_bridge());
    let native_defs = agent.tool_definitions().await;

    let mut registered_tools = Vec::new();
    let mut all_tool_names = Vec::new();
    let mut read_only_tool_names = Vec::new();
    let mut serial_tool_names = Vec::new();

    for def in native_defs {
        let name = def.function.name.clone();
        if reserved.contains(name.as_str()) {
            continue;
        }
        let is_mutating = is_mutating_file_or_state_tool(&name);
        if is_mutating {
            serial_tool_names.push(name.clone());
        }
        if crate::permission::is_intrinsically_read_only_tool(&name) {
            read_only_tool_names.push(name.clone());
        }
        all_tool_names.push(name.clone());

        let description = def.function.description.unwrap_or_default();
        let mut parameters = if def.function.parameters.is_object() {
            def.function.parameters
        } else {
            json!({"type": "object", "properties": {}})
        };
        normalize_schema_const_to_enum(&mut parameters);

        let tool_def = wrap_native_tool(
            name,
            description,
            parameters,
            cwd.to_path_buf(),
            Arc::clone(&bridge),
            Arc::clone(&hooks),
            Arc::clone(&gate),
        )?;
        registered_tools.push(tool_def);
    }

    // Register root-only host tool `worktree_land` (never included in subagent profiles).
    let worktree_land_def = build_worktree_land_tool(cwd.to_path_buf(), Arc::clone(&gate))?;
    let wt_name = crate::presets::WORKTREE_LAND_TOOL_NAME.to_owned();
    all_tool_names.push(wt_name.clone());
    serial_tool_names.push(wt_name);
    registered_tools.push(worktree_land_def);

    Ok(BuiltSessionToolset {
        agent,
        terminal_backend: terminal,
        notification_handle: notif_handle,
        resources_persistence,
        registered_tools,
        all_tool_names,
        read_only_tool_names,
        serial_tool_names,
        notification_rx,
    })
}

/// Build a Solaris v0.8.0 [`ToolGroupUpdate`] for a single MCP server (`mcp:<server>`).
///
/// - Disk-level server enablement maps to `ToolGroupUpdate::with_enabled(disk_enabled)` so
///   disabled servers stay in standby (`DisabledByServer`) and can be enabled per-session via
///   Solaris `OverrideScope::Session`.
/// - Disk-level per-tool disables (`[mcp.disabled_tools]`) omit a tool unless explicitly
///   overridden to `TriStateOverride::Enabled` in `overlay`.
#[allow(clippy::too_many_arguments)]
pub fn build_mcp_tool_group_update(
    server_name: &str,
    descriptors: &[McpToolDescriptor],
    disk_enabled: bool,
    disk_disabled_tools: &[String],
    overlay: &crate::live_config::SessionOverlay,
    pool: &McpPool,
    root_cwd: &Path,
    hooks: &Arc<RuntimeHooks>,
    gate: &Arc<LiveToolGateState>,
    core_tool_names: &HashSet<String>,
) -> ToolGroupUpdate {
    let reserved: HashSet<&str> = RESERVED_TOOL_NAMES.iter().copied().collect();
    let group_id = crate::live_config::mcp_tool_group_id(server_name);
    let mut seen_names = HashSet::new();
    let mut wrapped = Vec::with_capacity(descriptors.len());

    for desc in descriptors {
        let canonical_name =
            crate::live_config::canonical_mcp_tool_name(&desc.server_name, &desc.tool_name);
        if reserved.contains(canonical_name.as_str())
            || core_tool_names.contains(&canonical_name)
            || !seen_names.insert(canonical_name.clone())
        {
            continue;
        }
        let disk_tool_disabled = disk_disabled_tools.iter().any(|t| {
            t == &desc.tool_name || t == &desc.qualified_name || t == &canonical_name
        });
        let session_tool_override = overlay
            .mcp_tools
            .get(&(desc.server_name.clone(), desc.tool_name.clone()))
            .copied();
        if disk_tool_disabled
            && session_tool_override != Some(crate::live_config::TriStateOverride::Enabled)
        {
            continue;
        }
        if let Ok(td) = wrap_mcp_tool(
            desc.clone(),
            canonical_name,
            group_id.clone(),
            pool.clone(),
            root_cwd.to_path_buf(),
            Arc::clone(hooks),
            Arc::clone(gate),
        ) {
            wrapped.push(td);
        }
    }

    ToolGroupUpdate::new(wrapped)
        .with_kind("mcp")
        .with_delivery(ToolDelivery::Deferred)
        .with_enabled(disk_enabled)
}

/// Build the initial map of dynamic Solaris `tool_groups` from whatever MCP servers are already
/// connected in `mcp_pool` right now (zero blocking wait!).
#[allow(clippy::too_many_arguments)]
pub fn build_initial_mcp_tool_groups(
    cfg: &RuntimeConfig,
    overlay: &crate::live_config::SessionOverlay,
    pool: &McpPool,
    root_cwd: &Path,
    hooks: &Arc<RuntimeHooks>,
    gate: &Arc<LiveToolGateState>,
    core_tool_names: &HashSet<String>,
) -> BTreeMap<String, ToolGroupUpdate> {
    let mut groups = BTreeMap::new();
    let live_snaps = pool.list_servers_now();
    for (server_name, server_cfg) in &cfg.mcp_servers {
        let tools = live_snaps
            .iter()
            .find(|s| &s.name == server_name)
            .filter(|s| matches!(s.status, mcp::McpServerStatus::Ready { .. }))
            .map(|s| s.tools.as_slice())
            .unwrap_or(&[]);
        if tools.is_empty() {
            continue;
        }
        let disabled_tools = cfg
            .mcp_disabled_tools
            .get(server_name)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let gid = crate::live_config::mcp_tool_group_id(server_name);
        let upd = build_mcp_tool_group_update(
            server_name,
            tools,
            server_cfg.enabled,
            disabled_tools,
            overlay,
            pool,
            root_cwd,
            hooks,
            gate,
            core_tool_names,
        );
        groups.insert(gid, upd);
    }
    groups
}

/// Recursively rewrite JSON Schema Draft-6/7 `"const": X` keywords into universal `"enum": [X]`
/// in-place with zero locking and zero tree cloning.
fn normalize_schema_const_to_enum(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            if let Some(const_val) = map.remove("const") {
                map.entry("enum".to_owned())
                    .or_insert_with(|| Value::Array(vec![const_val]));
            }
            for v in map.values_mut() {
                normalize_schema_const_to_enum(v);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_schema_const_to_enum(item);
            }
        }
        _ => {}
    }
}

fn is_mutating_file_or_state_tool(name: &str) -> bool {
    matches!(
        name,
        "write"
            | "write_file"
            | "search_replace"
            | "hashline_edit"
            | "edit_file"
            | "apply_patch"
            | "plan_control"
            | "update_goal"
    )
}

#[allow(clippy::too_many_arguments)]
fn wrap_native_tool(
    name: String,
    description: String,
    parameters: Value,
    root_cwd: PathBuf,
    bridge: Arc<tools::bridge::ToolBridge>,
    hooks: Arc<RuntimeHooks>,
    gate: Arc<LiveToolGateState>,
) -> anyhow::Result<ToolDefinition> {
    let exec_name = name.clone();
    let exec_bridge = Arc::clone(&bridge);
    let exec_hooks = Arc::clone(&hooks);
    let exec_gate = Arc::clone(&gate);
    let exec_cwd = root_cwd.clone();

    let execute = Arc::new(move |args: Value, ctx: ToolContext| {
        let tool_name = exec_name.clone();
        let bridge = Arc::clone(&exec_bridge);
        let hooks = Arc::clone(&exec_hooks);
        let gate = Arc::clone(&exec_gate);
        let base_cwd = exec_cwd.clone();

        exec_gate.track_execution(ctx.call_ref.clone(), async move {
            let started = Instant::now();
            if ctx.conversation_id == "main" {
                gate.note_root_activity();
            }
            gate.call_conversations
                .write()
                .insert(ctx.call_id.clone(), ctx.conversation_id.clone());
            if let Some(ref progress_fn) = ctx.report_progress {
                gate.progress_sinks
                    .write()
                    .insert(ctx.call_id.clone(), Arc::clone(progress_fn));
            }

            let effective_cwd = ctx
                .conversation_metadata
                .as_ref()
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| base_cwd.clone());
            let scoped_args = scope_tool_args_to_cwd(&tool_name, args, &base_cwd, &effective_cwd);

            // Hard Worktree Escape Fence: isolated worktree subagents (`effective_cwd != base_cwd`)
            // can NEVER write outside their assigned worktree via built-in file-edit tools.
            if is_file_edit_tool(&tool_name)
                && effective_cwd != base_cwd
                && let Err(escape_msg) =
                    check_worktree_write_fence(&tool_name, &scoped_args, &effective_cwd)
            {
                gate.progress_sinks.write().remove(&ctx.call_id);
                gate.call_conversations.write().remove(&ctx.call_id);
                return Err(solaris_agent::Error::new("worktree-escape-denied", 403)
                    .with_details(json!({ "tool": tool_name, "message": escape_msg })));
            }

            // Defense-in-depth Host Protected-Path enforcement & transactional config.toml validation.
            let mut config_toml_tx: Option<(PathBuf, Option<(Vec<u8>, Option<u32>)>)> = None;
            if is_file_edit_tool(&tool_name) {
                let grow_home = config::grow_home();
                match evaluate_protected_edit_targets(
                    &tool_name,
                    &scoped_args,
                    &grow_home,
                    &effective_cwd,
                ) {
                    ProtectedPathDisposition::HardDeny { reason, .. } => {
                        gate.progress_sinks.write().remove(&ctx.call_id);
                        gate.call_conversations.write().remove(&ctx.call_id);
                        return Err(solaris_agent::Error::new("protected-path-denied", 403)
                            .with_details(json!({ "tool": tool_name, "message": reason })));
                    }
                    ProtectedPathDisposition::RequireDiffApproval {
                        path,
                        is_config_toml: true,
                        ..
                    } => {
                        let snapshot = match std::fs::read(&path) {
                            Ok(bytes) => {
                                #[cfg(unix)]
                                let mode = {
                                    use std::os::unix::fs::PermissionsExt as _;
                                    std::fs::metadata(&path)
                                        .ok()
                                        .map(|m| m.permissions().mode() & 0o777)
                                };
                                #[cfg(not(unix))]
                                let mode = None;
                                Some((bytes, mode))
                            }
                            Err(_) => None,
                        };
                        config_toml_tx = Some((path, snapshot));
                    }
                    _ => {}
                }
            }

            let cwd_override = (effective_cwd != base_cwd).then(|| effective_cwd.clone());
            gate.record_call_input(&ctx.call_ref, scoped_args.clone());
            let call_res = bridge
                .call_in_cwd(&tool_name, scoped_args.clone(), &ctx.call_id, cwd_override)
                .await;
            gate.progress_sinks.write().remove(&ctx.call_id);
            gate.call_conversations.write().remove(&ctx.call_id);

            // Validate TOML syntax & enforce locked durable atomic persistence on approved
            // `$GROW_HOME/config.toml` edits (rolling back atomically on syntax error).
            if let Some((cfg_path, prior_snapshot)) = config_toml_tx
                && call_res.is_ok()
                && let Err(validation_err) =
                    finalize_approved_config_toml_edit(&cfg_path, prior_snapshot)
            {
                return Err(solaris_agent::Error::new("invalid-config-toml", 400)
                    .with_details(json!({ "tool": tool_name, "message": validation_err })));
            }

            let outcome = match call_res {
                Ok(run_res) => {
                    gate.record_call_output(
                        &ctx.call_ref,
                        project_tool_output_for_cache(&run_res.output),
                    );

                    let images = extract_multimodal_images(&run_res.output);
                    let result_json = json!({
                        "promptText": run_res.prompt_text,
                        "images": images,
                    });
                    hooks
                        .notify_post_tool_use(
                            &ctx.session_id,
                            &tool_name,
                            &ctx.call_id,
                            &scoped_args,
                            &result_json,
                            started.elapsed().as_millis() as u64,
                            Some(&effective_cwd),
                        )
                        .await;
                    Ok(result_json)
                }
                Err(err) => Err(solaris_agent::Error::new("tool-execution-failed", 500)
                    .with_details(json!({ "tool": tool_name, "message": err.to_string() }))),
            };
            if ctx.conversation_id == "main"
                && !*ctx.cancel.borrow()
                && crate::controller::drain_next_ready_draft_as_steer_from_gate(
                    &gate,
                    &ctx.turn_id,
                    &ctx.call_ref,
                )
                .await
            {
                gate.mark_step_boundary_drained(&ctx.call_ref);
            }
            outcome
        })
    });

    let approval_name = name.clone();
    let approval_hooks = Arc::clone(&hooks);
    let approval_gate = Arc::clone(&gate);
    let approval_cwd = root_cwd;
    let approval_fn = Arc::new(move |args: Value, eval_ctx: ApprovalEvaluationContext| {
        let tool_name = approval_name.clone();
        let hooks = Arc::clone(&approval_hooks);
        let gate = Arc::clone(&approval_gate);
        let fallback_cwd = approval_cwd.clone();
        Box::pin(async move {
            let effective_cwd = eval_ctx
                .conversation_metadata
                .as_ref()
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or(fallback_cwd);
            evaluate_dynamic_approval(
                &tool_name,
                &args,
                &eval_ctx,
                &effective_cwd,
                false,
                &hooks,
                &gate,
            )
            .await
        }) as solaris_agent::BoxFuture<ApprovalDecision>
    });

    let mut opts = ToolOptions::new(name, description, parameters, execute);
    // CRITICAL: Ordinary tools do NOT set `ToolBackground` — Solaris's Layer 2 Async ReAct
    // (`ConcurrentPool` + `Coalescing` + `steer` + `deferredResults`) schedules them natively!
    opts.background = None;
    opts.approval_policy = Some(ApprovalPolicy::Dynamic(approval_fn));
    opts.to_model = Some(Arc::new(|val: &Value| {
        val.get("promptText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }));
    opts.to_model_parts = Some(Arc::new(|val: &Value| build_model_parts_from_tool_val(val)));

    define_tool(opts).map_err(|e| anyhow::anyhow!("define_tool failed: {e}"))
}

fn wrap_mcp_tool(
    desc: McpToolDescriptor,
    canonical_name: String,
    group_id: String,
    pool: McpPool,
    root_cwd: PathBuf,
    hooks: Arc<RuntimeHooks>,
    gate: Arc<LiveToolGateState>,
) -> anyhow::Result<ToolDefinition> {
    let qualified = canonical_name;
    let server_name = desc.server_name.clone();
    let raw_tool_name = desc.tool_name.clone();
    let read_only_hint = desc.read_only_hint;

    let exec_qualified = qualified.clone();
    let exec_hooks = Arc::clone(&hooks);
    let exec_gate = Arc::clone(&gate);
    let exec_root_cwd = root_cwd.clone();
    let execute = Arc::new(move |args: Value, ctx: ToolContext| {
        let pool = pool.clone();
        let server = server_name.clone();
        let tool = raw_tool_name.clone();
        let qname = exec_qualified.clone();
        let hooks = Arc::clone(&exec_hooks);
        let gate = Arc::clone(&exec_gate);
        let root_cwd = exec_root_cwd.clone();
        exec_gate.track_execution(ctx.call_ref.clone(), async move {
            let started = Instant::now();
            gate.record_call_input(&ctx.call_ref, args.clone());
            if ctx.conversation_id == "main" {
                gate.note_root_activity();
            }
            let mut cancel = ctx.cancel.clone();
            if *cancel.borrow() {
                return Err(solaris_agent::Error::new("cancelled", 499)
                    .with_details(json!({ "tool": qname, "message": "MCP tool call cancelled" })));
            }
            let map = args.as_object().cloned().unwrap_or_default();
            let call_res = tokio::select! {
                res = pool.call_tool(&server, &tool, map) => res,
                _ = async {
                    while !*cancel.borrow() {
                        if cancel.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                } => {
                    return Err(solaris_agent::Error::new("cancelled", 499)
                        .with_details(json!({ "tool": qname, "message": "MCP tool call cancelled" })));
                }
            };
            let outcome = match call_res {
                Ok(mcp_out) => {
                    let cached_val = project_mcp_output_for_cache(&mcp_out);
                    let images: Vec<Value> = mcp_out
                        .images
                        .into_iter()
                        .map(|img| {
                            json!({
                                "mediaType": img.media_type,
                                "data": img.data_base64,
                            })
                        })
                        .collect();
                    let val = json!({
                        "promptText": mcp_out.content_text,
                        "images": images,
                        "isError": mcp_out.is_error,
                    });
                    gate.record_call_output(&ctx.call_ref, Some(cached_val));
                    let eff_cwd = ctx
                        .conversation_metadata
                        .as_ref()
                        .and_then(|m| m.get("cwd"))
                        .and_then(Value::as_str)
                        .map(PathBuf::from)
                        .unwrap_or(root_cwd);
                    hooks
                        .notify_post_tool_use(
                            &ctx.session_id,
                            &qname,
                            &ctx.call_id,
                            &args,
                            &val,
                            started.elapsed().as_millis() as u64,
                            Some(&eff_cwd),
                        )
                        .await;
                    if mcp_out.is_error {
                        Err(solaris_agent::Error::new("mcp-tool-error", 500)
                            .with_details(json!({ "tool": qname, "message": mcp_out.content_text })))
                    } else {
                        Ok(val)
                    }
                }
                Err(err) => Err(solaris_agent::Error::new("mcp-call-failed", 500)
                    .with_details(json!({ "tool": qname, "message": err.to_string() }))),
            };
            if ctx.conversation_id == "main"
                && !*ctx.cancel.borrow()
                && crate::controller::drain_next_ready_draft_as_steer_from_gate(
                    &gate,
                    &ctx.turn_id,
                    &ctx.call_ref,
                )
                .await
            {
                gate.mark_step_boundary_drained(&ctx.call_ref);
            }
            outcome
        })
    });

    let approval_name = qualified.clone();
    let approval_root_cwd = root_cwd;
    let approval_fn = Arc::new(move |args: Value, eval_ctx: ApprovalEvaluationContext| {
        let qname = approval_name.clone();
        let hooks = Arc::clone(&hooks);
        let gate = Arc::clone(&gate);
        let root_cwd = approval_root_cwd.clone();
        Box::pin(async move {
            let eff_cwd = eval_ctx
                .conversation_metadata
                .as_ref()
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or(root_cwd);
            evaluate_dynamic_approval(
                &qname,
                &args,
                &eval_ctx,
                &eff_cwd,
                read_only_hint,
                &hooks,
                &gate,
            )
            .await
        }) as solaris_agent::BoxFuture<ApprovalDecision>
    });

    let mut schema = desc.input_schema;
    normalize_schema_const_to_enum(&mut schema);
    let mut opts = ToolOptions::new(qualified, desc.description, schema, execute)
        .with_kind("mcp")
        .with_group(group_id)
        .with_delivery(ToolDelivery::Deferred);
    opts.background = None;
    opts.approval_policy = Some(ApprovalPolicy::Dynamic(approval_fn));
    opts.to_model = Some(Arc::new(|val: &Value| {
        val.get("promptText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }));
    opts.to_model_parts = Some(Arc::new(|val: &Value| build_model_parts_from_tool_val(val)));

    define_tool(opts).map_err(|e| anyhow::anyhow!("define_tool (MCP) failed: {e}"))
}

fn build_model_parts_from_tool_val(val: &Value) -> Vec<ContentPart> {
    let mut parts = Vec::new();
    if let Some(txt) = val.get("promptText").and_then(Value::as_str)
        && !txt.is_empty()
    {
        parts.push(ContentPart::text(txt));
    }
    if let Some(imgs) = val.get("images").and_then(Value::as_array) {
        for img in imgs {
            if let (Some(mime), Some(data)) = (
                img.get("mediaType").and_then(Value::as_str),
                img.get("data").and_then(Value::as_str),
            ) && !data.is_empty()
            {
                parts.push(ContentPart::image(mime, data));
            }
        }
    }
    if parts.is_empty() {
        parts.push(ContentPart::text(""));
    }
    parts
}

/// Serialize a native [`ToolOutput`] for `LiveToolGateState::call_io_cache` without copying
/// or retaining multi-MB Base64 image blobs, while keeping `ToolOutput` 100% deserializable
/// for Pager UI projections (e.g. `ReadFileOutput::ImageContent(_)` and `FileContent`).
fn project_tool_output_for_cache(output: &ToolOutput) -> Option<Value> {
    match output {
        ToolOutput::ReadFile(ReadFileOutput::ImageContent(img)) => {
            let redacted = ToolOutput::ReadFile(ReadFileOutput::ImageContent(
                tools::types::output::ImageContent {
                    data: String::new(),
                    mime_type: img.mime_type.clone(),
                    annotations: img.annotations.clone(),
                    uri: img.uri.clone(),
                    meta: img.meta.clone(),
                },
            ));
            serde_json::to_value(&redacted).ok()
        }
        ToolOutput::ReadFile(ReadFileOutput::FileContent(fc))
            if !fc.extracted_images.is_empty() =>
        {
            let redacted = ToolOutput::ReadFile(ReadFileOutput::FileContent(
                tools::types::output::FileContent {
                    content: fc.content.clone(),
                    absolute_path: fc.absolute_path.clone(),
                    offset: fc.offset,
                    limit: fc.limit,
                    raw_output: fc.raw_output.clone(),
                    total_lines: fc.total_lines,
                    extracted_images: Vec::new(),
                },
            ));
            serde_json::to_value(&redacted).ok()
        }
        other => serde_json::to_value(other).ok(),
    }
}

/// Project an [`mcp::McpCallResult`] for `LiveToolGateState::call_io_cache`, preserving text,
/// error status, and lightweight image metadata while omitting raw Base64 image payloads
/// (Solaris's returned `val` retains full Base64 for `to_model_parts`).
fn project_mcp_output_for_cache(mcp_out: &mcp::McpCallResult) -> Value {
    let image_summaries: Vec<Value> = mcp_out
        .images
        .iter()
        .map(|img| {
            json!({
                "mediaType": img.media_type,
                "bytes": img.data_base64.len(),
            })
        })
        .collect();
    json!({
        "promptText": mcp_out.content_text,
        "images": image_summaries,
        "isError": mcp_out.is_error,
    })
}

fn extract_multimodal_images(output: &ToolOutput) -> Vec<Value> {
    match output {
        ToolOutput::ReadFile(ReadFileOutput::ImageContent(img)) => vec![json!({
            "mediaType": img.mime_type,
            "data": img.data,
        })],
        ToolOutput::ReadFile(ReadFileOutput::FileContent(fc)) => fc
            .extracted_images
            .iter()
            .map(|img| {
                json!({
                    "mediaType": img.mime_type,
                    "data": img.data,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

async fn evaluate_dynamic_approval(
    tool_name: &str,
    args: &Value,
    eval_ctx: &ApprovalEvaluationContext,
    cwd: &Path,
    mcp_read_only_hint: bool,
    hooks: &RuntimeHooks,
    gate: &LiveToolGateState,
) -> ApprovalDecision {
    let is_subagent = eval_ctx.conversation_id != "main";
    let mode = if is_subagent {
        gate.subagent_permission_mode
            .read()
            .unwrap_or_else(|| *gate.permission_mode.read())
    } else {
        *gate.permission_mode.read()
    };
    let rules = gate.permission_rules.read().clone();
    let subject = extract_permission_subject(tool_name, args);

    // 0. Hard root-only session control boundary: child conversations can NEVER mutate root
    //    Goal, Plan, Scheduler, or Worktree landing state.
    if is_subagent && crate::presets::ROOT_ONLY_CONTROL_TOOLS.contains(&tool_name) {
        return ApprovalDecision::Deny {
            reason: Some(format!(
                "Tool '{tool_name}' is restricted to the root conversation and cannot be invoked by a child subagent"
            )),
        };
    }

    // 1. PreToolUse Hooks run before host permission disposition so deny hooks always fire.
    let hook_res = hooks
        .check_pre_tool_use_in(
            &eval_ctx.session_id,
            tool_name,
            &eval_ctx.call_id,
            args,
            mode.as_str(),
            Some(cwd),
        )
        .await;
    match hook_res.decision {
        HookDecision::Deny { reason, .. } => {
            return ApprovalDecision::Deny {
                reason: Some(reason),
            };
        }
        HookDecision::Allow => {}
    }

    // 1a. Host Protected-Path Gate (NON-BYPASSABLE: runs BEFORE AlwaysApprove, Auto,
    //     allow_all_edits_in_session, and static allow rules).
    if is_file_edit_tool(tool_name) {
        let grow_home = config::grow_home();
        match evaluate_protected_edit_targets(tool_name, args, &grow_home, cwd) {
            ProtectedPathDisposition::HardDeny { reason, .. } => {
                return ApprovalDecision::Deny {
                    reason: Some(reason),
                };
            }
            ProtectedPathDisposition::RequireDiffApproval { path, reason, .. } => {
                let mut meta = build_approval_metadata(tool_name, args, cwd);
                meta["protectedEdit"] = serde_json::to_value(ProtectedEditPermission {
                    path: path.display().to_string(),
                    reason: reason.clone(),
                })
                .unwrap_or(Value::Null);
                return ApprovalDecision::RequireApproval {
                    summary: Some(reason),
                    metadata: Some(meta),
                };
            }
            ProtectedPathDisposition::Normal => {}
        }
    }

    // 1b. Plan lifecycle approval gate: `plan_control(submit|amend)` ALWAYS routes through
    // Solaris's InteractionChannel as `InteractionPrompt::PlanApproval` (even in Auto/Ask mode)
    // so execution stays gated until explicitly approved; `complete`/`cancel` record report & allow.
    if tool_name == "plan_control" {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        match action {
            "submit" | "amend" => {
                let plan_md = args
                    .get("plan")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let is_amendment = action == "amend";
                let hash = blake3::hash(plan_md.as_bytes()).to_hex().to_string();
                let (submission_id, artifact_revision, decision_id) = {
                    let mut slot = gate.retained_plan.write();
                    let next_sub = slot.as_ref().map_or(1, |prev| prev.submission_id + 1);
                    let next_rev = slot.as_ref().map_or(1, |prev| prev.artifact_revision + 1);
                    let dec_id = format!("plan-dec-{next_sub}");
                    *slot = Some(RetainedPlanState {
                        submission_id: next_sub,
                        decision_id: dec_id.clone(),
                        artifact_revision: next_rev,
                        artifact_hash: hash.clone(),
                        call_ref: eval_ctx.call_ref.clone(),
                        plan_content: plan_md.clone(),
                        completion_report: None,
                        approved: None,
                        feedback: None,
                        accepted_decision: None,
                    });
                    (next_sub, next_rev, dec_id)
                };
                return ApprovalDecision::RequireApproval {
                    summary: Some(if is_amendment {
                        "Review and approve amended plan".to_owned()
                    } else {
                        "Review and approve implementation plan".to_owned()
                    }),
                    metadata: Some(json!({
                        "kind": "plan_approval",
                        "planMarkdown": plan_md,
                        "isAmendment": is_amendment,
                        "submissionId": submission_id,
                        "artifactRevision": artifact_revision,
                        "artifactHash": hash,
                        "decisionId": decision_id,
                    })),
                };
            }
            "complete" => {
                if let Some(report) = args.get("report").and_then(Value::as_str)
                    && let Some(ref mut retained) = *gate.retained_plan.write()
                {
                    retained.completion_report = Some(report.to_owned());
                }
                return ApprovalDecision::Allow;
            }
            "cancel" => {
                return ApprovalDecision::Allow;
            }
            _ => {}
        }
    }

    // 1c. First-class runtime control tools (after PreToolUse hooks and static deny rules):
    if matches!(
        tool_name,
        "create_goal"
            | "update_goal"
            | "get_goal"
            | "scheduler_create"
            | "scheduler_list"
            | "scheduler_delete"
    ) {
        if let crate::permission::StaticRuleVerdict::Deny { reason } =
            crate::permission::evaluate_static_rules(&rules, tool_name, subject.as_deref())
        {
            return ApprovalDecision::Deny {
                reason: Some(reason),
            };
        }
        return ApprovalDecision::Allow;
    }

    // 2. Session-scoped "allow all edits" shortcut (after deny rules).
    let disposition = decide_permission_disposition(
        mode,
        &rules,
        tool_name,
        subject.as_deref(),
        mcp_read_only_hint,
    );

    match disposition {
        GateDisposition::AllowImmediately => ApprovalDecision::Allow,
        GateDisposition::DenyImmediately(reason) => ApprovalDecision::Deny {
            reason: Some(reason),
        },
        GateDisposition::RequireUserApproval {
            reason,
            non_bypassable,
        } => {
            if !non_bypassable
                && !is_subagent
                && is_file_edit_tool(tool_name)
                && *gate.allow_all_edits_in_session.read()
            {
                return ApprovalDecision::Allow;
            }
            let mut meta = build_approval_metadata(tool_name, args, cwd);
            if non_bypassable {
                meta["nonBypassable"] = json!(true);
            }
            ApprovalDecision::RequireApproval {
                summary: Some(reason),
                metadata: Some(meta),
            }
        }
        GateDisposition::ConsultAutoClassifier => {
            if !is_subagent
                && is_file_edit_tool(tool_name)
                && *gate.allow_all_edits_in_session.read()
            {
                return ApprovalDecision::Allow;
            }
            let is_ro = mcp_read_only_hint
                || crate::permission::is_intrinsically_read_only_tool(tool_name);
            if is_auto_fast_path_safe(tool_name, args, is_ro) {
                return ApprovalDecision::Allow;
            }
            let Some(session) = gate.session_weak.read().upgrade() else {
                return ApprovalDecision::RequireApproval {
                    summary: Some("Safety classifier unavailable; review required".into()),
                    metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                };
            };
            let Ok(conv) = session.conversation(&eval_ctx.conversation_id) else {
                return ApprovalDecision::RequireApproval {
                    summary: Some("Safety classifier unavailable; review required".into()),
                    metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                };
            };
            let epoch_before = gate
                .permission_mode_epoch
                .load(std::sync::atomic::Ordering::Acquire);
            let classifier_model = gate.classifier_model.read().clone();
            let prompt = build_auto_classifier_prompt(tool_name, args, &cwd.display().to_string());
            match tokio::time::timeout(
                AUTO_CLASSIFIER_TIMEOUT,
                conv.probe(&prompt, classifier_model, None, Some(auto_classifier_schema())),
            )
            .await
            {
                Ok(Ok(res)) => match parse_auto_probe_response(res.as_ref()) {
                    (AutoVerdict::Allow, _) => {
                        let epoch_after = gate
                            .permission_mode_epoch
                            .load(std::sync::atomic::Ordering::Acquire);
                        let current_mode = if is_subagent {
                            gate.subagent_permission_mode
                                .read()
                                .unwrap_or_else(|| *gate.permission_mode.read())
                        } else {
                            *gate.permission_mode.read()
                        };
                        if epoch_after != epoch_before
                            && !matches!(
                                current_mode,
                                PermissionMode::Auto | PermissionMode::AlwaysApprove
                            )
                        {
                            return ApprovalDecision::RequireApproval {
                                summary: Some(
                                    "Permission mode changed during auto classification; review required"
                                        .into(),
                                ),
                                metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                            };
                        }
                        ApprovalDecision::Allow
                    }
                    (AutoVerdict::Block, reason) => ApprovalDecision::RequireApproval {
                        summary: Some(format!(
                            "Auto safety classifier flagged call: {}",
                            reason.unwrap_or_else(|| "requires confirmation".into())
                        )),
                        metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                    },
                    (AutoVerdict::Unavailable, _) => ApprovalDecision::RequireApproval {
                        summary: Some("Auto safety classifier unavailable; review required".into()),
                        metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                    },
                },
                Ok(Err(_)) => ApprovalDecision::RequireApproval {
                    summary: Some("Auto safety probe failed; review required".into()),
                    metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                },
                Err(_) => ApprovalDecision::RequireApproval {
                    summary: Some("Auto safety classifier timed out; review required".into()),
                    metadata: Some(build_approval_metadata(tool_name, args, cwd)),
                },
            }
        }
    }
}

fn is_file_edit_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "write" | "write_file" | "search_replace" | "hashline_edit" | "edit_file" | "apply_patch"
    )
}

/// Enforce a hard worktree path fence whenever an isolated subagent (`effective_cwd != base_cwd`)
/// invokes a built-in file-edit tool: every target path MUST resolve inside `effective_cwd`.
fn check_worktree_write_fence(
    tool_name: &str,
    args: &Value,
    effective_cwd: &Path,
) -> Result<(), String> {
    let canon_eff = crate::permission::resolve_lexical_canonical_path(effective_cwd);
    let targets = crate::permission::extract_all_edit_target_paths(tool_name, args, effective_cwd);
    for target in targets {
        let resolved = crate::permission::resolve_lexical_canonical_path(&target);
        if resolved != canon_eff && !resolved.starts_with(&canon_eff) {
            return Err(format!(
                "Isolated worktree subagent cannot write outside its assigned worktree '{}'; rejected target '{}' (use relative paths inside your worktree)",
                canon_eff.display(),
                resolved.display()
            ));
        }
    }
    Ok(())
}

/// Build the root-only host tool `worktree_land(action: "diff" | "apply" | "discard", conversation_id)`.
///
/// Validates the child conversation's authoritative `metadata.isolatedWorktree == true` and
/// managed worktree path under `$GROW_HOME/state/worktrees/`, applies changes cleanly (preserving the
/// worktree on conflict), and cleans up the child worktree on `apply` success or `discard`.
fn build_worktree_land_tool(
    base_cwd: PathBuf,
    gate: Arc<LiveToolGateState>,
) -> anyhow::Result<ToolDefinition> {
    let name = crate::presets::WORKTREE_LAND_TOOL_NAME.to_owned();
    let description = "Inspect, serially apply, or discard changes from an isolated child subagent Git worktree back into the primary workspace.".to_owned();
    let parameters = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["diff", "apply", "discard"],
                "description": "'diff' inspects changes without mutating main workspace; 'apply' lands tracked + untracked changes into main workspace (preserving worktree on conflict) and removes worktree on success; 'discard' deletes the worktree."
            },
            "conversation_id": {
                "type": "string",
                "description": "Child conversation ID whose isolated Git worktree should be inspected, applied, or discarded."
            }
        },
        "required": ["action", "conversation_id"],
        "additionalProperties": false
    });

    let exec_gate = gate;
    let execute = Arc::new(move |args: Value, ctx: ToolContext| {
        let base_cwd = base_cwd.clone();
        let gate = Arc::clone(&exec_gate);
        exec_gate.track_execution(ctx.call_ref.clone(), async move {
            if ctx.conversation_id == "main" {
                gate.note_root_activity();
            }
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(|| solaris_agent::Error::new("invalid-arguments", 400))?;
            let cid = args
                .get("conversation_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| solaris_agent::Error::new("invalid-arguments", 400))?;

            let session = gate
                .session_weak
                .read()
                .upgrade()
                .ok_or_else(|| solaris_agent::Error::new("session-closed", 503))?;
            let convs = session
                .conversations()
                .list()
                .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?;
            let conv = convs
                .into_iter()
                .find(|c| c["conversationId"].as_str() == Some(cid))
                .ok_or_else(|| {
                    solaris_agent::Error::new("conversation-not-found", 404)
                        .with_details(json!({"conversationId": cid}))
                })?;
            let meta = conv.get("metadata").and_then(Value::as_object);
            let isolated = meta
                .and_then(|m| m.get("isolatedWorktree"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wt_str = meta
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .filter(|_| isolated)
                .ok_or_else(|| {
                    solaris_agent::Error::new("not-isolated-worktree", 400).with_details(json!({
                        "conversationId": cid,
                        "message": "Target child conversation does not own an isolated Git worktree"
                    }))
                })?;
            let wt_path = PathBuf::from(wt_str);
            let grow_home = config::grow_home();
            if !sandbox::is_managed_worktree_checkout(&wt_path, &grow_home) {
                return Err(solaris_agent::Error::new("invalid-worktree-path", 403)
                    .with_details(json!({
                        "conversationId": cid,
                        "path": wt_path.display().to_string(),
                        "message": "Refusing worktree_land outside managed $GROW_HOME/state/worktrees/"
                    })));
            }

            match action {
                "diff" => {
                    let wt = wt_path.clone();
                    let summary = tokio::task::spawn_blocking(move || {
                        crate::worktree::diff_isolated_worktree(&wt)
                    })
                    .await
                    .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?
                    .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?;
                    let prompt_text = if !summary.has_changes {
                        format!("Worktree for '{cid}' has no uncommitted changes.")
                    } else {
                        format!(
                            "Worktree diff for '{cid}':\nStatus:\n{}\n\nStat:\n{}\n\nUntracked: {:?}\n\nDiff:\n{}",
                            summary.status, summary.stat, summary.untracked_files, summary.diff_preview
                        )
                    };
                    Ok(json!({
                        "promptText": prompt_text,
                        "diff": summary,
                    }))
                }
                "apply" => {
                    let wt = wt_path.clone();
                    let target = base_cwd.clone();
                    let report = tokio::task::spawn_blocking(move || {
                        crate::worktree::apply_isolated_worktree(&wt, &target)
                    })
                    .await
                    .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?
                    .map_err(|e| solaris_agent::Error::new("worktree-apply-conflict", 409).with_details(json!({"message": e.to_string()})))?;
                    let prompt_text = format!(
                        "Landed worktree for '{cid}' into workspace (applied_patch={}, copied_untracked={:?}, removed_worktree={}).",
                        report.applied_patch, report.copied_untracked, report.removed_worktree
                    );
                    Ok(json!({
                        "promptText": prompt_text,
                        "report": report,
                    }))
                }
                "discard" => {
                    let wt = wt_path.clone();
                    tokio::task::spawn_blocking(move || {
                        crate::worktree::remove_isolated_worktree(&wt)
                    })
                    .await
                    .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?
                    .map_err(|e| solaris_agent::Error::new("worktree-land-failed", 500).with_details(json!({"message": e.to_string()})))?;
                    Ok(json!({
                        "promptText": format!("Discarded and removed isolated worktree for '{cid}'."),
                    }))
                }
                other => Err(solaris_agent::Error::new("invalid-arguments", 400)
                    .with_details(json!({"message": format!("unsupported worktree_land action '{other}'")})))
            }
        })
    });

    let mut opts = ToolOptions::new(name, description, parameters, execute);
    opts.background = None;
    opts.to_model = Some(Arc::new(|val: &Value| {
        val.get("promptText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }));
    define_tool(opts).map_err(|e| anyhow::anyhow!("define_tool (worktree_land) failed: {e}"))
}

/// Validate an approved agent edit to `$GROW_HOME/config.toml` behind the cross-process
/// config file lock. On TOML syntax error, atomically restores `prior_snapshot` (or removes
/// a newly created invalid file) and returns `Err`. On success, atomically re-persists with
/// `fsync` and mode preservation (`0o600` default for new files).
fn finalize_approved_config_toml_edit(
    cfg_path: &Path,
    prior_snapshot: Option<(Vec<u8>, Option<u32>)>,
) -> Result<(), String> {
    config::fs_atomic::with_config_file_lock(cfg_path, || -> Result<(), String> {
        let new_bytes = std::fs::read(cfg_path)
            .map_err(|e| format!("failed to read updated {}: {e}", cfg_path.display()))?;
        let text = std::str::from_utf8(&new_bytes).map_err(|e| {
            rollback_config_toml(cfg_path, prior_snapshot.as_ref());
            format!(
                "refused non-UTF8 edit to {} ({e}); previous config restored",
                cfg_path.display()
            )
        })?;
        if let Err(parse_err) = toml::from_str::<toml::Value>(text) {
            rollback_config_toml(cfg_path, prior_snapshot.as_ref());
            return Err(format!(
                "refused invalid TOML edit to {} ({parse_err}); previous config restored",
                cfg_path.display()
            ));
        }
        let target_mode = prior_snapshot
            .as_ref()
            .and_then(|(_, mode)| *mode)
            .unwrap_or(0o600);
        config::fs_atomic::write_bytes_atomically(cfg_path, &new_bytes, Some(target_mode))
            .map_err(|e| format!("failed to atomically persist {}: {e}", cfg_path.display()))
    })
    .map_err(|e| format!("failed to lock {}: {e}", cfg_path.display()))?
}

fn rollback_config_toml(cfg_path: &Path, prior_snapshot: Option<&(Vec<u8>, Option<u32>)>) {
    match prior_snapshot {
        Some((bytes, mode)) => {
            let _ = config::fs_atomic::write_bytes_atomically(
                cfg_path,
                bytes,
                Some(mode.unwrap_or(0o600)),
            );
        }
        None => {
            let _ = std::fs::remove_file(cfg_path);
        }
    }
}

/// When a child conversation (e.g. a `coder` subagent assigned an isolated Git worktree by
/// `resolve_spawn_metadata`) runs with `effective_cwd != root_cwd`, rewrite relative path
/// parameters and shell commands so tool execution targets the child's worktree rather than
/// the root `ToolBridge` directory.
fn scope_tool_args_to_cwd(
    tool_name: &str,
    mut args: Value,
    root_cwd: &Path,
    effective_cwd: &Path,
) -> Value {
    if effective_cwd == root_cwd {
        return args;
    }
    let Some(obj) = args.as_object_mut() else {
        return args;
    };
    if matches!(tool_name, "bash" | "run_terminal_cmd" | "run_terminal_command") {
        // `cwd_override` passes `effective_cwd` natively into `TerminalRunRequest::working_directory`,
        // so the subprocess starts directly in `effective_cwd` with matching dynamic sandbox scope.
        return args;
    }
    for key in ["file_path", "path", "target_file", "directory", "target_directory"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.is_empty() && key == "target_directory" {
                obj.insert(
                    key.to_owned(),
                    Value::String(effective_cwd.to_string_lossy().into_owned()),
                );
                continue;
            }
            let p = Path::new(raw);
            if !p.is_absolute() {
                obj.insert(
                    key.to_owned(),
                    Value::String(effective_cwd.join(p).to_string_lossy().into_owned()),
                );
            }
        }
    }
    args
}

fn extract_permission_subject(tool_name: &str, args: &Value) -> Option<String> {
    if matches!(tool_name, "bash" | "run_terminal_cmd" | "run_terminal_command") {
        return args
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    args.get("file_path")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("target_file"))
        .or_else(|| args.get("url"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn extract_target_file_path(args: &Value, cwd: &Path) -> Option<PathBuf> {
    let raw = args
        .get("file_path")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("target_file"))
        .and_then(Value::as_str)?;
    let p = Path::new(raw);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    })
}

fn build_approval_metadata(tool_name: &str, args: &Value, cwd: &Path) -> Value {
    let mut meta = json!({
        "toolName": tool_name,
        "arguments": args,
    });
    if let Some(cmd) = args.get("command").and_then(Value::as_str)
        && let Some(hl) = primary_command_from_script(cmd)
    {
        meta["bashHighlights"] = serde_json::to_value(hl).unwrap_or(Value::Null);
    }
    if is_file_edit_tool(tool_name) {
        if tool_name == "apply_patch" {
            if let Some(patch) = args
                .get("patch")
                .or_else(|| args.get("input"))
                .or_else(|| args.get("diff"))
                .and_then(Value::as_str)
            {
                meta["diffPreview"] = Value::String(patch.to_owned());
            }
        } else if let Some(path) = extract_target_file_path(args, cwd) {
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(content) = args.get("content").and_then(Value::as_str) {
                meta["diffPreview"] =
                    Value::String(build_unified_diff_preview(&path, &before, content));
            } else if let (Some(old_s), Some(new_s)) = (
                args.get("old_string").and_then(Value::as_str),
                args.get("new_string").and_then(Value::as_str),
            ) {
                let after = before.replacen(old_s, new_s, 1);
                meta["diffPreview"] =
                    Value::String(build_unified_diff_preview(&path, &before, &after));
            }
        }
    }
    meta
}

/// Spawn the background pump that bridges `ToolNotification`s (`BashOutputChunk`,
/// `MonitorEvent`, `ScheduledTaskFired`, `TaskCompleted`) into `RuntimeEvent`s and
/// Solaris `Session::post_to_inbox(...)` wakes.
pub fn spawn_tool_notification_pump(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<AcknowledgedToolNotification>,
    session: Arc<Session>,
    terminal: Arc<dyn TerminalBackend>,
    gate: Arc<LiveToolGateState>,
    event_tx: RuntimeEventSender,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(envelope) = rx.recv().await {
            let AcknowledgedToolNotification {
                notification: notif,
                acknowledgement,
            } = envelope;
            match notif {
                ToolNotification::BashOutputChunk(chunk) => {
                    let text = chunk.base.output_lossy();
                    let sink = gate
                        .progress_sinks
                        .read()
                        .get(&chunk.base.tool_call_id)
                        .cloned();
                    if let Some(cb) = sink {
                        // Solaris's `progress_fn` sink emits `WatchEvent(type: "tool_progress")`
                        // keyed by durable `callRef`, so we avoid a duplicate event keyed by
                        // `ctx.call_id`.
                        cb(text);
                    } else {
                        let cid = gate
                            .call_conversations
                            .read()
                            .get(&chunk.base.tool_call_id)
                            .cloned()
                            .unwrap_or_else(|| "main".to_owned());
                        let _ = event_tx.send(RuntimeEvent::ToolProgress {
                            conversation_id: cid,
                            turn_id: String::new(),
                            call_id: chunk.base.tool_call_id,
                            tool_name: "bash".to_owned(),
                            message: text,
                        });
                    }
                }
                ToolNotification::BashExecutionBackgrounded(bg) => {
                    let entry = MonitorTaskEntry {
                        task_id: bg.task_id.clone(),
                        command: bg.base.command,
                        description: bg.monitor_description.clone().or(bg.description),
                        is_monitor: bg.monitor_description.is_some(),
                        output_file: bg.output_file,
                        running: true,
                        exit_code: None,
                        signal: None,
                    };
                    let snapshot = {
                        let mut map = gate.background_tasks.write();
                        map.insert(bg.task_id, entry);
                        map.values().cloned().collect::<Vec<_>>()
                    };
                    let _ = event_tx.send(RuntimeEvent::BackgroundTasksUpdated(snapshot));
                }
                ToolNotification::TaskCompleted(snap) => {
                    struct BgTaskWakePayload {
                        task_id: String,
                        cmd: String,
                        is_monitor: bool,
                        exit_code: Option<i32>,
                        signal: Option<String>,
                        output_file: String,
                    }
                    let mut wake_payload: Option<BgTaskWakePayload> = None;
                    let snapshot = {
                        let mut map = gate.background_tasks.write();
                        let (cmd, is_monitor, output_file) = if let Some(entry) = map.get_mut(&snap.task_id) {
                            entry.running = false;
                            entry.exit_code = snap.exit_code;
                            if snap.signal.is_some() || snap.exit_code.is_some() {
                                entry.signal = snap.signal.clone();
                            }
                            if let Some(display_cmd) = snap.display_command.as_deref()
                                && !display_cmd.is_empty()
                            {
                                entry.command = display_cmd.to_owned();
                            }
                            (
                                entry.command.clone(),
                                entry.is_monitor,
                                entry.output_file.display().to_string(),
                            )
                        } else {
                            let cmd = snap
                                .display_command
                                .clone()
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| snap.command.clone());
                            let is_monitor = matches!(
                                snap.kind,
                                tools::computer::types::TaskKind::Monitor
                            );
                            (cmd, is_monitor, snap.output_file.display().to_string())
                        };
                        if !snap.block_waited && !snap.explicitly_killed {
                            gate.pending_bg_wakes
                                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            wake_payload = Some(BgTaskWakePayload {
                                task_id: snap.task_id.clone(),
                                cmd,
                                is_monitor,
                                exit_code: snap.exit_code,
                                signal: snap.signal.clone(),
                                output_file,
                            });
                        }
                        map.values().cloned().collect::<Vec<_>>()
                    };
                    let _ = event_tx.send(RuntimeEvent::BackgroundTasksUpdated(snapshot));
                    if let Some(BgTaskWakePayload {
                        task_id,
                        cmd,
                        is_monitor,
                        exit_code,
                        signal,
                        output_file,
                    }) = wake_payload
                    {
                        struct PendingWakeGuard<'a>(&'a std::sync::atomic::AtomicUsize);
                        impl Drop for PendingWakeGuard<'_> {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                            }
                        }
                        let _wake_guard = PendingWakeGuard(&gate.pending_bg_wakes);
                        let status_desc = match (exit_code, signal.as_deref()) {
                            (Some(0), None) => "completed with exit code 0".to_owned(),
                            (Some(code), None) => format!("exited with code {code}"),
                            (_, Some(sig)) => format!("terminated by signal {sig}"),
                            (None, None) => "completed".to_owned(),
                        };
                        let (source, message) = if is_monitor {
                            (
                                "monitor",
                                format!(
                                    "Background monitor '{task_id}' (`{cmd}`) {status_desc}. Output log: {output_file}"
                                ),
                            )
                        } else if exit_code.is_some_and(|c| c != 0) || signal.is_some() {
                            (
                                "service",
                                format!(
                                    "Detached background task '{task_id}' (`{cmd}`) {status_desc}. Output log: {output_file}"
                                ),
                            )
                        } else {
                            (
                                "background_task",
                                format!(
                                    "Detached background task '{task_id}' (`{cmd}`) {status_desc}. Output log: {output_file}"
                                ),
                            )
                        };
                        let mut opts = PostToInboxOptions::new(source, message);
                        opts.conversation_id = Some("main".to_owned());
                        opts.data = Some(json!({
                            "taskId": task_id,
                            "exitCode": exit_code,
                            "signal": signal,
                            "outputFile": output_file,
                        }));
                        opts.wake = Some("always".to_owned());
                        let _ = session.post_to_inbox(opts).await;
                    }
                }
                ToolNotification::MonitorEvent(ev) => {
                    let _ = event_tx.send(RuntimeEvent::MonitorEventLogged {
                        task_id: ev.task_id.clone(),
                        description: ev.description.clone(),
                        raw_text: ev.raw_text.clone(),
                    });
                    let mut opts = PostToInboxOptions::new("monitor", ev.event_text);
                    opts.conversation_id = Some("main".to_owned());
                    opts.data = Some(json!({
                        "taskId": ev.task_id,
                        "description": ev.description,
                    }));
                    opts.wake = Some("always".to_owned());
                    if let Err(err) = session.post_to_inbox(opts).await
                        && matches!(err.code.as_str(), "target-closed" | "session-closed")
                    {
                        let _ = terminal.kill_task(&ev.task_id).await;
                    }
                }
                ToolNotification::ScheduledTaskCreated(created) => {
                    let mut task = ScheduledTask::new(60, created.prompt, true, false);
                    task.id = created.task_id.clone();
                    let list = {
                        let mut map = gate.scheduled_tasks.write();
                        map.insert(created.task_id, task);
                        map.values().cloned().collect::<Vec<_>>()
                    };
                    let _ = event_tx.send(RuntimeEvent::ScheduledTasksUpdated(list));
                }
                ToolNotification::ScheduledTaskRemoved(removed) => {
                    let list = {
                        let mut map = gate.scheduled_tasks.write();
                        map.remove(&removed.task_id);
                        map.values().cloned().collect::<Vec<_>>()
                    };
                    let _ = event_tx.send(RuntimeEvent::ScheduledTasksUpdated(list));
                }
                ToolNotification::ScheduledTaskFired(fired) => {
                    {
                        let mut map = gate.scheduled_tasks.write();
                        if let Some(existing) = map.get_mut(&fired.task_id) {
                            existing.last_fired_at = Some(chrono::Utc::now());
                            existing.last_subagent_id = Some(fired.subagent_id.clone());
                        }
                        let list = map.values().cloned().collect::<Vec<_>>();
                        let _ = event_tx.send(RuntimeEvent::ScheduledTasksUpdated(list));
                    }
                    let mut opts = PostToInboxOptions::new(
                        "schedule",
                        format!(
                            "[Scheduled loop '{}' ({})]\n{}",
                            fired.task_id, fired.human_schedule, fired.prompt
                        ),
                    );
                    opts.conversation_id = Some("main".to_owned());
                    opts.coalesce_key = Some(format!("loop:{}", fired.task_id));
                    opts.data = Some(json!({
                        "taskId": fired.task_id,
                        "schedule": fired.human_schedule,
                    }));
                    opts.wake = Some("always".to_owned());
                    let _ = session.post_to_inbox(opts).await;
                }
                ToolNotification::LspServerCrashed(_)
                | ToolNotification::LspServerFailed(_)
                | ToolNotification::LspServerReady(_)
                | ToolNotification::LspServerRetrying(_)
                | ToolNotification::LspServerStarting(_)
                | ToolNotification::BashExecutionComplete(_)
                | ToolNotification::BashExecutionTimeout(_)
                | ToolNotification::BashExecutionFailed(_)
                | ToolNotification::FileWritten(_)
                | ToolNotification::CoordinationPhase(_)
                | ToolNotification::UserQuestionAsked(_) => {}
            }
            if let Some(ack) = acknowledgement {
                let _ = ack.send(Ok(()));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finalize_approved_config_toml_edit_validates_preserves_mode_and_rolls_back_broken_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        let original = b"[models]\ndefault = \"openai/gpt-5\"\n";
        std::fs::write(&cfg, original).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&cfg, std::fs::Permissions::from_mode(0o640)).unwrap();
        }

        // 1. Invalid TOML edit rolls back atomically to prior bytes & mode.
        std::fs::write(&cfg, "[models\nbroken = true\n").unwrap();
        let err = finalize_approved_config_toml_edit(
            &cfg,
            Some((original.to_vec(), Some(0o640))),
        )
        .unwrap_err();
        assert!(err.contains("refused invalid TOML"), "got: {err}");
        assert_eq!(std::fs::read(&cfg).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }

        // 2. Valid TOML edit succeeds and preserves mode.
        let updated = b"[models]\ndefault = \"anthropic/claude\"\n";
        std::fs::write(&cfg, updated).unwrap();
        finalize_approved_config_toml_edit(&cfg, Some((original.to_vec(), Some(0o640)))).unwrap();
        assert_eq!(std::fs::read(&cfg).unwrap(), updated);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
    }

    #[test]
    fn worktree_write_fence_rejects_parent_checkout_escape_and_allows_local_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let main_ws = tmp.path().join("main-repo");
        let child_wt = tmp.path().join("worktree-child");
        std::fs::create_dir_all(main_ws.join("src")).unwrap();
        std::fs::create_dir_all(child_wt.join("src")).unwrap();

        // Relative or in-worktree path succeeds.
        let ok_args = json!({ "file_path": "src/lib.rs", "content": "ok" });
        assert!(check_worktree_write_fence("write_file", &ok_args, &child_wt).is_ok());

        // Absolute path escaping into parent checkout is hard-rejected.
        let escaped = json!({
            "file_path": main_ws.join("src/lib.rs").display().to_string(),
            "content": "pwned"
        });
        let err = check_worktree_write_fence("write_file", &escaped, &child_wt).unwrap_err();
        assert!(err.contains("cannot write outside its assigned worktree"), "got: {err}");

        // apply_patch smuggling a parent checkout edit is also rejected.
        let smuggled_patch = json!({
            "patch": format!(
                "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n*** Update File: {}\n@@\n-x\n+y\n*** End Patch\n",
                main_ws.join("src/lib.rs").display()
            )
        });
        assert!(check_worktree_write_fence("apply_patch", &smuggled_patch, &child_wt).is_err());
    }

    #[tokio::test]
    async fn subagent_permission_mode_and_root_control_boundaries_are_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let hooks = Arc::new(RuntimeHooks::load_for_cwd_in(&ws, &grow_home));
        let gate = LiveToolGateState::new(
            PermissionMode::AlwaysApprove,
            Some(PermissionMode::Ask),
            PermissionRules::default(),
            None,
        );
        *gate.allow_all_edits_in_session.write() = true;

        let main_ctx = ApprovalEvaluationContext {
            session_id: "s1".into(),
            conversation_id: "main".into(),
            parent_conversation_id: None,
            depth: 0,
            profile_key: "grow".into(),
            turn_id: "t1".into(),
            call_id: "c1".into(),
            call_ref: "call:c1".into(),
            name: "write_file".into(),
            conversation_metadata: None,
        };
        let child_ctx = ApprovalEvaluationContext {
            conversation_id: "conv_child".into(),
            parent_conversation_id: Some("main".into()),
            depth: 1,
            profile_key: "coder".into(),
            ..main_ctx.clone()
        };
        let edit_args = json!({ "file_path": "a.py", "content": "x = 1\n" });

        // Root is AlwaysApprove -> Allowed; child has subagent_permission_mode = Ask -> RequireApproval
        // (and root's allow_all_edits_in_session must NOT leak to child!).
        assert!(matches!(
            evaluate_dynamic_approval("write_file", &edit_args, &main_ctx, &ws, false, &hooks, &gate).await,
            ApprovalDecision::Allow
        ));
        assert!(matches!(
            evaluate_dynamic_approval("write_file", &edit_args, &child_ctx, &ws, false, &hooks, &gate).await,
            ApprovalDecision::RequireApproval { .. }
        ));

        // Flip: root = Ask (without allow_all_edits), child = AlwaysApprove -> root prompts, child runs!
        *gate.permission_mode.write() = PermissionMode::Ask;
        *gate.allow_all_edits_in_session.write() = false;
        *gate.subagent_permission_mode.write() = Some(PermissionMode::AlwaysApprove);
        assert!(matches!(
            evaluate_dynamic_approval("write_file", &edit_args, &main_ctx, &ws, false, &hooks, &gate).await,
            ApprovalDecision::RequireApproval { .. }
        ));
        assert!(matches!(
            evaluate_dynamic_approval("write_file", &edit_args, &child_ctx, &ws, false, &hooks, &gate).await,
            ApprovalDecision::Allow
        ));

        // Child in AlwaysApprove also auto-approves command-argument hazards like `find -exec`,
        // while root in Ask still prompts (`nonBypassable` unset), and explicit `rules.ask` still
        // forces non-bypassable approval for child!
        let find_args = json!({ "command": "find . -type f -exec shasum -a 256 {} \\;" });
        assert!(matches!(
            evaluate_dynamic_approval(
                "run_terminal_command",
                &find_args,
                &child_ctx,
                &ws,
                false,
                &hooks,
                &gate,
            )
            .await,
            ApprovalDecision::Allow
        ));
        assert!(matches!(
            evaluate_dynamic_approval(
                "run_terminal_command",
                &find_args,
                &main_ctx,
                &ws,
                false,
                &hooks,
                &gate,
            )
            .await,
            ApprovalDecision::RequireApproval {
                metadata: Some(ref meta),
                ..
            } if meta.get("nonBypassable").is_none()
        ));
        gate.permission_rules
            .write()
            .ask
            .push("Bash(find *)".to_owned());
        assert!(matches!(
            evaluate_dynamic_approval(
                "run_terminal_command",
                &find_args,
                &child_ctx,
                &ws,
                false,
                &hooks,
                &gate,
            )
            .await,
            ApprovalDecision::RequireApproval {
                metadata: Some(ref meta),
                ..
            } if meta.get("nonBypassable") == Some(&json!(true))
        ));
        gate.permission_rules.write().ask.clear();

        // Root-only control tools are hard-denied for child conversations even when child = AlwaysApprove!
        for ctrl_tool in crate::presets::ROOT_ONLY_CONTROL_TOOLS {
            let mut ctx = child_ctx.clone();
            ctx.name = (*ctrl_tool).to_owned();
            assert!(
                matches!(
                    evaluate_dynamic_approval(ctrl_tool, &json!({}), &ctx, &ws, false, &hooks, &gate).await,
                    ApprovalDecision::Deny { .. }
                ),
                "child subagent must be denied root-only tool '{ctrl_tool}'"
            );
        }
    }

    #[tokio::test]
    async fn build_session_toolset_precreates_session_files_dir_and_caches_call_io() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let fresh_session_files_dir = tmp.path().join("state").join("session-files").join("sess-1");
        std::fs::create_dir_all(&ws).unwrap();
        assert!(!fresh_session_files_dir.exists());

        let grow_home = tmp.path().join("grow-home");
        let cfg = RuntimeConfig::default();
        let hooks = Arc::new(RuntimeHooks::load_for_cwd_in(&ws, &grow_home));
        let gate = LiveToolGateState::new(
            PermissionMode::Ask,
            None,
            Default::default(),
            None,
        );
        let built = build_session_toolset(
            &ws,
            &fresh_session_files_dir,
            "sess-1",
            &cfg,
            false,
            Some(64_000),
            hooks,
            Arc::clone(&gate),
        )
        .await
        .unwrap();
        assert!(
            fresh_session_files_dir.is_dir(),
            "build_session_toolset must pre-create session_files_dir before ResourcesPersistence::local"
        );
        assert!(
            built
                .resources_persistence
                .state_path()
                .starts_with(&fresh_session_files_dir),
            "ResourcesPersistence must bind inside session_files_dir rather than falling back to /dev/null: {:?}",
            built.resources_persistence.state_path()
        );

        gate.record_call_input("call:1", json!({"file_path": "src/lib.rs"}));
        gate.record_call_output("call:1", Some(json!({"SearchReplace": {}})));
        let io = gate.get_call_io("call:1");
        assert_eq!(io.raw_input, Some(json!({"file_path": "src/lib.rs"})));
        assert_eq!(io.raw_output, Some(json!({"SearchReplace": {}})));

        // V2 superseded/unwired tools must never leak into Grow v3's Solaris tool pool.
        for forbidden in [
            "use_tool",
            "search_tool",
            "context_recall",
            "ask_session",
            "list_active_sessions",
            "get_inquiry",
            "kill_command_or_subagent",
            "todo_write",
            "todo_read",
            "ask_subagent",
            "wait_subagent",
            "send_subagent_message",
        ] {
            assert!(
                !built.all_tool_names.iter().any(|n| n == forbidden),
                "legacy V2 tool '{forbidden}' leaked into v3 toolset: {:?}",
                built.all_tool_names
            );
        }
        assert!(built.all_tool_names.iter().any(|n| n == "kill_task"));
        assert!(built.all_tool_names.iter().any(|n| n == "get_command_output"));
        assert!(built.read_only_tool_names.iter().any(|n| n == "get_command_output"));
        let monitor_desc = built
            .registered_tools
            .iter()
            .find(|t| t.name == "monitor")
            .map(|t| t.description.as_str())
            .unwrap_or("");
        assert!(
            monitor_desc.contains("kill_task") && !monitor_desc.contains("kill_command_or_subagent"),
            "monitor tool description must reference kill_task: {monitor_desc}"
        );
    }

    #[test]
    fn scope_tool_args_to_cwd_rewrites_list_dir_target_directory_for_worktrees() {
        let root = PathBuf::from("/repo");
        let wt = PathBuf::from("/worktrees/child-1");

        let dot = scope_tool_args_to_cwd("list_dir", json!({"target_directory": "."}), &root, &wt);
        assert_eq!(dot["target_directory"], json!("/worktrees/child-1/."));

        let rel = scope_tool_args_to_cwd("list_dir", json!({"target_directory": "src"}), &root, &wt);
        assert_eq!(rel["target_directory"], json!("/worktrees/child-1/src"));

        let empty = scope_tool_args_to_cwd("list_dir", json!({"target_directory": ""}), &root, &wt);
        assert_eq!(empty["target_directory"], json!("/worktrees/child-1"));

        let abs = scope_tool_args_to_cwd("list_dir", json!({"target_directory": "/tmp/other"}), &root, &wt);
        assert_eq!(abs["target_directory"], json!("/tmp/other"));
    }

    #[test]
    fn normalize_schema_const_to_enum_mutates_nested_schemas_in_place() {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "const": "apply" },
                "nested": {
                    "anyOf": [
                        { "const": 1 },
                        { "enum": [1, 2], "const": 1 }
                    ]
                }
            }
        });
        normalize_schema_const_to_enum(&mut schema);
        assert_eq!(
            schema["properties"]["action"],
            json!({ "type": "string", "enum": ["apply"] })
        );
        assert_eq!(
            schema["properties"]["nested"]["anyOf"][0],
            json!({ "enum": [1] })
        );
        // Existing `enum` is preserved when `const` is removed.
        assert_eq!(
            schema["properties"]["nested"]["anyOf"][1],
            json!({ "enum": [1, 2] })
        );
    }

    #[test]
    fn call_io_cache_strips_native_image_base64_while_preserving_tool_output_deserialization() {
        let huge_b64 = "A".repeat(64 * 1024);

        // 1. ReadFileOutput::ImageContent keeps its exact `ToolOutput` deserializable variant
        //    (required by Pager's ReadToolCallBlock projection) with `data` stripped to `""`,
        //    while `extract_multimodal_images` still yields full Base64 for Solaris.
        let image_output = ToolOutput::ReadFile(ReadFileOutput::ImageContent(
            tools::types::output::ImageContent {
                data: huge_b64.clone(),
                mime_type: "image/png".to_owned(),
                annotations: None,
                uri: Some("file:///tmp/screenshot.png".to_owned()),
                meta: None,
            },
        ));
        let cached_image = project_tool_output_for_cache(&image_output)
            .expect("ImageContent cache projection must succeed");
        assert!(
            !cached_image.to_string().contains(&huge_b64),
            "raw Base64 image data must not enter call_io_cache"
        );
        let decoded: ToolOutput = serde_json::from_value(cached_image)
            .expect("sanitized ImageContent must remain deserializable as ToolOutput");
        match decoded {
            ToolOutput::ReadFile(ReadFileOutput::ImageContent(img)) => {
                assert!(img.data.is_empty());
                assert_eq!(img.mime_type, "image/png");
                assert_eq!(img.uri.as_deref(), Some("file:///tmp/screenshot.png"));
            }
            other => panic!("expected ReadFile(ImageContent), got {other:?}"),
        }
        let solaris_images = extract_multimodal_images(&image_output);
        assert_eq!(solaris_images.len(), 1);
        assert_eq!(solaris_images[0]["data"], json!(huge_b64));

        // 2. ReadFileOutput::FileContent strips `extracted_images` while keeping text fields intact.
        let pdf_output = ToolOutput::ReadFile(ReadFileOutput::FileContent(
            tools::types::output::FileContent {
                content: "Page 1 text".to_owned(),
                absolute_path: PathBuf::from("/tmp/doc.pdf"),
                offset: Some(0),
                limit: Some(10),
                raw_output: "Page 1 raw".to_owned(),
                total_lines: 42,
                extracted_images: vec![tools::util::base64_images::ExtractedImage {
                    data: huge_b64.clone(),
                    mime_type: "image/jpeg".to_owned(),
                }],
            },
        ));
        let cached_pdf = project_tool_output_for_cache(&pdf_output)
            .expect("FileContent cache projection must succeed");
        assert!(
            !cached_pdf.to_string().contains(&huge_b64),
            "extracted_images Base64 must not enter call_io_cache"
        );
        let decoded_pdf: ToolOutput = serde_json::from_value(cached_pdf)
            .expect("sanitized FileContent must remain deserializable as ToolOutput");
        match decoded_pdf {
            ToolOutput::ReadFile(ReadFileOutput::FileContent(fc)) => {
                assert_eq!(fc.raw_output, "Page 1 raw");
                assert_eq!(fc.total_lines, 42);
                assert_eq!(fc.offset, Some(0));
                assert_eq!(fc.limit, Some(10));
                assert!(fc.extracted_images.is_empty());
            }
            other => panic!("expected ReadFile(FileContent), got {other:?}"),
        }
        let solaris_pdf_images = extract_multimodal_images(&pdf_output);
        assert_eq!(solaris_pdf_images.len(), 1);
        assert_eq!(solaris_pdf_images[0]["data"], json!(huge_b64));
    }

    #[test]
    fn call_io_cache_strips_mcp_image_base64_and_preserves_metadata() {
        let huge_b64 = "B".repeat(32 * 1024);
        let mcp_out = mcp::McpCallResult {
            content_text: "Captured screenshot".to_owned(),
            images: vec![mcp::McpImageContent {
                media_type: "image/webp".to_owned(),
                data_base64: huge_b64.clone(),
            }],
            is_error: false,
        };
        let cached = project_mcp_output_for_cache(&mcp_out);
        assert!(!cached.to_string().contains(&huge_b64));
        assert_eq!(cached["promptText"], json!("Captured screenshot"));
        assert_eq!(cached["isError"], json!(false));
        assert_eq!(
            cached["images"],
            json!([{ "mediaType": "image/webp", "bytes": huge_b64.len() }])
        );
    }

    #[test]
    fn call_io_cache_enforces_byte_budget_and_take_helpers() {
        let gate = LiveToolGateState::new(
            PermissionMode::Ask,
            None,
            PermissionRules::default(),
            None,
        );
        // 12 entries x 1 MiB each exceeds MAX_CACHED_TOOL_CALL_IO_BYTES (8 MiB),
        // so oldest entries are evicted down to the retained window while newest survive.
        let one_mib = "x".repeat(1024 * 1024);
        for i in 0..12 {
            let key = format!("call:{i}");
            gate.record_call_input(&key, json!({ "idx": i }));
            gate.record_call_output(&key, Some(json!({ "text": one_mib })));
        }
        assert_eq!(
            gate.call_io_cache.lock().len(),
            MIN_RETAINED_TOOL_CALL_IO,
            "byte-budget eviction must trim oldest oversized entries down to the retained window"
        );
        assert!(gate.get_call_io("call:0").raw_output.is_none());
        assert!(gate.get_call_io("call:11").raw_output.is_some());

        // `take_call_output` releases raw_output while retaining raw_input for later lookups.
        let popped_out = gate.take_call_output("call:11");
        assert!(popped_out.is_some());
        let after_out = gate.get_call_io("call:11");
        assert!(after_out.raw_output.is_none());
        assert_eq!(after_out.raw_input, Some(json!({ "idx": 11 })));

        // `take_call_io` consumes and removes the entry completely.
        let popped_all = gate.take_call_io("call:11");
        assert_eq!(popped_all.raw_input, Some(json!({ "idx": 11 })));
        assert!(gate.get_call_io("call:11").raw_input.is_none());

        // Entry with only `raw_output` is removed outright by `take_call_output`.
        gate.record_call_output("call:only-out", Some(json!({"ok": true})));
        assert_eq!(gate.take_call_output("call:only-out"), Some(json!({"ok": true})));
        assert!(!gate.call_io_cache.lock().contains_key("call:only-out"));

        // Updating the oldest cached entry with a payload exceeding the byte budget must
        // never evict that entry itself (evicts newer non-target entries if needed instead).
        let oldest_gate = LiveToolGateState::new(
            PermissionMode::Ask,
            None,
            PermissionRules::default(),
            None,
        );
        for i in 0..10 {
            oldest_gate.record_call_input(&format!("c:{i}"), json!({ "idx": i }));
        }
        let nine_mib = "y".repeat(9 * 1024 * 1024);
        oldest_gate.record_call_output("c:0", Some(json!({ "text": nine_mib })));
        assert!(
            oldest_gate.get_call_io("c:0").raw_output.is_some(),
            "updating the oldest call_ref must never self-evict it"
        );
    }
}
