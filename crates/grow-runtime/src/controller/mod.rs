//! `RuntimeController` — Core in-process host orchestrator for Grow v3 over `solaris-agent` v2.0.1.
//!
//! Manages:
//! - Declarative `StorageLayout::PerSessionDir` + `StorageLockScope::Session` volumes
//!   (`$GROW_HOME/state/sessions/<grow_session_id>/{journal.jsonl, artifacts/, index/, .lock}`),
//!   Solaris-owned per-session lock exclusivity, crash recovery (`Session::recover`),
//!   native `AgentServer::fork_session` & `AgentServer::delete_session`,
//!   and conversation-timeline `/rewind`;
//! - 3-protocol BYOK provider catalog (`chat-completions`, `openai-responses`, `anthropic-messages`);
//! - Grow Coding Agent loading & live selection (`agents/` discovery, `PromptComposition::Extend|Full`,
//!   `AGENTS.md`/`.grow/rules/`, preloaded `skills`, `tools`/`disallowedTools`, `--agent`/`--agents`,
//!   `/agent` switch) composed cleanly with 4 Behaviors (`Normal`, `Orchestrator`, `Plan`, `Goal`);
//! - Solaris v0.11.0 dynamic host surface (`AgentServer::update_surface`), `ToolPoolConfig::dynamic`
//!   (`mcp:*` per-server dynamic tool groups), pure in-memory skills (`UpdateSurfacePatch::with_skills`,
//!   zero disk writes, no `SkillLoader`), branch-scoped persistent `Session::set_overrides(..., OverrideScope::Session)`
//!   for MCP & core built-in tools, and durable `Session::update_limits` hard ceilings;
//! - Three-layer live config pipeline (`DiskConfigSnapshot` ⊕ `SessionOverlay` → Effective Runtime)
//!   with self-write echo suppression and non-recursive live hot-reload;
//! - Native Solaris Lane-1 `TaskBoard`, `CompletionGate.on_before_settle` + `settle_presets`
//!   (`Stop`/`SubagentStop` hooks + `Goal` settle gate), and `resolve_spawn_metadata` child isolation;
//! - Host-owned `DraftQueue` (with edit-hold) + `Goal` cross-safe-point idle continuation;
//! - `WatchStream` live projection (with automatic `slow-observer` reconnect) + HITL `InteractionChannel`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use agent::AgentDefinition;
use agent::prompt::context::PromptAudience;
use hooks::result::HookDecision;
use indexmap::IndexMap;
use mcp::{McpPool, McpPoolEvent};
use parking_lot::RwLock;
use serde_json::{Value, json};
use solaris_agent::{
    AgentServer, AgentServerOptions, ArtifactSource, ArtifactSourceKind, BindingFallbackContext,
    BindingFallbackDecision, BindingFallbackPolicy, BindingFallbackReason, CompactOptions,
    CompactionOptions, CompletionPolicy, ContentPart, ContextOptions, CreateSessionOptions,
    DefaultModelErrorDecision, DelegationOptions, DirectiveOptions, EffortOverride,
    ForkSessionOptions, HumanInteractionOptions, InheritSkillsMode, MessageSummariesOptions,
    MessageSummary, MessageSummaryPage, MessagesPage, MessagesPageOptions, ModelErrorContext,
    ModelErrorDecision, ModelErrorPolicy, ModelErrorPurpose, ModelErrorSnapshot, OverrideScope,
    PartialOutputBlock, PostToInboxOptions, ProfileDefinition, ProfileOptions, Protocol,
    ResolveSpawnFn, RetentionPolicy, Session, SessionInspector, SessionOverridesPatch,
    SessionSummary, SessionToolEntry, SettleCandidate, SettleDecision, SettlePolicyFn,
    SpawnResolution, SpawnResolveContext, TaskBoardConfig, ToolDiscoveryMode,
    ToolFactsByRefsOptions, ToolFactsByRefsResult, ToolOverrideState, ToolPoolConfig,
    ToolSchedulingOptions, ToolStatus, TurnPartialOutput, TurnSettleContext,
    UpdateMetadataOptions, UpdateSurfacePatch, WatchOptions, WatchServerOptions,
    create_agent_server, define_profile,
};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tool_types::{BehaviorAvailability, BehaviorId, ReasoningEffort};
use tools::computer::types::{TaskKind, TerminalRunRequest, TerminalRunResult};
use tools::implementations::grow_build::scheduler::types::{SchedulerCommand, SchedulerHandle};
use tools::implementations::grow_build::task::types::{
    SessionIdResource, SubagentEvent, SubagentEventSender, SubagentResult,
};
use tools::implementations::grow_build::todo::{TodoItem, TodoPriority, TodoStatus};
use tools::implementations::grow_build::update_goal::{
    GET_GOAL_TOOL_NAME, GoalCommand, GoalMutationAuthority, GoalMutationAuthorityResource,
    GoalRuntimeHandle, GoalUpdateStatus, GoalView,
};
use tools::implementations::skills::skill::{
    SkillRef, SubstitutionContext, build_skill_block, build_skill_information, format_skill_name,
    prepare_skill_content, skill_base_dir,
};
use tools::implementations::skills::types::SkillInfo;
use tools::types::template_renderer::TemplateRenderer;

use crate::config::{
    PermissionMode, ProviderProtocol, ResolvedModelEntry, RuntimeConfig, is_folder_trusted,
    is_loopback_base_url, parse_reasoning_effort,
};
use crate::events::{
    HistoryMeta, HistoryPage, HistoryPageQuery, InteractionPrompt, InteractionResolution,
    MainTurnReconcileState, PlanApprovalOutcome, PlanDecisionReceipt, ReconciledCancelledTurn,
    ReconciledCompletedTurn, ReconciledFailedTurn, RewindPointInfo, RuntimeEvent,
    RuntimeEventChannelConfig, RuntimeEventReceiver, RuntimeEventSender, SafePointEntry,
    SessionRuntimeSnapshot, SubagentEntry, TimelineCatalogEntry, ToolCallLifecycle,
    ToolCallSchedule, TranscriptMessage, TranscriptToolCall,
};
use crate::goal::{
    ContinuationDecision, GOAL_CRITIC_TIMEOUT, GoalCriticVerdict, GoalState, GoalStatus,
    GoalUsageTotals, evaluate_goal_completion_critic, evaluate_idle_continuation,
};
use crate::hooks_bridge::RuntimeHooks;
use crate::live_config::{
    ConfigDomain, ConfigDomainHashes, ConfigEchoGuard, OverrideScopeKind, SessionOverlay,
    TriStateOverride, WatchDiff, WatchedDiskFingerprint, mcp_tool_group_id, canonical_mcp_tool_name,
};
use crate::presets::{
    ROOT_ONLY_CONTROL_TOOLS, SessionPromptCatalog, SubagentProfileSpec,
    allow_ask_user_for_behavior, apply_cli_tool_clamps, build_behavior_availability,
    build_session_prompt_catalog_in, build_skills_surface,
    discover_available_skills_in_home, effective_tools_for_agent,
    effective_tools_for_agent_and_behavior, parse_cli_agents_json, preset_key,
    render_agent_system_prompt_with_rules, render_orchestrator_system_prompt,
    resolve_agent_selector, resolve_initial_primary_agent, settle_preset_for_behavior,
    tools_directive_value,
};
use crate::queue::{DraftAttachment, DraftQueue, DraftQueueItem};
use crate::sideband::{
    RECAP_MIN_IDLE_MS, extract_explicit_child_title, fallback_title_seed, recap_gate,
    run_btw_probe, run_child_conversation_title, run_session_recap, run_session_title,
    should_suppress_auto_recap_display, title_fallback_from_user_text,
};
use crate::storage::{
    GrowSessionMeta, SessionListEntry, StorageError, clamp_utf8_bytes,
    contains_ascii_case_insensitive, delete_session_via_server, grow_storage_options,
    list_sessions_via_server, map_runtime_storage_error, open_maintenance_server,
    read_session_meta_in, rename_session_in, search_sessions_from_entries, session_files_dir_in,
    session_volume_dir_in, sessions_root_in, usable_title_str,
};
use crate::tools::{
    CachedModelErrorDiag, LiveToolGateState, PendingPlanReview, RetainedPlanState,
    build_initial_mcp_tool_groups, build_mcp_tool_group_update, build_session_toolset,
    spawn_tool_notification_pump,
};
use crate::trajectory::{TrajectoryServerHandle, start_trajectory_server};
use crate::types::{
    ContextInfo, ModelInfo, PromptUsage, SessionModelState, SessionUsageResponse,
    parse_prompt_usage, parse_total_tokens, parse_usage_response,
};
use crate::worktree::{
    WorktreeCopyMode, WorktreeKind, WorktreeType, create_isolated_worktree,
    find_git_root_from_path,
};


mod controls;
mod history;
mod prompts;
mod runtime_policies;
mod session_lifecycle;
mod session_query;
mod surface;
mod watch_projector;

#[cfg(test)]
mod tests;

pub use prompts::ExplicitSkillSelection;
pub use watch_projector::format_turn_failed_detail;

#[allow(unused_imports)]
pub(crate) use history::{
    IndexedHistoryReader, read_all_messages_with_last_model_indexed, rewind_point_before_request,
};
#[allow(unused_imports)]
pub(crate) use prompts::{
    compose_prompt_request_id, drain_next_ready_draft_as_steer,
    drain_next_ready_draft_as_steer_from_gate, parse_prompt_request_id,
};
#[allow(unused_imports)]
pub(crate) use watch_projector::{
    extract_tool_call_input, extract_tool_call_output, parse_task_board_items,
};

use controls::*;
use history::*;
use prompts::*;
use runtime_policies::*;
use watch_projector::*;

pub const DEFAULT_ROOT_PROFILE_ID: &str = "grow";

#[derive(Debug, Clone, Default)]
pub struct NewSessionParams {
    pub session_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub model_override: Option<String>,
    pub effort_override: Option<ReasoningEffort>,
    pub behavior: Option<BehaviorId>,
    pub permission_mode: Option<PermissionMode>,
    pub output_schema: Option<Value>,
    pub create_worktree: bool,
    pub worktree_label: Option<String>,
    /// Explicit `--agent <name|path>` selector for this session.
    pub agent_override: Option<String>,
    /// Explicit `--agents '<json>'` inline subagent definitions for this session.
    pub cli_agents_json: Option<String>,
    /// Optional session-wide CLI `--tools` allowlist clamp.
    pub cli_tools: Option<Vec<String>>,
    /// Optional session-wide CLI `--disallowed-tools` deny clamp.
    pub cli_disallowed_tools: Option<Vec<String>>,
    /// Optional session-wide CLI `--rules` text appended to system prompt.
    pub extra_rules: Option<String>,
    /// Optional session-wide CLI `--max-turns` limit applied to root profile.
    pub max_turns: Option<u32>,
    /// True in headless (`grow -p`) runs; suppresses TUI-only system prompt tips.
    pub is_non_interactive: bool,
}

/// Per-session authoritative recap gate state shared between `RuntimeController`
/// and the session `WatchStream` driver.
struct RecapGateState {
    last_recap_main_turn: AtomicUsize,
    last_turn_completed_at_ms: AtomicI64,
    recap_epoch: AtomicU64,
    recap_in_flight: AtomicBool,
}

impl RecapGateState {
    fn with_watermark(
        initial_last_turn_completed_at_ms: i64,
        initial_last_recap_main_turn: usize,
    ) -> Self {
        Self {
            last_recap_main_turn: AtomicUsize::new(initial_last_recap_main_turn),
            last_turn_completed_at_ms: AtomicI64::new(initial_last_turn_completed_at_ms),
            recap_epoch: AtomicU64::new(0),
            recap_in_flight: AtomicBool::new(false),
        }
    }

    fn record_main_turn_completed(&self, now_ms: i64) {
        self.last_turn_completed_at_ms
            .store(now_ms, Ordering::Release);
    }

    fn bump_epoch(&self) {
        self.recap_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn epoch(&self) -> u64 {
        self.recap_epoch.load(Ordering::Acquire)
    }

    fn last_turn_completed_at_ms(&self) -> i64 {
        self.last_turn_completed_at_ms.load(Ordering::Acquire)
    }

    fn healed_last_recap_turn(&self, main_turns: usize) -> usize {
        let stored = self.last_recap_main_turn.load(Ordering::Acquire);
        if stored > main_turns {
            let healed = main_turns.saturating_sub(1);
            self.last_recap_main_turn.store(healed, Ordering::Release);
            healed
        } else {
            stored
        }
    }

    fn commit_recap(&self, main_turns: usize) {
        self.last_recap_main_turn
            .store(main_turns, Ordering::Release);
    }
}

struct RecapInFlightGuard<'a> {
    gate: &'a RecapGateState,
}

impl<'a> RecapInFlightGuard<'a> {
    fn try_acquire(gate: &'a RecapGateState) -> Option<Self> {
        gate.recap_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self { gate })
    }
}

impl Drop for RecapInFlightGuard<'_> {
    fn drop(&mut self) {
        self.gate.recap_in_flight.store(false, Ordering::Release);
    }
}

/// Monotonic client-side ordering token for session control requests (`model`, `agent`, `behavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ControlWatermark {
    pub generation: u64,
    pub sequence: u64,
    pub dispatch_generation: u64,
}

impl ControlWatermark {
    pub const fn new(generation: u64, sequence: u64, dispatch_generation: u64) -> Self {
        Self {
            generation,
            sequence,
            dispatch_generation,
        }
    }
}

/// Outcome of submitting a serialized session control request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlApplyOutcome {
    /// Request was committed immediately (idle) or staged for the next idle boundary.
    AppliedOrStaged,
    /// Request carried an older domain watermark than an already-accepted control.
    Superseded,
}

/// Live in-process prompt/turn status snapshot returned for in-process turn reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptStatusSnapshot {
    Running {
        turn_start_ms: u64,
    },
    Queued {
        position: usize,
    },
    Terminal {
        stop_reason: String,
        agent_result: Option<String>,
    },
    Absent,
}


#[derive(Debug, Default, Clone)]
struct PendingControlUpdates {
    model: Option<(String, Option<ReasoningEffort>)>,
    agent: Option<AgentDefinition>,
    behavior: Option<BehaviorId>,
    /// Preserves an explicit mid-turn `/model` or `/effort` choice against a
    /// concurrently staged `/agent` frontmatter default when the model switch
    /// commits early via Solaris `steer` and the agent switch flushes at `idle`.
    preserve_explicit_effort: bool,
}

impl PendingControlUpdates {
    fn is_empty(&self) -> bool {
        self.model.is_none() && self.agent.is_none() && self.behavior.is_none()
    }
}

#[derive(Debug, Clone, Copy)]
enum ControlDomain {
    Sampling,
    Agent,
    Behavior,
}

#[derive(Debug, Default, Clone, Copy)]
struct ControlWatermarks {
    sampling: Option<ControlWatermark>,
    agent: Option<ControlWatermark>,
    behavior: Option<ControlWatermark>,
}

impl ControlWatermarks {
    fn accept(&mut self, domain: ControlDomain, watermark: Option<ControlWatermark>) -> bool {
        let Some(seq) = watermark else {
            return true;
        };
        let slot = match domain {
            ControlDomain::Sampling => &mut self.sampling,
            ControlDomain::Agent => &mut self.agent,
            ControlDomain::Behavior => &mut self.behavior,
        };
        if slot.is_some_and(|prev| seq <= prev) {
            return false;
        }
        *slot = Some(seq);
        true
    }
}

struct ActiveSessionState {
    session_id: String,
    /// Pure engine session directory (`$GROW_HOME/state/sessions/<id>/`).
    volume_dir: PathBuf,
    /// Separated Grow host/tool artifact directory (`$GROW_HOME/state/session-files/<id>/`).
    session_files_dir: PathBuf,
    cwd: PathBuf,
    worktree_path: Option<PathBuf>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    server: Arc<AgentServer>,
    session: Arc<Session>,
    gate: Arc<LiveToolGateState>,
    hooks: Arc<RuntimeHooks>,
    overlay: Arc<RwLock<SessionOverlay>>,
    live_models: Arc<RwLock<IndexMap<String, ResolvedModelEntry>>>,
    /// Additive credential cache covering every model ever live in this session so in-flight
    /// `pinned_core` turns can still resolve their credentials after a model is removed from disk.
    known_credentials: Arc<RwLock<IndexMap<String, ResolvedModelEntry>>>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal: Arc<RwLock<Option<GoalState>>>,
    behavior: Arc<RwLock<BehaviorId>>,
    behavior_availability_revision: Arc<AtomicU64>,
    plan_approved: RwLock<bool>,
    /// Turn whose cancellation is a synthetic end of turn for a deferred Plan decision.
    deferred_turn_id: parking_lot::Mutex<Option<String>>,
    current_model: RwLock<String>,
    current_effort: RwLock<Option<ReasoningEffort>>,
    active_agent: RwLock<AgentDefinition>,
    agent_defs: RwLock<Vec<AgentDefinition>>,
    primary_presets: RwLock<BTreeMap<String, String>>,
    subagent_entries: Arc<RwLock<Vec<SubagentProfileSpec>>>,
    agents_md_section: RwLock<Option<String>>,
    available_skills: RwLock<Vec<SkillInfo>>,
    template_renderer: TemplateRenderer,
    is_non_interactive: bool,
    cli_agents: Vec<AgentDefinition>,
    cli_tools: Option<Vec<String>>,
    cli_disallowed_tools: Option<Vec<String>>,
    extra_rules: Option<String>,
    output_schema: Option<Value>,
    max_turns_override: Option<u32>,
    all_tool_names: Vec<String>,
    core_tool_names_set: HashSet<String>,
    read_only_tool_names: Vec<String>,
    serial_tool_names: Vec<String>,
    terminal_backend: Arc<dyn tools::computer::types::TerminalBackend>,
    /// Keep the `Agent` (`FinalizedToolset` + its owned `SchedulerActor`) alive for the session lifetime.
    _local_agent: agent::Agent,
    scheduler_handle: Option<SchedulerHandle>,
    scheduler_bridge_cancel: CancellationToken,
    trajectory_server: AsyncMutex<Option<TrajectoryServerHandle>>,
    title_generation_claimed: Arc<AtomicBool>,
    title_persist_mutex: Arc<AsyncMutex<()>>,
    recap_gate: Arc<RecapGateState>,
    // A cancellation can land during hooks, before Solaris has admitted the prompt.
    prompt_submission: AsyncMutex<()>,
    control_mutex: AsyncMutex<()>,
    pending_controls: parking_lot::Mutex<PendingControlUpdates>,
    control_watermarks: parking_lot::Mutex<ControlWatermarks>,
    watch_task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    interaction_task: tokio::task::JoinHandle<()>,
    notif_task: tokio::task::JoinHandle<()>,
    goal_task: tokio::task::JoinHandle<()>,
    scheduler_bridge_task: tokio::task::JoinHandle<()>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PromptCatalogCacheKey {
    cwd: PathBuf,
    config_revision: u64,
    is_non_interactive: bool,
    selected_agent_identity: String,
    extra_rules: Option<String>,
}

struct CachedPromptCatalog {
    key: PromptCatalogCacheKey,
    catalog: SessionPromptCatalog,
}

#[derive(Default)]
struct SessionPoolState {
    focused_id: Option<String>,
    sessions: IndexMap<String, Arc<ActiveSessionState>>,
}

impl SessionPoolState {
    fn focused(&self) -> Option<Arc<ActiveSessionState>> {
        if let Some(ref fid) = self.focused_id
            && let Some(state) = self.sessions.get(fid)
        {
            return Some(Arc::clone(state));
        }
        self.sessions.values().next_back().cloned()
    }
}

pub struct RuntimeController {
    grow_home: PathBuf,
    base_cwd: RwLock<PathBuf>,
    config: Arc<RwLock<RuntimeConfig>>,
    config_revision: AtomicU64,
    prompt_catalog_cache: RwLock<Option<CachedPromptCatalog>>,
    domain_hashes: RwLock<ConfigDomainHashes>,
    echo_guard: Arc<ConfigEchoGuard>,
    mcp_pool: McpPool,
    protocol_override: Option<Arc<dyn Protocol>>,
    event_tx: RuntimeEventSender,
    pool: AsyncMutex<SessionPoolState>,
    maintenance_server: parking_lot::Mutex<Option<Arc<AgentServer>>>,
    reconcile_lock: AsyncMutex<()>,
    bg_cancel: CancellationToken,
    bg_started: AtomicBool,
    /// When true, shutdown releases host resources without closing live Solaris
    /// sessions so pending HITL waiters survive graceful pager suspension.
    preserve_sessions_on_shutdown: AtomicBool,
}


impl RuntimeController {
    pub fn new(
        cwd: PathBuf,
        grow_home_override: Option<PathBuf>,
        config: RuntimeConfig,
        protocol_override: Option<Arc<dyn Protocol>>,
    ) -> Arc<Self> {
        let grow_home = grow_home_override.unwrap_or_else(config::grow_home);
        let hashes = ConfigDomainHashes::from_config(&config);
        let event_tx = RuntimeEventSender::new();
        let ctrl = Arc::new(Self {
            grow_home,
            base_cwd: RwLock::new(cwd),
            config: Arc::new(RwLock::new(config)),
            config_revision: AtomicU64::new(1),
            prompt_catalog_cache: RwLock::new(None),
            domain_hashes: RwLock::new(hashes),
            echo_guard: Arc::new(ConfigEchoGuard::default()),
            mcp_pool: McpPool::new(),
            protocol_override,
            event_tx,
            pool: AsyncMutex::new(SessionPoolState::default()),
            maintenance_server: parking_lot::Mutex::new(None),
            reconcile_lock: AsyncMutex::new(()),
            bg_cancel: CancellationToken::new(),
            bg_started: AtomicBool::new(false),
            preserve_sessions_on_shutdown: AtomicBool::new(false),
        });
        ctrl.ensure_background_services();
        ctrl
    }

    fn get_or_init_maintenance_server(&self) -> Result<Arc<AgentServer>, StorageError> {
        let mut guard = self.maintenance_server.lock();
        if let Some(ref srv) = *guard {
            return Ok(Arc::clone(srv));
        }
        let srv = Arc::new(open_maintenance_server(&self.grow_home)?);
        *guard = Some(Arc::clone(&srv));
        Ok(srv)
    }

    /// Idempotently spawn background MCP pool reconciliation and config/extension file watching
    /// once a Tokio runtime is available.
    pub fn ensure_background_services(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if self.bg_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.spawn_mcp_pool_reconciler();
        self.spawn_config_watcher();
    }

    fn spawn_mcp_pool_reconciler(self: &Arc<Self>) {
        let ctrl = Arc::downgrade(self);
        let cancel = self.bg_cancel.clone();
        let mut rx = self.mcp_pool.subscribe();
        tokio::spawn(async move {
            loop {
                let first = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    ev = rx.recv() => match ev {
                        Ok(ev) => ev,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if let Some(c) = ctrl.upgrade() {
                                c.reconcile_all_mcp_groups_into_active().await;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                };

                let mut changed_servers: HashSet<String> = HashSet::new();
                let mut removed_servers: HashSet<String> = HashSet::new();
                let mut progress_only = true;

                let mut absorb = |ev: McpPoolEvent| match ev {
                    McpPoolEvent::Progress { .. } => {}
                    McpPoolEvent::ServerUpdated(snap) => {
                        progress_only = false;
                        removed_servers.remove(&snap.name);
                        changed_servers.insert(snap.name);
                    }
                    McpPoolEvent::ServerRemoved { server_name } => {
                        progress_only = false;
                        changed_servers.remove(&server_name);
                        removed_servers.insert(server_name);
                    }
                    McpPoolEvent::ToolsListChanged { server_name, .. } => {
                        progress_only = false;
                        changed_servers.insert(server_name);
                    }
                };
                absorb(first);

                // Coalesce burst MCP status updates over a 50ms tumbling window.
                let coalesce_deadline = tokio::time::Instant::now() + Duration::from_millis(50);
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep_until(coalesce_deadline) => break,
                        ev = rx.recv() => match ev {
                            Ok(ev) => absorb(ev),
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                progress_only = false;
                                break;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }

                let Some(c) = ctrl.upgrade() else {
                    break;
                };
                if !progress_only {
                    c.reconcile_mcp_servers_into_active(&changed_servers, &removed_servers)
                        .await;
                }
                let (connected, total, ready) = c.mcp_pool.progress_snapshot();
                let _ = c.event_tx.send(RuntimeEvent::McpInitProgress {
                    connected,
                    total,
                    ready,
                });
                if !progress_only {
                    let info = c.list_mcp_servers_info().await;
                    let _ = c.event_tx.send(RuntimeEvent::McpServersUpdated(info));
                }
            }
        });
    }

    fn spawn_config_watcher(self: &Arc<Self>) {
        let ctrl = Arc::downgrade(self);
        let cancel = self.bg_cancel.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_fp: Option<(PathBuf, WatchedDiskFingerprint)> = None;
            let mut tick_count: u64 = 0;

            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = interval.tick() => {}
                }
                let Some(c) = ctrl.upgrade() else {
                    break;
                };
                let cwd = c.effective_watch_cwd().await;
                let grow_home = c.grow_home.clone();
                let trusted = is_folder_trusted(&cwd);
                let prev_same_cwd = last_fp
                    .as_ref()
                    .filter(|(p, _)| *p == cwd)
                    .map(|(_, fp)| fp.clone());
                let scan_trees = prev_same_cwd.is_none() || tick_count.is_multiple_of(3);
                tick_count = tick_count.wrapping_add(1);
                let Ok(next_fp) = tokio::task::spawn_blocking(move || {
                    WatchedDiskFingerprint::scan_selective(
                        &grow_home,
                        &cwd,
                        trusted,
                        scan_trees,
                        prev_same_cwd.as_ref(),
                    )
                })
                .await
                else {
                    continue;
                };
                let cwd_now = c.effective_watch_cwd().await;
                match last_fp {
                    Some((ref prev_cwd, ref prev_fp)) if *prev_cwd == cwd_now => {
                        let diff = prev_fp.diff_against(&next_fp, &c.echo_guard);
                        last_fp = Some((cwd_now, next_fp));
                        if diff.any() {
                            if let Err(err) = c.reconcile_from_disk_with_hint(diff).await {
                                tracing::warn!(error = %err, "live config reload skipped");
                                let _ = c.event_tx.send(RuntimeEvent::ConfigReloadWarning {
                                    message: err.to_string(),
                                });
                            }
                        }
                    }
                    _ => {
                        last_fp = Some((cwd_now, next_fp));
                    }
                }
            }
        });
    }

    async fn effective_watch_cwd(&self) -> PathBuf {
        if let Some(state) = self.active_state().await {
            state.cwd.clone()
        } else {
            self.base_cwd.read().clone()
        }
    }

    pub fn subscribe(&self) -> RuntimeEventReceiver {
        self.event_tx.subscribe()
    }

    pub fn subscribe_with_config(&self, config: RuntimeEventChannelConfig) -> RuntimeEventReceiver {
        self.event_tx.subscribe_with_config(config)
    }

    pub fn mcp_pool(&self) -> &McpPool {
        &self.mcp_pool
    }

    pub fn echo_guard(&self) -> &Arc<ConfigEchoGuard> {
        &self.echo_guard
    }

    pub fn mcp_init_progress(&self) -> (usize, usize, usize) {
        self.mcp_pool.progress_snapshot()
    }

    pub fn config_snapshot(&self) -> RuntimeConfig {
        self.config.read().clone()
    }

    fn invalidate_prompt_catalog_cache(&self) {
        self.config_revision.fetch_add(1, Ordering::AcqRel);
        *self.prompt_catalog_cache.write() = None;
    }

    pub fn reload_config(&self, cwd: Option<&Path>) -> Result<RuntimeConfig, String> {
        let next = RuntimeConfig::load_in(&self.grow_home, cwd)?;
        *self.domain_hashes.write() = ConfigDomainHashes::from_config(&next);
        *self.config.write() = next.clone();
        self.invalidate_prompt_catalog_cache();
        Ok(next)
    }

    async fn shared_readonly_server(&self) -> Result<Arc<AgentServer>, StorageError> {
        let existing = {
            let guard = self.pool.lock().await;
            guard
                .focused_id
                .as_deref()
                .and_then(|fid| guard.sessions.get(fid))
                .or_else(|| guard.sessions.values().next())
                .map(|s| Arc::clone(&s.server))
        };
        if let Some(server) = existing {
            return Ok(server);
        }
        self.get_or_init_maintenance_server()
    }

    async fn active_state(&self) -> Option<Arc<ActiveSessionState>> {
        self.pool.lock().await.focused()
    }

    async fn all_open_sessions(&self) -> Vec<Arc<ActiveSessionState>> {
        self.pool
            .lock()
            .await
            .sessions
            .values()
            .cloned()
            .collect()
    }

    async fn resolve_optional_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<Arc<ActiveSessionState>> {
        let guard = self.pool.lock().await;
        match session_id {
            Some(sid) => guard.sessions.get(sid).cloned(),
            None => guard.focused(),
        }
    }

    async fn session_state(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<Arc<ActiveSessionState>> {
        let guard = self.pool.lock().await;
        match session_id {
            Some(sid) => guard
                .sessions
                .get(sid)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("session '{sid}' is not open in runtime")),
            None => guard
                .focused()
                .ok_or_else(|| anyhow::anyhow!("no active session open")),
        }
    }

    async fn require_active(&self) -> anyhow::Result<Arc<ActiveSessionState>> {
        self.session_state(None).await
    }

}

fn is_conversation_active(session: &Session, conversation_id: &str) -> bool {
    session
        .view()
        .ok()
        .and_then(|v| {
            v.get("conversations")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|c| c["conversationId"].as_str() == Some(conversation_id))
                        .and_then(|c| c["lifecycle"].as_str().map(|s| s == "active"))
                })
        })
        .unwrap_or(false)
}

fn is_root_conversation_active(session: &Session) -> bool {
    is_conversation_active(session, "main")
}

fn read_git_head(cwd: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!sha.is_empty()).then_some(sha)
}

fn parse_context_budget(budget: &Value) -> ContextInfo {
    let used = budget
        .get("estimatedInputTokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = budget
        .get("contextTokens")
        .and_then(Value::as_u64)
        .unwrap_or(200_000);
    let mut info = ContextInfo::from_notification(used, total);
    if let Some(soft_trigger) = budget.get("softTriggerTokens").and_then(Value::as_u64)
        && total > 0
    {
        info.auto_compact_threshold_percent =
            client_support::tokens::usage_percentage_u8(soft_trigger, total).clamp(1, 100);
    }
    info
}

fn read_context_info(session: &Session) -> ContextInfo {
    let budget = session.context_budget(Some("main")).unwrap_or_default();
    parse_context_budget(&budget)
}

async fn persist_session_metadata(session: &Session, meta: &GrowSessionMeta) {
    if let Err(err) = session
        .update_metadata(
            meta.to_non_title_update_patch(),
            UpdateMetadataOptions::default(),
        )
        .await
    {
        tracing::warn!(
            session_id = %meta.id,
            code = %err.code,
            error = %err,
            "failed to update Solaris session metadata"
        );
    }
}

async fn persist_auto_title_patch(session: &Session, session_id: &str, title: &str) {
    let patch = json!({
        "title": clamp_utf8_bytes(title, 512),
    });
    if let Err(err) = session
        .update_metadata(patch, UpdateMetadataOptions::default())
        .await
    {
        tracing::warn!(
            session_id = %session_id,
            code = %err.code,
            error = %err,
            "failed to persist automatic Solaris session title"
        );
    }
}

/// Seed an immediate fallback session title and spawn async tool-free sideband refinement
/// (`run_session_title`) on the first meaningful prompt or active Goal objective of an
/// untitled session. All title writes serialize through `title_persist_mutex` using
/// title-only partial merge-patches so neither concurrent `rename_session` nor concurrent
/// non-title metadata (`goal_state`, `model`, etc.) can be clobbered.
#[allow(clippy::too_many_arguments)]
async fn seed_and_spawn_session_title(
    session_id: &str,
    session: &Arc<Session>,
    meta: &Arc<RwLock<GrowSessionMeta>>,
    title_generation_claimed: &Arc<AtomicBool>,
    title_persist_mutex: &Arc<AsyncMutex<()>>,
    event_tx: &RuntimeEventSender,
    title_model: Option<String>,
    seed_text: &str,
) {
    let Some(fallback) = fallback_title_seed(seed_text) else {
        return;
    };
    {
        let _title_guard = title_persist_mutex.lock().await;
        let claimed_now = {
            let mut m = meta.write();
            if m.manual_title
                || usable_title_str(m.title.as_deref()).is_some()
                || title_generation_claimed.swap(true, Ordering::AcqRel)
            {
                false
            } else {
                m.title = Some(fallback.clone());
                true
            }
        };
        if !claimed_now {
            return;
        }
        persist_auto_title_patch(session, session_id, &fallback).await;
        let _ = event_tx.send(RuntimeEvent::SessionTitleUpdated {
            session_id: session_id.to_owned(),
            title: fallback,
            is_manual: false,
        });
    }

    let bg_session = Arc::clone(session);
    let bg_meta = Arc::clone(meta);
    let bg_title_mutex = Arc::clone(title_persist_mutex);
    let bg_event_tx = event_tx.clone();
    let bg_sid = session_id.to_owned();
    let bg_seed = seed_text.to_owned();
    tokio::spawn(async move {
        match run_session_title(&bg_session, "main", &bg_seed, title_model).await {
            Ok(generated) => {
                let _title_guard = bg_title_mutex.lock().await;
                let accepted = {
                    let mut m = bg_meta.write();
                    if m.manual_title {
                        false
                    } else {
                        m.title = Some(generated.clone());
                        true
                    }
                };
                if accepted {
                    persist_auto_title_patch(&bg_session, &bg_sid, &generated).await;
                    let _ = bg_event_tx.send(RuntimeEvent::SessionTitleUpdated {
                        session_id: bg_sid,
                        title: generated,
                        is_manual: false,
                    });
                }
            }
            Err(err) => {
                tracing::debug!(
                    session_id = %bg_sid,
                    error = %err,
                    "async session title generation skipped; keeping fallback title"
                );
            }
        }
    });
}

fn read_prompt_usage(
    session: &Session,
    conversation_id: Option<&str>,
    turn_id: Option<&str>,
) -> PromptUsage {
    let u = session
        .usage(conversation_id, turn_id)
        .unwrap_or_else(|_| json!({}));
    parse_prompt_usage(&u)
}

fn read_goal_usage_totals(session: &Session) -> GoalUsageTotals {
    let usage = read_prompt_usage(session, None, None);
    GoalUsageTotals::from_prompt_usage_model(&usage.totals)
}

