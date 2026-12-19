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
    PlanApprovalOutcome, PlanDecisionReceipt, RewindPointInfo, RuntimeEvent, RuntimeEventEnvelope,
    RuntimeEventSender, SafePointEntry, SessionRuntimeSnapshot, SubagentEntry,
    TimelineCatalogEntry, ToolCallLifecycle, ToolCallSchedule, TranscriptMessage,
    TranscriptToolCall,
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

/// Live in-process prompt/turn status snapshot returned to Pager's `QueryPromptStatus` watchdog.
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
        let (raw_tx, _) = broadcast::channel(1024);
        let event_tx = RuntimeEventSender::new(raw_tx);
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

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEventEnvelope> {
        self.event_tx.subscribe()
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

    /// Compute the process-wide `McpPool` configs across all open sessions: an MCP server stays
    /// connected if ANY open session resolves it as enabled (or disk config enables it when no
    /// sessions are open). Individual sessions enforce their own visibility via Solaris
    /// branch-scoped `OverrideScope::Session` group overrides.
    async fn effective_mcp_configs_for_pool(
        &self,
        disk_servers: &IndexMap<String, config_types::McpServerConfig>,
    ) -> IndexMap<String, config_types::McpServerConfig> {
        let sessions = self.all_open_sessions().await;
        if sessions.is_empty() {
            return disk_servers.clone();
        }
        let overlays: Vec<SessionOverlay> =
            sessions.iter().map(|s| s.overlay.read().clone()).collect();
        let mut out = IndexMap::with_capacity(disk_servers.len());
        for (name, cfg) in disk_servers {
            let mut eff = cfg.clone();
            eff.enabled = overlays
                .iter()
                .any(|ov| ov.resolve_mcp_server(name, cfg.enabled).0);
            out.insert(name.clone(), eff);
        }
        out
    }

    /// Non-blocking background sync of `McpPool` respecting all open session overlays.
    pub async fn sync_mcp_servers_background(self: &Arc<Self>, cwd: &Path) {
        self.ensure_background_services();
        let disk_servers = self.config.read().mcp_servers.clone();
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        let _ = self.mcp_pool.sync_configs_background(effective, cwd);
    }

    pub async fn sync_mcp_servers(&self, cwd: &Path) {
        let disk_servers = self.config.read().mcp_servers.clone();
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        self.mcp_pool.sync_configs(effective, cwd).await;
    }

    /// Synchronize MCP servers in the background without blocking interactive startup;
    /// `grace` is retained for backwards callers and only waits if non-zero.
    pub async fn sync_mcp_servers_bounded(self: &Arc<Self>, cwd: &Path, grace: Duration) {
        self.ensure_background_services();
        let disk_servers = self.config.read().mcp_servers.clone();
        if disk_servers.is_empty() {
            return;
        }
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        let handles = self.mcp_pool.sync_configs_background(effective, cwd);
        if !grace.is_zero() {
            let _ = tokio::time::timeout(grace, async move {
                for h in handles {
                    let _ = h.await;
                }
            })
            .await;
        }
    }

    pub async fn list_agents(&self) -> Vec<AgentDefinition> {
        if let Some(state) = self.active_state().await {
            state.agent_defs.read().clone()
        } else {
            let cwd = self.base_cwd.read().clone();
            crate::presets::discover_agent_catalog(&cwd, &[], None)
        }
    }

    pub async fn list_hooks(&self) -> crate::types::HooksListResponse {
        self.list_hooks_for(None).await
    }

    pub async fn list_hooks_for(
        &self,
        session_id: Option<&str>,
    ) -> crate::types::HooksListResponse {
        if let Some(state) = self.resolve_optional_session(session_id).await {
            state.hooks.list_hooks()
        } else {
            let cwd = self.base_cwd.read().clone();
            RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home).list_hooks()
        }
    }

    pub async fn apply_hooks_action(
        &self,
        action: crate::types::HooksAction,
    ) -> crate::types::ActionOutcome {
        self.apply_hooks_action_with_scope_for(None, action, OverrideScopeKind::GlobalDisk)
            .await
    }

    pub async fn apply_hooks_action_with_scope(
        &self,
        action: crate::types::HooksAction,
        scope: OverrideScopeKind,
    ) -> crate::types::ActionOutcome {
        self.apply_hooks_action_with_scope_for(None, action, scope)
            .await
    }

    pub async fn apply_hooks_action_with_scope_for(
        &self,
        session_id: Option<&str>,
        action: crate::types::HooksAction,
        scope: OverrideScopeKind,
    ) -> crate::types::ActionOutcome {
        let outcome = match (action.clone(), scope) {
            (crate::types::HooksAction::Enable { hook_name }, OverrideScopeKind::Session) => {
                self.set_hook_session_override_for(session_id, &hook_name, TriStateOverride::Enabled)
                    .await
            }
            (crate::types::HooksAction::Disable { hook_name }, OverrideScopeKind::Session) => {
                self.set_hook_session_override_for(
                    session_id,
                    &hook_name,
                    TriStateOverride::Disabled,
                )
                .await
            }
            (
                crate::types::HooksAction::ToggleSource {
                    hook_names,
                    disable,
                },
                OverrideScopeKind::Session,
            ) => {
                let target = if disable {
                    TriStateOverride::Disabled
                } else {
                    TriStateOverride::Enabled
                };
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    {
                        let mut ov = state.overlay.write();
                        for name in &hook_names {
                            ov.set_hook(name, target);
                        }
                        state.hooks.apply_session_overlay(&ov);
                    }
                    crate::types::ActionOutcome {
                        status: crate::types::OutcomeStatus::Success,
                        message: format!(
                            "{} {} hook(s) (this session)",
                            if disable { "Disabled" } else { "Enabled" },
                            hook_names.len()
                        ),
                        requires_reload: false,
                        requires_restart: false,
                    }
                } else {
                    crate::types::ActionOutcome {
                        status: crate::types::OutcomeStatus::ValidationError,
                        message: "No active session for session-scoped hook override".to_owned(),
                        requires_reload: false,
                        requires_restart: false,
                    }
                }
            }
            (act, _) => {
                let is_trust_grant = matches!(act, crate::types::HooksAction::TrustProject);
                // GlobalDisk (or Reload / Add / Remove / TrustProject): mutate disk & clear redundant session overlay keys.
                let outcome = if let Some(state) = self.resolve_optional_session(session_id).await {
                    let res = state.hooks.apply_action(act.clone());
                    if res.status == crate::types::OutcomeStatus::Success {
                        let mut ov = state.overlay.write();
                        match &act {
                            crate::types::HooksAction::Enable { hook_name }
                            | crate::types::HooksAction::Disable { hook_name } => {
                                ov.set_hook(hook_name, TriStateOverride::Inherit);
                            }
                            crate::types::HooksAction::ToggleSource { hook_names, .. } => {
                                for name in hook_names {
                                    ov.set_hook(name, TriStateOverride::Inherit);
                                }
                            }
                            _ => {}
                        }
                        state.hooks.apply_session_overlay(&ov);
                        // Reload peer open sessions from disk while preserving their overlays.
                        for peer in self.all_open_sessions().await {
                            if peer.session_id != state.session_id {
                                peer.hooks.reload();
                            }
                        }
                    }
                    res
                } else {
                    let cwd = self.base_cwd.read().clone();
                    RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home).apply_action(act)
                };
                if is_trust_grant && outcome.status == crate::types::OutcomeStatus::Success {
                    // Project trust unlocks project-scoped `.grow/skills/`; refresh live skills immediately.
                    for open in self.all_open_sessions().await {
                        let _ = self.refresh_active_skills_surface(&open).await;
                    }
                }
                let config_file = self.grow_home.join("config.toml");
                if let Ok(bytes) = std::fs::read(&config_file) {
                    self.echo_guard.record_write(&config_file, &bytes);
                }
                outcome
            }
        };
        let list = self.list_hooks_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(list));
        outcome
    }

    pub async fn reset_hook_override(&self, hook_name: &str) -> crate::types::ActionOutcome {
        self.reset_hook_override_for(None, hook_name).await
    }

    pub async fn reset_hook_override_for(
        &self,
        session_id: Option<&str>,
        hook_name: &str,
    ) -> crate::types::ActionOutcome {
        let outcome = self
            .set_hook_session_override_for(session_id, hook_name, TriStateOverride::Inherit)
            .await;
        let list = self.list_hooks_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(list));
        outcome
    }

    async fn set_hook_session_override_for(
        &self,
        session_id: Option<&str>,
        hook_name: &str,
        override_state: TriStateOverride,
    ) -> crate::types::ActionOutcome {
        let Some(state) = self.resolve_optional_session(session_id).await else {
            return crate::types::ActionOutcome {
                status: crate::types::OutcomeStatus::ValidationError,
                message: "No active session for session-scoped hook override".to_owned(),
                requires_reload: false,
                requires_restart: false,
            };
        };
        {
            let mut ov = state.overlay.write();
            ov.set_hook(hook_name, override_state);
            state.hooks.apply_session_overlay(&ov);
        }
        let msg = match override_state {
            TriStateOverride::Enabled => format!("Enabled hook '{hook_name}' (this session)"),
            TriStateOverride::Disabled => format!("Disabled hook '{hook_name}' (this session)"),
            TriStateOverride::Inherit => format!("Reset hook '{hook_name}' to global config"),
        };
        crate::types::ActionOutcome {
            status: crate::types::OutcomeStatus::Success,
            message: msg,
            requires_reload: false,
            requires_restart: false,
        }
    }

    pub async fn list_mcp_servers_info(&self) -> crate::types::McpServersListResponse {
        self.list_mcp_servers_info_for(None).await
    }

    pub async fn list_mcp_servers_info_for(
        &self,
        session_id: Option<&str>,
    ) -> crate::types::McpServersListResponse {
        let cfg = self.config.read().clone();
        let overlay = self
            .resolve_optional_session(session_id)
            .await
            .map(|s| s.overlay.read().clone())
            .unwrap_or_default();
        let live_servers = self.mcp_pool.list_servers_now();
        let mut servers = Vec::with_capacity(cfg.mcp_servers.len());
        for (name, server_cfg) in &cfg.mcp_servers {
            let (effective_enabled, provenance) = overlay.resolve_mcp_server(name, server_cfg.enabled);
            let status_entry = live_servers.iter().find(|s| &s.name == name);
            let status = if !effective_enabled {
                Some(crate::types::McpSessionStatus::Unavailable)
            } else {
                status_entry.map(|s| match s.status {
                    mcp::McpServerStatus::Ready { .. } => crate::types::McpSessionStatus::Ready,
                    mcp::McpServerStatus::Connecting => crate::types::McpSessionStatus::Initializing,
                    mcp::McpServerStatus::Failed { .. } | mcp::McpServerStatus::Disabled => {
                        crate::types::McpSessionStatus::Unavailable
                    }
                })
            };
            let disk_disabled_tools = cfg
                .mcp_disabled_tools
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let tools: Vec<crate::types::McpToolInfo> = status_entry
                .map(|s| {
                    s.tools
                        .iter()
                        .map(|t| {
                            let canonical_name = canonical_mcp_tool_name(&t.server_name, &t.tool_name);
                            let disk_tool_enabled = !disk_disabled_tools.iter().any(|d| {
                                d == &t.tool_name || d == &t.qualified_name || d == &canonical_name
                            });
                            let (tool_enabled, tool_prov) =
                                overlay.resolve_mcp_tool(name, &t.tool_name, disk_tool_enabled);
                            crate::types::McpToolInfo {
                                name: t.tool_name.clone(),
                                description: if t.description.is_empty() {
                                    None
                                } else {
                                    Some(t.description.clone())
                                },
                                enabled: tool_enabled,
                                disk_enabled: disk_tool_enabled,
                                provenance: tool_prov,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            servers.push(crate::types::McpServerInfo {
                name: name.clone(),
                enabled: effective_enabled,
                disk_enabled: server_cfg.enabled,
                provenance,
                status,
                tool_count: tools.len(),
                tools,
                config_source: Some("config.toml".to_owned()),
            });
        }
        crate::types::McpServersListResponse { servers }
    }

    pub async fn list_skills_with_overrides(
        &self,
    ) -> (Vec<SkillInfo>, BTreeMap<String, TriStateOverride>) {
        self.list_skills_with_overrides_for(None).await
    }

    pub async fn list_skills_with_overrides_for(
        &self,
        session_id: Option<&str>,
    ) -> (Vec<SkillInfo>, BTreeMap<String, TriStateOverride>) {
        if let Some(state) = self.resolve_optional_session(session_id).await {
            let overlay = state.overlay.read().clone();
            let mut skills = state.available_skills.read().clone();
            apply_skill_overlay(&mut skills, &overlay);
            return (skills, overlay.skills);
        }
        let cfg = self.config.read().clone();
        let cwd = self.base_cwd.read().clone();
        let skills = discover_available_skills_in_home(&self.grow_home, &cwd, &cfg).await;
        (skills, BTreeMap::new())
    }

    pub async fn session_overlay_snapshot(&self) -> SessionOverlay {
        self.session_overlay_snapshot_for(None).await
    }

    pub async fn session_overlay_snapshot_for(&self, session_id: Option<&str>) -> SessionOverlay {
        self.resolve_optional_session(session_id)
            .await
            .map(|s| s.overlay.read().clone())
            .unwrap_or_default()
    }

    /// Inspect resolved tools in the active Solaris v0.8.0 session (`session.list_tools`).
    pub async fn active_session_tools(&self) -> anyhow::Result<Vec<SessionToolEntry>> {
        self.active_session_tools_for(None).await
    }

    pub async fn active_session_tools_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<Vec<SessionToolEntry>> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .list_tools(Some("main"), None)
            .map_err(|e| anyhow::anyhow!("list_tools failed ({}): {e}", e.code))
    }

    /// Inspect server-registered Solaris v0.9.0 skills for the focused session.
    pub async fn active_server_skills(&self) -> anyhow::Result<Vec<solaris_agent::SkillSummary>> {
        let state = self.require_active().await?;
        state
            .server
            .list_skills(None)
            .map_err(|e| anyhow::anyhow!("list_skills failed ({}): {e}", e.code))
    }

    /// Toggle an MCP server with explicit scope (`Session` or `GlobalDisk`).
    pub async fn set_mcp_server_enabled(
        self: &Arc<Self>,
        server_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.set_mcp_server_enabled_for(None, server_name, enabled, scope)
            .await
    }

    pub async fn set_mcp_server_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let cwd = self.effective_watch_cwd().await;
        let group_id = mcp_tool_group_id(server_name);
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                let target = TriStateOverride::from_enabled(enabled);
                state.overlay.write().set_mcp_server(server_name, target);
                state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new().with_group(&group_id, target.to_tool_override_state()),
                        OverrideScope::Session,
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("set_overrides failed ({}): {e}", e.code))?;
                let _ = state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new()
                            .with_group(&group_id, ToolOverrideState::Inherit),
                        OverrideScope::Memory,
                    )
                    .await;
                // Demand-driven background sync in McpPool (respecting union across all open sessions).
                self.sync_mcp_servers_background(&cwd).await;
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_mcp_server_enabled_in_home(
                    &self.grow_home,
                    server_name,
                    enabled,
                    &cwd,
                    Some(&self.echo_guard),
                )
                .await?;
                // Clear redundant session overrides on the targeted session so provenance returns to Disk.
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_mcp_server(server_name, TriStateOverride::Inherit);
                    let clear_patch = SessionOverridesPatch::new()
                        .with_group(&group_id, ToolOverrideState::Inherit);
                    let _ = state
                        .session
                        .set_overrides(clear_patch.clone(), OverrideScope::Session)
                        .await;
                    let _ = state
                        .session
                        .set_overrides(clear_patch, OverrideScope::Memory)
                        .await;
                }
                let _ = self.reload_config(Some(&cwd));
                self.sync_mcp_servers_background(&cwd).await;
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
        }
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Clear a session-only override for an MCP server, returning it to `Disk` authority.
    pub async fn reset_mcp_server_override(
        self: &Arc<Self>,
        server_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.reset_mcp_server_override_for(None, server_name).await
    }

    pub async fn reset_mcp_server_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let state = self.session_state(session_id).await?;
        let cwd = state.cwd.clone();
        let group_id = mcp_tool_group_id(server_name);
        state
            .overlay
            .write()
            .set_mcp_server(server_name, TriStateOverride::Inherit);
        let clear_patch =
            SessionOverridesPatch::new().with_group(&group_id, ToolOverrideState::Inherit);
        state
            .session
            .set_overrides(clear_patch.clone(), OverrideScope::Session)
            .await
            .map_err(|e| anyhow::anyhow!("reset override failed ({}): {e}", e.code))?;
        let _ = state
            .session
            .set_overrides(clear_patch, OverrideScope::Memory)
            .await;
        self.sync_mcp_servers_background(&cwd).await;
        let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
            .await;
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Toggle an individual MCP tool with explicit scope (`Session` or `GlobalDisk`).
    pub async fn set_mcp_tool_enabled(
        self: &Arc<Self>,
        server_name: &str,
        tool_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.set_mcp_tool_enabled_for(None, server_name, tool_name, enabled, scope)
            .await
    }

    pub async fn set_mcp_tool_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        tool_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let cwd = self.effective_watch_cwd().await;
        let canonical_name = canonical_mcp_tool_name(server_name, tool_name);
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                let target = TriStateOverride::from_enabled(enabled);
                state
                    .overlay
                    .write()
                    .set_mcp_tool(server_name, tool_name, target);
                // Rebuild server group so a disk-disabled tool overridden to Enabled enters the group.
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
                state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new().with_tool(&canonical_name, target.to_tool_override_state()),
                        OverrideScope::Session,
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("set_overrides tool failed ({}): {e}", e.code))?;
                let _ = state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new()
                            .with_tool(&canonical_name, ToolOverrideState::Inherit),
                        OverrideScope::Memory,
                    )
                    .await;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_mcp_tool_toggle_in_home(
                    &self.grow_home,
                    server_name,
                    tool_name,
                    enabled,
                    &cwd,
                    Some(&self.echo_guard),
                )
                .await?;
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_mcp_tool(server_name, tool_name, TriStateOverride::Inherit);
                    let clear_patch = SessionOverridesPatch::new()
                        .with_tool(&canonical_name, ToolOverrideState::Inherit);
                    let _ = state
                        .session
                        .set_overrides(clear_patch.clone(), OverrideScope::Session)
                        .await;
                    let _ = state
                        .session
                        .set_overrides(clear_patch, OverrideScope::Memory)
                        .await;
                }
                let _ = self.reload_config(Some(&cwd));
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
        }
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    pub async fn reset_mcp_tool_override(
        self: &Arc<Self>,
        server_name: &str,
        tool_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.reset_mcp_tool_override_for(None, server_name, tool_name)
            .await
    }

    pub async fn reset_mcp_tool_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        tool_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let state = self.session_state(session_id).await?;
        let canonical_name = canonical_mcp_tool_name(server_name, tool_name);
        state
            .overlay
            .write()
            .set_mcp_tool(server_name, tool_name, TriStateOverride::Inherit);
        let clear_patch =
            SessionOverridesPatch::new().with_tool(&canonical_name, ToolOverrideState::Inherit);
        state
            .session
            .set_overrides(clear_patch.clone(), OverrideScope::Session)
            .await
            .map_err(|e| anyhow::anyhow!("reset tool override failed ({}): {e}", e.code))?;
        let _ = state
            .session
            .set_overrides(clear_patch, OverrideScope::Memory)
            .await;
        let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
            .await;
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Enable, disable, or reset (`Inherit`) a built-in core tool for the target session via
    /// Solaris branch-scoped `OverrideScope::Session` (survives `--resume`, `/fork`, and `/rewind`).
    pub async fn set_tool_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        tool_name: &str,
        override_state: TriStateOverride,
    ) -> anyhow::Result<solaris_agent::SessionOverridesView> {
        let state = self.session_state(session_id).await?;
        let view = state
            .session
            .set_overrides(
                SessionOverridesPatch::new().with_tool(tool_name, override_state.to_tool_override_state()),
                OverrideScope::Session,
            )
            .await
            .map_err(|e| anyhow::anyhow!("set_tool_override failed ({}): {e}", e.code))?;
        // The Goal lifecycle owns its memory override independently of user settings.
        if tool_name != GET_GOAL_TOOL_NAME {
            let _ = state
                .session
                .set_overrides(
                    SessionOverridesPatch::new().with_tool(tool_name, ToolOverrideState::Inherit),
                    OverrideScope::Memory,
                )
                .await;
        }
        state.overlay.write().set_core_tool(tool_name, override_state);
        Ok(view)
    }

    /// Inspect the current Solaris 3-layer tool override state for a session.
    pub async fn session_overrides_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<solaris_agent::SessionOverridesView> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .overrides()
            .map_err(|e| anyhow::anyhow!("read session overrides failed ({}): {e}", e.code))
    }

    /// Update durable positive-integer (`>= 1`) session hard limits via Solaris `Session::update_limits`.
    ///
    /// Explicitly decoupled from Goal's resettable soft budgets: keys cannot be deleted via `null`,
    /// only raised or lowered to another positive integer.
    pub async fn update_session_limits_for(
        &self,
        session_id: Option<&str>,
        patch: crate::types::SessionLimitsPatch,
    ) -> anyhow::Result<BTreeMap<String, u64>> {
        patch.validate().map_err(|e| anyhow::anyhow!(e))?;
        let state = self.session_state(session_id).await?;
        if patch.is_empty() {
            return Ok(state.meta.read().limit_overrides.clone());
        }
        let updated = state
            .session
            .update_limits(patch.to_runtime_json())
            .await
            .map_err(|e| anyhow::anyhow!("update_limits failed ({}): {e}", e.code))?;
        let mut merged = BTreeMap::new();
        if let Some(obj) = updated.as_object() {
            for (k, v) in obj {
                if let Some(n) = v.as_u64() {
                    merged.insert(k.clone(), n);
                }
            }
        }
        let meta_snap = {
            let mut m = state.meta.write();
            m.limit_overrides = merged.clone();
            m.updated_at_ms = chrono::Utc::now().timestamp_millis();
            m.clone()
        };
        persist_session_metadata(&state.session, &meta_snap).await;
        Ok(merged)
    }

    /// Return the currently mirrored durable session hard limit overrides (without writing to the journal).
    pub async fn session_limits_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<BTreeMap<String, u64>> {
        let state = self.session_state(session_id).await?;
        Ok(state.meta.read().limit_overrides.clone())
    }

    /// Add or update an MCP server on disk, suppress watcher echo, reload config, and sync in background.
    pub async fn upsert_mcp_server(
        self: &Arc<Self>,
        name: &str,
        server_cfg: &config_types::McpServerConfig,
    ) -> anyhow::Result<()> {
        let cwd = self.effective_watch_cwd().await;
        let path = self.grow_home.join("config.toml");
        crate::config::save_mcp_server_config_at_with_guard(
            &path,
            name,
            server_cfg,
            Some(&self.echo_guard),
        )
        .await?;
        let _ = self.reload_config(Some(&cwd));
        self.sync_mcp_servers_background(&cwd).await;
        let resp = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp));
        Ok(())
    }

    /// Delete an MCP server from disk, clear session overrides across open sessions, remove its
    /// dynamic tool group, and sync `McpPool` in background.
    pub async fn delete_mcp_server(self: &Arc<Self>, server_name: &str) -> anyhow::Result<()> {
        let cwd = self.effective_watch_cwd().await;
        let path = self.grow_home.join("config.toml");
        crate::config::delete_mcp_server_config_at_with_guard(
            &path,
            server_name,
            Some(&self.echo_guard),
        )
        .await?;
        let gid = mcp_tool_group_id(server_name);
        for state in self.all_open_sessions().await {
            state
                .overlay
                .write()
                .set_mcp_server(server_name, TriStateOverride::Inherit);
            let clear_patch =
                SessionOverridesPatch::new().with_group(&gid, ToolOverrideState::Inherit);
            let _ = state
                .session
                .set_overrides(clear_patch.clone(), OverrideScope::Session)
                .await;
            let _ = state
                .session
                .set_overrides(clear_patch, OverrideScope::Memory)
                .await;
        }
        let _ = self.reload_config(Some(&cwd));
        self.sync_mcp_servers_background(&cwd).await;
        let removed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&HashSet::new(), &removed)
            .await;
        let resp = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp));
        Ok(())
    }

    /// Toggle a skill with explicit scope (`Session` or `GlobalDisk`) and atomically
    /// refresh open session skills via Solaris pure in-memory `UpdateSurfacePatch::with_skills`.
    pub async fn set_skill_enabled(
        self: &Arc<Self>,
        skill_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        self.set_skill_enabled_for(None, skill_name, enabled, scope)
            .await
    }

    pub async fn set_skill_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        skill_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        let cwd = self.effective_watch_cwd().await;
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                state
                    .overlay
                    .write()
                    .set_skill(skill_name, TriStateOverride::from_enabled(enabled));
                self.refresh_active_skills_surface(&state).await?;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_skill_toggle_in_home(
                    &self.grow_home,
                    skill_name,
                    enabled,
                    Some(&self.echo_guard),
                )
                .await?;
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_skill(skill_name, TriStateOverride::Inherit);
                }
                let _ = self.reload_config(Some(&cwd));
                for state in self.all_open_sessions().await {
                    let _ = self.refresh_active_skills_surface(&state).await;
                }
            }
        }
        let (skills, overrides) = self.list_skills_with_overrides_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
            skills: skills.clone(),
            session_overrides: overrides,
        });
        Ok(skills)
    }

    pub async fn reset_skill_override(
        self: &Arc<Self>,
        skill_name: &str,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        self.reset_skill_override_for(None, skill_name).await
    }

    pub async fn reset_skill_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        skill_name: &str,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        let state = self.session_state(session_id).await?;
        state
            .overlay
            .write()
            .set_skill(skill_name, TriStateOverride::Inherit);
        self.refresh_active_skills_surface(&state).await?;
        let (skills, overrides) = self.list_skills_with_overrides_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
            skills: skills.clone(),
            session_overrides: overrides,
        });
        Ok(skills)
    }

    async fn reconcile_all_mcp_groups_into_active(&self) {
        let names: HashSet<String> = self
            .config
            .read()
            .mcp_servers
            .keys()
            .cloned()
            .collect();
        self.reconcile_mcp_servers_into_active(&names, &HashSet::new())
            .await;
    }

    async fn reconcile_mcp_servers_into_active(
        &self,
        changed_servers: &HashSet<String>,
        removed_servers: &HashSet<String>,
    ) {
        let _guard = self.reconcile_lock.lock().await;
        let open_sessions = self.all_open_sessions().await;
        self.apply_mcp_groups(&open_sessions, changed_servers, removed_servers)
            .await;
    }

    // Caller holds reconcile_lock so an earlier snapshot cannot overwrite a later one.
    async fn apply_mcp_groups(
        &self,
        open_sessions: &[Arc<ActiveSessionState>],
        changed_servers: &HashSet<String>,
        removed_servers: &HashSet<String>,
    ) {
        if open_sessions.is_empty() || (changed_servers.is_empty() && removed_servers.is_empty()) {
            return;
        }
        let cfg = self.config.read().clone();
        let live_snaps = self.mcp_pool.list_servers_now();

        for state in open_sessions {
            let overlay = state.overlay.read().clone();
            let mut patch = UpdateSurfacePatch::new();
            let mut has_changes = false;

            for removed in removed_servers {
                let gid = mcp_tool_group_id(removed);
                patch = patch.remove_tool_group(gid);
                has_changes = true;
            }

            for server_name in changed_servers {
                let gid = mcp_tool_group_id(server_name);
                let Some(server_cfg) = cfg.mcp_servers.get(server_name) else {
                    patch = patch.remove_tool_group(gid);
                    has_changes = true;
                    continue;
                };
                let snap_opt = live_snaps.iter().find(|s| &s.name == server_name);
                let tools: &[mcp::McpToolDescriptor] = snap_opt
                    .filter(|s| matches!(s.status, mcp::McpServerStatus::Ready { .. }))
                    .map(|s| s.tools.as_slice())
                    .unwrap_or(&[]);
                if tools.is_empty() {
                    // A replacement connection cannot inherit the retired catalog.
                    patch = patch.remove_tool_group(gid);
                    has_changes = true;
                    continue;
                }
                let disabled_tools = cfg
                    .mcp_disabled_tools
                    .get(server_name)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let upd = build_mcp_tool_group_update(
                    server_name,
                    tools,
                    server_cfg.enabled,
                    disabled_tools,
                    &overlay,
                    &self.mcp_pool,
                    &state.cwd,
                    &state.hooks,
                    &state.gate,
                    &state.core_tool_names_set,
                );
                patch = patch.with_tool_group(gid, upd);
                has_changes = true;
            }

            if has_changes
                && let Err(err) = state.server.update_surface(patch).await
            {
                tracing::warn!(
                    session_id = %state.session_id,
                    error = %err,
                    "update_surface for dynamic MCP tool groups failed"
                );
            }
        }
    }

    /// Re-discover effective skills (`Disk ⊕ SessionOverlay`, respecting workspace trust) and
    /// apply pure in-memory `AgentServer::update_surface(UpdateSurfacePatch::with_skills)`.
    async fn refresh_active_skills_surface(&self, state: &Arc<ActiveSessionState>) -> anyhow::Result<()> {
        let _guard = self.reconcile_lock.lock().await;
        let cfg = self.config.read().clone();
        let overlay = state.overlay.read().clone();
        let mut skills =
            discover_available_skills_in_home(&self.grow_home, &state.cwd, &cfg).await;
        apply_skill_overlay(&mut skills, &overlay);
        let (skill_defs, skills_knowledge) = build_skills_surface(&skills);
        *state.available_skills.write() = skills;

        let profile_default_model = resolve_profile_default_model(&cfg, &cfg.models);
        let default_root_agent = state
            .agent_defs
            .read()
            .iter()
            .find(|d| d.name == "grow")
            .cloned()
            .unwrap_or_else(AgentDefinition::default_grow_build);

        let profiles = build_runtime_profiles(
            &default_root_agent.name,
            state.primary_presets.read().clone(),
            &state.subagent_entries.read(),
            &profile_default_model,
            &cfg,
            &cfg.models,
            &state.all_tool_names,
            &state.read_only_tool_names,
            &state.serial_tool_names,
            state.cli_tools.as_deref(),
            state.cli_disallowed_tools.as_deref(),
            state.output_schema.clone(),
            skills_knowledge,
            state.max_turns_override,
            Arc::clone(&state.hooks),
            Arc::clone(&state.draft_queue),
            Arc::clone(&state.goal),
            Arc::clone(&state.meta),
            Arc::clone(&state.gate),
            self.event_tx.scoped(&state.session_id),
        )?;

        let patch = UpdateSurfacePatch::new()
            .with_skills(skill_defs)
            .with_profiles(profiles);
        state
            .server
            .update_surface(patch)
            .await
            .map_err(|e| anyhow::anyhow!("update_surface(skills) failed ({}): {e}", e.code))?;
        Ok(())
    }

    /// Reconcile live runtime state against all disk config, MCP, skills, hooks, and agents
    /// without disturbing active conversation history or ephemeral `SessionOverlay` overrides.
    pub async fn reconcile_from_disk(self: &Arc<Self>) -> anyhow::Result<Vec<ConfigDomain>> {
        self.reconcile_from_disk_with_hint(WatchDiff {
            config_changed: true,
            skills_changed: true,
            hooks_changed: true,
            agents_changed: true,
        })
        .await
    }

    async fn reconcile_from_disk_with_hint(
        self: &Arc<Self>,
        hint: WatchDiff,
    ) -> anyhow::Result<Vec<ConfigDomain>> {
        let cwd = self.effective_watch_cwd().await;
        let mut changed_domains: Vec<ConfigDomain> = Vec::new();

        let prev_cfg = self.config.read().clone();
        let prev_hashes = self.domain_hashes.read().clone();

        let next_cfg = if hint.config_changed {
            match RuntimeConfig::load_in(&self.grow_home, Some(&cwd)) {
                Ok(parsed) => {
                    let next_hashes = ConfigDomainHashes::from_config(&parsed);
                    changed_domains.extend(prev_hashes.diff_domains(&next_hashes));
                    *self.domain_hashes.write() = next_hashes;
                    *self.config.write() = parsed.clone();
                    parsed
                }
                Err(err) => {
                    anyhow::bail!("config reload parse error (keeping previous snapshot): {err}");
                }
            }
        } else {
            prev_cfg.clone()
        };

        if hint.skills_changed && !changed_domains.contains(&ConfigDomain::Skills) {
            changed_domains.push(ConfigDomain::Skills);
        }
        if hint.hooks_changed && !changed_domains.contains(&ConfigDomain::Hooks) {
            changed_domains.push(ConfigDomain::Hooks);
        }
        if hint.agents_changed && !changed_domains.contains(&ConfigDomain::Agents) {
            changed_domains.push(ConfigDomain::Agents);
        }

        if changed_domains.is_empty() {
            return Ok(changed_domains);
        }

        self.invalidate_prompt_catalog_cache();

        let open_sessions = self.all_open_sessions().await;
        let active_state = self.active_state().await;

        // 1. Permissions domain -> update live gate rules, subagent mode & classifier in-place across all open sessions.
        if changed_domains.contains(&ConfigDomain::Permissions) {
            for state in &open_sessions {
                *state.gate.permission_rules.write() = next_cfg.permission_rules.clone();
                *state.gate.subagent_permission_mode.write() = next_cfg.subagent_permission_mode;
                *state.gate.classifier_model.write() = next_cfg.classifier_model.clone();
                state.gate.bump_permission_mode_epoch();
            }
        }

        // 2. Hooks domain -> reload disk hooks across all open sessions while preserving each SessionOverlay.
        if changed_domains.contains(&ConfigDomain::Hooks) {
            for state in &open_sessions {
                state.hooks.reload();
            }
            let hooks_list = self.list_hooks().await;
            let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(hooks_list));
        }

        // 3. MCP domain -> sync pool in background + update dynamic tool groups across all open sessions.
        if changed_domains.contains(&ConfigDomain::Mcp) {
            self.sync_mcp_servers_background(&cwd).await;
            let mut changed_names: HashSet<String> = next_cfg.mcp_servers.keys().cloned().collect();
            let mut removed_names: HashSet<String> = HashSet::new();
            for old_name in prev_cfg.mcp_servers.keys() {
                if !next_cfg.mcp_servers.contains_key(old_name) {
                    removed_names.insert(old_name.clone());
                    changed_names.remove(old_name);
                }
            }
            self.reconcile_mcp_servers_into_active(&changed_names, &removed_names)
                .await;
            let mcp_info = self.list_mcp_servers_info().await;
            let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(mcp_info));
        }

        // 4. Models / Retry / Skills / Agents / MCP empty<->non-empty transition ->
        //    atomic `AgentServer::update_surface` across all open sessions.
        let mcp_presence_crossed = prev_cfg.mcp_servers.is_empty() != next_cfg.mcp_servers.is_empty();
        let needs_surface_update = mcp_presence_crossed
            || changed_domains.iter().any(|d| {
                matches!(
                    d,
                    ConfigDomain::Models
                        | ConfigDomain::Retry
                        | ConfigDomain::Skills
                        | ConfigDomain::Agents
                )
            });
        if needs_surface_update {
            let models_changed = changed_domains.contains(&ConfigDomain::Models);
            let skills_changed = changed_domains.contains(&ConfigDomain::Skills);
            let agents_changed = changed_domains.contains(&ConfigDomain::Agents);
            let available_models_snapshot: Vec<ModelInfo> = if models_changed {
                next_cfg
                    .models
                    .values()
                    .map(ModelInfo::from_resolved)
                    .collect()
            } else {
                Vec::new()
            };
            for state in &open_sessions {
                let _guard = self.reconcile_lock.lock().await;
                let overlay = state.overlay.read().clone();
                state
                    .gate
                    .set_goal_verify_completion(next_cfg.goal_verify_completion);

                let providers = if models_changed {
                    // Additively retain credentials so in-flight `pinned_core` turns can still
                    // authenticate against a removed model until their active turn settles.
                    let mut creds = state.known_credentials.write();
                    for (k, entry) in &next_cfg.models {
                        creds.insert(k.clone(), entry.clone());
                    }
                    drop(creds);
                    *state.live_models.write() = next_cfg.models.clone();
                    let provider_defaults = next_cfg.provider_default_groups();
                    Some(build_runtime_providers(&next_cfg.models, &provider_defaults))
                } else {
                    None
                };

                if models_changed || agents_changed || skills_changed {
                    let active_agent_snap = state.active_agent.read().clone();
                    let catalog = build_session_prompt_catalog_in(
                        &self.grow_home,
                        &state.cwd,
                        &next_cfg,
                        state.template_renderer.clone(),
                        state.is_non_interactive,
                        &state.cli_agents,
                        Some(&active_agent_snap),
                        state.extra_rules.as_deref(),
                    )
                    .await;
                    let mut skills = catalog.available_skills;
                    apply_skill_overlay(&mut skills, &overlay);
                    *state.agent_defs.write() = catalog.agent_defs;
                    *state.primary_presets.write() = catalog.primary_presets;
                    *state.subagent_entries.write() = catalog.subagent_entries;
                    *state.agents_md_section.write() = catalog.agents_md_section;
                    *state.available_skills.write() = skills;
                }

                let (skill_defs, skills_knowledge) =
                    build_skills_surface(&state.available_skills.read());
                let profile_default_model = resolve_profile_default_model(&next_cfg, &next_cfg.models);
                let default_root_agent = state
                    .agent_defs
                    .read()
                    .iter()
                    .find(|d| d.name == "grow")
                    .cloned()
                    .unwrap_or_else(AgentDefinition::default_grow_build);

                let profiles = build_runtime_profiles(
                    &default_root_agent.name,
                    state.primary_presets.read().clone(),
                    &state.subagent_entries.read(),
                    &profile_default_model,
                    &next_cfg,
                    &next_cfg.models,
                    &state.all_tool_names,
                    &state.read_only_tool_names,
                    &state.serial_tool_names,
                    state.cli_tools.as_deref(),
                    state.cli_disallowed_tools.as_deref(),
                    state.output_schema.clone(),
                    skills_knowledge,
                    state.max_turns_override,
                    Arc::clone(&state.hooks),
                    Arc::clone(&state.draft_queue),
                    Arc::clone(&state.goal),
                    Arc::clone(&state.meta),
                    Arc::clone(&state.gate),
                    self.event_tx.scoped(&state.session_id),
                )?;

                let mut patch = UpdateSurfacePatch::new().with_profiles(profiles);
                if let Some(providers) = providers {
                    patch = patch.with_providers(providers);
                }
                if agents_changed {
                    patch = patch.with_workspace_instructions(state.agents_md_section.read().clone());
                }
                if skills_changed {
                    patch = patch.with_skills(skill_defs);
                }
                state
                    .server
                    .update_surface(patch)
                    .await
                    .map_err(|e| anyhow::anyhow!("update_surface failed ({}): {e}", e.code))?;

                if models_changed {
                    if has_stale_open_binding(&state.session, &next_cfg.models) {
                        // Ignore `session-busy` when a turn is in-flight; Solaris's
                        // `BindingFallbackPolicy` already handles boundary/surface materialization.
                        let _ = state.session.rebind(None, None).await;
                    }
                    sync_main_binding_into_state(state, &self.event_tx.scoped(&state.session_id))
                        .await;
                    let mut per_session_models = SessionModelState::new(
                        state.current_model.read().clone(),
                        available_models_snapshot.clone(),
                    );
                    per_session_models.current_effort = *state.current_effort.read();
                    let _ = self.event_tx.send_for(
                        &state.session_id,
                        RuntimeEvent::ModelsUpdated(per_session_models),
                    );
                }
            }

            if models_changed {
                // Unscoped catalog broadcast keeps unbound welcome tabs synchronized;
                // bound sessions already received their authoritative session-scoped update above.
                let cur_model = active_state
                    .as_ref()
                    .map(|s| s.current_model.read().clone())
                    .or_else(|| next_cfg.default_model.clone())
                    .or_else(|| next_cfg.models.keys().next().cloned())
                    .unwrap_or_default();
                let mut model_state =
                    SessionModelState::new(cur_model, available_models_snapshot);
                model_state.current_effort = active_state
                    .as_ref()
                    .and_then(|s| *s.current_effort.read());
                let _ = self.event_tx.send(RuntimeEvent::ModelsUpdated(model_state));
            }
            if changed_domains.contains(&ConfigDomain::Skills) {
                let (skills, overrides) = self.list_skills_with_overrides().await;
                let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
                    skills,
                    session_overrides: overrides,
                });
            }
        }

        let _ = self.event_tx.send(RuntimeEvent::ConfigReloaded {
            domains: changed_domains.clone(),
        });
        Ok(changed_domains)
    }

    /// Create and open a brand-new v3 Solaris `PerSessionDir` session without closing other open
    /// sessions in the controller pool, and switch focus to the newly created session.
    pub async fn new_session(
        self: &Arc<Self>,
        params: NewSessionParams,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let sid = params
            .session_id
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let base_cwd = params.cwd.unwrap_or_else(|| self.base_cwd.read().clone());

        let cli_agents = match params.cli_agents_json.as_deref() {
            Some(raw) if !raw.trim().is_empty() => parse_cli_agents_json(raw)?,
            _ => Vec::new(),
        };

        let (effective_cwd, worktree_path) = if params.create_worktree {
            let base_clone = base_cwd.clone();
            let sid_clone = sid.clone();
            let lbl = params.worktree_label.clone();
            let wt = tokio::task::spawn_blocking(move || {
                create_isolated_worktree(
                    &base_clone,
                    &sid_clone,
                    WorktreeKind::Session,
                    WorktreeCopyMode::Dirty,
                    WorktreeType::Linked,
                    None,
                    lbl.as_deref(),
                )
            })
            .await??;
            (wt.effective_cwd, Some(wt.worktree_path))
        } else {
            (base_cwd, None)
        };

        let volume_dir = session_volume_dir_in(&self.grow_home, &sid)?;
        if volume_dir.join(crate::storage::SESSION_JOURNAL_FILENAME).exists() {
            anyhow::bail!("session '{sid}' already exists");
        }

        let mut meta = GrowSessionMeta::new(&sid, &effective_cwd);
        meta.git_head = read_git_head(&effective_cwd);
        meta.worktree_branch = params.worktree_label;
        meta.worktree_path = worktree_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let behavior = params.behavior.unwrap_or(BehaviorId::Normal);
        meta.behavior = behavior;

        let state = self
            .open_or_create_volume(
                sid,
                volume_dir,
                effective_cwd,
                worktree_path,
                meta,
                true,
                params.model_override,
                params.effort_override,
                params.permission_mode,
                params.output_schema,
                params.agent_override,
                cli_agents,
                params.cli_tools,
                params.cli_disallowed_tools,
                params.extra_rules,
                params.max_turns,
                params.is_non_interactive,
            )
            .await?;

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    /// Open and recover an existing v3 Solaris session (`StorageError::VolumeLocked` on `409`)
    /// without closing other open sessions in the controller pool.
    ///
    /// If `session_id` is already open and healthy in the session pool, switch focus to it and
    /// return a fresh lightweight snapshot while preserving its live state and ephemeral
    /// `SessionOverlay`.
    pub async fn load_session(
        self: &Arc<Self>,
        session_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let existing = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = existing {
            if state.session.view().is_ok() {
                self.pool.lock().await.focused_id = Some(session_id.to_owned());
                let snap = build_runtime_snapshot(&state, &self.config.read());
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::Snapshot(Box::new(snap.clone())),
                );
                return Ok(snap);
            }
            // Existing handle is no longer healthy; close only this session and reopen cleanly.
            self.close_session(session_id, "reopen_unhealthy").await;
        }

        let volume_dir = session_volume_dir_in(&self.grow_home, session_id)?;
        if !volume_dir.is_dir() {
            return Err(StorageError::NotFound(session_id.to_owned()).into());
        }
        let meta = self.read_session_meta_lockfree(session_id).await?;
        let cwd = PathBuf::from(&meta.cwd);
        let model_hint = meta.model.clone();
        let worktree_path = meta.worktree_path.as_deref().map(PathBuf::from);
        let effort_hint = meta.reasoning_effort;

        let state = self
            .open_or_create_volume(
                session_id.to_owned(),
                volume_dir,
                cwd,
                worktree_path,
                meta,
                false,
                model_hint,
                effort_hint,
                None,
                None,
                None,
                Vec::new(),
                None,
                None,
                None,
                None,
                false,
            )
            .await?;

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    /// Fork the currently focused session (or `parent_id`) at its current head via Solaris
    /// `AgentServer::fork_session` and optionally create an isolated Git worktree.
    pub async fn fork_session(
        self: &Arc<Self>,
        parent_id_override: Option<&str>,
        new_id: Option<&str>,
        create_worktree: bool,
        worktree_label: Option<String>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.fork_session_at_point(
            parent_id_override,
            None,
            new_id,
            create_worktree,
            worktree_label,
        )
        .await
    }

    /// Fork `parent_id` (at head when `point_id` is `None`, or at a historical safe-point
    /// `point_id` — which works across processes even while `parent_id` is actively running!)
    /// using Solaris `AgentServer::fork_session`.
    ///
    /// When `parent_id` is already open in this controller's session pool, fork runs directly
    /// through the parent's own `AgentServer` without closing the parent session or losing its
    /// ephemeral `SessionOverlay`.
    pub async fn fork_session_at_point(
        self: &Arc<Self>,
        parent_id_override: Option<&str>,
        point_id: Option<&str>,
        new_id: Option<&str>,
        create_worktree: bool,
        worktree_label: Option<String>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let (parent_id, parent_cwd, parent_meta, open_parent, inherited_overlay, inherited_memory) = {
            let guard = self.pool.lock().await;
            if let Some(id) = parent_id_override {
                if let Some(cur) = guard.sessions.get(id) {
                    (
                        cur.session_id.clone(),
                        cur.cwd.clone(),
                        cur.meta.read().clone(),
                        Some(Arc::clone(cur)),
                        cur.overlay.read().clone(),
                        cur.session.overrides().ok().map(|v| v.memory),
                    )
                } else {
                    let m = read_session_meta_in(&self.grow_home, id)?;
                    (
                        id.to_owned(),
                        PathBuf::from(&m.cwd),
                        m,
                        None,
                        SessionOverlay::default(),
                        None,
                    )
                }
            } else if let Some(cur) = guard.focused() {
                let sid = cur.session_id.clone();
                let cwd = cur.cwd.clone();
                let meta = cur.meta.read().clone();
                let ov = cur.overlay.read().clone();
                let mem = cur.session.overrides().ok().map(|v| v.memory);
                (sid, cwd, meta, Some(cur), ov, mem)
            } else {
                anyhow::bail!("no active session to fork");
            }
        };

        let child_id = new_id
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());

        let override_cwd = if create_worktree {
            let cid = child_id.clone();
            let lbl = worktree_label.clone();
            let base = parent_cwd.clone();
            let wt = tokio::task::spawn_blocking(move || {
                create_isolated_worktree(
                    &base,
                    &cid,
                    WorktreeKind::Session,
                    WorktreeCopyMode::Dirty,
                    WorktreeType::Linked,
                    None,
                    lbl.as_deref(),
                )
            })
            .await??;
            Some(wt.effective_cwd)
        } else {
            None
        };

        let effective_child_cwd = override_cwd.clone().unwrap_or_else(|| parent_cwd.clone());
        let now = chrono::Utc::now().timestamp_millis();
        let mut child_meta = parent_meta;
        child_meta.id = child_id.clone();
        child_meta.forked_from = Some(parent_id.clone());
        child_meta.created_at_ms = now;
        child_meta.updated_at_ms = now;
        child_meta.cwd = effective_child_cwd.to_string_lossy().into_owned();
        if let Some(lbl) = worktree_label {
            child_meta.worktree_branch = Some(lbl);
        }
        if let Some(ref wt_cwd) = override_cwd {
            child_meta.worktree_path = Some(wt_cwd.to_string_lossy().into_owned());
        }

        let fork_opts = ForkSessionOptions {
            point_id: point_id.map(str::to_owned),
            new_session_id: Some(child_id.clone()),
            metadata: Some(child_meta.to_metadata_value()),
        };

        if let Some(ref parent_state) = open_parent {
            // In-place quiescent fork via parent's live AgentServer: parent stays open & live!
            let forked_session = parent_state
                .server
                .fork_session(&parent_id, fork_opts)
                .await
                .map_err(|err| map_runtime_storage_error(&parent_id, err))?;
            // Release only the temporary forked child handle so `load_session(&child_id)` opens
            // the child with its own dedicated server, gate, hooks, and overlay.
            forked_session.close().await;
        } else {
            let maint_server = self.get_or_init_maintenance_server()?;
            let forked_session = maint_server
                .fork_session(&parent_id, fork_opts)
                .await
                .map_err(|err| map_runtime_storage_error(&parent_id, err))?;
            forked_session.close().await;
        }


        let snap = self.load_session(&child_id).await?;

        // Inherit parent's host-only `SessionOverlay` entries (`skills`, `hooks`) AND any
        // remaining `OverrideScope::Memory` entries into the forked child session.
        // Note: `OverrideScope::Session` entries (MCP servers/tools & core tools) are already
        // preserved natively inside the forked Solaris journal and rehydrated by `load_session`.
        let inherited_memory = inherited_memory.map(|mut memory| {
            memory.tools.remove(GET_GOAL_TOOL_NAME);
            memory
        });
        let has_mem_overrides = inherited_memory.as_ref().is_some_and(|m| {
            !m.tool_groups.is_empty() || !m.tools.is_empty()
        });
        if (!inherited_overlay.skills.is_empty()
            || !inherited_overlay.hooks.is_empty()
            || has_mem_overrides)
            && let Ok(child_state) = self.session_state(Some(&child_id)).await
        {
            {
                let mut child_ov = child_state.overlay.write();
                child_ov.skills = inherited_overlay.skills.clone();
                child_ov.hooks = inherited_overlay.hooks.clone();
                child_state.hooks.apply_session_overlay(&child_ov);
            }

            if let Some(mem) = inherited_memory {
                let mut mem_patch = SessionOverridesPatch::new();
                for (g, st) in mem.tool_groups {
                    mem_patch = mem_patch.with_group(g, st);
                }
                for (t, st) in mem.tools {
                    mem_patch = mem_patch.with_tool(t, st);
                }
                if !mem_patch.tool_groups.is_empty() || !mem_patch.tools.is_empty() {
                    let _ = child_state
                        .session
                        .set_overrides(mem_patch, OverrideScope::Memory)
                        .await;
                }
            }
            if !inherited_overlay.skills.is_empty() {
                let _ = self.refresh_active_skills_surface(&child_state).await;
            }
        }

        Ok(snap)
    }

    /// Rewind the Solaris conversation timeline back to `point_id` while leaving workspace files untouched.
    pub async fn rewind_session(
        self: &Arc<Self>,
        point_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.rewind_session_for(None, point_id).await
    }

    /// Resolve prompts only when the picker opens. Control snapshots stay body-free.
    pub async fn read_rewind_points_for(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Vec<RewindPointInfo>> {
        let state = self.session_state(Some(session_id)).await?;
        tokio::task::spawn_blocking(move || read_rewind_points(&state.session)).await?
    }

    /// Fetch the original text before removing it from this branch. The SDK checks
    /// the picker's branch and head atomically with the rewind.
    pub async fn rewind_prompt_for(
        self: &Arc<Self>,
        session_id: &str,
        point: &RewindPointInfo,
    ) -> anyhow::Result<(HistoryMeta, String)> {
        let page = self
            .read_messages_page(
                session_id,
                "main",
                HistoryPageQuery::Around {
                    target_index: point.message_index,
                    before: 0,
                    after: 0,
                },
                None,
            )
            .await?;
        let prompt = page
            .messages
            .into_iter()
            .find(|m| m.index == point.message_index && m.role == "user")
            .ok_or_else(|| anyhow::anyhow!("Selected prompt no longer exists"))?;
        let snapshot = self
            .rewind_session_for_at_head(
                Some(session_id),
                &point.point_id,
                Some((&point.branch_id, &point.head)),
            )
            .await?;
        Ok((snapshot.history, prompt.text))
    }

    /// Rewind the Solaris conversation timeline for `session_id` (or the focused session when `None`)
    /// back to `point_id`, leaving all workspace files on disk untouched.
    pub async fn rewind_session_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        point_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.rewind_session_for_at_head(session_id, point_id, None)
            .await
    }

    pub(crate) async fn rewind_session_for_at_head(
        self: &Arc<Self>,
        session_id: Option<&str>,
        point_id: &str,
        expected_head: Option<(&str, &str)>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let state = self.session_state(session_id).await?;
        if is_root_conversation_active(&state.session) {
            anyhow::bail!("Cannot rewind while a turn is active; cancel the active turn first.");
        }

        state
            .session
            .rewind(point_id, expected_head, None)
            .await
            .map_err(|e| anyhow::anyhow!("rewind failed ({}): {e}", e.code))?;
        state.recap_gate.bump_epoch();
        sync_main_binding_into_state(&state, &self.event_tx.scoped(&state.session_id)).await;

        let current_totals = read_goal_usage_totals(&state.session);
        let clamped_goal = {
            let mut guard = state.goal.write();
            if let Some(ref mut goal) = *guard
                && (goal.baseline_tokens > current_totals.total_tokens
                    || goal.baseline_usage.total_tokens > current_totals.total_tokens
                    || goal.baseline_usage.input_cache_hit_tokens
                        > current_totals.input_cache_hit_tokens
                    || goal.baseline_usage.input_cache_miss_tokens
                        > current_totals.input_cache_miss_tokens
                    || goal.baseline_usage.input_unclassified_tokens
                        > current_totals.input_unclassified_tokens
                    || goal.baseline_usage.output_tokens > current_totals.output_tokens)
            {
                goal.baseline_usage.input_cache_hit_tokens = goal
                    .baseline_usage
                    .input_cache_hit_tokens
                    .min(current_totals.input_cache_hit_tokens);
                goal.baseline_usage.input_cache_miss_tokens = goal
                    .baseline_usage
                    .input_cache_miss_tokens
                    .min(current_totals.input_cache_miss_tokens);
                goal.baseline_usage.input_unclassified_tokens = goal
                    .baseline_usage
                    .input_unclassified_tokens
                    .min(current_totals.input_unclassified_tokens);
                goal.baseline_usage.output_tokens = goal
                    .baseline_usage
                    .output_tokens
                    .min(current_totals.output_tokens);
                goal.baseline_usage.total_tokens = goal
                    .baseline_usage
                    .total_tokens
                    .min(current_totals.total_tokens);
                goal.baseline_tokens = goal.baseline_usage.total_tokens;
                goal.record_session_usage(&current_totals);
                Some(goal.clone())
            } else {
                None
            }
        };
        if let Some(updated_goal) = clamped_goal {
            let meta_snapshot = {
                let mut meta = state.meta.write();
                meta.goal_state = Some(updated_goal.clone());
                meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
                meta.clone()
            };
            persist_session_metadata(&state.session, &meta_snapshot).await;
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::GoalUpdated(Some(updated_goal)),
            );
        }

        // Rehydrate branch-scoped `OverrideScope::Session` overrides after conversation rewind and
        // reconcile `McpPool` connections so re-enabled/disabled servers match the target branch state.
        if let Ok(ov_view) = state.session.overrides() {
            let known_tools: Vec<(String, String)> = self
                .mcp_pool
                .list_servers_now()
                .into_iter()
                .flat_map(|s| s.tools.into_iter().map(|t| (t.server_name, t.tool_name)))
                .collect();
            let disk_mcp = self.config.read().mcp_servers.clone();
            state
                .overlay
                .write()
                .rehydrate_from_session_overrides(&ov_view.session, &disk_mcp, &known_tools);
            self.sync_mcp_servers_background(&state.cwd).await;
            self.reconcile_all_mcp_groups_into_active().await;
        }

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    /// Submit a user prompt (multimodal `ContentPart`s) to the focused session.
    pub async fn submit_prompt(
        self: &Arc<Self>,
        parts: Vec<ContentPart>,
        force_steer: bool,
    ) -> anyhow::Result<()> {
        self.submit_prompt_for(None, parts, force_steer).await
    }

    /// Submit a user prompt (multimodal `ContentPart`s) to an explicit `session_id` (or the
    /// focused session when `session_id` is `None`).
    /// - If `force_steer` is true while a turn is active, injects immediately via `Directive("steer")`.
    /// - If a turn is active and `force_steer` is false, queues in `DraftQueue` (editable/holdable).
    /// - Otherwise starts a new turn via `Session::submit_parts`.
    pub async fn submit_prompt_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        parts: Vec<ContentPart>,
        force_steer: bool,
    ) -> anyhow::Result<()> {
        self.submit_prompt_with_skills_for(session_id, parts, Vec::new(), force_steer, None)
            .await
    }

    /// Submit a user prompt with optional explicit `/skill` selections (`grow/skillSelection`)
    /// expanded host-side into a trailing `<skill_information>` part for model context while
    /// keeping user-visible transcript, hooks, `last_prompt`, and `QueuePane` drafts clean.
    /// Keep the sending client's prompt identity on the root directive for cancellation.
    pub async fn submit_prompt_with_skills_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        parts: Vec<ContentPart>,
        explicit_skills: Vec<ExplicitSkillSelection>,
        force_steer: bool,
        prompt_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let _submission = state.prompt_submission.lock().await;
        let plain_text: String = parts
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        if let HookDecision::Deny { reason, .. } = state
            .hooks
            .check_user_prompt(&state.session_id, &plain_text)
            .await
        {
            anyhow::bail!("Prompt blocked by UserPromptSubmit hook: {reason}");
        }

        // Bump recap epoch immediately so any in-flight recap from an earlier
        // idle window is cancelled instead of landing beneath this newer prompt.
        state.recap_gate.bump_epoch();

        let display_text = format_prompt_display_text(&parts);

        // Update non-title session metadata (`last_prompt`, `updated_at_ms`) inside Solaris
        // engine; image-only prompts still record their display summary so the session stays
        // discoverable in `/resume` and Dashboard without consuming the LLM title slot.
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            if !plain_text.trim().is_empty() {
                meta.last_prompt = Some(plain_text.chars().take(240).collect());
            } else if let Some(ref disp) = display_text
                && !disp.trim().is_empty()
            {
                meta.last_prompt = Some(disp.chars().take(240).collect());
            }
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;

        let title_model = self.config.read().session_title_model.clone();
        seed_and_spawn_session_title(
            &state.session_id,
            &state.session,
            &state.meta,
            &state.title_generation_claimed,
            &state.title_persist_mutex,
            &self.event_tx.scoped(&state.session_id),
            title_model,
            &plain_text,
        )
        .await;

        let skill_info = expand_explicit_skill_selections(&state, &explicit_skills).await;
        let mut wire_parts = parts.clone();
        if let Some(ref info) = skill_info {
            wire_parts.push(ContentPart::text(info.clone()));
        }

        let is_active = is_root_conversation_active(&state.session);
        if is_active {
            if force_steer {
                let parts_json: Vec<Value> = wire_parts.iter().map(ContentPart::to_json).collect();
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cancel_running_tools = false;
                opts.cascade_children = false;
                match state
                    .session
                    .directive(
                        "interrupt",
                        vec![json!({"type": "message", "content": parts_json})],
                        opts,
                    )
                    .await
                {
                    Ok(_) => {
                        if let Some(text) = display_text {
                            let _ = self.event_tx.send_for(
                                &state.session_id,
                                RuntimeEvent::UserPromptAccepted {
                                    conversation_id: "main".to_owned(),
                                    message_id: None,
                                    text,
                                    is_interjection: true,
                                },
                            );
                        }
                        return Ok(());
                    }
                    Err(e) => {
                        // Guard against active->idle TOCTOU: if the turn settled right before
                        // `interrupt` landed, fall through and submit directly as the next turn.
                        if is_root_conversation_active(&state.session) {
                            return Err(anyhow::anyhow!("interrupt failed: {e}"));
                        }
                    }
                }
            } else {
                let attachments = content_parts_to_draft_attachments(&parts);
                let items = {
                    let mut q = state.draft_queue.write();
                    q.enqueue_with_skill_info(plain_text, attachments, skill_info);
                    q.snapshot().items
                };
                let _ = self
                    .event_tx
                    .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
                // Guard against active->idle TOCTOU: if the turn settled while enqueueing,
                // immediately drain the ready draft so it never strands in `QueuePane`.
                if !is_root_conversation_active(&state.session) {
                    let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
                }
                return Ok(());
            }
        }

        flush_pending_controls_if_idle(&state, &self.event_tx).await?;
        maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;

        let request_id = compose_prompt_request_id(&state.session, prompt_id)?;
        state
            .session
            .submit_parts(wire_parts, Some("main"), Some(&request_id))
            .await
            .map_err(|e| anyhow::anyhow!("submit failed ({}): {e}", e.code))?;
        if force_steer && let Some(text) = display_text {
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".to_owned(),
                    message_id: None,
                    text,
                    is_interjection: false,
                },
            );
        }
        Ok(())
    }

    pub async fn cancel_turn(&self, cascade_children: bool) -> anyhow::Result<()> {
        self.cancel_turn_for(None, cascade_children).await
    }

    pub async fn cancel_turn_for(
        &self,
        session_id: Option<&str>,
        cascade_children: bool,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        opts.cancel_running_tools = true;
        opts.cascade_children = cascade_children;
        state
            .session
            .directive("cancel", Vec::new(), opts)
            .await
            .map_err(|e| anyhow::anyhow!("cancel failed: {e}"))?;
        let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
        Ok(())
    }

    /// Cancel only the submitted root turn. A concurrent settlement, later prompt,
    /// or changed branch must never make us roll back some other turn.
    pub async fn withdraw_prompt_for(
        self: &Arc<Self>,
        session_id: &str,
        prompt_id: &str,
        cascade_children: bool,
    ) -> anyhow::Result<String> {
        let state = self.session_state(Some(session_id)).await?;
        let _submission = state.prompt_submission.lock().await;
        let session = &state.session;
        let turn = session
            .turns(Some("main"))?
            .pop()
            .ok_or_else(|| anyhow::anyhow!("No submitted turn to withdraw"))?;
        let request = turn["requestId"].as_str().unwrap_or_default();
        anyhow::ensure!(
            parse_prompt_request_id(request).is_some_and(|(_, _, id)| id == prompt_id)
                && turn["status"] == "running",
            "This prompt is no longer the active turn"
        );
        let turn_id = turn["turnId"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing turn ID"))?;
        let point = rewind_point_before_request(session, request)?;
        self.cancel_turn_for(Some(session_id), cascade_children)
            .await?;
        let head = session
            .branches()?
            .into_iter()
            .find(|b| b.is_current)
            .ok_or_else(|| anyhow::anyhow!("Missing active conversation branch"))?;
        anyhow::ensure!(
            session
                .turns(Some("main"))?
                .last()
                .is_some_and(|last| { last["turnId"] == turn_id && last["status"] == "cancelled" }),
            "The conversation advanced during cancellation"
        );
        self.rewind_session_for_at_head(
            Some(session_id),
            &point,
            Some((&head.branch_id, &head.head)),
        )
        .await?;
        Ok(turn_id.to_owned())
    }

    pub async fn switch_model(
        &self,
        model_key: &str,
        effort: Option<ReasoningEffort>,
    ) -> anyhow::Result<()> {
        self.switch_model_for(None, model_key, effort).await
    }

    pub async fn switch_model_for(
        &self,
        session_id: Option<&str>,
        model_key: &str,
        effort: Option<ReasoningEffort>,
    ) -> anyhow::Result<()> {
        let _ = self
            .switch_model_with_watermark(session_id, model_key, effort, None)
            .await?;
        Ok(())
    }

    pub async fn switch_model_with_watermark(
        &self,
        session_id: Option<&str>,
        model_key: &str,
        effort: Option<ReasoningEffort>,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<ControlApplyOutcome> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Sampling, watermark)
        {
            return Ok(ControlApplyOutcome::Superseded);
        }

        // Write staged target BEFORE inspecting active state to close the idle-transition race.
        state.pending_controls.lock().model = Some((model_key.to_owned(), effort));

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            if let Err(err) =
                commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await
            {
                return Err(err);
            }
        }
        Ok(ControlApplyOutcome::AppliedOrStaged)
    }

    /// Switch the active primary coding Agent (`--agent` / `/agent <name|path>`), re-composing
    /// the system prompt (`PromptComposition::Extend|Full`, `AGENTS.md`, preloaded `skills`)
    /// and applying the Agent's declared `tools` / `disallowedTools` / `effort` via Solaris `Directive`.
    pub async fn switch_agent(&self, agent_selector: &str) -> anyhow::Result<String> {
        self.switch_agent_for(None, agent_selector).await
    }

    pub async fn switch_agent_for(
        &self,
        session_id: Option<&str>,
        agent_selector: &str,
    ) -> anyhow::Result<String> {
        let (selected_name, _) = self
            .switch_agent_with_watermark(session_id, agent_selector, None)
            .await?;
        Ok(selected_name)
    }

    pub async fn switch_agent_with_watermark(
        &self,
        session_id: Option<&str>,
        agent_selector: &str,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<(String, ControlApplyOutcome)> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Agent, watermark)
        {
            let cur = state.active_agent.read().selector_identity();
            return Ok((cur, ControlApplyOutcome::Superseded));
        }

        let effective_behavior = state
            .pending_controls
            .lock()
            .behavior
            .unwrap_or_else(|| *state.behavior.read());
        if effective_behavior.locks_primary_agent() {
            anyhow::bail!(
                "Cannot switch foreground agent while {} behavior is active (switch to another behavior first)",
                effective_behavior.display_label()
            );
        }
        let trimmed = agent_selector.trim();
        let def = resolve_agent_selector(trimmed, &state.cwd).or_else(|err| {
            state
                .agent_defs
                .read()
                .iter()
                .find(|d| d.name == trimmed || d.selector_identity() == trimmed)
                .cloned()
                .ok_or(err)
        })?;

        let issues = def.primary_agent_issues();
        if !issues.is_empty() {
            let reasons: Vec<&str> = issues.into_iter().map(|i| i.message()).collect();
            anyhow::bail!(
                "agent '{}' cannot be selected as primary agent: {}",
                def.name,
                reasons.join(", ")
            );
        }

        let selected_name = def.selector_identity();
        // Stage BEFORE checking active state so an idle boundary racing with us sees it.
        state.pending_controls.lock().agent = Some(def);

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await?;
        }
        Ok((selected_name, ControlApplyOutcome::AppliedOrStaged))
    }

    pub async fn switch_behavior(&self, behavior: BehaviorId) -> anyhow::Result<()> {
        self.switch_behavior_for(None, behavior).await
    }

    pub async fn switch_behavior_for(
        &self,
        session_id: Option<&str>,
        behavior: BehaviorId,
    ) -> anyhow::Result<()> {
        let _ = self
            .switch_behavior_with_watermark(session_id, behavior, None)
            .await?;
        Ok(())
    }

    pub async fn switch_behavior_with_watermark(
        &self,
        session_id: Option<&str>,
        behavior: BehaviorId,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<ControlApplyOutcome> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Behavior, watermark)
        {
            return Ok(ControlApplyOutcome::Superseded);
        }
        validate_behavior_transition(&state, behavior)?;

        state.pending_controls.lock().behavior = Some(behavior);

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await?;
        }
        Ok(ControlApplyOutcome::AppliedOrStaged)
    }

    async fn apply_behavior_transition(
        &self,
        state: &ActiveSessionState,
        behavior: BehaviorId,
        plan_approved: bool,
        prefer_steer_if_active: bool,
    ) -> anyhow::Result<()> {
        let _guard = state.control_mutex.lock().await;
        // Clear any conflicting staged behavior when applying an authoritative transition
        // (such as immediate Plan approval unlock via Solaris `steer`).
        state.pending_controls.lock().behavior = None;
        commit_control_updates_locked(
            state,
            &self.event_tx,
            PendingControlUpdates {
                behavior: Some(behavior),
                ..Default::default()
            },
            Some(plan_approved),
            prefer_steer_if_active,
        )
        .await
    }

    pub async fn set_permission_mode(&self, mode: PermissionMode) -> anyhow::Result<()> {
        self.set_permission_mode_for(None, mode).await
    }

    pub async fn set_permission_mode_for(
        &self,
        session_id: Option<&str>,
        mode: PermissionMode,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        *state.gate.permission_mode.write() = mode;
        state.gate.bump_permission_mode_epoch();
        if mode != PermissionMode::AlwaysApprove {
            *state.gate.allow_all_edits_in_session.write() = false;
        }
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.permission_mode = mode;
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::PermissionModeChanged {
                session_id: state.session_id.clone(),
                mode,
            },
        );
        Ok(())
    }

    pub async fn resolve_interaction(
        &self,
        interaction_id: &str,
        resolution: InteractionResolution,
    ) -> anyhow::Result<()> {
        self.resolve_interaction_for(None, interaction_id, resolution)
            .await
    }

    pub async fn resolve_interaction_for(
        &self,
        session_id: Option<&str>,
        interaction_id: &str,
        resolution: InteractionResolution,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        if let InteractionResolution::PlanApproval {
            outcome,
            feedback,
            submission_id,
            decision_id,
        } = resolution
        {
            // Runtime-owned retained-plan review has no Solaris interaction record.
            let pending_review = state
                .gate
                .pending_plan_review
                .lock()
                .as_ref()
                .filter(|review| review.interaction_id == interaction_id)
                .cloned();
            if let Some(review) = pending_review {
                state.gate.pending_plan_review.lock().take();
                if let Some(sub) = submission_id
                    && sub != review.submission_id
                {
                    anyhow::bail!(
                        "stale Plan review decision: expected submission {}, got {sub}",
                        review.submission_id
                    );
                }
                let decision_id = decision_id
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("plan-review-{}", review.submission_id));
                let receipt = apply_plan_decision(
                    &state,
                    outcome,
                    feedback,
                    review.submission_id,
                    decision_id,
                )?;
                if outcome == PlanApprovalOutcome::Approved {
                    *state.plan_approved.write() = true;
                    let _ = self
                        .apply_behavior_transition(&state, BehaviorId::Normal, true, true)
                        .await;
                }
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::InteractionSettled {
                        interaction_id: interaction_id.to_owned(),
                        status: "resolved".to_owned(),
                    },
                );
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::PlanDecisionAccepted {
                        session_id: state.session_id.clone(),
                        receipt,
                    },
                );
                publish_behavior_availability(&state, &self.event_tx);
                if outcome == PlanApprovalOutcome::Approved {
                    let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = state
                        .session
                        .directive(
                            "followUp",
                            vec![json!({
                                "type": "message",
                                "content": [{"type": "text", "text": "Implement the approved plan."}],
                            })],
                            opts,
                        )
                        .await;
                }
                return Ok(());
            }

            let current = state
                .gate
                .retained_plan
                .read()
                .as_ref()
                .map(|plan| (plan.submission_id, plan.decision_id.clone()))
                .ok_or_else(|| anyhow::anyhow!("No retained plan for interaction"))?;
            if let Some(sub) = submission_id
                && sub != current.0
            {
                anyhow::bail!(
                    "stale Plan decision: expected submission {}, got {sub}",
                    current.0
                );
            }
            let decision_id = decision_id
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("plan-decision-{}", current.0));
            let receipt = apply_plan_decision(
                &state,
                outcome,
                feedback.clone(),
                current.0,
                decision_id.clone(),
            )?;
            let payload = match outcome {
                PlanApprovalOutcome::Approved => json!({
                    "approved": true,
                    "plan_outcome": "approved",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Cancelled => json!({
                    "approved": false,
                    "reason": feedback.clone().unwrap_or_else(|| "Revise plan".to_owned()),
                    "plan_outcome": "cancelled",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Abandoned => json!({
                    "approved": false,
                    "reason": "Plan abandoned",
                    "plan_outcome": "abandoned",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Deferred => json!({
                    "approved": false,
                    "reason": "Plan deferred",
                    "plan_outcome": "deferred",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
            };
            if outcome == PlanApprovalOutcome::Approved {
                *state.plan_approved.write() = true;
                // Unlock write tools immediately on the active turn via Solaris `steer`
                // directive while transitioning out of read-only Plan gating.
                let _ = self
                    .apply_behavior_transition(&state, BehaviorId::Normal, true, true)
                    .await;
            }
            state
                .session
                .interactions()
                .resolve(interaction_id, payload)
                .await
                .map_err(|e| anyhow::anyhow!("resolve interaction failed: {e}"))?;
            if outcome == PlanApprovalOutcome::Deferred {
                // A deferred live approval ends the current turn without resampling the
                // implementation step. The candidate stays retained and unapproved.
                let deferred_turn = state
                    .session
                    .turns(Some("main"))
                    .ok()
                    .and_then(|turns| {
                        turns
                            .into_iter()
                            .rev()
                            .find(|turn| turn["status"].as_str() == Some("running"))
                            .and_then(|turn| turn["turnId"].as_str().map(str::to_owned))
                    });
                *state.deferred_turn_id.lock() = deferred_turn;
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cascade_children = false;
                opts.cancel_running_tools = true;
                opts.request_id = Some(format!("plan-defer-{interaction_id}"));
                if state
                    .session
                    .directive("cancel", Vec::new(), opts)
                    .await
                    .is_err()
                {
                    state.deferred_turn_id.lock().take();
                }
            }
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::PlanDecisionAccepted {
                    session_id: state.session_id.clone(),
                    receipt,
                },
            );
            publish_behavior_availability(&state, &self.event_tx);
            return Ok(());
        }
        let interaction_is_main = state
            .session
            .interactions()
            .list_pending(None)
            .ok()
            .and_then(|items| {
                items
                    .into_iter()
                    .find(|item| {
                        item.get("interactionId").and_then(Value::as_str) == Some(interaction_id)
                    })
                    .and_then(|item| {
                        item.get("conversationId")
                            .and_then(Value::as_str)
                            .map(|cid| cid == "main")
                    })
            })
            .unwrap_or(true);
        let mut switched_root_mode: Option<PermissionMode> = None;
        let payload = match resolution {
            InteractionResolution::ToolApproval {
                approved,
                remember_rule,
                switch_mode,
                feedback,
            } => {
                if let Some(rule) = remember_rule {
                    if rule == crate::permission::ALLOW_EDITS_SESSION_OPTION_ID {
                        if interaction_is_main {
                            *state.gate.allow_all_edits_in_session.write() = true;
                        }
                    } else {
                        state.gate.permission_rules.write().allow.push(rule);
                    }
                }
                if interaction_is_main
                    && let Some(next_mode) = switch_mode
                {
                    *state.gate.permission_mode.write() = next_mode;
                    state.gate.bump_permission_mode_epoch();
                    if next_mode != PermissionMode::AlwaysApprove {
                        *state.gate.allow_all_edits_in_session.write() = false;
                    }
                    switched_root_mode = Some(next_mode);
                }
                if approved {
                    json!({ "approved": true })
                } else {
                    json!({ "approved": false, "reason": feedback.unwrap_or_else(|| "User rejected tool call".into()) })
                }
            }
            InteractionResolution::AskUser { answer } => json!({ "answer": answer }),
            InteractionResolution::PlanApproval { .. } => unreachable!("handled above"),
        };
        state
            .session
            .interactions()
            .resolve(interaction_id, payload)
            .await
            .map_err(|e| anyhow::anyhow!("resolve interaction failed: {e}"))?;
        if let Some(next_mode) = switched_root_mode {
            let meta_snapshot = {
                let mut meta = state.meta.write();
                meta.permission_mode = next_mode;
                meta.clone()
            };
            persist_session_metadata(&state.session, &meta_snapshot).await;
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::PermissionModeChanged {
                    session_id: state.session_id.clone(),
                    mode: next_mode,
                },
            );
        }
        publish_behavior_availability(&state, &self.event_tx);
        Ok(())
    }

    pub async fn compact_session(&self, focus: Option<String>) -> anyhow::Result<()> {
        self.compact_session_for(None, focus).await
    }

    pub async fn compact_session_for(
        &self,
        session_id: Option<&str>,
        focus: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let compaction_model = self.config.read().compaction_model.clone();
        let opts = CompactOptions {
            focus,
            model: compaction_model,
            ..CompactOptions::default()
        };
        state
            .session
            .compact(Some("main"), Some(opts))
            .await
            .map_err(|e| anyhow::anyhow!("compact failed: {e}"))?;
        Ok(())
    }

    pub async fn ask_btw(&self, question: &str) -> anyhow::Result<String> {
        self.ask_btw_for(None, question).await
    }

    pub async fn ask_btw_for(
        &self,
        session_id: Option<&str>,
        question: &str,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        run_btw_probe(&state.session, "main", question, None, None)
            .await
            .map_err(|e| anyhow::anyhow!(e))
    }

    pub async fn session_recap(&self) -> anyhow::Result<String> {
        self.session_recap_for(None).await
    }

    pub async fn session_recap_for(&self, session_id: Option<&str>) -> anyhow::Result<String> {
        Ok(self
            .session_recap_with_options(session_id, false)
            .await?
            .unwrap_or_default())
    }

    /// Generate a session recap with authoritative gating:
    /// - Manual (`auto == false`): requires at least 1 main user turn; single-flight serialized;
    ///   commits the recap turn watermark so a subsequent auto-recap does not immediately duplicate it.
    /// - Automatic (`auto == true`): requires >=3 main turns, strictly more turns than the last
    ///   committed recap, >=3 minutes elapsed since the last completed main turn, single-flight
    ///   serialization, epoch stability across the sideband call, and short-output display check.
    /// Returns `Ok(None)` when suppressed by gates or cancelled by newer user input.
    pub async fn session_recap_with_options(
        &self,
        session_id: Option<&str>,
        auto: bool,
    ) -> anyhow::Result<Option<String>> {
        let state = self.session_state(session_id).await?;
        let recap_epoch = state.recap_gate.epoch();

        let main_turns =
            collect_message_summaries(&*state.session, "main", &["user"], 0)
                .map(|v| v.len())
                .unwrap_or(0);
        let last = state.recap_gate.healed_last_recap_turn(main_turns);
        let last_completed_ms = state.recap_gate.last_turn_completed_at_ms();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let idle_ok = last_completed_ms != 0 && now_ms.saturating_sub(last_completed_ms) >= RECAP_MIN_IDLE_MS;

        if let Err(reason) = recap_gate(main_turns, last, auto, idle_ok) {
            tracing::debug!(auto, main_turns, last, reason, "skipping session recap");
            return Ok(None);
        }

        let Some(_in_flight_guard) = RecapInFlightGuard::try_acquire(&state.recap_gate) else {
            tracing::debug!(auto, main_turns, "skipping session recap: another recap in flight");
            return Ok(None);
        };

        let out = run_session_recap(&state.session, "main", None)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        if out.summary.is_empty() {
            return Ok(None);
        }

        // New user prompt arrived while generating — drop without advancing the watermark.
        if state.recap_gate.epoch() != recap_epoch {
            tracing::debug!(
                auto,
                recap_epoch,
                current_epoch = state.recap_gate.epoch(),
                "dropping stale session recap after newer user prompt"
            );
            return Ok(None);
        }

        state.recap_gate.commit_recap(main_turns);
        let meta_snap = {
            let mut m = state.meta.write();
            m.last_recap_main_turn = main_turns;
            m.clone()
        };
        persist_session_metadata(&state.session, &meta_snap).await;
        if auto && should_suppress_auto_recap_display(&out.raw, &out.summary) {
            tracing::debug!(
                raw_bytes = out.raw.len(),
                summary_bytes = out.summary.len(),
                "suppressing overly verbose auto recap"
            );
            return Ok(None);
        }
        Ok(Some(out.summary))
    }

    /// Execute a host `/goal` command directly against the addressed session's `GoalState`.
    ///
    /// Supports `set <objective>`, `edit <objective>`, `budget <tokens|none>`,
    /// `pause`, `resume`/`restart`, `clear`, and `status`.
    pub async fn execute_goal_slash_for(
        &self,
        session_id: Option<&str>,
        args: &str,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        let trimmed = args.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or_default().to_ascii_lowercase();
        let rest = parts.next().map(str::trim).unwrap_or_default();

        match sub.as_str() {
            "" | "status" => {
                let current = state.goal.read().clone();
                match current {
                    Some(g) => {
                        let status = match g.status {
                            GoalStatus::Active => "active",
                            GoalStatus::Paused => "paused",
                            GoalStatus::Completed => "completed",
                            GoalStatus::Blocked => "blocked",
                        };
                        let budget = g
                            .token_budget
                            .map(|b| format!(" · budget {b} tokens"))
                            .unwrap_or_default();
                        Ok(format!("Goal ({status}): {}{budget}", g.objective))
                    }
                    None => Ok("No active Goal in this session.".to_owned()),
                }
            }
            "set" => {
                if rest.is_empty() {
                    anyhow::bail!("Goal objective must not be empty. Usage: /goal set <objective>");
                }
                let cur_behavior = *state.behavior.read();
                if cur_behavior == BehaviorId::Orchestrator {
                    // Preserve Orchestrator coordinator prompt and restricted toolset while
                    // layering Goal autonomous continuation (`settlePolicy = "goal"`).
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                } else if cur_behavior != BehaviorId::Goal {
                    self.switch_behavior_for(session_id, BehaviorId::Goal)
                        .await?;
                } else {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                }
                let baseline_usage = read_goal_usage_totals(&state.session);
                let next = GoalState::new_with_baseline_usage(rest.to_owned(), None, baseline_usage);
                self.set_goal_for(session_id, Some(next)).await?;
                if !is_root_conversation_active(&state.session)
                    && !has_pending_main_interaction(&state.session)
                {
                    let start_prompt = format!(
                        "[Goal Started]\nObjective: {rest}\n\
                         Begin working toward this objective now. Execute concrete steps and verify your results before calling `update_goal` with `status = \"completed\"`."
                    );
                    let mut post_opts = PostToInboxOptions::new("goal", start_prompt);
                    post_opts.conversation_id = Some("main".to_owned());
                    post_opts.coalesce_key = Some("goal:start".to_owned());
                    post_opts.wake = Some("always".to_owned());
                    let _ = state.session.post_to_inbox(post_opts).await;
                }
                Ok(format!("Goal set: {rest}"))
            }
            "edit" => {
                if rest.is_empty() {
                    anyhow::bail!(
                        "Goal objective must not be empty. Usage: /goal edit <objective>"
                    );
                }
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal exists. Use /goal set to create one."))?;
                current.objective = rest.to_owned();
                self.set_goal_for(session_id, Some(current)).await?;
                Ok(format!("Goal updated: {rest}"))
            }
            "budget" => {
                if rest.is_empty() {
                    anyhow::bail!("Usage: /goal budget <tokens|none>");
                }
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal exists. Use /goal set to create one."))?;
                let next_budget = if rest.eq_ignore_ascii_case("none")
                    || rest.eq_ignore_ascii_case("unlimited")
                {
                    None
                } else {
                    let tokens = rest
                        .replace([',', '_'], "")
                        .parse::<u64>()
                        .map_err(|_| anyhow::anyhow!("Invalid token budget: {rest}"))?;
                    if tokens == 0 {
                        anyhow::bail!("Token budget must be greater than zero (or 'none').");
                    }
                    Some(tokens)
                };
                current.token_budget = next_budget;
                self.set_goal_for(session_id, Some(current)).await?;
                Ok(match next_budget {
                    Some(b) => format!("Goal token budget set to {b} tokens."),
                    None => "Goal token budget cleared (unlimited).".to_owned(),
                })
            }
            "pause" => {
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No active Goal to pause."))?;
                current.pause("Paused by user");
                self.set_goal_for(session_id, Some(current)).await?;
                Ok("Goal paused.".to_owned())
            }
            "resume" | "restart" => {
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal to resume. Use /goal set first."))?;
                let cur_behavior = *state.behavior.read();
                if cur_behavior == BehaviorId::Orchestrator {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                } else if cur_behavior != BehaviorId::Goal {
                    self.switch_behavior_for(session_id, BehaviorId::Goal)
                        .await?;
                } else {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                }
                current.status = GoalStatus::Active;
                current.blocker = None;
                current.consecutive_stalls = 0;
                current.record_session_usage(&read_goal_usage_totals(&state.session));
                current.touch();
                let objective = current.objective.clone();
                self.set_goal_for(session_id, Some(current)).await?;
                if !is_root_conversation_active(&state.session)
                    && !has_pending_main_interaction(&state.session)
                {
                    let resume_prompt = format!(
                        "[Goal Resumed]\nObjective: {objective}\n\
                         Resume pursuing this objective from current workspace evidence. Execute the next concrete step and verify before calling `update_goal` with `status = \"completed\"`."
                    );
                    let mut post_opts = PostToInboxOptions::new("goal", resume_prompt);
                    post_opts.conversation_id = Some("main".to_owned());
                    post_opts.coalesce_key = Some("goal:resume".to_owned());
                    post_opts.wake = Some("always".to_owned());
                    let _ = state.session.post_to_inbox(post_opts).await;
                }
                Ok("Goal resumed.".to_owned())
            }
            "clear" => {
                self.set_goal_for(session_id, None).await?;
                Ok("Goal cleared.".to_owned())
            }
            other => anyhow::bail!(
                "Unknown /goal subcommand: {other}. Use set, edit, budget, pause, resume, status, or clear."
            ),
        }
    }

    pub async fn start_trajectory_viewer(&self) -> anyhow::Result<String> {
        self.start_trajectory_viewer_for(None).await
    }

    pub async fn start_trajectory_viewer_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        let mut guard = state.trajectory_server.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.url.clone());
        }
        let handle = start_trajectory_server(&state.session_id, &state.volume_dir).await?;
        let url = handle.url.clone();
        *guard = Some(handle);
        Ok(url)
    }

    /// Async zero-spawn session enumeration reusing an open or cached maintenance `AgentServer`.
    pub async fn list_sessions_async(
        &self,
        filter_cwd: Option<&Path>,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let root = sessions_root_in(&self.grow_home);
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let server = self.shared_readonly_server().await?;
        list_sessions_via_server(&server, &self.grow_home, filter_cwd).await
    }

    /// Async session search reusing an open/cached `AgentServer` and offloading journal scans
    /// to the blocking thread pool.
    pub async fn search_sessions_async(
        &self,
        query: &str,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let all = self.list_sessions_async(None).await?;
        let q = query.to_owned();
        if q.trim().is_empty() {
            return Ok(all);
        }
        tokio::task::spawn_blocking(move || search_sessions_from_entries(all, &q))
            .await
            .map_err(|_| StorageError::Backend("search_sessions worker panicked".to_owned()))
    }

    pub fn list_sessions(
        &self,
        filter_cwd: Option<&Path>,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let root = sessions_root_in(&self.grow_home);
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let server = self.get_or_init_maintenance_server()?;
        let home = self.grow_home.clone();
        let filter = filter_cwd.map(Path::to_path_buf);
        if tokio::runtime::Handle::try_current().is_err() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            return rt.block_on(list_sessions_via_server(&server, &home, filter.as_deref()));
        }
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(list_sessions_via_server(&server, &home, filter.as_deref()))
        })
        .join()
        .map_err(|_| StorageError::Backend("list_sessions worker panicked".to_owned()))?
    }

    pub fn search_sessions(&self, query: &str) -> Result<Vec<SessionListEntry>, StorageError> {
        let all = self.list_sessions(None)?;
        Ok(search_sessions_from_entries(all, query))
    }

    /// Lock-free session metadata lookup via Solaris `inspect_session`.
    pub async fn read_session_meta_lockfree(
        &self,
        session_id: &str,
    ) -> Result<GrowSessionMeta, StorageError> {
        {
            let guard = self.pool.lock().await;
            if let Some(state) = guard.sessions.get(session_id) {
                return Ok(state.meta.read().clone());
            }
        }
        let inspector = self
            .inspect_session(session_id)
            .await
            .map_err(|_| StorageError::NotFound(session_id.to_owned()))?;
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

    /// Rename any session (online via `Session::update_metadata` if open in this controller's pool,
    /// or offline under Solaris per-session `.lock` returning `StorageError::VolumeLocked` if held
    /// by another process).
    pub async fn rename_session(&self, session_id: &str, title: &str) -> Result<(), StorageError> {
        let open_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = open_state {
            let _title_guard = state.title_persist_mutex.lock().await;
            let clamped = clamp_utf8_bytes(title, 512);
            let patch = json!({
                "title": clamped,
                "manualTitle": true,
            });
            state
                .session
                .update_metadata(patch, UpdateMetadataOptions::default())
                .await
                .map_err(|e| map_runtime_storage_error(session_id, e))?;
            {
                let mut meta = state.meta.write();
                meta.title = Some(clamped.clone());
                meta.manual_title = true;
                meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            }
            state
                .title_generation_claimed
                .store(true, Ordering::Release);
            let _ = self.event_tx.send_for(
                session_id,
                RuntimeEvent::SessionTitleUpdated {
                    session_id: session_id.to_owned(),
                    title: clamped,
                    is_manual: true,
                },
            );
            return Ok(());
        }
        rename_session_in(&self.grow_home, session_id, title)
    }

    /// Return full five-dimensional session usage (totals, per-model, per-conversation, per-purpose)
    /// directly from Solaris's zero-pread `Session::usage`.
    pub async fn session_usage_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<SessionUsageResponse> {
        let state = self.session_state(session_id).await?;
        let raw = state
            .session
            .usage(None, None)
            .unwrap_or_else(|_| json!({}));
        Ok(parse_usage_response(&raw))
    }

    /// Atomically delete a session on disk via Solaris `AgentServer::delete_session`
    /// (`StorageLockScope::Session` enforces exclusive ownership without host `.lock` probing).
    pub async fn delete_session(&self, session_id: &str) -> Result<(), StorageError> {
        let other_server = {
            let guard = self.pool.lock().await;
            if guard.sessions.contains_key(session_id) {
                return Err(StorageError::VolumeLocked(session_id.to_owned()));
            }
            guard.sessions.values().next().map(|s| Arc::clone(&s.server))
        };
        let server = match other_server {
            Some(s) => s,
            None => self.get_or_init_maintenance_server()?,
        };
        delete_session_via_server(&server, &self.grow_home, session_id).await
    }

    pub async fn active_session_id(&self) -> Option<String> {
        self.active_state().await.map(|s| s.session_id.clone())
    }

    pub async fn is_session_open(&self, session_id: &str) -> bool {
        self.pool.lock().await.sessions.contains_key(session_id)
    }

    pub async fn is_session_busy(&self, session_id: &str) -> bool {
        let state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        state.is_some_and(|s| is_root_conversation_active(&s.session))
    }

    /// Resolve either an open root session ID (yielding `conversation_id = "main"`) or a child
    /// `conversation_id` belonging to any open session in the pool.
    async fn resolve_session_and_conversation(
        &self,
        session_id: Option<&str>,
    ) -> Option<(Arc<ActiveSessionState>, String)> {
        if let Ok(state) = self.session_state(session_id).await {
            return Some((state, "main".to_owned()));
        }
        let cid = session_id?;
        let states: Vec<Arc<ActiveSessionState>> = {
            let guard = self.pool.lock().await;
            guard.sessions.values().cloned().collect()
        };
        for state in states {
            if let Ok(convs) = state.session.conversations().list()
                && convs
                    .iter()
                    .any(|c| c.get("conversationId").and_then(Value::as_str) == Some(cid))
            {
                return Some((state, cid.to_owned()));
            }
        }
        None
    }

    /// Query authoritative in-process turn/prompt lifecycle status for Pager's prompt watchdog.
    /// Accepts either a root session ID (checking `"main"`) or an open child `conversation_id`.
    pub async fn query_prompt_status_for(
        &self,
        session_id: Option<&str>,
        prompt_id: Option<&str>,
    ) -> Option<PromptStatusSnapshot> {
        let (state, target_cid) = self.resolve_session_and_conversation(session_id).await?;
        let turns = state.session.turns(Some(&target_cid)).unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let parse_turn_start_ms = |turn: &Value| -> u64 {
            turn.get("createdAt")
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis().max(0) as u64)
                .unwrap_or(now_ms)
        };
        let classify_turn = |turn: &Value| -> Option<PromptStatusSnapshot> {
            match turn.get("status").and_then(Value::as_str) {
                Some("running" | "pending" | "paused") => Some(PromptStatusSnapshot::Running {
                    turn_start_ms: parse_turn_start_ms(turn),
                }),
                Some("completed" | "succeeded") => Some(PromptStatusSnapshot::Terminal {
                    stop_reason: "end_turn".to_owned(),
                    agent_result: None,
                }),
                Some("cancelled") => Some(PromptStatusSnapshot::Terminal {
                    stop_reason: "cancelled".to_owned(),
                    agent_result: None,
                }),
                Some("failed" | "error") => {
                    let code = turn
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            turn.pointer("/error/code")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        });
                    let agent_result = match code {
                        Some(code) => {
                            let formatted = format_turn_failed_watch_message(turn, code);
                            Some(format_turn_failed_detail(code, &formatted))
                        }
                        None => turn
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .and_then(sanitize_upstream_error_message)
                            .or_else(|| {
                                turn.get("error")
                                    .and_then(Value::as_str)
                                    .and_then(sanitize_upstream_error_message)
                            }),
                    };
                    Some(PromptStatusSnapshot::Terminal {
                        stop_reason: "error".to_owned(),
                        agent_result,
                    })
                }
                _ => None,
            }
        };

        if let Some(pid) = prompt_id {
            if let Some(matched) = turns.iter().rev().find(|t| {
                t.get("turnId").and_then(Value::as_str) == Some(pid)
                    || t["requestId"].as_str().is_some_and(|request| {
                        request == pid
                            || parse_prompt_request_id(request).is_some_and(|(_, _, id)| id == pid)
                    })
            }) && let Some(status) = classify_turn(matched)
            {
                return Some(status);
            }
            if target_cid == "main"
                && let Some(pos) = state
                    .draft_queue
                    .read()
                    .snapshot()
                    .items
                    .iter()
                    .position(|item| item.id == pid)
            {
                return Some(PromptStatusSnapshot::Queued { position: pos });
            }
        }

        if is_conversation_active(&state.session, &target_cid) {
            let turn_start_ms = turns
                .iter()
                .rev()
                .find(|t| t.get("status").and_then(Value::as_str) == Some("running"))
                .or_else(|| turns.last())
                .map(parse_turn_start_ms)
                .unwrap_or(now_ms);
            return Some(PromptStatusSnapshot::Running { turn_start_ms });
        }

        if let Some(last) = turns.last()
            && let Some(status) = classify_turn(last)
        {
            return Some(status);
        }

        Some(PromptStatusSnapshot::Absent)
    }

    /// Return all session IDs currently open in the multi-session pool.
    pub async fn open_session_ids(&self) -> Vec<String> {
        self.pool.lock().await.sessions.keys().cloned().collect()
    }

    /// Switch focus to an already-open session in the controller pool without closing others.
    pub async fn focus_session(&self, session_id: &str) -> anyhow::Result<()> {
        let mut guard = self.pool.lock().await;
        if !guard.sessions.contains_key(session_id) {
            anyhow::bail!("session '{session_id}' is not open in runtime");
        }
        guard.focused_id = Some(session_id.to_owned());
        Ok(())
    }

    pub async fn queue_hold_for_edit(&self, id: &str, edit_id: String) -> anyhow::Result<bool> {
        self.queue_hold_for_edit_for(None, id, edit_id).await
    }

    pub async fn queue_hold_for_edit_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        edit_id: String,
    ) -> anyhow::Result<bool> {
        let state = self.session_state(session_id).await?;
        let (ok, items) = {
            let mut q = state.draft_queue.write();
            let ok = q.hold_for_edit(id, edit_id);
            (ok, q.snapshot().items)
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(ok)
    }

    pub async fn queue_release_edit(&self, id: &str, edit_id: &str) -> anyhow::Result<bool> {
        self.queue_release_edit_for(None, id, edit_id).await
    }

    pub async fn queue_release_edit_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        edit_id: &str,
    ) -> anyhow::Result<bool> {
        let state = self.session_state(session_id).await?;
        let (ok, items) = {
            let mut q = state.draft_queue.write();
            let ok = q.release_edit(id, edit_id);
            (ok, q.snapshot().items)
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if ok && !is_root_conversation_active(&state.session) {
            let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
        }
        Ok(ok)
    }

    pub async fn queue_edit_text(
        &self,
        id: &str,
        expected_version: Option<u64>,
        new_text: String,
    ) -> anyhow::Result<()> {
        self.queue_edit_text_for(None, id, expected_version, new_text)
            .await
    }

    pub async fn queue_edit_text_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        expected_version: Option<u64>,
        new_text: String,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.edit_text(id, expected_version, new_text)
                .map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if !is_root_conversation_active(&state.session) {
            let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
        }
        Ok(())
    }

    pub async fn queue_remove(
        &self,
        id: &str,
        expected_version: Option<u64>,
    ) -> anyhow::Result<()> {
        self.queue_remove_for(None, id, expected_version).await
    }

    pub async fn queue_remove_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        expected_version: Option<u64>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.remove(id, expected_version)
                .map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_reorder(&self, ordered_ids: &[String]) -> anyhow::Result<()> {
        self.queue_reorder_for(None, ordered_ids).await
    }

    pub async fn queue_reorder_for(
        &self,
        session_id: Option<&str>,
        ordered_ids: &[String],
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.reorder(ordered_ids).map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_clear(&self) -> anyhow::Result<()> {
        self.queue_clear_for(None).await
    }

    pub async fn queue_clear_for(&self, session_id: Option<&str>) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.clear();
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_interject(&self, id: &str, new_text: Option<String>) -> anyhow::Result<()> {
        self.queue_interject_for(None, id, new_text).await
    }

    pub async fn queue_interject_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        new_text: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let (popped, items) = {
            let mut q = state.draft_queue.write();
            let item = q.take_for_steer(id, new_text);
            (item, q.snapshot().items)
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if let Some(draft) = popped {
            let parts = draft_item_to_content_parts(&draft);
            let display_text = format_prompt_display_text(&parts);
            let msg_id = format!("queue-{}", draft.id);
            let dispatch_res: anyhow::Result<bool> = if is_root_conversation_active(&state.session) {
                let parts_json: Vec<Value> = parts.iter().map(ContentPart::to_json).collect();
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cancel_running_tools = false;
                opts.cascade_children = false;
                match state
                    .session
                    .directive(
                        "interrupt",
                        vec![json!({"type": "message", "content": parts_json})],
                        opts,
                    )
                    .await
                {
                    Ok(_) => Ok(true),
                    Err(_e) if !is_root_conversation_active(&state.session) => {
                        let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                        maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;
                        submit_queued_prompt(&state.session, parts)
                            .await
                            .map(|_| false)
                    }
                    Err(e) => Err(anyhow::anyhow!("queue interrupt failed: {e}")),
                }
            } else {
                let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;
                submit_queued_prompt(&state.session, parts)
                    .await
                    .map(|_| false)
            };
            match dispatch_res {
                Ok(was_interjection) => {
                    if let Some(text) = display_text {
                        let _ = self.event_tx.send_for(
                            &state.session_id,
                            RuntimeEvent::UserPromptAccepted {
                                conversation_id: "main".to_owned(),
                                message_id: Some(msg_id),
                                text,
                                is_interjection: was_interjection,
                            },
                        );
                    }
                }
                Err(err) => {
                    let restored = {
                        let mut q = state.draft_queue.write();
                        q.push_front(draft);
                        q.snapshot().items
                    };
                    let _ = self
                        .event_tx
                        .send_for(&state.session_id, RuntimeEvent::QueueUpdated(restored));
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Directly steer an active or idle child conversation by explicit `conversation_id`
    /// without mutating session `foreground` focus in `journal.jsonl`.
    pub async fn steer_conversation_for(
        &self,
        session_id: Option<&str>,
        conversation_id: &str,
        text: &str,
    ) -> anyhow::Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            anyhow::bail!("steer message cannot be empty");
        }
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some(conversation_id.to_owned());
        opts.cancel_running_tools = false;
        opts.cascade_children = false;
        state
            .session
            .directive(
                "interrupt",
                vec![json!({"type": "message", "content": trimmed})],
                opts,
            )
            .await
            .map_err(|e| anyhow::anyhow!("interrupt conversation '{conversation_id}' failed: {e}"))?;
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::UserPromptAccepted {
                conversation_id: conversation_id.to_owned(),
                message_id: None,
                text: trimmed.to_owned(),
                is_interjection: true,
            },
        );
        Ok(())
    }

    pub async fn kill_background_task(&self, task_id: &str) -> anyhow::Result<()> {
        self.kill_background_task_for(None, task_id).await
    }

    pub async fn kill_background_task_for(
        &self,
        session_id: Option<&str>,
        task_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let _ = state.terminal_backend.kill_task(task_id).await;
        let snapshot = {
            let mut map = state.gate.background_tasks.write();
            if let Some(entry) = map.get_mut(task_id) {
                entry.running = false;
                if entry.exit_code.is_none() && entry.signal.is_none() {
                    entry.signal = Some("killed".to_owned());
                }
            }
            map.values().cloned().collect::<Vec<_>>()
        };
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::BackgroundTasksUpdated(snapshot),
        );
        Ok(())
    }

    pub async fn cancel_subagent(&self, conversation_id: &str) -> anyhow::Result<()> {
        self.cancel_subagent_for(None, conversation_id).await
    }

    pub async fn cancel_subagent_for(
        &self,
        session_id: Option<&str>,
        conversation_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some(conversation_id.to_owned());
        opts.cancel_running_tools = true;
        opts.cascade_children = true;
        state
            .session
            .directive("cancel", Vec::new(), opts)
            .await
            .map_err(|e| anyhow::anyhow!("cancel subagent failed: {e}"))?;
        Ok(())
    }

    pub async fn set_goal(&self, goal: Option<GoalState>) -> anyhow::Result<()> {
        self.set_goal_for(None, goal).await
    }

    pub async fn set_goal_for(
        &self,
        session_id: Option<&str>,
        goal: Option<GoalState>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let is_active_goal = goal
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active);
        if is_active_goal {
            state.gate.reset_goal_progress_baseline();
        }
        replace_session_goal(&state.session, &state.goal, goal.clone()).await;
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.goal_state = goal.clone();
            meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;
        if let Some(ref active_goal) = goal
            && is_active_goal
        {
            let title_model = self.config.read().session_title_model.clone();
            seed_and_spawn_session_title(
                &state.session_id,
                &state.session,
                &state.meta,
                &state.title_generation_claimed,
                &state.title_persist_mutex,
                &self.event_tx.scoped(&state.session_id),
                title_model,
                &active_goal.objective,
            )
            .await;
        }
        let target_preset = if is_active_goal { "goal" } else { "hooks" };
        let allow_ask_user = if is_active_goal {
            false
        } else {
            allow_ask_user_for_behavior(*state.behavior.read())
        };
        let control = if is_root_conversation_active(&state.session) {
            "steer"
        } else {
            "followUp"
        };
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        let _ = state
            .session
            .directive(
                control,
                vec![
                    json!({"type": "settlePolicy", "preset": target_preset}),
                    json!({"type": "allowAskUser", "allowAskUser": allow_ask_user}),
                ],
                opts,
            )
            .await;
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::GoalUpdated(goal));
        Ok(())
    }

    /// Return the latest retained Plan artifact & approval status for `/plan` inspection.
    pub async fn retained_plan_state(&self) -> Option<RetainedPlanState> {
        self.retained_plan_state_for(None).await
    }

    pub async fn retained_plan_state_for(
        &self,
        session_id: Option<&str>,
    ) -> Option<RetainedPlanState> {
        let state = self.resolve_optional_session(session_id).await?;
        let val = state.gate.retained_plan.read().clone();
        val
    }

    /// Re-open approval for a retained (deferred) Plan candidate without creating a
    /// new submission or changing the frozen artifact identity.
    pub async fn review_retained_plan_for(
        &self,
        session_id: Option<&str>,
        submission_id: u64,
        request_decision_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let plan = state
            .gate
            .retained_plan
            .read()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("No retained plan in active session"))?;
        anyhow::ensure!(
            plan.submission_id == submission_id,
            "stale retained Plan review: expected submission {}, got {submission_id}",
            plan.submission_id
        );
        anyhow::ensure!(
            plan.approved != Some(true),
            "retained Plan submission {} is already approved",
            plan.submission_id
        );
        let existing = {
            let guard = state.gate.pending_plan_review.lock();
            guard.as_ref().and_then(|review| {
                (review.submission_id == submission_id
                    && review.request_decision_id == request_decision_id)
                    .then(|| review.clone())
            })
        };
        let review = if let Some(existing) = existing {
            existing
        } else {
            let review = PendingPlanReview {
                interaction_id: format!("plan-review-{}", uuid::Uuid::now_v7()),
                request_decision_id: request_decision_id.to_owned(),
                submission_id: plan.submission_id,
                artifact_revision: plan.artifact_revision,
                artifact_hash: plan.artifact_hash.clone(),
                tool_call_id: plan.call_ref.clone(),
                plan_content: plan.plan_content.clone(),
            };
            *state.gate.pending_plan_review.lock() = Some(review.clone());
            review
        };
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::InteractionRequested(InteractionPrompt::PlanApproval {
                interaction_id: review.interaction_id.clone(),
                conversation_id: "main".to_owned(),
                tool_call_id: review.tool_call_id.clone(),
                plan_markdown: review.plan_content.clone(),
                is_amendment: false,
                submission_id: review.submission_id,
                artifact_revision: review.artifact_revision,
                artifact_hash: review.artifact_hash.clone(),
            }),
        );
        Ok(())
    }

    /// Delete a scheduled `/loop` task via the active session's `SchedulerActor`.
    pub async fn delete_scheduled_task(&self, task_id: &str) -> anyhow::Result<bool> {
        self.delete_scheduled_task_for(None, task_id).await
    }

    pub async fn delete_scheduled_task_for(
        &self,
        session_id: Option<&str>,
        task_id: &str,
    ) -> anyhow::Result<bool> {
        let state = self.session_state(session_id).await?;
        let Some(ref handle) = state.scheduler_handle else {
            anyhow::bail!("scheduler actor is not available in this session");
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        handle
            .0
            .send(SchedulerCommand::Delete {
                id: task_id.to_owned(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("scheduler actor channel closed"))?;
        let deleted = reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("scheduler actor dropped delete reply"))?
            .map_err(|e| anyhow::anyhow!("scheduler delete failed: {e}"))?;
        if deleted {
            let list = {
                let mut map = state.gate.scheduled_tasks.write();
                map.remove(task_id);
                map.values().cloned().collect::<Vec<_>>()
            };
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::ScheduledTasksUpdated(list),
            );
        }
        Ok(deleted)
    }

    /// Execute a local `! <cmd>` shell command directly in the session's `TerminalBackend`
    /// (respecting the active working directory and OS sandbox) without calling the LLM.
    pub async fn run_local_shell_command(&self, command: &str) -> anyhow::Result<TerminalRunResult> {
        self.run_local_shell_command_for(None, command).await
    }

    pub async fn run_local_shell_command_for(
        &self,
        session_id: Option<&str>,
        command: &str,
    ) -> anyhow::Result<TerminalRunResult> {
        let (terminal, cwd, session_files_dir, owner_session_id) =
            if let Some(state) = self.resolve_optional_session(session_id).await {
                (
                    Arc::clone(&state.terminal_backend),
                    state.cwd.clone(),
                    state.session_files_dir.clone(),
                    Some(state.session_id.clone()),
                )
            } else {
                let cwd = self.base_cwd.read().clone();
                let terminal: Arc<dyn tools::computer::types::TerminalBackend> =
                    Arc::new(tools::computer::local::terminal::LocalTerminalBackend::new());
                (terminal, cwd, std::env::temp_dir(), None)
            };
        let _ = std::fs::create_dir_all(&session_files_dir);
        let out_file = session_files_dir.join(format!(
            "local-bash-{}.log",
            uuid::Uuid::now_v7()
        ));
        let req = TerminalRunRequest {
            command: command.to_owned(),
            working_directory: cwd,
            env: std::collections::HashMap::new(),
            timeout: Duration::from_secs(120),
            output_byte_limit: 64 * 1024,
            output_file: out_file,
            notification_handle: tools::notification::ToolNotificationHandle::noop(),
            tool_call_id: format!("local-bash-{}", uuid::Uuid::now_v7()),
            display_command: Some(command.to_owned()),
            auto_background_on_timeout: false,
            foreground_block_budget: None,
            kind: TaskKind::Bash,
            owner_session_id,
            goal_id: None,
            goal_definition_revision: None,
            description: Some(format!("! {command}")),
        };
        terminal
            .run(req)
            .await
            .map_err(|e| anyhow::anyhow!("local shell command failed: {e}"))
    }

    /// Execute a local `! <cmd>` shell command AND project its execution directly into the
    /// live event stream (`TurnStarted` -> `ToolCallState(Running|Completed)` -> `TurnCompleted`)
    /// without sending the command to the LLM.
    pub async fn execute_local_bash_turn(
        &self,
        command: &str,
    ) -> anyhow::Result<TerminalRunResult> {
        self.execute_local_bash_turn_for(None, command).await
    }

    pub async fn execute_local_bash_turn_for(
        &self,
        session_id: Option<&str>,
        command: &str,
    ) -> anyhow::Result<TerminalRunResult> {
        let sender = match self.resolve_optional_session(session_id).await {
            Some(state) => self.event_tx.scoped(&state.session_id),
            None => self.event_tx.clone(),
        };
        let turn_id = format!("local-bash-{}", uuid::Uuid::now_v7());
        let call_id = format!("call-{}", uuid::Uuid::now_v7());
        let _ = sender.send(RuntimeEvent::TurnStarted {
            conversation_id: "main".to_owned(),
            turn_id: turn_id.clone(),
        });
        let _ = sender.send(RuntimeEvent::ToolCallState {
            conversation_id: "main".to_owned(),
            turn_id: turn_id.clone(),
            call_id: call_id.clone(),
            call_ref: call_id.clone(),
            tool_name: "bash".to_owned(),
            status: ToolCallLifecycle::Running,
            raw_input: Some(json!({ "command": command })),
            raw_output: None,
            output_text: None,
            schedule: None,
            is_error: false,
            diff_preview: None,
        });
        let run_res = self.run_local_shell_command_for(session_id, command).await;
        match run_res {
            Ok(out) => {
                let is_err = out.exit_code.is_some_and(|c| c != 0) || out.timed_out;
                let text = if out.combined_output.trim().is_empty() {
                    format!("(exit code: {})", out.exit_code.unwrap_or(0))
                } else {
                    out.combined_output.clone()
                };
                let _ = sender.send(RuntimeEvent::ToolCallState {
                    conversation_id: "main".to_owned(),
                    turn_id: turn_id.clone(),
                    call_id: call_id.clone(),
                    call_ref: call_id,
                    tool_name: "bash".to_owned(),
                    status: if is_err {
                        ToolCallLifecycle::Failed
                    } else {
                        ToolCallLifecycle::Completed
                    },
                    raw_input: Some(json!({ "command": command })),
                    raw_output: None,
                    output_text: Some(text),
                    schedule: None,
                    is_error: is_err,
                    diff_preview: None,
                });
                let _ = sender.send(RuntimeEvent::TurnCompleted {
                    conversation_id: "main".to_owned(),
                    turn_id,
                    usage: PromptUsage::default(),
                    structured_output: None,
                });
                Ok(out)
            }
            Err(err) => {
                let _ = sender.send(RuntimeEvent::ToolCallState {
                    conversation_id: "main".to_owned(),
                    turn_id: turn_id.clone(),
                    call_id: call_id.clone(),
                    call_ref: call_id,
                    tool_name: "bash".to_owned(),
                    status: ToolCallLifecycle::Failed,
                    raw_input: Some(json!({ "command": command })),
                    raw_output: None,
                    output_text: Some(err.to_string()),
                    schedule: None,
                    is_error: true,
                    diff_preview: None,
                });
                let _ = sender.send(RuntimeEvent::TurnCompleted {
                    conversation_id: "main".to_owned(),
                    turn_id,
                    usage: PromptUsage::default(),
                    structured_output: None,
                });
                Err(err)
            }
        }
    }

    /// Restore the workspace checkout to the session's recorded `git_head` (for `--restore-code`).
    pub async fn restore_session_code(&self) -> anyhow::Result<Option<String>> {
        let state = self.require_active().await?;
        let Some(target_sha) = state.meta.read().git_head.clone() else {
            return Ok(None);
        };
        let cwd = state.cwd.clone();
        let sha_clone = target_sha.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let status = std::process::Command::new("git")
                .current_dir(&cwd)
                .args(["status", "--porcelain"])
                .output()?;
            if !status.status.success() {
                anyhow::bail!("git status failed in {}", cwd.display());
            }
            if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
                anyhow::bail!(
                    "cannot --restore-code to {sha_clone}: working tree has uncommitted changes"
                );
            }
            let checkout = std::process::Command::new("git")
                .current_dir(&cwd)
                .args(["checkout", &sha_clone])
                .output()?;
            if !checkout.status.success() {
                anyhow::bail!(
                    "git checkout {sha_clone} failed: {}",
                    String::from_utf8_lossy(&checkout.stderr).trim()
                );
            }
            Ok(())
        })
        .await??;
        Ok(Some(target_sha))
    }

    /// Apply session-wide CLI tool clamps and extra rules onto a loaded/resumed session.
    pub async fn apply_cli_session_overrides(
        &self,
        cli_tools: Option<Vec<String>>,
        cli_disallowed_tools: Option<Vec<String>>,
        extra_rules: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.require_active().await?;
        let active_def = state.active_agent.read().clone();
        let behavior = *state.behavior.read();
        let plan_approved = *state.plan_approved.read();

        let mut actions = Vec::new();
        if extra_rules.as_deref().is_some_and(|r| !r.trim().is_empty()) {
            let agents_md_section = state.agents_md_section.read().clone();
            let available_skills = state.available_skills.read().clone();
            let models_snap = self.config.read().models.clone();
            let rendered = render_agent_system_prompt_with_rules(
                &active_def,
                PromptAudience::Primary,
                Some(behavior),
                &state.cwd,
                &state.template_renderer,
                state.is_non_interactive,
                agents_md_section.as_deref(),
                &available_skills,
                extra_rules.as_deref(),
                Some(&models_snap),
            )
            .await;
            actions.push(json!({"type": "instructions", "instructions": rendered}));
        }
        if cli_tools.is_some() || cli_disallowed_tools.is_some() {
            let tools = apply_cli_tool_clamps(
                effective_tools_for_agent_and_behavior(
                    &state.all_tool_names,
                    &state.read_only_tool_names,
                    &active_def,
                    behavior,
                    plan_approved,
                ),
                cli_tools.as_deref(),
                cli_disallowed_tools.as_deref(),
            );
            actions.push(json!({"type": "tools", "tools": tools}));
        }
        if !actions.is_empty() {
            let mut opts = DirectiveOptions::new();
            opts.conversation_id = Some("main".to_owned());
            state
                .session
                .directive("followUp", actions, opts)
                .await
                .map_err(|e| anyhow::anyhow!("applying CLI overrides failed: {e}"))?;
        }
        Ok(())
    }

    /// Generate a brief ghost-text next-prompt suggestion using Solaris's sideband `probe()`.
    pub async fn suggest_next_prompt(&self, model: Option<String>) -> Option<String> {
        let state = self.active_state().await?;
        let conv = state.session.conversation("main").ok()?;
        let summary = conv
            .message_summaries(
                MessageSummariesOptions::new()
                    .with_limit(1)
                    .with_max_preview_chars(0),
            )
            .ok()?;
        if summary.total_messages == 0 {
            return None;
        }
        let prompt = "Based on the latest exchange, suggest one short, concrete follow-up user \
                      prompt (at most 12 words) that the user is likely to ask next. Reply with \
                      ONLY the raw prompt text (no quotes, no explanation), or empty if none.";
        let val = tokio::time::timeout(
            Duration::from_secs(4),
            conv.probe(prompt, model, None, None),
        )
        .await
        .ok()?
        .ok()??;
        let raw = val
            .as_str()
            .or_else(|| val.get("text").and_then(Value::as_str))?;
        let trimmed = raw.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed.len() > 140 {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    /// Reload config from disk and re-sync connected MCP servers in background for the active workspace.
    pub async fn refresh_mcp_and_config(self: &Arc<Self>) -> anyhow::Result<RuntimeConfig> {
        let cwd = self.effective_watch_cwd().await;
        let next = self
            .reload_config(Some(&cwd))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.sync_mcp_servers_background(&cwd).await;
        self.reconcile_all_mcp_groups_into_active().await;
        let info = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(info));
        Ok(next)
    }

    /// Wait for running background bash/monitor tasks and non-main child subagents to settle,
    /// up to `timeout` (used by headless `--wait-for-background` / `--background-wait-timeout`).
    pub async fn wait_for_background_work(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let Some(state) = self.active_state().await else {
                return;
            };
            let bg_running = state
                .gate
                .background_tasks
                .read()
                .values()
                .any(|t| t.running && !t.is_monitor);
            let child_running = state
                .session
                .conversations()
                .list()
                .ok()
                .is_some_and(|list| {
                    list.iter().any(|c| {
                        let cid = c["conversationId"].as_str().unwrap_or("");
                        let lc = c["lifecycle"].as_str().unwrap_or("");
                        cid != "main" && matches!(lc, "running" | "active" | "waiting")
                    })
                });
            if !bg_running && !child_running {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn snapshot(&self) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.snapshot_for(None).await
    }

    pub async fn snapshot_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let state = self.session_state(session_id).await?;
        Ok(build_runtime_snapshot(&state, &self.config.read()))
    }

    pub async fn wait_until_idle(&self, timeout: Option<Duration>) -> anyhow::Result<()> {
        self.wait_until_idle_for(None, timeout).await
    }

    pub async fn wait_until_idle_for(
        &self,
        session_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .when_idle(timeout)
            .await
            .map_err(|e| anyhow::anyhow!("when_idle failed: {e}"))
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

    /// Open a 100% lock-free, point-in-time read-only [`SessionInspector`] over any persisted
    /// session in `$GROW_HOME/state/sessions/` (works even while another process holds the write lock).
    pub async fn inspect_session(&self, session_id: &str) -> anyhow::Result<SessionInspector> {
        let server = self
            .shared_readonly_server()
            .await
            .map_err(|e| anyhow::anyhow!("open readonly server failed: {e}"))?;
        server
            .inspect_session(session_id)
            .await
            .map_err(|e| anyhow::anyhow!("inspect_session({session_id}) failed ({}): {e}", e.code))
    }

    /// Enumerate all persisted sessions in `$GROW_HOME/state/sessions/` via Solaris `v0.10.0`
    /// fault-tolerant O(1) `list_session_summaries()` (zero write locks, zero disk mutation).
    pub async fn list_session_summaries(&self) -> anyhow::Result<Vec<SessionSummary>> {
        let server = self
            .shared_readonly_server()
            .await
            .map_err(|e| anyhow::anyhow!("open readonly server failed: {e}"))?;
        server
            .list_session_summaries()
            .await
            .map_err(|e| anyhow::anyhow!("list_session_summaries failed ({}): {e}", e.code))
    }

    /// Read a paginated transcript slice for `session_id` + `conversation_id` (`"main"` or child
    /// subagent conversation ID) via Solaris `v0.10.0` indexed `message_summaries` +
    /// `messages_page`. Serves directly from live `Session` when open in the pool, and falls back
    /// to a 100% lock-free `SessionInspector` (`AgentServer::inspect_session`) when closed/offline.
    pub async fn read_messages_page(
        &self,
        session_id: &str,
        conversation_id: &str,
        query: HistoryPageQuery,
        max_bytes: Option<usize>,
    ) -> anyhow::Result<HistoryPage> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let sid = session_id.to_owned();
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_messages_page_indexed(
                    &*state.session,
                    &sid,
                    &cid,
                    query,
                    max_bytes,
                    Some(&state.gate),
                )
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let sid = session_id.to_owned();
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_messages_page_indexed(&inspector, &sid, &cid, query, max_bytes, None);
            inspector.close();
            res
        })
        .await?
    }

    /// Return the lightweight turn catalog (non-synthetic user prompts + message indices + bounded
    /// previews) via Solaris `v0.10.0` zero-body-pread `message_summaries`.
    pub async fn read_timeline_catalog(
        &self,
        session_id: &str,
        conversation_id: &str,
    ) -> anyhow::Result<Vec<TimelineCatalogEntry>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_timeline_catalog_indexed(&*state.session, &cid)
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_timeline_catalog_indexed(&inspector, &cid);
            inspector.close();
            res
        })
        .await?
    }

    /// Return non-synthetic user prompt strings from `"main"` for Up/Down composer prompt recall.
    /// Zero `journal.jsonl` body `pread`s for prompts `<= 512` chars; targeted single-message
    /// `messages_page` read only when a prompt exceeds the 512-char summary preview.
    pub async fn read_prompt_history(&self, session_id: &str) -> anyhow::Result<Vec<String>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            return tokio::task::spawn_blocking(move || read_prompt_history_indexed(&*state.session))
                .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        tokio::task::spawn_blocking(move || {
            let res = read_prompt_history_indexed(&inspector);
            inspector.close();
            res
        })
        .await?
    }

    /// Return all non-tool transcript messages with paired tool results (for full transcript
    /// export / explicit complete-transcript reads) via chunked Solaris `v0.10.0` `messages_page`.
    pub async fn read_all_messages(
        &self,
        session_id: &str,
        conversation_id: &str,
    ) -> anyhow::Result<Vec<TranscriptMessage>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_all_messages_with_last_model_indexed(&*state.session, &cid, Some(&state.gate))
                    .map(|(messages, _)| messages)
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_all_messages_with_last_model_indexed(&inspector, &cid, None)
                .map(|(messages, _)| messages);
            inspector.close();
            res
        })
        .await?
    }

    async fn teardown_session_state(&self, state: Arc<ActiveSessionState>, reason: &str) {
        state.scheduler_bridge_cancel.cancel();
        if let Some(handle) = state.watch_task.lock().take() {
            handle.abort();
        }
        state.interaction_task.abort();
        state.notif_task.abort();
        state.goal_task.abort();
        state.scheduler_bridge_task.abort();
        if let Some(mut srv) = state.trajectory_server.lock().await.take() {
            srv.stop();
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            state.hooks.notify_session_end(&state.session_id, reason),
        )
        .await;
        state.session.close().await;
        state.server.close().await;
    }

    /// Cleanly close a specific open session in the pool and release its `.lock` without closing
    /// peer open sessions.
    pub async fn close_session(&self, session_id: &str, reason: &str) {
        let removed = {
            let mut guard = self.pool.lock().await;
            let state = guard.sessions.shift_remove(session_id);
            if guard.focused_id.as_deref() == Some(session_id) {
                guard.focused_id = guard.sessions.keys().next_back().cloned();
            }
            state
        };
        if let Some(state) = removed {
            self.teardown_session_state(state, reason).await;
        }
    }

    /// Cleanly close the currently focused Solaris session and release `$GROW_HOME/state/sessions/<sid>/.lock`.
    pub async fn close_active_session(&self, reason: &str) {
        let focused_id = {
            let guard = self.pool.lock().await;
            guard.focused().map(|s| s.session_id.clone())
        };
        if let Some(sid) = focused_id {
            self.close_session(&sid, reason).await;
        }
    }

    /// Mark this process's exit as a graceful pager suspension: pending
    /// interactions and running turns stay durable instead of being cancelled
    /// by a session close, so `--continue` can recover the waiter.
    pub async fn prepare_suspend_for_exit(&self) {
        self.preserve_sessions_on_shutdown
            .store(true, Ordering::Release);
    }

    pub async fn shutdown(&self) {
        self.bg_cancel.cancel();
        let all_states: Vec<Arc<ActiveSessionState>> = {
            let mut guard = self.pool.lock().await;
            guard.focused_id = None;
            guard.sessions.drain(..).map(|(_, s)| s).collect()
        };
        if self
            .preserve_sessions_on_shutdown
            .load(Ordering::Acquire)
        {
            for state in all_states {
                state.scheduler_bridge_cancel.cancel();
                if let Some(handle) = state.watch_task.lock().take() {
                    handle.abort();
                }
                state.interaction_task.abort();
                state.notif_task.abort();
                state.goal_task.abort();
                state.scheduler_bridge_task.abort();
                if let Some(mut srv) = state.trajectory_server.lock().await.take() {
                    srv.stop();
                }
                // Deliberately do NOT call session.close()/server.close(): their
                // cancellation path would settle pending HITL interactions and
                // active turns before the next process can recover them.
            }
        } else {
            for state in all_states {
                self.teardown_session_state(state, "shutdown").await;
            }
        }
        let maint = self.maintenance_server.lock().take();
        if let Some(srv) = maint {
            srv.close().await;
        }
        self.mcp_pool.shutdown_all().await;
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

    #[allow(clippy::too_many_arguments)]
    async fn open_or_create_volume(
        self: &Arc<Self>,
        session_id: String,
        volume_dir: PathBuf,
        cwd: PathBuf,
        worktree_path: Option<PathBuf>,
        mut meta: GrowSessionMeta,
        create_new: bool,
        model_override: Option<String>,
        effort_override: Option<ReasoningEffort>,
        permission_mode_override: Option<PermissionMode>,
        output_schema_override: Option<Value>,
        agent_override: Option<String>,
        cli_agents: Vec<AgentDefinition>,
        cli_tools: Option<Vec<String>>,
        cli_disallowed_tools: Option<Vec<String>>,
        extra_rules: Option<String>,
        max_turns_override: Option<u32>,
        is_non_interactive: bool,
    ) -> anyhow::Result<Arc<ActiveSessionState>> {
        self.ensure_background_services();
        // The reconciler cannot see this session until it joins the pool below.
        let mcp_updates = self.mcp_pool.subscribe();
        let cfg = self.config.read().clone();

        let profile_default_model = cfg
            .default_model
            .clone()
            .filter(|m| cfg.models.contains_key(m))
            .or_else(|| cfg.models.keys().next().cloned())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no LLM model configured; configure [provider.<id>.models.<slug>] in ~/.grow/config.toml"
                )
            })?;
        let mut selected_model = model_override
            .clone()
            .or_else(|| meta.model.clone())
            .filter(|m| cfg.models.contains_key(m))
            .unwrap_or_else(|| profile_default_model.clone());
        meta.model = Some(selected_model.clone());
        if meta.sandbox_profile.is_none() {
            meta.sandbox_profile = sandbox::configured_profile_name()
                .map(str::to_owned)
                .or_else(|| cfg.sandbox_profile.clone());
        }

        let selected_agent = resolve_initial_primary_agent(
            &cwd,
            &cfg,
            agent_override.as_deref(),
            meta.agent_name.as_deref(),
            &cli_agents,
        )?;
        let selected_agent_name = selected_agent.selector_identity();
        meta.agent_name = Some(selected_agent_name.clone());

        let perm_mode = permission_mode_override.unwrap_or_else(|| {
            if create_new {
                cfg.permission_mode
            } else {
                meta.permission_mode
            }
        });
        meta.permission_mode = perm_mode;
        let hooks = Arc::new(RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home));
        let overlay = Arc::new(RwLock::new(SessionOverlay::default()));
        let draft_queue = Arc::new(RwLock::new(DraftQueue::default()));
        let goal = Arc::new(RwLock::new(meta.goal_state.clone()));
        let project_trusted = is_folder_trusted(&cwd);
        let context_window_tokens = cfg.models.get(&selected_model).map(|m| m.context_window);

        // Host/tool files reside strictly outside the pure engine volume (`state/session-files/<id>/`).
        let session_files_dir = session_files_dir_in(&self.grow_home, &session_id)?;

        let gate = LiveToolGateState::new(
            perm_mode,
            cfg.subagent_permission_mode,
            cfg.permission_rules.clone(),
            cfg.classifier_model.clone(),
        );
        gate.set_goal_verify_completion(cfg.goal_verify_completion);
        for (child_cid, child_title) in &meta.child_titles {
            gate.record_child_title(child_cid.clone(), child_title.clone());
        }

        let session_event_tx = self.event_tx.scoped(&session_id);
        let built_tools = build_session_toolset(
            &cwd,
            &session_files_dir,
            &session_id,
            &cfg,
            project_trusted,
            context_window_tokens,
            Arc::clone(&hooks),
            Arc::clone(&gate),
        )
        .await?;

        let core_tool_names_set: HashSet<String> =
            built_tools.all_tool_names.iter().cloned().collect();
        let initial_mcp_tool_groups = build_initial_mcp_tool_groups(
            &cfg,
            &overlay.read(),
            &self.mcp_pool,
            &cwd,
            &hooks,
            &gate,
            &core_tool_names_set,
        );

        let template_renderer = built_tools
            .agent
            .tool_bridge()
            .template_renderer_snapshot()
            .await
            .unwrap_or_else(|| TemplateRenderer::new(Default::default(), Default::default()));

        let live_models = Arc::new(RwLock::new(cfg.models.clone()));
        let known_credentials = Arc::new(RwLock::new(cfg.models.clone()));
        let provider_defaults = cfg.provider_default_groups();
        let providers = build_runtime_providers(&cfg.models, &provider_defaults);
        let cache_key = cli_agents.is_empty().then(|| PromptCatalogCacheKey {
            cwd: cwd.clone(),
            config_revision: self.config_revision.load(Ordering::Acquire),
            is_non_interactive,
            selected_agent_identity: selected_agent_name.clone(),
            extra_rules: extra_rules.clone(),
        });
        let cached_catalog = cache_key.as_ref().and_then(|key| {
            let guard = self.prompt_catalog_cache.read();
            guard
                .as_ref()
                .filter(|entry| &entry.key == key)
                .map(|entry| entry.catalog.clone())
        });
        let prompt_catalog = if let Some(catalog) = cached_catalog {
            catalog
        } else {
            let built = build_session_prompt_catalog_in(
                &self.grow_home,
                &cwd,
                &cfg,
                template_renderer,
                is_non_interactive,
                &cli_agents,
                Some(&selected_agent),
                extra_rules.as_deref(),
            )
            .await;
            if let Some(key) = cache_key {
                *self.prompt_catalog_cache.write() = Some(CachedPromptCatalog {
                    key,
                    catalog: built.clone(),
                });
            }
            built
        };

        let default_root_agent = prompt_catalog
            .agent_defs
            .iter()
            .find(|d| d.name == "grow")
            .cloned()
            .unwrap_or_else(AgentDefinition::default_grow_build);

        let behavior = meta.behavior;
        let mut effective_effort = effort_override.or(meta.reasoning_effort);
        if effective_effort.is_none()
            && let Some(agent_eff) = selected_agent.effort
        {
            let eff_str: &'static str = agent_eff.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str)
                && cfg
                    .models
                    .get(&selected_model)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed))
            {
                effective_effort = Some(parsed);
            }
        }
        meta.reasoning_effort = effective_effort;
        let shared_meta = Arc::new(RwLock::new(meta));

        let subagent_entries = Arc::new(RwLock::new(prompt_catalog.subagent_entries));

        // Register enabled skills directly on the Solaris server surface (zero `_skills/` disk I/O).
        let (skill_defs, skills_knowledge) =
            build_skills_surface(&prompt_catalog.available_skills);

        // Keep Profile("grow") deterministic from `(cfg, cwd)` so `implementationHash` stays
        // invariant across `switch_agent`, `switch_model`, `switch_behavior`, `fork_session`,
        // `load_session`, and `rewind_session`; per-session overrides bind via Solaris `Directive`.
        let profiles = build_runtime_profiles(
            &default_root_agent.name,
            prompt_catalog.primary_presets.clone(),
            &subagent_entries.read(),
            &profile_default_model,
            &cfg,
            &cfg.models,
            &built_tools.all_tool_names,
            &built_tools.read_only_tool_names,
            &built_tools.serial_tool_names,
            cli_tools.as_deref(),
            cli_disallowed_tools.as_deref(),
            output_schema_override.clone(),
            skills_knowledge.clone(),
            max_turns_override,
            Arc::clone(&hooks),
            Arc::clone(&draft_queue),
            Arc::clone(&goal),
            Arc::clone(&shared_meta),
            Arc::clone(&gate),
            session_event_tx.clone(),
        )?;

        let models_for_creds = Arc::clone(&known_credentials);
        let cred_resolver: solaris_agent::CredentialResolverFn =
            Arc::new(move |cred_ref: String| {
                let models = models_for_creds.read().clone();
                Box::pin(async move {
                    if let Some(entry) = models.get(&cred_ref) {
                        if let Some(key) = entry.effective_api_key() {
                            return Ok(key);
                        }
                        if is_loopback_base_url(&entry.base_url) {
                            return Ok("local-no-key".to_owned());
                        }
                    }
                    let prefix = format!("{cred_ref}/");
                    for (k, entry) in &models {
                        if k.starts_with(&prefix) {
                            if let Some(key) = entry.effective_api_key() {
                                return Ok(key);
                            }
                            if is_loopback_base_url(&entry.base_url) {
                                return Ok("local-no-key".to_owned());
                            }
                        }
                    }
                    Err(solaris_agent::Error::new("missing-credential", 401)
                        .with_details(json!({ "credentialRef": cred_ref })))
                })
            });

        let spawn_resolver = build_spawn_resolver(
            session_id.clone(),
            cwd.clone(),
            Arc::clone(&self.config),
            Arc::clone(&live_models),
            Arc::clone(&subagent_entries),
        );

        let sessions_root = sessions_root_in(&self.grow_home);
        let mut srv_opts = AgentServerOptions::new(sessions_root, profiles, providers)
            .with_storage(grow_storage_options())
            .with_skills(skill_defs)
            .with_watch(
                WatchServerOptions::new()
                    .with_max_queue_items(GROW_WATCH_MAX_QUEUE_ITEMS)
                    .with_max_queue_bytes(GROW_WATCH_MAX_QUEUE_BYTES)
                    .with_coalesce_deltas(true),
            )
            .with_binding_fallback(build_binding_fallback_policy(Arc::clone(&self.config)))
            .with_model_error_policy(build_model_error_policy(Arc::clone(&gate)));
        srv_opts.registered_tools = built_tools.registered_tools;
        srv_opts.tool_groups = initial_mcp_tool_groups;
        srv_opts.resolve_credential = Some(cred_resolver);
        srv_opts.resolve_spawn = Some(spawn_resolver);
        srv_opts.protocol = self.protocol_override.clone();

        let server = Arc::new(
            create_agent_server(srv_opts)
                .map_err(|e| anyhow::anyhow!("create_agent_server failed ({}): {e}", e.code))?,
        );

        let session = if create_new {
            let mut create_opts = CreateSessionOptions::new(DEFAULT_ROOT_PROFILE_ID);
            create_opts.session_id = Some(session_id.clone());
            create_opts.metadata = Some(shared_meta.read().to_metadata_value());
            let s = server
                .create_session(create_opts)
                .await
                .map_err(|e| map_runtime_storage_error(&session_id, e))?;
            sync_goal_read_availability(&s, &goal).await?;

            let mut init_directives = Vec::new();
            if selected_model != profile_default_model {
                init_directives.push(json!({"type": "model", "model": selected_model}));
            }
            if let Some(eff) = effective_effort {
                init_directives.push(json!({"type": "effort", "effort": eff.as_str()}));
            }
            let needs_custom_agent_or_behavior =
                selected_agent.name != default_root_agent.name || behavior != BehaviorId::Normal;
            let initial_tools = apply_cli_tool_clamps(
                effective_tools_for_agent_and_behavior(
                    &built_tools.all_tool_names,
                    &built_tools.read_only_tool_names,
                    &selected_agent,
                    behavior,
                    false,
                ),
                cli_tools.as_deref(),
                cli_disallowed_tools.as_deref(),
            );
            if needs_custom_agent_or_behavior {
                let pkey = preset_key(&selected_agent.name, behavior);
                if prompt_catalog.primary_presets.contains_key(&pkey) {
                    init_directives.push(json!({"type": "instructions", "preset": pkey}));
                } else {
                    let rendered = if behavior == BehaviorId::Orchestrator {
                        render_orchestrator_system_prompt(
                            &cwd,
                            &subagent_entries.read(),
                            prompt_catalog.agents_md_section.as_deref(),
                            extra_rules.as_deref(),
                            Some(&cfg.models),
                        )
                    } else {
                        render_agent_system_prompt_with_rules(
                            &selected_agent,
                            PromptAudience::Primary,
                            Some(behavior),
                            &cwd,
                            &prompt_catalog.renderer,
                            is_non_interactive,
                            prompt_catalog.agents_md_section.as_deref(),
                            &prompt_catalog.available_skills,
                            extra_rules.as_deref(),
                            Some(&cfg.models),
                        )
                        .await
                    };
                    init_directives.push(json!({"type": "instructions", "instructions": rendered}));
                }
            }
            let tools_val = tools_directive_value(&built_tools.all_tool_names, &initial_tools);
            if !tools_val.is_null() {
                init_directives.push(json!({"type": "tools", "tools": tools_val}));
            }
            if behavior != BehaviorId::Normal {
                init_directives.push(json!({
                    "type": "allowAskUser",
                    "allowAskUser": allow_ask_user_for_behavior(behavior)
                }));
                init_directives.push(json!({
                    "type": "settlePolicy",
                    "preset": settle_preset_for_behavior(behavior)
                }));
            } else if goal
                .read()
                .as_ref()
                .is_some_and(|g| g.status == GoalStatus::Active)
            {
                init_directives.push(json!({"type": "settlePolicy", "preset": "goal"}));
            }
            if !init_directives.is_empty() {
                let mut d_opts = DirectiveOptions::new();
                d_opts.conversation_id = Some("main".to_owned());
                s.directive("followUp", init_directives, d_opts)
                    .await
                    .map_err(|e| anyhow::anyhow!("initial session directive failed ({}): {e}", e.code))?;
            }
            s
        } else {
            let s = server
                .open_session(&session_id)
                .await
                .map_err(|e| map_runtime_storage_error(&session_id, e))?;
            sync_goal_read_availability(&s, &goal).await?;
            // Recover interrupted active turns first so conversations settle to idle/paused
            // before native Solaris v0.20.0 `BindingFallbackPolicy::Custom` rebinding runs.
            let _ = s.recover().await;
            let needs_rebind = s
                .view()
                .ok()
                .and_then(|v| {
                    v.pointer("/implementation/compatible")
                        .and_then(Value::as_bool)
                })
                == Some(false)
                || has_stale_open_binding(&s, &cfg.models);
            if needs_rebind && let Err(rebind_err) = s.rebind(None, None).await {
                tracing::warn!(
                    session_id = %session_id,
                    error = %rebind_err,
                    "session rebind on reopen failed"
                );
            }
            // Synchronize authoritative post-rebind `main` binding back into runtime state & metadata.
            if let Ok(main_rec) = s.conversation("main").and_then(|h| h.record()) {
                if let Some(live_model) = main_rec
                    .pointer("/activeBinding/model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                {
                    selected_model = live_model.to_owned();
                }
                effective_effort = main_rec
                    .pointer("/activeBinding/effort")
                    .and_then(Value::as_str)
                    .and_then(parse_reasoning_effort);
                let mut m = shared_meta.write();
                m.model = Some(selected_model.clone());
                m.reasoning_effort = effective_effort;
            }
            let meta_snap = shared_meta.read().clone();
            persist_session_metadata(&s, &meta_snap).await;
            s
        };

        gate.bind_session(&session);
        gate.bind_steer_context(&draft_queue, session_event_tx.clone());
        if let Some(retained) = reconstruct_retained_plan_state(&session) {
            *gate.retained_plan.write() = Some(retained);
        }
        let initial_plan_approved = gate
            .retained_plan
            .read()
            .as_ref()
            .and_then(|plan| plan.approved)
            .unwrap_or(false);
        // Rehydrate persisted branch-scoped `OverrideScope::Session` overrides (MCP servers,
        // MCP tools, and core built-in tools) so `sync_mcp_servers_background` below immediately
        // connects any disk-disabled MCP server explicitly enabled in this session.
        if let Ok(ov_view) = session.overrides() {
            let known_tools: Vec<(String, String)> = self
                .mcp_pool
                .list_servers_now()
                .into_iter()
                .flat_map(|s| s.tools.into_iter().map(|t| (t.server_name, t.tool_name)))
                .collect();
            overlay.write().rehydrate_from_session_overrides(
                &ov_view.session,
                &cfg.mcp_servers,
                &known_tools,
            );
        }

        // Wire live session tool handles into ToolBridge Resources:
        // 1. GoalRuntimeHandle + GoalMutationAuthorityResource -> `create_goal`/`update_goal`/`get_goal`
        // 2. Existing SchedulerHandle (spawned by `FinalizedToolset` inside `built_tools.agent`) +
        //    SubagentEventSender + SessionIdResource -> `scheduler_create`/`list`/`delete` (`/loop`)
        let shared_resources = built_tools.agent.tool_bridge().shared_resources().await;
        let (goal_tx, goal_rx) = mpsc::unbounded_channel::<GoalCommand>();
        let (sub_tx, sub_rx) = mpsc::unbounded_channel::<SubagentEvent>();
        let scheduler_bridge_cancel = CancellationToken::new();

        let scheduler_handle = {
            let mut res = shared_resources.lock().await;
            res.insert(GoalRuntimeHandle(goal_tx));
            res.insert(GoalMutationAuthorityResource(Some(GoalMutationAuthority {
                prompt_id: session_id.clone(),
                prompt_index: 0,
                control_revision: 0,
                goal: None,
            })));
            res.insert(SubagentEventSender(sub_tx));
            res.insert(SessionIdResource(session_id.clone()));
            res.get::<SchedulerHandle>().cloned()
        };

        let shared_behavior = Arc::new(RwLock::new(behavior));
        let behavior_availability_revision = Arc::new(AtomicU64::new(0));
        let publish_availability: Arc<dyn Fn() + Send + Sync> = {
            let rev = Arc::clone(&behavior_availability_revision);
            let beh = Arc::clone(&shared_behavior);
            let sess = Arc::clone(&session);
            let tx = session_event_tx.clone();
            Arc::new(move || {
                let avail = next_behavior_availability(&rev, &beh, &sess);
                let _ = tx.send(RuntimeEvent::BehaviorAvailabilityChanged(avail));
            })
        };

        let initial_title_claimed = {
            let m = shared_meta.read();
            m.manual_title || usable_title_str(m.title.as_deref()).is_some()
        };
        let title_generation_claimed = Arc::new(AtomicBool::new(initial_title_claimed));
        let title_persist_mutex = Arc::new(AsyncMutex::new(()));

        let goal_task = spawn_goal_command_driver(
            goal_rx,
            session_id.clone(),
            Arc::clone(&session),
            Arc::clone(&goal),
            Arc::clone(&shared_behavior),
            Arc::clone(&shared_meta),
            Arc::clone(&title_generation_claimed),
            Arc::clone(&title_persist_mutex),
            Arc::clone(&self.config),
            session_event_tx.clone(),
            Arc::clone(&publish_availability),
        );
        let scheduler_bridge_task =
            spawn_scheduler_subagent_bridge(sub_rx, scheduler_bridge_cancel.clone());

        // Run non-blocking `SessionStart` hooks asynchronously so slow user scripts never delay
        // session open/load readiness.
        {
            let hooks_bg = Arc::clone(&hooks);
            let sid_bg = session_id.clone();
            let source_bg = if create_new { "new" } else { "resume" };
            let model_bg = selected_model.clone();
            tokio::spawn(async move {
                hooks_bg
                    .notify_session_start(&sid_bg, source_bg, Some(&model_bg))
                    .await;
            });
        }

        let initial_last_turn_ms = if !create_new
            && collect_message_summaries(&*session, "main", &["user"], 0)
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        {
            shared_meta.read().updated_at_ms
        } else {
            0
        };
        let initial_last_recap_turn = if create_new {
            0
        } else {
            shared_meta.read().last_recap_main_turn
        };
        let recap_gate = Arc::new(RecapGateState::with_watermark(
            initial_last_turn_ms,
            initial_last_recap_turn,
        ));

        let interaction_task = spawn_interaction_driver(
            Arc::clone(&session),
            session_event_tx.clone(),
            Arc::clone(&publish_availability),
        );
        let notif_task = spawn_tool_notification_pump(
            built_tools.notification_rx,
            Arc::clone(&session),
            Arc::clone(&built_tools.terminal_backend),
            Arc::clone(&gate),
            session_event_tx.clone(),
        );

        let cwd_for_bg = cwd.clone();
        let state = Arc::new(ActiveSessionState {
            session_id,
            volume_dir,
            session_files_dir,
            cwd,
            worktree_path,
            meta: shared_meta,
            server,
            session: Arc::clone(&session),
            gate: Arc::clone(&gate),
            hooks,
            overlay,
            live_models,
            known_credentials,
            draft_queue: Arc::clone(&draft_queue),
            goal: Arc::clone(&goal),
            behavior: shared_behavior,
            behavior_availability_revision,
            plan_approved: RwLock::new(initial_plan_approved),
            deferred_turn_id: parking_lot::Mutex::new(None),
            current_model: RwLock::new(selected_model),
            current_effort: RwLock::new(effective_effort),
            active_agent: RwLock::new(selected_agent),
            agent_defs: RwLock::new(prompt_catalog.agent_defs),
            primary_presets: RwLock::new(prompt_catalog.primary_presets),
            subagent_entries,
            agents_md_section: RwLock::new(prompt_catalog.agents_md_section),
            available_skills: RwLock::new(prompt_catalog.available_skills),
            template_renderer: prompt_catalog.renderer,
            is_non_interactive,
            cli_agents,
            cli_tools,
            cli_disallowed_tools,
            extra_rules,
            output_schema: output_schema_override,
            max_turns_override,
            all_tool_names: built_tools.all_tool_names,
            core_tool_names_set,
            read_only_tool_names: built_tools.read_only_tool_names,
            serial_tool_names: built_tools.serial_tool_names,
            terminal_backend: built_tools.terminal_backend,
            _local_agent: built_tools.agent,
            scheduler_handle,
            scheduler_bridge_cancel,
            trajectory_server: AsyncMutex::new(None),
            title_generation_claimed,
            title_persist_mutex,
            recap_gate: Arc::clone(&recap_gate),
            prompt_submission: AsyncMutex::new(()),
            control_mutex: AsyncMutex::new(()),
            pending_controls: parking_lot::Mutex::new(PendingControlUpdates::default()),
            control_watermarks: parking_lot::Mutex::new(ControlWatermarks::default()),
            watch_task: parking_lot::Mutex::new(None),
            interaction_task,
            notif_task,
            goal_task,
            scheduler_bridge_task,
        });

        let watch_task = spawn_watch_driver(
            Arc::downgrade(&state),
            Arc::downgrade(self),
            session,
            draft_queue,
            goal,
            gate,
            recap_gate,
            session_event_tx,
        );
        *state.watch_task.lock() = Some(watch_task);

        {
            let mut pool = self.pool.lock().await;
            pool.focused_id = Some(state.session_id.clone());
            pool.sessions
                .insert(state.session_id.clone(), Arc::clone(&state));
        }

        // Catch up only this session from the latest snapshots. The initial tool
        // groups predate restored overrides. Sync itself broadcasts progress.
        if !mcp_updates.is_empty() || !state.overlay.read().mcp_tools.is_empty() {
            let _guard = self.reconcile_lock.lock().await;
            let mut names: HashSet<_> = cfg.mcp_servers.keys().cloned().collect();
            names.extend(self.config.read().mcp_servers.keys().cloned());
            self.apply_mcp_groups(std::slice::from_ref(&state), &names, &HashSet::new())
                .await;
        }
        // Handshakes and tools/list run on the pool's independent per-server tasks.
        self.sync_mcp_servers_background(&cwd_for_bg).await;
        let (connected, total, ready) = self.mcp_pool.progress_snapshot();
        let _ = self.event_tx.send(RuntimeEvent::McpInitProgress {
            connected,
            total,
            ready,
        });

        Ok(state)
    }
}

fn build_spawn_resolver(
    grow_session_id: String,
    base_cwd: PathBuf,
    config: Arc<RwLock<RuntimeConfig>>,
    live_models: Arc<RwLock<IndexMap<String, ResolvedModelEntry>>>,
    subagent_entries: Arc<RwLock<Vec<SubagentProfileSpec>>>,
) -> ResolveSpawnFn {
    Arc::new(move |ctx: SpawnResolveContext| {
        let grow_session_id = grow_session_id.clone();
        let fallback_cwd = base_cwd.clone();
        let cfg = config.read().clone();
        let models = live_models.read().clone();
        let spec_snapshot = subagent_entries
            .read()
            .iter()
            .find(|s| s.profile_id == ctx.profile_id)
            .cloned();
        let should_isolate = spec_snapshot.as_ref().is_some_and(|s| s.isolate_worktree);
        let canonical_agent_name = spec_snapshot
            .as_ref()
            .map(|s| s.agent_name.clone())
            .unwrap_or_else(|| ctx.profile_id.replace("__", "/"));
        let authored_effort: Option<ReasoningEffort> = spec_snapshot
            .as_ref()
            .and_then(|s| s.definition.effort)
            .and_then(|e| {
                let s: &'static str = e.into();
                parse_reasoning_effort(s)
            });

        Box::pin(async move {
            // 1. Resolve target model & effort BEFORE creating any isolated git worktree so
            //    invalid explicit effort fails fast with zero leaked worktrees.
            let (target_model_key, res_model): (String, Option<String>) =
                if let Some(ref req) = ctx.requested_model {
                    (req.clone(), None)
                } else if let Some(ref sub) = cfg.subagent_model
                    && models.contains_key(sub)
                {
                    (sub.clone(), Some(sub.clone()))
                } else if !ctx.parent_model.is_empty() && models.contains_key(&ctx.parent_model) {
                    (ctx.parent_model.clone(), Some(ctx.parent_model.clone()))
                } else {
                    (resolve_profile_default_model(&cfg, &models), None)
                };

            let supported_efforts: Vec<&'static str> = models
                .get(&target_model_key)
                .map(|m| m.reasoning_efforts.iter().map(|e| e.as_str()).collect())
                .unwrap_or_default();

            let res_effort: EffortOverride = match &ctx.requested_effort {
                EffortOverride::Clear => EffortOverride::Clear,
                EffortOverride::Set(eff) => {
                    if models.contains_key(&target_model_key)
                        && !supported_efforts.contains(&eff.as_str())
                    {
                        let supported_display = if supported_efforts.is_empty() {
                            "none".to_owned()
                        } else {
                            supported_efforts.join(", ")
                        };
                        return Err(solaris_agent::Error::new("effort-not-allowed", 400)
                            .with_details(json!({
                                "message": format!(
                                    "effort-not-allowed: model '{target_model_key}' does not support reasoning effort '{eff}' (supported: {supported_display})"
                                ),
                                "model": target_model_key,
                                "effort": eff,
                                "supportedEfforts": supported_efforts,
                            })));
                    }
                    // Solaris preserves `opts.effort` when `SpawnResolution.effort == Unspecified`.
                    EffortOverride::Unspecified
                }
                EffortOverride::Unspecified => {
                    if let Some(a_eff) = authored_effort
                        && supported_efforts.contains(&a_eff.as_str())
                    {
                        EffortOverride::Set(a_eff.as_str().to_owned())
                    } else if let Some(ref p_eff) = ctx.parent_effort
                        && supported_efforts.contains(&p_eff.as_str())
                    {
                        EffortOverride::Set(p_eff.clone())
                    } else {
                        EffortOverride::Clear
                    }
                }
            };

            // 2. For the root conversation (`main`), the session's live `fallback_cwd` is authoritative
            //    (so `/fork --worktree` never inherits stale `conversation:main.metadata.cwd` from parent).
            let parent_cwd = if ctx.parent_conversation_id == "main" {
                fallback_cwd
            } else {
                ctx.parent_metadata
                    .as_ref()
                    .and_then(|m| m.get("cwd"))
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or(fallback_cwd)
            };

            let (resolved_cwd, isolated_worktree) = if should_isolate {
                if find_git_root_from_path(&parent_cwd).is_ok() {
                    let base_clone = parent_cwd.clone();
                    let child_id = ctx.child_conversation_id.clone();
                    let label = ctx.profile_id.clone();
                    let wt = tokio::task::spawn_blocking(move || {
                        create_isolated_worktree(
                            &base_clone,
                            &child_id,
                            WorktreeKind::Subagent,
                            WorktreeCopyMode::Dirty,
                            WorktreeType::Linked,
                            None,
                            Some(&label),
                        )
                    })
                    .await
                    .map_err(|e| {
                        solaris_agent::Error::new("worktree-creation-failed", 500)
                            .with_details(json!({ "message": format!("worktree task panicked: {e}") }))
                    })?
                    .map_err(|e| {
                        solaris_agent::Error::new("worktree-creation-failed", 500)
                            .with_details(json!({ "message": format!("failed to isolate child worktree: {e}") }))
                    })?;
                    (wt.effective_cwd, true)
                } else {
                    (parent_cwd, false)
                }
            } else {
                (parent_cwd, false)
            };

            let mut resolution = SpawnResolution::new().with_metadata(json!({
                "growSessionId": grow_session_id,
                "parentConversationId": ctx.parent_conversation_id,
                "profileId": ctx.profile_id,
                "agentName": canonical_agent_name,
                "cwd": resolved_cwd.to_string_lossy(),
                "isolatedWorktree": isolated_worktree,
            }));
            if let Some(m) = res_model {
                resolution = resolution.with_model(m);
            }
            match res_effort {
                EffortOverride::Set(eff) => {
                    resolution = resolution.with_effort(eff);
                }
                EffortOverride::Clear => {
                    resolution = resolution.clear_effort();
                }
                EffortOverride::Unspecified => {}
            }
            Ok(Some(resolution))
        })
    })
}

fn candidate_reply_text(candidate: &SettleCandidate) -> String {
    match candidate {
        SettleCandidate::Reply { text, .. } => text.clone(),
        SettleCandidate::Contract { output } => output.to_string(),
    }
}

fn stop_dispatch_to_settle_decision(
    res: hooks::dispatcher::StopDispatchResult,
    source: &str,
) -> Option<SettleDecision> {
    if let Some(prevent) = res.prevent_continuation {
        return Some(SettleDecision::Pause {
            reason: (!prevent.reason.trim().is_empty()).then_some(prevent.reason),
        });
    }
    if res.wants_continuation() {
        let mut parts: Vec<String> = res
            .blocks
            .into_iter()
            .map(|b| b.reason)
            .filter(|s| !s.trim().is_empty())
            .collect();
        parts.extend(
            res.additional_context
                .into_iter()
                .filter(|s| !s.trim().is_empty()),
        );
        let feedback = if parts.is_empty() {
            "Stop hook requested continuation before settling.".to_owned()
        } else {
            parts.join("\n")
        };
        return Some(SettleDecision::Continue {
            feedback,
            source: Some(source.to_owned()),
        });
    }
    None
}

fn build_root_hooks_settle_policy(hooks: Arc<RuntimeHooks>) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        Box::pin(async move {
            let candidate_text = candidate_reply_text(&ctx.candidate);
            // Pass `None` so `RuntimeHooks::check_stop` uses the session's live `cwd` rather than
            // potentially stale `conversation:main.metadata.cwd` after `/fork --worktree`.
            let stop_res = hooks
                .check_stop(
                    &ctx.session_id,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    None,
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:stop") {
                return Ok(decision);
            }
            Ok(SettleDecision::Settle {
                normalized_output: None,
            })
        })
    })
}

fn build_root_goal_settle_policy(
    hooks: Arc<RuntimeHooks>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    gate: Arc<LiveToolGateState>,
    event_tx: RuntimeEventSender,
) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        let draft_queue = Arc::clone(&draft_queue);
        let goal_state = Arc::clone(&goal_state);
        let meta = Arc::clone(&meta);
        let gate = Arc::clone(&gate);
        let event_tx = event_tx.clone();
        Box::pin(async move {
            let candidate_text = candidate_reply_text(&ctx.candidate);
            let stop_res = hooks
                .check_stop(
                    &ctx.session_id,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    None,
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:stop") {
                return Ok(decision);
            }

            // Always allow queued user input to take precedence at the idle boundary.
            if !draft_queue.read().snapshot().items.is_empty() {
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            // Never mutate `GoalState` (no double-counting `continuation_turns_used`) once the
            // per-turn bounce ceiling has been reached — let the post-idle handler evaluate once.
            if ctx.bounce_count >= ctx.max_settle_bounces {
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            // Optional, fail-open, single-bounce Goal completion critic (`ctx.probe()`, same model,
            // bounded 12s timeout, zero `SidebandCommit`) when the model claims `Completed`.
            let completed_goal_for_critic = {
                let guard = goal_state.read();
                guard
                    .as_ref()
                    .filter(|g| g.status == GoalStatus::Completed)
                    .cloned()
            };
            if let Some(completed_goal) = completed_goal_for_critic {
                if gate.goal_verify_completion_enabled()
                    && ctx.bounce_count == 0
                    && !*ctx.cancel.borrow()
                    && let GoalCriticVerdict::NeedsEvidence(missing) =
                        evaluate_goal_completion_critic(&ctx, &completed_goal, GOAL_CRITIC_TIMEOUT)
                            .await
                {
                    let updated_goal = {
                        let mut guard = goal_state.write();
                        if let Some(ref mut g) = *guard
                            && g.status == GoalStatus::Completed
                        {
                            g.status = GoalStatus::Active;
                            g.summary = Some(format!("Completion audit requested evidence: {missing}"));
                        }
                        guard.clone()
                    };
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    return Ok(SettleDecision::Continue {
                        feedback: format!(
                            "[Goal Completion Verification]\nThe read-only completion audit flagged missing evidence:\n{missing}\n\n\
                             Run concrete verification commands or finish the missing work, then call `update_goal` with `status = \"completed\"`."
                        ),
                        source: Some("goal:critic".to_owned()),
                    });
                }
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            let spent_tokens = gate
                .session_weak
                .read()
                .upgrade()
                .and_then(|s| s.usage(None, None).ok())
                .map(|u| parse_total_tokens(&u))
                .unwrap_or(0);
            let made_progress = gate.consume_goal_progress();

            let decision = {
                let mut guard = goal_state.write();
                if let Some(ref mut goal) = *guard {
                    if goal.status == GoalStatus::Active {
                        Some(evaluate_idle_continuation(
                            goal,
                            false,
                            false,
                            spent_tokens,
                            made_progress,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            match decision {
                Some(ContinuationDecision::Continue { prompt }) => {
                    let updated_goal = goal_state.read().clone();
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    Ok(SettleDecision::Continue {
                        feedback: prompt,
                        source: Some("goal".to_owned()),
                    })
                }
                Some(ContinuationDecision::AutoPaused { reason }) => {
                    tracing::info!(
                        session_id = %ctx.session_id,
                        reason = %reason,
                        "Goal auto-paused/blocked at settle boundary; settling turn cleanly to idle"
                    );
                    let updated_goal = goal_state.read().clone();
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    // Settle cleanly to `idle` rather than Solaris `SettleDecision::Pause` so the
                    // turn emits `TurnCompleted`, ordinary user input stays unblocked, and an
                    // explicit `/goal resume` can wake `main` cleanly.
                    Ok(SettleDecision::Settle {
                        normalized_output: None,
                    })
                }
                Some(ContinuationDecision::NoOp) | None => Ok(SettleDecision::Settle {
                    normalized_output: None,
                }),
            }
        })
    })
}

fn build_subagent_stop_settle_policy(
    hooks: Arc<RuntimeHooks>,
    agent_type: String,
) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        let agent_type = agent_type.clone();
        Box::pin(async move {
            let cwd_override = ctx
                .conversation_metadata
                .as_ref()
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .map(PathBuf::from);
            let candidate_text = candidate_reply_text(&ctx.candidate);
            let stop_res = hooks
                .check_subagent_stop(
                    &ctx.session_id,
                    &ctx.conversation_id,
                    &agent_type,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    cwd_override.as_deref(),
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:subagent_stop")
            {
                return Ok(decision);
            }
            Ok(SettleDecision::Settle {
                normalized_output: None,
            })
        })
    })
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

/// Solaris forbids auth & hop-by-hop headers inside `provider.endpoint.headers` because
/// credentials and framing are managed via `provider.auth` and the HTTP transport.
const RESERVED_ENDPOINT_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "content-type",
    "accept",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
];

fn sanitize_endpoint_headers(
    headers: &IndexMap<String, String>,
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let mut seen_lower = HashSet::new();
    for (name, raw_val) in headers {
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty()
            || RESERVED_ENDPOINT_HEADERS.contains(&lower.as_str())
            || lower == "cookie"
            || lower == "set-cookie"
            || name.trim().parse::<reqwest::header::HeaderName>().is_err()
        {
            continue;
        }
        let val = raw_val.trim();
        if val.is_empty() || !val.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            continue;
        }
        if seen_lower.insert(lower) {
            out.insert(name.trim().to_owned(), Value::String(val.to_owned()));
        }
    }
    out
}

/// Build Grow's native Solaris v0.20.0 `BindingFallbackPolicy::Custom`.
///
/// Resolves candidate models strictly against `ctx.live_defaults` (and `profile.allowed_models`)
/// so the callback never emits `400 invalid-fallback-binding`, preserves compatible
/// `ctx.current_effort()` across model renames/replacements, and cleanly clears unsupported effort.
fn build_binding_fallback_policy(config: Arc<RwLock<RuntimeConfig>>) -> BindingFallbackPolicy {
    BindingFallbackPolicy::custom(move |ctx: &BindingFallbackContext| match ctx.reason {
        BindingFallbackReason::EffortUnsupported => {
            BindingFallbackDecision::fallback().clear_effort()
        }
        BindingFallbackReason::ModelUnavailable => {
            let profile = ctx.live_defaults.profiles.get(&ctx.profile_id);
            let is_allowed = |candidate: &str| -> bool {
                if !ctx.live_defaults.models.contains_key(candidate) {
                    return false;
                }
                match profile {
                    Some(p) => p.allowed_models.iter().any(|m| m == candidate),
                    None => true,
                }
            };

            let cfg = config.read();
            let mut replacement: Option<String> = None;

            // 1. Legacy `provider--variant/slug` -> `provider/slug`
            if let Some(stale) = ctx.current_model()
                && let Some((raw_prov, raw_slug)) = stale.split_once('/')
                && !raw_prov.is_empty()
                && !raw_slug.is_empty()
            {
                if let Some((base_prov, _)) = raw_prov.split_once("--")
                    && !base_prov.is_empty()
                {
                    let candidate = format!("{base_prov}/{raw_slug}");
                    if is_allowed(&candidate) {
                        replacement = Some(candidate);
                    }
                }
                // 2. Unique `/<slug>` match across allowed `ctx.live_defaults.models`
                if replacement.is_none() {
                    let suffix = format!("/{raw_slug}");
                    let mut matches = ctx
                        .live_defaults
                        .models
                        .keys()
                        .filter(|k| k.ends_with(&suffix) && is_allowed(k));
                    if let Some(first) = matches.next()
                        && matches.next().is_none()
                    {
                        replacement = Some(first.clone());
                    }
                }
            }

            // 3. For child conversations: `cfg.subagent_model` preference hint
            if replacement.is_none()
                && ctx.conversation_id != "main"
                && let Some(ref sub_m) = cfg.subagent_model
                && is_allowed(sub_m)
            {
                replacement = Some(sub_m.clone());
            }

            // 4. `cfg.default_model` -> `profile.default_model` -> first allowed model
            if replacement.is_none()
                && let Some(ref def_m) = cfg.default_model
                && is_allowed(def_m)
            {
                replacement = Some(def_m.clone());
            }
            if replacement.is_none()
                && let Some(p) = profile
                && is_allowed(&p.default_model)
            {
                replacement = Some(p.default_model.clone());
            }
            if replacement.is_none() {
                replacement = ctx
                    .live_defaults
                    .models
                    .keys()
                    .find(|k| is_allowed(k))
                    .cloned();
            }
            drop(cfg);

            let Some(target_model) = replacement else {
                return BindingFallbackDecision::reject();
            };

            let decision = BindingFallbackDecision::fallback().with_model(target_model.clone());
            if let Some(cur_eff) = ctx.current_effort()
                && ctx
                    .live_defaults
                    .models
                    .get(&target_model)
                    .is_some_and(|cap| cap.reasoning_efforts.iter().any(|e| e == cur_eff))
            {
                decision.with_effort(cur_eff)
            } else {
                decision.clear_effort()
            }
        }
    })
}

const GROW_WATCH_MAX_QUEUE_ITEMS: usize = 4096;
const GROW_WATCH_MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;

const VENDOR_CONTEXT_OVERFLOW_PATTERNS: [&[u8]; 10] = [
    b"context_length_exceeded",
    b"maximum context length",
    b"prompt is too long",
    b"input is too long",
    b"context window exceeded",
    b"exceeds the model's maximum context",
    b"input tokens exceed",
    b"maximum context",
    b"reduce the length of the messages",
    b"context_overflow",
];

const VENDOR_HARD_AUTH_OR_QUOTA_PATTERNS: [&[u8]; 4] = [
    b"insufficient_quota",
    b"billing_hard_limit_reached",
    b"invalid_api_key",
    b"account_deactivated",
];

fn is_vendor_context_overflow(err: &ModelErrorSnapshot) -> bool {
    if err.code == "context-overflow" {
        return true;
    }
    let status_eligible = matches!(err.http_status(), Some(400 | 413) | None)
        && matches!(err.code.as_str(), "invalid-request" | "model-error" | "invalid-stream");
    if !status_eligible {
        return false;
    }
    let matches_any = |text: &str| {
        let bytes = text.as_bytes();
        VENDOR_CONTEXT_OVERFLOW_PATTERNS
            .iter()
            .any(|pat| contains_ascii_case_insensitive(bytes, pat))
    };
    err.upstream_code().is_some_and(matches_any)
        || err.upstream_message().is_some_and(matches_any)
        || err
            .raw
            .as_ref()
            .and_then(|r| r.body.as_deref())
            .is_some_and(matches_any)
}

fn is_non_recoverable_auth_or_quota_error(err: &ModelErrorSnapshot) -> bool {
    if err.code == "model-auth" || matches!(err.http_status(), Some(401 | 403)) {
        return true;
    }
    let matches_any = |text: &str| {
        let bytes = text.as_bytes();
        VENDOR_HARD_AUTH_OR_QUOTA_PATTERNS
            .iter()
            .any(|pat| contains_ascii_case_insensitive(bytes, pat))
    };
    err.upstream_code().is_some_and(matches_any)
        || err.upstream_message().is_some_and(matches_any)
}

/// Build Grow's native Solaris v1.4.0 lock-free [`ModelErrorPolicy`]:
/// 1. Captures bounded in-memory `UpstreamRawError` (`request_id`, `http_status`) onto `gate`
///    so terminal `turn_failed` and `attempt_retry` events surface upstream request trace IDs.
/// 2. Promotes recoverable vendor-specific HTTP 400/413 context-length errors on `turn` sampling
///    to `ModelErrorDecision::CompactAndRetry` before any deltas have streamed.
/// 3. Fails fast (`ModelErrorDecision::Fail`) on permanent auth/quota rejections.
fn build_model_error_policy(gate: Arc<LiveToolGateState>) -> ModelErrorPolicy {
    ModelErrorPolicy::custom(move |ctx: &ModelErrorContext| {
        if let Some(ref raw) = ctx.error.raw {
            let turn_scope = (ctx.purpose == ModelErrorPurpose::Turn)
                .then_some(ctx.turn_id.as_deref())
                .flatten();
            gate.record_model_error_diag(
                &ctx.conversation_id,
                turn_scope,
                &ctx.request_ref,
                CachedModelErrorDiag {
                    request_id: raw.request_id.clone(),
                    http_status: raw.http_status,
                },
            );
        }
        if ctx.purpose == ModelErrorPurpose::Turn
            && ctx.compaction_available
            && !ctx.overflow_compacted
            && !ctx.had_delta
            && !matches!(ctx.default_decision, DefaultModelErrorDecision::CompactAndRetry)
            && is_vendor_context_overflow(&ctx.error)
        {
            return ModelErrorDecision::CompactAndRetry;
        }
        if is_non_recoverable_auth_or_quota_error(&ctx.error) {
            return ModelErrorDecision::Fail;
        }
        ModelErrorDecision::Default
    })
}

fn append_request_id_diagnostic(mut msg: String, diag: Option<CachedModelErrorDiag>) -> String {
    if let Some(req_id) = diag
        .and_then(|d| d.request_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        && !msg.contains(&req_id)
    {
        msg.push_str(&format!(" [request_id: {req_id}]"));
    }
    msg
}

/// Returns `true` if any non-closed conversation in `session` holds a missing model or an
/// unsupported non-empty reasoning effort against `live_models`.
fn has_stale_open_binding(
    session: &Arc<Session>,
    live_models: &IndexMap<String, ResolvedModelEntry>,
) -> bool {
    session
        .conversations()
        .list()
        .unwrap_or_default()
        .into_iter()
        .any(|c| {
            if c.get("lifecycle").and_then(Value::as_str) == Some("closed") {
                return false;
            }
            let Some(model) = c
                .pointer("/activeBinding/model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
            else {
                return false;
            };
            let Some(entry) = live_models.get(model) else {
                return true;
            };
            if let Some(eff_str) = c
                .pointer("/activeBinding/effort")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|e| !e.is_empty())
            {
                return parse_reasoning_effort(eff_str)
                    .is_none_or(|parsed| !entry.reasoning_efforts.contains(&parsed));
            }
            false
        })
}

/// Sync `"main"`'s authoritative live `activeBinding.{model, effort}` into `ActiveSessionState`,
/// persisting updated metadata and broadcasting `ContextUpdated` if changed.
async fn sync_main_binding_into_state(
    state: &ActiveSessionState,
    session_event_tx: &RuntimeEventSender,
) {
    let Ok(main_rec) = state.session.conversation("main").and_then(|h| h.record()) else {
        return;
    };
    let Some(next_model) = main_rec
        .pointer("/activeBinding/model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
    else {
        return;
    };
    let next_effort = main_rec
        .pointer("/activeBinding/effort")
        .and_then(Value::as_str)
        .and_then(parse_reasoning_effort);
    let changed = {
        let cur_model = state.current_model.read();
        let cur_effort = state.current_effort.read();
        *cur_model != next_model || *cur_effort != next_effort
    };
    if !changed {
        return;
    }
    *state.current_model.write() = next_model.clone();
    *state.current_effort.write() = next_effort;
    let meta_snap = {
        let mut m = state.meta.write();
        m.model = Some(next_model);
        m.reasoning_effort = next_effort;
        m.clone()
    };
    persist_session_metadata(&state.session, &meta_snap).await;
    let _ = session_event_tx.send(RuntimeEvent::ContextUpdated(read_context_info(
        &state.session,
    )));
}

fn auth_scheme_for_protocol(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::AnthropicMessages => "x-api-key",
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenaiResponses => "bearer",
    }
}

/// Build one logical Solaris `v0.14.0` provider declaration per Grow `[provider.<id>]`,
/// using native per-model transport overrides (`type`, `auth`, `baseUrl`, `endpoint`)
/// only when a model diverges from its provider's declared defaults.
///
/// Every model keeps its canonical `<provider_id>/<slug>` key across `switch_model`,
/// `conversation_spawn`, `sideband`, `compaction`, `session_title`, and `SubagentEntry`,
/// while single-protocol providers and default-backend models emit zero override keys
/// (preserving identical `model_binding_hash` with pre-`v0.14.0` v6 sessions).
fn build_runtime_providers(
    models: &IndexMap<String, ResolvedModelEntry>,
    provider_defaults: &IndexMap<String, (ProviderProtocol, String)>,
) -> Vec<Value> {
    let mut grouped: IndexMap<&str, Vec<&ResolvedModelEntry>> = IndexMap::new();
    for entry in models.values() {
        grouped.entry(entry.provider_id.as_str()).or_default().push(entry);
    }

    let mut out = Vec::with_capacity(grouped.len());
    for (prov_id, entries) in grouped {
        let (prov_protocol, prov_base_url) = provider_defaults
            .get(prov_id)
            .map(|(proto, url)| (*proto, url.trim().to_owned()))
            .unwrap_or_else(|| (entries[0].protocol, entries[0].base_url.trim().to_owned()));
        let primary = entries
            .iter()
            .copied()
            .find(|e| e.protocol == prov_protocol && e.base_url.trim() == prov_base_url.as_str())
            .unwrap_or(entries[0]);
        let prov_scheme = auth_scheme_for_protocol(prov_protocol);
        let prov_headers = sanitize_endpoint_headers(&primary.extra_headers);
        let primary_loopback = is_loopback_base_url(&primary.base_url);

        let mut seen_slugs = HashSet::new();
        let model_items: Vec<Value> = entries
            .iter()
            .filter_map(|m| {
                let model_slug = m
                    .key
                    .split_once('/')
                    .map(|(_, slug)| slug)
                    .unwrap_or(&m.key);
                if model_slug.is_empty() || !seen_slugs.insert(model_slug.to_owned()) {
                    return None;
                }
                let mut modalities = vec![json!("text")];
                if m.supports_images {
                    modalities.push(json!("image"));
                }
                let efforts: Vec<Value> = m
                    .reasoning_efforts
                    .iter()
                    .map(|e| json!(e.as_str()))
                    .collect();
                let mut item = json!({
                    "id": model_slug,
                    "wireModelId": m.wire_model,
                    "contextTokens": m.context_window.max(1),
                    "maxOutputTokens": m.max_output_tokens.max(1),
                    "inputModalities": modalities,
                });
                if !efforts.is_empty() {
                    item["reasoningEfforts"] = Value::Array(efforts);
                }

                // Solaris v0.14.0 per-model transport overrides (omit keys to inherit; never emit null).
                if m.protocol != prov_protocol {
                    item["type"] = json!(m.protocol.as_wire_type());
                }
                let m_scheme = auth_scheme_for_protocol(m.protocol);
                let same_credential = m.api_key == primary.api_key
                    && m.env_key == primary.env_key
                    && (m.api_key.is_some()
                        || m.env_key.is_some()
                        || is_loopback_base_url(&m.base_url) == primary_loopback);
                if m_scheme != prov_scheme || !same_credential {
                    item["auth"] = json!({
                        "scheme": m_scheme,
                        "credentialRef": m.key,
                    });
                }
                let m_url = m.base_url.trim();
                if m_url != prov_base_url.as_str() {
                    item["baseUrl"] = json!(m_url);
                }
                let m_headers = sanitize_endpoint_headers(&m.extra_headers);
                if m_headers != prov_headers {
                    item["endpoint"] = json!({ "headers": m_headers });
                }

                Some(item)
            })
            .collect();

        if model_items.is_empty() {
            continue;
        }

        let mut prov = json!({
            "id": prov_id,
            "type": prov_protocol.as_wire_type(),
            "baseUrl": prov_base_url,
            "auth": {
                "scheme": prov_scheme,
                "credentialRef": primary.key,
            },
            "models": model_items,
        });
        if !prov_headers.is_empty() {
            prov["endpoint"] = json!({ "headers": prov_headers });
        }
        out.push(prov);
    }
    out
}

fn apply_skill_overlay(skills: &mut [SkillInfo], overlay: &SessionOverlay) {
    for skill in skills {
        let key = skill.dedup_key();
        let (eff, _) = overlay.resolve_skill(
            if overlay.skills.contains_key(&key) {
                key.as_str()
            } else {
                skill.name.as_str()
            },
            skill.enabled,
        );
        skill.enabled = eff;
    }
}

fn resolve_profile_default_model(
    cfg: &RuntimeConfig,
    merged_models: &IndexMap<String, ResolvedModelEntry>,
) -> String {
    cfg.default_model
        .clone()
        .filter(|m| merged_models.contains_key(m))
        .or_else(|| merged_models.keys().next().cloned())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn build_runtime_profiles(
    default_root_agent_name: &str,
    primary_presets: BTreeMap<String, String>,
    subagent_specs: &[SubagentProfileSpec],
    profile_default_model: &str,
    cfg: &RuntimeConfig,
    merged_models: &IndexMap<String, ResolvedModelEntry>,
    all_tools: &[String],
    read_only_tools: &[String],
    serial_tools: &[String],
    cli_tools: Option<&[String]>,
    cli_disallowed_tools: Option<&[String]>,
    output_schema: Option<Value>,
    skills_knowledge: Option<solaris_agent::KnowledgeOptions>,
    max_turns_override: Option<u32>,
    hooks: Arc<RuntimeHooks>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    gate: Arc<LiveToolGateState>,
    event_tx: RuntimeEventSender,
) -> anyhow::Result<Vec<ProfileDefinition>> {
    let initial_instructions = primary_presets
        .get(&preset_key(default_root_agent_name, BehaviorId::Normal))
        .or_else(|| primary_presets.values().next())
        .cloned()
        .unwrap_or_else(|| "You are Grow, a collaborative workspace coding agent.".to_owned());

    let default_model_key = profile_default_model.to_owned();
    let allowed_models: Vec<String> = merged_models.keys().cloned().collect();
    let subagent_default_config_key = cfg
        .subagent_model
        .clone()
        .filter(|m| merged_models.contains_key(m))
        .unwrap_or_else(|| profile_default_model.to_owned());
    let subagent_default_model = subagent_default_config_key.clone();
    let compaction_model = cfg
        .compaction_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && merged_models.contains_key(*m))
        .map(str::to_owned);
    let auto_compaction_context = ContextOptions {
        compaction: Some(CompactionOptions {
            prompt: None,
            background_trigger_ratio: None,
            blocking_limit_ratio: None,
            model: compaction_model,
            // Leave `tools_mode`, `max_output_tokens`, and `effort` unset so Solaris uses
            // `SidebandToolsMode::Inherit` and its adaptive 1M compaction defaults.
            tools_mode: None,
            max_output_tokens: None,
            effort: None,
        }),
        recall: Some(cfg.recall.to_solaris_options()),
        ..ContextOptions::default()
    };

    let model_retry = cfg.model_retry.to_solaris_options();
    let stream_idle_timeout_ms = cfg.stream_idle_timeout_ms;
    // Lock `search_tools` + `<deferred_tools>` from Turn 1 whenever any MCP server is declared
    // in config (even if disk-disabled and enabled per-session via `/mcp`) so background MCP
    // readiness and `--resume` session overrides never invalidate the Prompt KV Cache or drift
    // `implementationHash` across `/mcp` toggles.
    let mcp_discovery_mode = if !cfg.mcp_servers.is_empty() {
        ToolDiscoveryMode::Always
    } else {
        ToolDiscoveryMode::Auto
    };
    let mut profiles = Vec::with_capacity(1 + subagent_specs.len());
    let mut allowed_subagent_profile_ids = Vec::with_capacity(subagent_specs.len());

    // 1. Subagent profiles synthesized from discovered Grow `AgentDefinition`s
    for spec in subagent_specs {
        let mut sub_tools = apply_cli_tool_clamps(
            effective_tools_for_agent(all_tools, read_only_tools, &spec.definition),
            cli_tools,
            cli_disallowed_tools,
        );
        // Root-only session control tools (`worktree_land`, Goal/Plan/Scheduler
        // mutations) are strictly owned by `main`; child conversations never mount them.
        sub_tools.retain(|t| !ROOT_ONLY_CONTROL_TOOLS.contains(&t.as_str()));
        let sub_serial: Vec<String> = serial_tools
            .iter()
            .filter(|t| sub_tools.contains(t))
            .cloned()
            .collect();

        let mut opts = ProfileOptions::new(
            &spec.profile_id,
            spec.instructions.clone(),
            &subagent_default_model,
        );
        opts.models.allowed = Some(allowed_models.clone());
        if let Some(agent_eff) = spec.definition.effort {
            let eff_str: &'static str = agent_eff.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str)
                && merged_models
                    .get(&subagent_default_config_key)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed))
            {
                opts.models.default_effort = Some(parsed.as_str().to_owned());
            }
        }
        opts.tools = sub_tools;
        // Enable Solaris v0.8.0 dynamic `mcp:*` tool pool only for writable subagents
        // (never read-only profiles such as `explore`) without a closed non-MCP allowlist.
        let allows_dynamic_mcp = !spec.read_only
            && (spec.definition.tools.is_empty()
                || spec.definition.tools.iter().any(|t| {
                    t == "*" || t.starts_with("mcp") || t.starts_with("MCP")
                }));
        if allows_dynamic_mcp {
            opts.tool_pool = Some(
                ToolPoolConfig::dynamic(vec!["mcp:*".to_owned()])
                    .with_discovery(mcp_discovery_mode),
            );
        }
        if !sub_serial.is_empty() {
            opts.tool_scheduling = Some(ToolSchedulingOptions {
                max_concurrent_tools: Some(8),
                serial_tools: sub_serial,
            });
        }
        opts.retention = if spec.read_only {
            RetentionPolicy::Ephemeral
        } else {
            RetentionPolicy::Persistent
        };
        if !spec.read_only {
            opts.task_board = Some(TaskBoardConfig::enabled());
        }
        if let Some(max_turns) = spec.definition.max_turns {
            opts.limits.max_turn_steps = Some(u64::from(max_turns));
        }
        opts.limits.model_retry = Some(model_retry);
        opts.limits.stream_idle_timeout_ms = stream_idle_timeout_ms;
        if spec.definition.inherit_skills && skills_knowledge.is_some() {
            opts.knowledge = skills_knowledge.clone();
        }
        opts.human_interaction = Some(HumanInteractionOptions {
            allow_ask_user: false,
            ..Default::default()
        });
        opts.context = Some(auto_compaction_context.clone());
        opts.on_before_settle = Some(build_subagent_stop_settle_policy(
            Arc::clone(&hooks),
            spec.agent_name.clone(),
        ));
        opts.max_settle_bounces = Some(3);

        let prof = define_profile(opts)
            .map_err(|e| anyhow::anyhow!("subagent profile '{}': {e}", spec.profile_id))?;
        allowed_subagent_profile_ids.push(spec.profile_id.clone());
        profiles.push(prof);
    }

    // 2. Primary root profile (`grow`) — static core tools stay in `group = "default"`,
    // while dynamic MCP server groups (`mcp:*`) attach via Solaris v0.8.0 `ToolPoolConfig::dynamic`.
    let hooks_settle = build_root_hooks_settle_policy(Arc::clone(&hooks));
    let goal_settle =
        build_root_goal_settle_policy(hooks, draft_queue, goal_state, meta, gate, event_tx);
    let mut settle_presets: BTreeMap<String, SettlePolicyFn> = BTreeMap::new();
    settle_presets.insert("hooks".to_owned(), Arc::clone(&hooks_settle));
    settle_presets.insert("goal".to_owned(), goal_settle);

    let mut root_opts = ProfileOptions::new(
        DEFAULT_ROOT_PROFILE_ID,
        initial_instructions,
        default_model_key,
    );
    root_opts.instruction_presets = primary_presets;
    root_opts.models.allowed = Some(allowed_models);
    root_opts.tools = all_tools.to_vec();
    root_opts.tool_pool = Some(
        ToolPoolConfig::dynamic(vec!["mcp:*".to_owned()]).with_discovery(mcp_discovery_mode),
    );
    root_opts.knowledge = skills_knowledge;
    if let Some(max_turns) = max_turns_override {
        root_opts.limits.max_turn_steps = Some(u64::from(max_turns));
    }
    root_opts.limits.model_retry = Some(model_retry);
    root_opts.limits.stream_idle_timeout_ms = stream_idle_timeout_ms;
    root_opts.tool_scheduling = Some(ToolSchedulingOptions {
        max_concurrent_tools: Some(8),
        serial_tools: serial_tools.to_vec(),
    });
    root_opts.task_board = Some(TaskBoardConfig::enabled());
    root_opts.on_before_settle = Some(hooks_settle);
    root_opts.settle_presets = settle_presets;
    root_opts.max_settle_bounces = Some(5);
    root_opts.delegation = Some(DelegationOptions {
        allowed_profiles: allowed_subagent_profile_ids,
        max_depth: 3,
        max_open_children: 16,
        default_retention: None,
        allow_communication: Some(true),
        allow_configure: Some(true),
        inherit_skills: InheritSkillsMode::default(),
    });
    root_opts.human_interaction = Some(HumanInteractionOptions {
        allow_ask_user: allow_ask_user_for_behavior(BehaviorId::Normal),
        ..Default::default()
    });
    root_opts.context = Some(auto_compaction_context);
    if let Some(schema) = output_schema {
        root_opts.completion = CompletionPolicy::Strict {
            output_schema: schema,
            validate: None,
        };
    }
    let root_profile =
        define_profile(root_opts).map_err(|e| anyhow::anyhow!("root profile: {e}"))?;

    profiles.insert(0, root_profile);
    Ok(profiles)
}

/// Parse a Solaris call record's structured input (`prepared` object or `rawArguments`/`arguments` JSON).
///
/// Native Solaris reserved tools (`conversation_*`, `task_board`, `ask_user`, `load_skill`,
/// `search_skills`, `recall_context`, `read_artifact`, etc.) execute inside Solaris and bypass
/// Grow's `LiveToolGateState`, so `session.tool_value(&call_ref)` is the authoritative I/O source.
pub(crate) fn extract_tool_call_input(tool_val: &Value) -> Option<Value> {
    if let Some(prepared) = tool_val.get("prepared").filter(|v| !v.is_null()) {
        return Some(prepared.clone());
    }
    for key in ["rawArguments", "arguments"] {
        let Some(raw) = tool_val.get(key) else {
            continue;
        };
        if let Some(s) = raw.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && !parsed.is_null()
            {
                return Some(parsed);
            }
            return Some(Value::String(trimmed.to_owned()));
        }
        if !raw.is_null() {
            return Some(raw.clone());
        }
    }
    None
}

/// Parse a Solaris call record's structured output (`receiptContent`, `output`, or `result`,
/// or the structured top-level `tool_val` itself for builtins such as `read_artifact`).
pub(crate) fn extract_tool_call_output(tool_val: &Value) -> Option<Value> {
    for key in ["receiptContent", "output", "result"] {
        let Some(raw) = tool_val.get(key) else {
            continue;
        };
        if let Some(s) = raw.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && matches!(parsed, Value::Object(_) | Value::Array(_))
            {
                return Some(parsed);
            }
            return Some(Value::String(s.to_owned()));
        }
        if !raw.is_null() {
            return Some(raw.clone());
        }
    }
    if let Some(obj) = tool_val.as_object() {
        let is_call_envelope = obj.contains_key("rawArguments")
            || obj.contains_key("prepared")
            || obj.contains_key("receiptContent")
            || (obj.contains_key("callRef")
                && (obj.contains_key("dispatchStarted")
                    || obj.contains_key("turnId")
                    || obj.contains_key("requestId")
                    || obj.contains_key("conversationId")));
        if !obj.is_empty() && !is_call_envelope {
            return Some(tool_val.clone());
        }
    }
    None
}

fn is_read_artifact_tool_name(tool_name: &str) -> bool {
    tool_name
        .strip_prefix("Grow:")
        .or_else(|| tool_name.strip_prefix("GrowHashline:"))
        .unwrap_or(tool_name)
        == "read_artifact"
}

fn extract_artifact_ref_from_value(val: &Value) -> Option<String> {
    val.get("artifactRef")
        .or_else(|| val.pointer("/continuation/artifactRef"))
        .or_else(|| val.get("ref"))
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn summarize_artifact_source_label(tool_name: &str, raw_input: Option<&Value>) -> String {
    let short = tool_name
        .strip_prefix("Grow:")
        .or_else(|| tool_name.strip_prefix("GrowHashline:"))
        .unwrap_or(tool_name);
    let hint = raw_input.and_then(|v| match short {
        "read_file" | "hashline_read" => v
            .get("target_file")
            .or_else(|| v.get("file_path"))
            .or_else(|| v.get("path"))
            .and_then(Value::as_str)
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        "run_terminal_command" | "bash" => v
            .get("command")
            .and_then(Value::as_str)
            .map(|cmd| single_line_preview(cmd, 28)),
        "grep" | "hashline_grep" => v
            .get("pattern")
            .and_then(Value::as_str)
            .map(|p| single_line_preview(p, 24)),
        _ => None,
    });
    match (short, hint) {
        ("run_terminal_command" | "bash", Some(h)) if !h.is_empty() => format!("bash · {h}"),
        ("run_terminal_command" | "bash", _) => "bash".to_owned(),
        ("read_file" | "hashline_read", Some(h)) if !h.is_empty() => h,
        (name, Some(h)) if !h.is_empty() => format!("{name} · {h}"),
        (name, _) => name.to_owned(),
    }
}

fn format_artifact_source_label(source: &ArtifactSource, raw_input: Option<&Value>) -> Option<String> {
    match source.kind {
        ArtifactSourceKind::ToolContinuation
        | ArtifactSourceKind::ToolEvidence
        | ArtifactSourceKind::ToolArguments
        | ArtifactSourceKind::ToolPrepared
        | ArtifactSourceKind::ToolImage => {
            let tool = source.tool_name.as_deref().unwrap_or("tool");
            Some(summarize_artifact_source_label(tool, raw_input))
        }
        ArtifactSourceKind::ResponseBody => {
            let label = match (source.purpose.as_deref(), source.model.as_deref()) {
                (Some(p), Some(m)) if !m.is_empty() => format!("{p} · {m}"),
                (_, Some(m)) if !m.is_empty() => format!("response · {m}"),
                (Some(p), _) if !p.is_empty() => format!("{p} response"),
                _ => "model response".to_owned(),
            };
            Some(label)
        }
        ArtifactSourceKind::MessageImage => {
            if let Some(ref tool) = source.tool_name {
                Some(summarize_artifact_source_label(tool, raw_input))
            } else {
                let role = source.role.as_deref().unwrap_or("message");
                Some(format!("{role} image"))
            }
        }
    }
}

fn resolve_artifact_source_label<R: IndexedHistoryReader>(
    reader: &R,
    gate: Option<&LiveToolGateState>,
    artifact_ref: &str,
) -> Option<String> {
    let source = reader.artifact_source(artifact_ref, None).ok().flatten()?;
    let producer_input = source.call_ref.as_deref().and_then(|call_ref| {
        if let Some(cached) = gate.and_then(|g| g.get_call_io(call_ref).raw_input) {
            return Some(cached);
        }
        reader
            .tool_facts_by_refs(
                &[call_ref],
                ToolFactsByRefsOptions::new().with_include_arguments(true),
            )
            .ok()
            .and_then(|res| res.items.into_iter().next())
            .and_then(|fact| extract_tool_call_input(&fact))
    });
    format_artifact_source_label(&source, producer_input.as_ref())
}

fn enrich_transcript_read_artifacts<R: IndexedHistoryReader>(
    reader: &R,
    messages: &mut [TranscriptMessage],
) {
    for msg in messages {
        for tc in &mut msg.tool_calls {
            if !is_read_artifact_tool_name(&tc.name) {
                continue;
            }
            let art_ref = extract_artifact_ref_from_value(&tc.arguments).or_else(|| {
                tc.result_text
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .as_ref()
                    .and_then(extract_artifact_ref_from_value)
            });
            if let Some(aref) = art_ref
                && let Some(label) = resolve_artifact_source_label(reader, None, &aref)
                && let Value::Object(ref mut obj) = tc.arguments
            {
                obj.entry("artifactSource".to_owned())
                    .or_insert_with(|| Value::String(label));
            }
        }
    }
}

fn parse_tool_call_schedule(ev: &Value) -> Option<ToolCallSchedule> {
    let sched = ev.get("schedule")?.as_object()?;
    let batch_ref = sched
        .get("batchRef")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let ack = sched
        .get("ack")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let delivered = sched
        .get("delivered")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(ToolCallSchedule {
        batch_ref,
        ack,
        delivered,
    })
}

fn classify_tool_call_lifecycle(
    ev: &Value,
    schedule: Option<&ToolCallSchedule>,
) -> ToolCallLifecycle {
    let status_raw = ev.get("status").and_then(Value::as_str).unwrap_or("queued");
    match status_raw {
        "awaiting_approval" => ToolCallLifecycle::AwaitingApproval,
        "backgrounded" => ToolCallLifecycle::Backgrounded,
        "succeeded" | "completed" => ToolCallLifecycle::Completed,
        "failed" | "denied" => ToolCallLifecycle::Failed,
        "cancelled" | "not-executed" => ToolCallLifecycle::Cancelled,
        "running" => {
            let has_interaction = ev
                .get("interactionId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let dispatch_started = ev.get("dispatchStarted").and_then(Value::as_bool);
            // A domain tool retains its approval ID after dispatch. The built-in
            // ask_user opens its interaction inside the dispatched call.
            if has_interaction {
                return if dispatch_started == Some(true)
                    && ev.get("name").and_then(Value::as_str) != Some("ask_user")
                {
                    ToolCallLifecycle::Running
                } else {
                    ToolCallLifecycle::AwaitingApproval
                };
            }
            let ack = schedule.and_then(|s| s.ack.as_deref());
            if ack == Some("queued") || (dispatch_started == Some(false) && ack != Some("running")) {
                ToolCallLifecycle::Queued
            } else {
                ToolCallLifecycle::Running
            }
        }
        _ => ToolCallLifecycle::Queued,
    }
}

fn tool_error_code(ev: &Value) -> Option<&str> {
    ev.get("errorCode")
        .or_else(|| ev.pointer("/error/code"))
        .and_then(Value::as_str)
}

// A timeout or cancellation can supersede a tool's own result. Fill only a
// matching code-only failure, keeping any concrete SDK explanation intact.
fn host_tool_message<'a>(ev: &Value, error: &'a solaris_agent::Error) -> Option<&'a Value> {
    if tool_error_code(ev)? != error.code
        || ev
            .pointer("/error/message")
            .is_some_and(|msg| msg != &error.code)
    {
        return None;
    }
    error.details.as_ref()?.get("message")
}

fn extract_tool_error_text(
    ev: &Value,
    host_error: Option<&solaris_agent::Error>,
) -> Option<String> {
    let base = ev
        .pointer("/error/details/message")
        .or_else(|| host_tool_message(ev, host_error?))
        .or_else(|| ev.pointer("/error/message"))
        .or_else(|| ev.pointer("/error/details/reason"))
        .or_else(|| ev.pointer("/error/details/error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| tool_error_code(ev).map(str::trim).filter(|s| !s.is_empty()));
    let uncertain = ev
        .get("effectUncertain")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match (base, uncertain) {
        (Some(msg), true) => Some(format!("{msg} (effect uncertain)")),
        (Some(msg), false) => Some(msg.to_owned()),
        (None, true) => Some("Failed (effect uncertain)".to_owned()),
        (None, false) => None,
    }
}

fn format_duration_ms_compact(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms % 1_000 == 0 {
        format!("{}s", ms / 1_000)
    } else {
        format!("{:.1}s", (ms as f64) / 1_000.0)
    }
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Sanitize unredacted upstream error prose from Solaris `v1.1.0` (`<= 4096` UTF-8 bytes)
/// into terminal-safe single-line text by stripping ANSI/VT escapes, control characters,
/// and Unicode bidi overrides, and collapsing whitespace.
fn sanitize_upstream_error_message(raw: &str) -> Option<String> {
    // `strip-ansi-escapes` (`vte::Performer::execute`) only keeps `\n` and silently drops
    // `\r`, `\t`, `\x0B`, and `\x0C`, which would glue adjacent words together.
    let pre_normalized: String = raw
        .chars()
        .map(|ch| match ch {
            '\r' | '\t' | '\x0B' | '\x0C' | '\u{0085}' => '\n',
            other => other,
        })
        .collect();
    let stripped = strip_ansi_escapes::strip_str(&pre_normalized);
    let cleaned: String = stripped
        .chars()
        .filter_map(|ch| match ch {
            '\n' | '\u{0085}' => Some(' '),
            c if c.is_control() || is_bidi_control(c) => None,
            c => Some(c),
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

/// Format Solaris `v0.13.0`–`v1.1.0` structured diagnostics (`public_diagnostics`) into a
/// human-readable summary, preserving bounded sanitized `upstream.message` after `" — "`.
fn format_runtime_error_details(d: &serde_json::Map<String, Value>) -> Option<String> {
    let transport = d.get("transport").and_then(Value::as_object);
    let upstream = d.get("upstream").and_then(Value::as_object);
    let mut parts: Vec<String> = Vec::new();
    if let Some(src) = transport
        .and_then(|t| t.get("source"))
        .or_else(|| d.get("source"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(src.to_owned());
    }
    if let Some(status) = transport
        .and_then(|t| t.get("status"))
        .or_else(|| d.get("status"))
        .and_then(Value::as_u64)
    {
        parts.push(format!("HTTP {status}"));
    }
    let upstream_type = upstream
        .and_then(|u| u.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(ut) = upstream_type {
        parts.push(ut.to_owned());
    }
    let upstream_code = upstream
        .and_then(|u| u.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|uc| upstream_type.is_none_or(|ut| !uc.eq_ignore_ascii_case(ut)));
    if let Some(uc) = upstream_code {
        parts.push(uc.to_owned());
    }
    let invalid_code = d
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|ic| {
            upstream_type.is_none_or(|ut| !ic.eq_ignore_ascii_case(ut))
                && upstream_code.is_none_or(|uc| !ic.eq_ignore_ascii_case(uc))
        });
    if let Some(ic) = invalid_code {
        parts.push(ic.to_owned());
    }
    if let Some(reason) = d
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(reason.to_owned());
    }
    if let (Some(est), Some(avail)) = (
        d.get("estimatedInputTokens").and_then(Value::as_u64),
        d.get("availableInputTokens").and_then(Value::as_u64),
    ) {
        parts.push(format!("{est} > {avail} input tokens"));
    }
    if let Some(retry_after_ms) = d.get("retryAfterMs").and_then(Value::as_u64) {
        parts.push(format!(
            "retry after {}",
            format_duration_ms_compact(retry_after_ms)
        ));
    }
    if let Some(limit_ms) = d.get("limit").and_then(Value::as_u64) {
        parts.push(format!("limit {}", format_duration_ms_compact(limit_ms)));
    }
    if let Some(bytes) = transport
        .and_then(|t| t.get("bytes"))
        .or_else(|| d.get("bytes"))
        .and_then(Value::as_u64)
    {
        parts.push(format!("{bytes} B"));
    }
    if let Some(ms) = transport
        .and_then(|t| t.get("elapsedMs"))
        .or_else(|| d.get("elapsedMs"))
        .and_then(Value::as_u64)
    {
        parts.push(format_duration_ms_compact(ms));
    }
    let meta = (!parts.is_empty()).then(|| parts.join(", "));
    let upstream_msg = upstream
        .and_then(|u| u.get("message"))
        .and_then(Value::as_str)
        .and_then(sanitize_upstream_error_message)
        .filter(|msg| {
            meta.is_none()
                || (upstream_type.is_none_or(|ut| !msg.eq_ignore_ascii_case(ut))
                    && upstream_code.is_none_or(|uc| !msg.eq_ignore_ascii_case(uc))
                    && invalid_code.is_none_or(|ic| !msg.eq_ignore_ascii_case(ic)))
        });
    match (meta, upstream_msg) {
        (Some(m), Some(u)) => Some(format!("{m} — {u}")),
        (Some(m), None) => Some(m),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    }
}

fn format_turn_failed_watch_message(ev: &Value, code: &str) -> String {
    let raw_msg = ev
        .pointer("/error/message")
        .and_then(Value::as_str)
        .and_then(sanitize_upstream_error_message);
    let detail_str = ev
        .get("details")
        .and_then(Value::as_object)
        .or_else(|| ev.pointer("/error/details").and_then(Value::as_object))
        .and_then(format_runtime_error_details);
    match (raw_msg, detail_str) {
        (Some(msg), Some(det))
            if !msg.eq_ignore_ascii_case(code) && !msg.eq_ignore_ascii_case(&det) =>
        {
            format!("{msg} ({det})")
        }
        (_, Some(det)) => det,
        (Some(msg), None) => msg,
        (None, None) => code.to_owned(),
    }
}

/// Canonical user-facing `[code] <detail>` formatter shared by live `RuntimeEvent::TurnFailed`
/// handling and persisted-turn watchdog recovery (`query_prompt_status_for`).
pub fn format_turn_failed_detail(code: &str, message: &str) -> String {
    let code = code.trim();
    let msg = message.trim();
    if code.is_empty() {
        return msg.to_owned();
    }
    if msg.is_empty() || msg.eq_ignore_ascii_case(code) {
        let explanation = match code {
            "transport" => Some("Upstream connection interrupted"),
            "stream-idle-timeout" => Some("Model stream timed out waiting for output"),
            "incomplete-stream" => Some("Model stream ended before completion"),
            "invalid-stream" => Some("Upstream returned an invalid model stream"),
            "model-auth" => Some("Model provider authentication failed"),
            "model-error" => Some("Model provider returned an error"),
            "context-overflow" => Some("Request exceeded model context window"),
            "rate-limit" => Some("Provider rate limit exceeded"),
            "overloaded" => Some("Model provider overloaded"),
            "invalid-request" => Some("Provider rejected the request"),
            "turn-step-limit" => Some("Turn exceeded maximum step limit"),
            "turn-model-limit" => Some("Turn exceeded maximum model call limit"),
            "turn-tool-limit" => Some("Turn exceeded maximum tool call limit"),
            "turn-duration-exceeded" => Some("Turn exceeded maximum duration"),
            _ => None,
        };
        match explanation {
            Some(desc) => format!("[{code}] {desc}"),
            None => format!("[{code}]"),
        }
    } else {
        format!("[{code}] {msg}")
    }
}

pub(crate) fn parse_task_board_items(
    board: &Value,
) -> (Option<u64>, Option<String>, Vec<TodoItem>) {
    let rev = board.get("rev").and_then(Value::as_u64);
    let active_headline = board
        .get("activeHeadline")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let items = board
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let title = item
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let status = match item.get("status").and_then(Value::as_str) {
                        Some("in_progress") => TodoStatus::InProgress,
                        Some("blocked") => TodoStatus::Blocked,
                        Some("done") => TodoStatus::Completed,
                        Some("skipped") => TodoStatus::Cancelled,
                        _ => TodoStatus::Pending,
                    };
                    let mut meta_obj = serde_json::Map::new();
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        meta_obj.insert("id".to_owned(), Value::String(id.to_owned()));
                    }
                    if let Some(note) = item.get("note").and_then(Value::as_str)
                        && !note.trim().is_empty()
                    {
                        meta_obj.insert("note".to_owned(), Value::String(note.to_owned()));
                    }
                    Some(TodoItem {
                        content: title.to_owned(),
                        priority: TodoPriority::Medium,
                        status,
                        meta: (!meta_obj.is_empty()).then_some(Value::Object(meta_obj)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    (rev, active_headline, items)
}

fn has_pending_main_interaction(session: &Session) -> bool {
    session
        .interactions()
        .list_pending(Some("main"))
        .ok()
        .is_some_and(|items| !items.is_empty())
}

fn interaction_metadata<'a>(item: &'a Value, key: &str) -> Option<&'a Value> {
    let payload_key = format!("/payload/metadata/{key}");
    let meta_key = format!("/metadata/{key}");
    item.pointer(&payload_key)
        .or_else(|| item.pointer(&meta_key))
        .or_else(|| item.get(key))
}

fn parse_plan_control_args(arguments: &Value) -> Option<Value> {
    match arguments {
        Value::String(raw) => serde_json::from_str(raw).ok(),
        Value::Object(_) => Some(arguments.clone()),
        _ => None,
    }
}

fn reconstruct_retained_plan_state(session: &Session) -> Option<RetainedPlanState> {
    let messages = session.messages(Some("main")).ok()?;
    let mut tool_results: HashMap<String, bool> = HashMap::new();
    for msg in &messages {
        if msg["role"].as_str() == Some("tool")
            && let Some(cr) = msg["callRef"].as_str()
        {
            tool_results.insert(
                cr.to_owned(),
                msg["isError"].as_bool().unwrap_or(false),
            );
        }
    }
    let mut retained: Option<RetainedPlanState> = None;
    for msg in &messages {
        let Some(tcs) = msg["toolCalls"].as_array() else {
            continue;
        };
        for tc in tcs {
            if tc["name"].as_str() != Some("plan_control") {
                continue;
            }
            let Some(args) = parse_plan_control_args(&tc["arguments"]) else {
                continue;
            };
            let action = args["action"].as_str().unwrap_or_default();
            let call_ref = tc["callRef"]
                .as_str()
                .or_else(|| tc["id"].as_str())
                .unwrap_or_default()
                .to_owned();
            match action {
                "submit" | "amend" => {
                    let plan_md = args["plan"].as_str().unwrap_or_default();
                    if plan_md.trim().is_empty() {
                        continue;
                    }
                    let next_sub = retained.as_ref().map_or(1, |p| p.submission_id + 1);
                    let next_rev = retained
                        .as_ref()
                        .map_or(1, |p| p.artifact_revision + 1);
                    let hash = blake3::hash(plan_md.as_bytes()).to_hex().to_string();
                    retained = Some(RetainedPlanState {
                        submission_id: next_sub,
                        decision_id: format!("plan-dec-{next_sub}"),
                        artifact_revision: next_rev,
                        artifact_hash: hash,
                        call_ref,
                        plan_content: plan_md.to_owned(),
                        completion_report: None,
                        approved: None,
                        feedback: None,
                        accepted_decision: None,
                    });
                }
                "complete" => {
                    if let Some(ref mut plan) = retained {
                        let report = args["report"].as_str().unwrap_or_default();
                        if !report.is_empty()
                            && !tool_results.get(&call_ref).copied().unwrap_or(true)
                        {
                            plan.completion_report = Some(report.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let interactions = session
        .interactions()
        .list_all(Some("main"))
        .unwrap_or_default();

    if retained.is_none()
        && let Some(item) = interactions.iter().find(|item| {
            item["status"].as_str() == Some("pending")
                && interaction_metadata(item, "kind").and_then(Value::as_str)
                    == Some("plan_approval")
        })
    {
        let plan_md = interaction_metadata(item, "planMarkdown")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !plan_md.trim().is_empty() {
            let submission_id = interaction_metadata(item, "submissionId")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let artifact_revision = interaction_metadata(item, "artifactRevision")
                .and_then(Value::as_u64)
                .unwrap_or(submission_id);
            let artifact_hash = interaction_metadata(item, "artifactHash")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| blake3::hash(plan_md.as_bytes()).to_hex().to_string());
            retained = Some(RetainedPlanState {
                submission_id,
                decision_id: format!("plan-dec-{submission_id}"),
                artifact_revision,
                artifact_hash,
                call_ref: item
                    .get("callRef")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                plan_content: plan_md,
                completion_report: None,
                approved: None,
                feedback: None,
                accepted_decision: None,
            });
        }
    }

    if let Some(ref mut plan) = retained {
        for item in &interactions {
            if item["status"].as_str() != Some("resolved") {
                continue;
            }
            let resolution = &item["resolution"];
            let meta_sub = interaction_metadata(item, "submissionId").and_then(Value::as_u64);
            let resolved_sub = resolution.get("submission_id").and_then(Value::as_u64);
            let submission_id = resolved_sub.or(meta_sub).unwrap_or(0);
            if submission_id != plan.submission_id {
                continue;
            }
            let call_ref = item["callRef"].as_str().unwrap_or_default();
            if resolved_sub.is_none()
                && !call_ref.is_empty()
                && !plan.call_ref.is_empty()
                && call_ref != plan.call_ref
            {
                continue;
            }
            let outcome = resolution
                .get("plan_outcome")
                .and_then(Value::as_str)
                .and_then(|value| match value {
                    "approved" => Some(PlanApprovalOutcome::Approved),
                    "cancelled" => Some(PlanApprovalOutcome::Cancelled),
                    "abandoned" => Some(PlanApprovalOutcome::Abandoned),
                    "deferred" => Some(PlanApprovalOutcome::Deferred),
                    _ => None,
                })
                .or_else(|| {
                    resolution
                        .get("approved")
                        .and_then(Value::as_bool)
                        .map(|approved| {
                            if approved {
                                PlanApprovalOutcome::Approved
                            } else {
                                PlanApprovalOutcome::Cancelled
                            }
                        })
                });
            let Some(outcome) = outcome else {
                continue;
            };
            let decision_id = resolution
                .get("decision_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    interaction_metadata(item, "decisionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| plan.decision_id.clone());
            let feedback = resolution
                .get("feedback")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    (outcome == PlanApprovalOutcome::Cancelled)
                        .then(|| {
                            resolution
                                .get("reason")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .flatten()
                });
            let receipt = PlanDecisionReceipt {
                submission_id,
                decision_id: decision_id.clone(),
                action: outcome.action().to_owned(),
                feedback: feedback.clone(),
            };
            plan.decision_id = decision_id;
            plan.feedback = feedback;
            plan.accepted_decision = Some(receipt);
            plan.approved = match outcome {
                PlanApprovalOutcome::Approved => Some(true),
                PlanApprovalOutcome::Deferred => None,
                PlanApprovalOutcome::Cancelled | PlanApprovalOutcome::Abandoned => Some(false),
            };
        }
    }
    retained
}

fn apply_plan_decision(
    state: &ActiveSessionState,
    outcome: PlanApprovalOutcome,
    feedback: Option<String>,
    submission_id: u64,
    decision_id: String,
) -> anyhow::Result<PlanDecisionReceipt> {
    let mut slot = state.gate.retained_plan.write();
    let plan = slot
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("No retained plan for decision"))?;
    anyhow::ensure!(
        plan.submission_id == submission_id,
        "stale Plan decision: expected submission {}, got {submission_id}",
        plan.submission_id
    );
    let receipt = PlanDecisionReceipt {
        submission_id,
        decision_id: decision_id.clone(),
        action: outcome.action().to_owned(),
        feedback: feedback.clone(),
    };
    plan.approved = match outcome {
        PlanApprovalOutcome::Approved => Some(true),
        PlanApprovalOutcome::Deferred => None,
        PlanApprovalOutcome::Cancelled | PlanApprovalOutcome::Abandoned => Some(false),
    };
    plan.feedback = feedback;
    plan.decision_id = decision_id;
    plan.accepted_decision = Some(receipt.clone());
    Ok(receipt)
}

fn has_pending_plan_approval(session: &Session) -> bool {
    session
        .interactions()
        .list_pending(Some("main"))
        .ok()
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.pointer("/payload/metadata/kind")
                    .or_else(|| item.pointer("/metadata/kind"))
                    .and_then(Value::as_str)
                    == Some("plan_approval")
            })
        })
}

fn validate_behavior_transition_parts(
    session: &Session,
    target: BehaviorId,
) -> anyhow::Result<()> {
    if has_pending_plan_approval(session) && target != BehaviorId::Plan {
        anyhow::bail!("Resolve or cancel the pending Plan approval before switching behavior");
    }
    Ok(())
}

fn validate_behavior_transition(
    state: &ActiveSessionState,
    target: BehaviorId,
) -> anyhow::Result<()> {
    validate_behavior_transition_parts(&state.session, target)
}

fn next_behavior_availability(
    revision_counter: &AtomicU64,
    behavior: &RwLock<BehaviorId>,
    session: &Session,
) -> BehaviorAvailability {
    // Allocate a strictly increasing revision BEFORE reading live inputs so any concurrent
    // later transition always produces a higher revision and wins on the client.
    let revision = revision_counter.fetch_add(1, Ordering::AcqRel) + 1;
    let current = *behavior.read();
    let pending_plan_approval = has_pending_plan_approval(session);
    build_behavior_availability(revision, current, pending_plan_approval)
}

fn publish_behavior_availability(state: &ActiveSessionState, event_tx: &RuntimeEventSender) {
    let availability = next_behavior_availability(
        &state.behavior_availability_revision,
        &state.behavior,
        &state.session,
    );
    let _ = event_tx.send_for(
        &state.session_id,
        RuntimeEvent::BehaviorAvailabilityChanged(availability),
    );
}

/// Commit one or more session control mutations (`model`, `agent`, `behavior`) atomically
/// while holding `state.control_mutex`.
async fn commit_control_updates_locked(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
    updates: PendingControlUpdates,
    plan_approved_override: Option<bool>,
    prefer_steer_if_active: bool,
) -> anyhow::Result<()> {
    if updates.is_empty() && plan_approved_override.is_none() {
        return Ok(());
    }

    if let Some(target_behavior) = updates.behavior
        && plan_approved_override != Some(true)
    {
        validate_behavior_transition(state, target_behavior)?;
    }

    let cur_behavior = *state.behavior.read();
    let cur_agent = state.active_agent.read().clone();
    let cur_model = state.current_model.read().clone();
    let cur_effort = *state.current_effort.read();
    let cur_plan_approved = *state.plan_approved.read();

    let next_behavior = updates.behavior.unwrap_or(cur_behavior);
    let behavior_changed_or_plan_unlock =
        updates.behavior.is_some() || plan_approved_override.is_some();
    let next_plan_approved = plan_approved_override.unwrap_or_else(|| {
        if updates.behavior.is_some() {
            false
        } else {
            cur_plan_approved
        }
    });
    let next_agent = updates.agent.clone().unwrap_or(cur_agent);
    let model_changed_explicit = updates.model.is_some();
    let next_model = updates
        .model
        .as_ref()
        .map(|(m, _)| m.clone())
        .unwrap_or(cur_model);

    // Explicit `/model` switch owns `effort` (preventing concurrent agent frontmatter from
    // clobbering it); standalone `/agent` switch honors frontmatter `effort` when supported.
    let (next_effort, emit_effort) = if let Some((_, explicit_effort)) = &updates.model {
        (*explicit_effort, true)
    } else if let Some(ref def) = updates.agent {
        let mut frontmatter_effort = None;
        if let Some(agent_effort) = def.effort {
            let eff_str: &'static str = agent_effort.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str) {
                let supported = state
                    .live_models
                    .read()
                    .get(&next_model)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed));
                if supported {
                    frontmatter_effort = Some(parsed);
                }
            }
        }
        match frontmatter_effort {
            Some(eff) => (Some(eff), true),
            None => (cur_effort, false),
        }
    } else {
        (cur_effort, false)
    };

    let mut actions = Vec::new();
    if model_changed_explicit {
        actions.push(json!({"type": "model", "model": next_model}));
    }
    if emit_effort {
        let effort_val = next_effort.map(|e| json!(e.as_str())).unwrap_or(Value::Null);
        actions.push(json!({"type": "effort", "effort": effort_val}));
    }

    if updates.agent.is_some() || behavior_changed_or_plan_unlock {
        let agents_md_section = state.agents_md_section.read().clone();
        let available_skills = state.available_skills.read().clone();
        let live_models_snap = state.live_models.read().clone();
        let rendered = if next_behavior == BehaviorId::Orchestrator {
            let subagents = state.subagent_entries.read().clone();
            render_orchestrator_system_prompt(
                &state.cwd,
                &subagents,
                agents_md_section.as_deref(),
                state.extra_rules.as_deref(),
                Some(&live_models_snap),
            )
        } else {
            render_agent_system_prompt_with_rules(
                &next_agent,
                PromptAudience::Primary,
                Some(next_behavior),
                &state.cwd,
                &state.template_renderer,
                state.is_non_interactive,
                agents_md_section.as_deref(),
                &available_skills,
                state.extra_rules.as_deref(),
                Some(&live_models_snap),
            )
            .await
        };
        let pkey = preset_key(&next_agent.name, next_behavior);
        let instructions_directive = if state
            .primary_presets
            .read()
            .get(&pkey)
            .is_some_and(|cached| cached == &rendered)
        {
            json!({"type": "instructions", "preset": pkey})
        } else {
            json!({"type": "instructions", "instructions": rendered})
        };
        let tools_for_mode = apply_cli_tool_clamps(
            effective_tools_for_agent_and_behavior(
                &state.all_tool_names,
                &state.read_only_tool_names,
                &next_agent,
                next_behavior,
                next_plan_approved,
            ),
            state.cli_tools.as_deref(),
            state.cli_disallowed_tools.as_deref(),
        );
        actions.push(instructions_directive);
        actions.push(json!({
            "type": "tools",
            "tools": tools_directive_value(&state.all_tool_names, &tools_for_mode),
        }));
    }

    if behavior_changed_or_plan_unlock {
        let has_active_goal = state
            .goal
            .read()
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active);
        let preserve_goal_on_switch = has_active_goal
            && matches!(cur_behavior, BehaviorId::Goal | BehaviorId::Orchestrator)
            && matches!(next_behavior, BehaviorId::Goal | BehaviorId::Orchestrator);
        let allow_ask = if preserve_goal_on_switch {
            false
        } else {
            allow_ask_user_for_behavior(next_behavior)
        };
        let settle_preset = if preserve_goal_on_switch {
            "goal"
        } else {
            settle_preset_for_behavior(next_behavior)
        };
        actions.push(json!({
            "type": "allowAskUser",
            "allowAskUser": allow_ask,
        }));
        actions.push(json!({
            "type": "settlePolicy",
            "preset": settle_preset,
        }));
    }

    let control = if prefer_steer_if_active && is_root_conversation_active(&state.session) {
        "steer"
    } else {
        "followUp"
    };
    let mut opts = DirectiveOptions::new();
    opts.conversation_id = Some("main".to_owned());
    state
        .session
        .directive(control, actions, opts)
        .await
        .map_err(|e| anyhow::anyhow!("session control directive failed: {e}"))?;

    if model_changed_explicit {
        *state.current_model.write() = next_model.clone();
    }
    if emit_effort {
        *state.current_effort.write() = next_effort;
    }
    let committed_agent_name = if let Some(ref def) = updates.agent {
        let selected_name = def.selector_identity();
        *state.active_agent.write() = def.clone();
        {
            let mut defs = state.agent_defs.write();
            if let Some(existing) = defs.iter_mut().find(|d| d.name == def.name) {
                *existing = def.clone();
            } else {
                defs.push(def.clone());
            }
        }
        Some(selected_name)
    } else {
        None
    };
    let mut paused_goal_on_leave: Option<GoalState> = None;
    if behavior_changed_or_plan_unlock {
        *state.behavior.write() = next_behavior;
        *state.plan_approved.write() = next_plan_approved;
        let leaving_goal_compatible =
            matches!(cur_behavior, BehaviorId::Goal | BehaviorId::Orchestrator)
                && !matches!(next_behavior, BehaviorId::Goal | BehaviorId::Orchestrator);
        if leaving_goal_compatible {
            let mut slot = state.goal.write();
            if let Some(ref mut g) = *slot
                && g.status == GoalStatus::Active
            {
                g.pause("Paused on behavior switch");
                paused_goal_on_leave = Some(g.clone());
            }
        }
    }

    let meta_snapshot = {
        let mut meta = state.meta.write();
        if model_changed_explicit {
            meta.model = Some(next_model.clone());
        }
        if emit_effort {
            meta.reasoning_effort = next_effort;
        }
        if let Some(ref selected_name) = committed_agent_name {
            meta.agent_name = Some(selected_name.clone());
        }
        if behavior_changed_or_plan_unlock {
            meta.behavior = next_behavior;
        }
        if let Some(ref paused_goal) = paused_goal_on_leave {
            meta.goal_state = Some(paused_goal.clone());
        }
        meta.clone()
    };
    persist_session_metadata(&state.session, &meta_snapshot).await;

    if let Some(paused_goal) = paused_goal_on_leave {
        let _ = event_tx.send_for(&state.session_id, RuntimeEvent::GoalUpdated(Some(paused_goal)));
    }
    if behavior_changed_or_plan_unlock {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::BehaviorChanged {
                session_id: state.session_id.clone(),
                behavior: next_behavior,
            },
        );
    }
    let agent_changed = committed_agent_name.is_some();
    if let Some(selected_name) = committed_agent_name {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::AgentChanged {
                session_id: state.session_id.clone(),
                agent_name: selected_name,
            },
        );
    }
    if model_changed_explicit {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::ModelChanged {
                session_id: state.session_id.clone(),
                model_id: next_model,
                effort: next_effort,
            },
        );
    }
    if model_changed_explicit || agent_changed || behavior_changed_or_plan_unlock {
        let ctx = read_context_info(&state.session);
        state
            .gate
            .last_published_context_tokens
            .store(ctx.used, Ordering::Release);
        let _ = event_tx.send_for(&state.session_id, RuntimeEvent::ContextUpdated(ctx));
    }
    publish_behavior_availability(state, event_tx);
    Ok(())
}

/// Flush any mid-turn staged `PendingControlUpdates` atomically once `main` reaches `idle`.
async fn flush_pending_controls_if_idle(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
) -> anyhow::Result<()> {
    if state.pending_controls.lock().is_empty() {
        return Ok(());
    }
    let _guard = state.control_mutex.lock().await;
    if is_root_conversation_active(&state.session) {
        return Ok(());
    }
    let mut staged = {
        let mut slot = state.pending_controls.lock();
        if slot.is_empty() {
            return Ok(());
        }
        std::mem::take(&mut *slot)
    };
    if let Some(target_behavior) = staged.behavior
        && let Err(err) = validate_behavior_transition(state, target_behavior)
    {
        tracing::warn!(
            session_id = %state.session_id,
            target_behavior = ?target_behavior,
            error = %err,
            "dropping staged behavior transition blocked by current runtime guard"
        );
        staged.behavior = None;
        publish_behavior_availability(state, event_tx);
    }
    if staged.is_empty() {
        return Ok(());
    }
    if let Err(err) =
        commit_control_updates_locked(state, event_tx, staged.clone(), None, false).await
    {
        *state.pending_controls.lock() = staged;
        return Err(err);
    }
    Ok(())
}

// Child tool pools are fixed at spawn. A session override also reaches existing
// children, and Inherit restores the user's own restrictions when a Goal appears.
async fn sync_goal_read_availability(
    session: &Session,
    goal: &RwLock<Option<GoalState>>,
) -> solaris_agent::Result<()> {
    let availability = if goal.read().is_some() {
        ToolOverrideState::Inherit
    } else {
        ToolOverrideState::Disabled
    };
    session
        .set_overrides(
            SessionOverridesPatch::new().with_tool(GET_GOAL_TOOL_NAME, availability),
            OverrideScope::Memory,
        )
        .await?;
    Ok(())
}

async fn replace_session_goal(
    session: &Session,
    goal: &RwLock<Option<GoalState>>,
    next: Option<GoalState>,
) {
    let changed = {
        let mut current = goal.write();
        let changed = current.is_some() != next.is_some();
        *current = next;
        changed
    };
    if changed && let Err(err) = sync_goal_read_availability(session, goal).await {
        tracing::warn!(error = %err, "failed to update get_goal availability");
    }
}

/// When the session is in `BehaviorId::Goal` with no unfinished Goal (`None` or `Completed`),
/// immediately bootstrap an `Active` `GoalState` from the user's non-empty prompt text before
/// model inference begins so the top `[:: Goal: Active]` bar, `/goal status`, and `get_goal`
/// reflect the Goal immediately without waiting for an LLM `create_goal` call. Existing
/// `Active`, `Paused`, or `Blocked` Goals remain untouched.
async fn maybe_bootstrap_goal_from_user_prompt(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
    parts: &[ContentPart],
) {
    if *state.behavior.read() != BehaviorId::Goal {
        return;
    }
    let plain_text: String = parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let objective = plain_text.trim();
    if objective.is_empty() {
        return;
    }
    let was_completed = {
        let slot = state.goal.read();
        match slot.as_ref() {
            None => false,
            Some(g) if g.status == GoalStatus::Completed => true,
            Some(_) => return,
        }
    };
    let baseline_usage = read_goal_usage_totals(&state.session);
    let next = GoalState::new_with_baseline_usage(objective.to_owned(), None, baseline_usage);
    state.gate.reset_goal_progress_baseline();
    replace_session_goal(&state.session, &state.goal, Some(next.clone())).await;
    let meta_snapshot = {
        let mut meta = state.meta.write();
        meta.goal_state = Some(next.clone());
        meta.clone()
    };
    persist_session_metadata(&state.session, &meta_snapshot).await;
    if was_completed {
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        let _ = state
            .session
            .directive(
                "followUp",
                vec![
                    json!({"type": "settlePolicy", "preset": "goal"}),
                    json!({"type": "allowAskUser", "allowAskUser": false}),
                ],
                opts,
            )
            .await;
    }
    let _ = event_tx.send_for(&state.session_id, RuntimeEvent::GoalUpdated(Some(next)));
}

/// Pop and inject the next non-held queued draft into an active `main` turn via Solaris
/// `"steer"` at a completed tool-step boundary (without preempting active thinking or running tools).
/// Returns `true` iff a draft was popped and accepted by Solaris.
pub(crate) async fn drain_next_ready_draft_as_steer(
    session: &Arc<Session>,
    draft_queue: &Arc<RwLock<DraftQueue>>,
    event_tx: &RuntimeEventSender,
) -> bool {
    if !is_root_conversation_active(session) {
        return false;
    }
    let (popped, remaining) = {
        let mut q = draft_queue.write();
        let item = q.pop_next_for_idle();
        (item, q.snapshot().items)
    };
    let Some(draft) = popped else {
        return false;
    };
    let _ = event_tx.send(RuntimeEvent::QueueUpdated(remaining));
    let parts = draft_item_to_content_parts(&draft);
    let display_text = format_prompt_display_text(&parts);
    let msg_id = format!("queue-{}", draft.id);
    let parts_json: Vec<Value> = parts.iter().map(ContentPart::to_json).collect();
    let mut opts = DirectiveOptions::new();
    opts.conversation_id = Some("main".to_owned());
    match session
        .directive(
            "steer",
            vec![json!({"type": "message", "content": parts_json})],
            opts,
        )
        .await
    {
        Ok(_) => {
            if let Some(text) = display_text {
                let _ = event_tx.send(RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".to_owned(),
                    message_id: Some(msg_id),
                    text,
                    is_interjection: true,
                });
            }
            true
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "step-boundary draft steer failed; restoring item to front of queue"
            );
            let restored = {
                let mut q = draft_queue.write();
                q.push_front(draft);
                q.snapshot().items
            };
            let _ = event_tx.send(RuntimeEvent::QueueUpdated(restored));
            false
        }
    }
}

/// Convenience wrapper for tool-execution tails (`wrap_native_tool` / `wrap_mcp_tool`) that only
/// hold a reference to [`LiveToolGateState`].
pub(crate) async fn drain_next_ready_draft_as_steer_from_gate(gate: &LiveToolGateState) -> bool {
    let Some(session) = gate.session_weak.read().upgrade() else {
        return false;
    };
    let Some(draft_queue) = gate.draft_queue_weak.read().upgrade() else {
        return false;
    };
    let Some(event_tx) = gate.session_event_tx.read().clone() else {
        return false;
    };
    drain_next_ready_draft_as_steer(&session, &draft_queue, &event_tx).await
}

/// Pop and submit the next non-held queued draft when `main` is idle, restoring the item to
/// the front of `DraftQueue` if submission fails so user drafts are never lost.
async fn drain_next_ready_draft_if_idle(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
) -> anyhow::Result<bool> {
    if is_root_conversation_active(&state.session) {
        return Ok(false);
    }
    flush_pending_controls_if_idle(state, event_tx).await?;
    let (popped, remaining) = {
        let mut q = state.draft_queue.write();
        let item = q.pop_next_for_idle();
        (item, q.snapshot().items)
    };
    let Some(draft) = popped else {
        return Ok(false);
    };
    let _ = event_tx.send_for(&state.session_id, RuntimeEvent::QueueUpdated(remaining));
    let parts = draft_item_to_content_parts(&draft);
    let display_text = format_prompt_display_text(&parts);
    let msg_id = format!("queue-{}", draft.id);
    maybe_bootstrap_goal_from_user_prompt(state, event_tx, &parts).await;
    if let Err(err) = submit_queued_prompt(&state.session, parts).await {
        let restored = {
            let mut q = state.draft_queue.write();
            q.push_front(draft);
            q.snapshot().items
        };
        let _ = event_tx.send_for(&state.session_id, RuntimeEvent::QueueUpdated(restored));
        return Err(err);
    }
    if let Some(text) = display_text {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::UserPromptAccepted {
                conversation_id: "main".to_owned(),
                message_id: Some(msg_id),
                text,
                is_interjection: false,
            },
        );
    }
    Ok(true)
}

/// Spawn the `WatchStream` event driver with automatic `slow-observer` reconnect,
/// staged control flush, `DraftQueue` idle pop (honoring `held_by_edit_id`), and `Goal` cross-safe-point continuation.
#[allow(clippy::too_many_arguments)]
fn spawn_watch_driver(
    state_weak: Weak<ActiveSessionState>,
    controller_weak: Weak<RuntimeController>,
    session: Arc<Session>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    gate: Arc<LiveToolGateState>,
    recap_gate: Arc<RecapGateState>,
    event_tx: RuntimeEventSender,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut reconnected = false;
        let mut seen_subagents: HashSet<String> = HashSet::new();
        // Grow publishes its own snapshots and projects live events across all conversations.
        let options = WatchOptions::new()
            .with_exclude_types(["snapshot", "activity", "skills_changed"])
            .with_coalesce_deltas(true);
        loop {
            let Ok(mut stream) = session.watch_with(options.clone()) else {
                break;
            };
            if reconnected {
                seen_subagents.clear();
                if let Some(state) = state_weak.upgrade() {
                    if let Some(ctrl) = controller_weak.upgrade() {
                        let snap = build_runtime_snapshot(&state, &ctrl.config.read());
                        let _ = event_tx.send(RuntimeEvent::Snapshot(Box::new(snap)));
                    }
                    if !is_root_conversation_active(&state.session) {
                        let _ = flush_pending_controls_if_idle(&state, &event_tx).await;
                        let _ = drain_next_ready_draft_if_idle(&state, &event_tx).await;
                    }
                }
            }
            let mut reconnect = false;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(ev) => {
                        project_watch_event(
                            &ev,
                            &state_weak,
                            &controller_weak,
                            &session,
                            &draft_queue,
                            &goal_state,
                            &gate,
                            &recap_gate,
                            &event_tx,
                            &mut seen_subagents,
                        )
                        .await;
                    }
                    Err(err) if err.code == "slow-observer" => {
                        reconnect = true;
                        reconnected = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            if !reconnect {
                break;
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn publish_live_usage_and_goal(
    session: &Arc<Session>,
    state_weak: &Weak<ActiveSessionState>,
    goal_state: &Arc<RwLock<Option<GoalState>>>,
    gate: &Arc<LiveToolGateState>,
    event_tx: &RuntimeEventSender,
    force: bool,
    persist_goal: bool,
    refresh_main_context: bool,
) {
    let usage = read_prompt_usage(session, None, None);
    let totals = GoalUsageTotals::from_prompt_usage_model(&usage.totals);
    let prev_total = gate
        .last_published_usage_tokens
        .load(Ordering::Acquire);
    if force || totals.total_tokens != prev_total {
        gate.last_published_usage_tokens
            .store(totals.total_tokens, Ordering::Release);
        let _ = event_tx.send(RuntimeEvent::UsageUpdated(usage));
        let updated_goal = {
            let mut g = goal_state.write();
            if let Some(ref mut goal) = *g {
                let changed = goal.record_session_usage(&totals);
                if changed || force {
                    Some((goal.clone(), changed))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((goal_snap, changed)) = updated_goal {
            if let Some(state) = state_weak.upgrade() {
                let meta_snap = {
                    let mut m = state.meta.write();
                    m.goal_state = Some(goal_snap.clone());
                    m.clone()
                };
                if persist_goal && changed {
                    persist_session_metadata(session, &meta_snap).await;
                }
            }
            let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(goal_snap)));
        }
    }
    if force || refresh_main_context {
        let ctx = read_context_info(session);
        let prev_ctx = gate
            .last_published_context_tokens
            .load(Ordering::Acquire);
        if force || ctx.used != prev_ctx {
            gate.last_published_context_tokens
                .store(ctx.used, Ordering::Release);
            let _ = event_tx.send(RuntimeEvent::ContextUpdated(ctx));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn project_watch_event(
    ev: &Value,
    state_weak: &Weak<ActiveSessionState>,
    controller_weak: &Weak<RuntimeController>,
    session: &Arc<Session>,
    draft_queue: &Arc<RwLock<DraftQueue>>,
    goal_state: &Arc<RwLock<Option<GoalState>>>,
    gate: &Arc<LiveToolGateState>,
    recap_gate: &Arc<RecapGateState>,
    event_tx: &RuntimeEventSender,
    seen_subagents: &mut HashSet<String>,
) {
    let Some(ev_type) = ev.get("type").and_then(Value::as_str) else {
        return;
    };
    let cid = ev
        .get("conversationId")
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_owned();
    let tid = ev
        .get("turnId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    if cid != "main" {
        let first_seen = !seen_subagents.contains(&cid);
        if (first_seen
            || matches!(
                ev_type,
                "turn_started" | "conversation_state" | "conversation_binding"
            ))
            && let Some(entry) = build_subagent_entry_by_id(session, gate, &cid, first_seen)
        {
            if entry.initial_prompt.is_some() || !entry.profile_id.is_empty() {
                seen_subagents.insert(cid.clone());
            }
            if let Some(ref prompt) = entry.initial_prompt {
                if let Some(explicit) = extract_explicit_child_title(prompt) {
                    if gate.get_child_title(&cid).as_deref() != Some(explicit.as_str()) {
                        gate.record_child_title(cid.clone(), explicit.clone());
                        if let Some(state) = state_weak.upgrade() {
                            let meta_snap = {
                                let mut m = state.meta.write();
                                m.child_titles.insert(cid.clone(), explicit);
                                m.clone()
                            };
                            persist_session_metadata(session, &meta_snap).await;
                        }
                    }
                } else if gate.get_child_title(&cid).is_none()
                    && gate.claim_child_title_generation(&cid)
                {
                    let bg_session = Arc::clone(session);
                    let bg_gate = Arc::clone(gate);
                    let bg_state_weak = Weak::clone(state_weak);
                    let bg_event_tx = event_tx.clone();
                    let bg_cid = cid.clone();
                    let bg_prompt = prompt.clone();
                    let bg_title_model = controller_weak
                        .upgrade()
                        .and_then(|ctrl| ctrl.config.read().session_title_model.clone());
                    tokio::spawn(async move {
                        if let Ok(generated) =
                            run_child_conversation_title(&bg_session, &bg_cid, &bg_prompt, bg_title_model)
                                .await
                        {
                            bg_gate.record_child_title(bg_cid.clone(), generated.clone());
                            if let Some(st) = bg_state_weak.upgrade() {
                                let meta_snap = {
                                    let mut m = st.meta.write();
                                    m.child_titles.insert(bg_cid.clone(), generated);
                                    m.clone()
                                };
                                persist_session_metadata(&bg_session, &meta_snap).await;
                            }
                            if let Some(updated_entry) =
                                build_subagent_entry_by_id(&bg_session, &bg_gate, &bg_cid, false)
                            {
                                let _ = bg_event_tx.send(RuntimeEvent::SubagentUpdated(updated_entry));
                            }
                        }
                    });
                }
            }
            let _ = event_tx.send(RuntimeEvent::SubagentUpdated(entry));
        }
    }

    match ev_type {
        "delta" => {
            let txt = ev.get("text").and_then(Value::as_str).unwrap_or_default();
            if txt.is_empty() {
                return;
            }
            let request_ref = ev
                .get("requestRef")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let attempt = ev
                .get("attempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            match ev.get("kind").and_then(Value::as_str) {
                Some("thinking" | "reasoning") => {
                    let _ = event_tx.send(RuntimeEvent::ReasoningDelta {
                        conversation_id: cid,
                        turn_id: tid,
                        request_ref,
                        attempt,
                        delta: txt.to_owned(),
                    });
                }
                _ => {
                    let _ = event_tx.send(RuntimeEvent::TextDelta {
                        conversation_id: cid,
                        turn_id: tid,
                        request_ref,
                        attempt,
                        delta: txt.to_owned(),
                    });
                }
            }
        }
        "attempt_retry" => {
            let request_ref = ev
                .get("requestRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let purpose = ev
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("turn")
                .to_owned();
            let model = ev
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let failed_attempt = ev
                .get("failedAttempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            let next_attempt = ev
                .get("nextAttempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(failed_attempt.saturating_add(1));
            let max_attempts = ev
                .get("maxAttempts")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(next_attempt);
            let delay_ms = ev.get("delayMs").and_then(Value::as_u64).unwrap_or(0);
            let code = ev
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("transport")
                .to_owned();
            let had_delta = ev.get("hadDelta").and_then(Value::as_bool).unwrap_or(false);
            let cached_diag = gate.get_request_error_diag(&cid, &request_ref);
            let detail = ev
                .get("details")
                .and_then(Value::as_object)
                .and_then(format_runtime_error_details)
                .map(|d| append_request_id_diagnostic(d, cached_diag.clone()))
                .or_else(|| {
                    cached_diag
                        .and_then(|d| d.request_id)
                        .filter(|s| !s.trim().is_empty())
                        .map(|id| format!("request_id: {}", id.trim()))
                });
            let turn_id = (!tid.is_empty()).then_some(tid);
            let _ = event_tx.send(RuntimeEvent::AttemptRetry {
                conversation_id: cid,
                turn_id,
                request_ref,
                purpose,
                model,
                failed_attempt,
                next_attempt,
                max_attempts,
                delay_ms,
                code,
                had_delta,
                detail,
            });
        }
        "usage" => {
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                false,
                cid == "main",
            )
            .await;
        }
        "turn_started" => {
            gate.clear_turn_error_diag(&cid, &tid);
            let _ = event_tx.send(RuntimeEvent::TurnStarted {
                conversation_id: cid,
                turn_id: tid,
            });
        }
        "turn_completed" => {
            gate.clear_turn_error_diag(&cid, &tid);
            if cid == "main" {
                recap_gate.record_main_turn_completed(chrono::Utc::now().timestamp_millis());
            }
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                cid == "main",
                true,
                cid == "main",
            )
            .await;
            let usage = read_prompt_usage(session, Some(&cid), Some(&tid));
            let structured = ev.get("output").filter(|v| !v.is_null()).cloned();
            let _ = event_tx.send(RuntimeEvent::TurnCompleted {
                conversation_id: cid.clone(),
                turn_id: tid,
                usage,
                structured_output: structured,
            });
        }
        "turn_failed" => {
            let code = ev
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("turn-failed")
                .to_owned();
            // Strictly scope `turn_failed` diagnostics to `(cid, tid)` so recovered errors from
            // earlier turns or non-turn `probe`/`compaction` runs never pollute unrelated failures.
            let raw_diag = if matches!(
                code.as_str(),
                "turn-step-limit"
                    | "turn-model-limit"
                    | "turn-tool-limit"
                    | "turn-duration-exceeded"
            ) {
                gate.clear_turn_error_diag(&cid, &tid);
                None
            } else {
                gate.take_turn_error_diag(&cid, &tid)
            };
            let msg = append_request_id_diagnostic(
                format_turn_failed_watch_message(ev, &code),
                raw_diag,
            );
            if cid == "main" {
                let paused_goal = {
                    let mut g = goal_state.write();
                    if let Some(ref mut goal) = *g
                        && goal.status == GoalStatus::Active
                    {
                        goal.pause(format!("Goal paused after turn failure: {msg}"));
                        Some(goal.clone())
                    } else {
                        None
                    }
                };
                if let Some(paused) = paused_goal {
                    if let Some(state) = state_weak.upgrade() {
                        let meta_snap = {
                            let mut m = state.meta.write();
                            m.goal_state = Some(paused.clone());
                            m.clone()
                        };
                        persist_session_metadata(session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(paused)));
                }
            }
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                true,
                cid == "main",
            )
            .await;
            let _ = event_tx.send(RuntimeEvent::TurnFailed {
                conversation_id: cid,
                turn_id: tid,
                code,
                message: msg,
            });
        }
        "turn_cancelled" => {
            let deferred_turn_end = cid == "main"
                && state_weak.upgrade().is_some_and(|state| {
                    let mut slot = state.deferred_turn_id.lock();
                    if slot.as_deref() == Some(tid.as_str()) {
                        slot.take();
                        true
                    } else {
                        false
                    }
                });
            gate.clear_turn_error_diag(&cid, &tid);
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                true,
                cid == "main",
            )
            .await;
            if deferred_turn_end {
                let usage = read_prompt_usage(session, Some(&cid), Some(&tid));
                let _ = event_tx.send(RuntimeEvent::TurnCompleted {
                    conversation_id: cid,
                    turn_id: tid,
                    usage,
                    structured_output: None,
                });
            } else {
                let _ = event_tx.send(RuntimeEvent::TurnCancelled {
                    conversation_id: cid,
                    turn_id: tid,
                });
            }
        }
        "tool" => {
            let call_ref = ev
                .get("callRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let call_id = ev
                .get("callId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&call_ref)
                .to_owned();
            let tool_name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let schedule = parse_tool_call_schedule(ev);
            let status = classify_tool_call_lifecycle(ev, schedule.as_ref());
            let should_read_tool_value = matches!(
                status,
                ToolCallLifecycle::Completed
                    | ToolCallLifecycle::Failed
                    | ToolCallLifecycle::Cancelled
                    | ToolCallLifecycle::Backgrounded
            );
            let tool_val = if should_read_tool_value && !call_ref.is_empty() {
                session.tool_value(&call_ref).ok().flatten()
            } else {
                None
            };
            let is_error = matches!(status, ToolCallLifecycle::Failed)
                || ev.get("error").is_some_and(|e| !e.is_null());
            let cached_io = gate.get_call_io(&call_ref);
            let output_text = tool_val
                .as_ref()
                .and_then(|v| {
                    v.get("promptText")
                        .or_else(|| v.get("receiptContent"))
                        .or_else(|| v.get("text"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    is_error
                        .then(|| extract_tool_error_text(ev, cached_io.error.as_ref()))
                        .flatten()
                });
            let mut raw_input = cached_io
                .raw_input
                .or_else(|| extract_tool_call_input(ev))
                .or_else(|| {
                    let has_large_args = ev
                        .get("argumentsBytes")
                        .and_then(Value::as_u64)
                        .is_some_and(|b| b > 0)
                        && ev.get("argumentsOversized") != Some(&Value::Bool(true));
                    if has_large_args && !call_ref.is_empty() {
                        session
                            .tool_facts_by_refs(
                                &[call_ref.as_str()],
                                ToolFactsByRefsOptions::new().with_include_arguments(true),
                            )
                            .ok()
                            .and_then(|res| res.items.into_iter().next())
                            .and_then(|fact| extract_tool_call_input(&fact))
                    } else {
                        None
                    }
                })
                .or_else(|| tool_val.as_ref().and_then(extract_tool_call_input));
            let mut raw_output = cached_io.raw_output.or_else(|| {
                tool_val
                    .as_ref()
                    .and_then(extract_tool_call_output)
            });
            if is_read_artifact_tool_name(&tool_name) {
                let art_ref = raw_input
                    .as_ref()
                    .and_then(extract_artifact_ref_from_value)
                    .or_else(|| raw_output.as_ref().and_then(extract_artifact_ref_from_value));
                if let Some(ref aref) = art_ref
                    && let Some(source) =
                        resolve_artifact_source_label(session.as_ref(), Some(gate.as_ref()), aref)
                {
                    if let Some(Value::Object(ref mut obj)) = raw_output {
                        obj.entry("artifactSource".to_owned())
                            .or_insert_with(|| Value::String(source.clone()));
                    }
                    if let Some(Value::Object(ref mut obj)) = raw_input {
                        obj.entry("artifactSource".to_owned())
                            .or_insert_with(|| Value::String(source));
                    }
                }
            }
            if cid == "main"
                && matches!(status, ToolCallLifecycle::Completed)
                && tool_name != "get_goal"
            {
                gate.note_root_activity();
            }
            let is_main_tool_step_boundary = cid == "main"
                && matches!(
                    status,
                    ToolCallLifecycle::Completed
                        | ToolCallLifecycle::Failed
                        | ToolCallLifecycle::Backgrounded
                );
            let boundary_call_ref = call_ref.clone();
            let _ = event_tx.send(RuntimeEvent::ToolCallState {
                conversation_id: cid,
                turn_id: tid,
                call_id,
                call_ref,
                tool_name,
                status,
                raw_input,
                raw_output,
                output_text,
                diff_preview: None,
                schedule,
                is_error,
            });
            if is_main_tool_step_boundary && !gate.consume_step_boundary_drained(&boundary_call_ref) {
                let _ = drain_next_ready_draft_as_steer(session, draft_queue, event_tx).await;
            }
        }
        "tool_progress" => {
            let call_ref = ev
                .get("callRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let tool_name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let progress = ev
                .get("progress")
                .or_else(|| ev.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let _ = event_tx.send(RuntimeEvent::ToolProgress {
                conversation_id: cid,
                turn_id: tid,
                call_id: call_ref,
                tool_name,
                message: progress,
            });
        }
        "task_board" => {
            let (rev, active_headline, todos) = parse_task_board_items(ev);
            let _ = event_tx.send(RuntimeEvent::TaskBoardUpdated {
                conversation_id: cid,
                rev,
                active_headline,
                todos,
            });
        }
        "compaction_started" => {
            let _ = event_tx.send(RuntimeEvent::CompactionStarted {
                conversation_id: cid,
                trigger: ev
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_owned(),
                focus: ev.get("focus").and_then(Value::as_str).map(str::to_owned),
            });
        }
        "compaction_settled" => {
            let _ = event_tx.send(RuntimeEvent::CompactionSettled {
                conversation_id: cid.clone(),
                trigger: ev
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_owned(),
                compacted: ev
                    .get("compacted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                before_tokens: ev.get("beforeTokens").and_then(Value::as_u64),
                after_tokens: ev.get("afterTokens").and_then(Value::as_u64),
            });
            if cid == "main" {
                publish_live_usage_and_goal(
                    session,
                    state_weak,
                    goal_state,
                    gate,
                    event_tx,
                    true,
                    true,
                    true,
                )
                .await;
            }
        }
        "interaction" => {
            let status = ev
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if status != "pending"
                && let Some(iid) = ev.get("interactionId").and_then(Value::as_str)
            {
                let _ = event_tx.send(RuntimeEvent::InteractionSettled {
                    interaction_id: iid.to_owned(),
                    status: status.to_owned(),
                });
                if let Some(state) = state_weak.upgrade() {
                    publish_behavior_availability(&state, event_tx);
                }
            }
        }
        "conversation_state" => {
            let lifecycle = ev
                .get("lifecycle")
                .and_then(Value::as_str)
                .unwrap_or("idle")
                .to_owned();
            let phase = ev
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or("Idle")
                .to_owned();
            let _ = event_tx.send(RuntimeEvent::ConversationPhaseChanged {
                conversation_id: cid.clone(),
                lifecycle: lifecycle.clone(),
                phase,
            });
            if cid == "main"
                && let Some(state) = state_weak.upgrade()
            {
                publish_behavior_availability(&state, event_tx);
            }

            // Root `Idle` boundary: flush staged mid-turn controls first (atomic idle binding
            // update without phantom turns), then drain `DraftQueue` (respecting edit-hold!),
            // then cross-safe-point `Goal` continuation if the intra-turn settle gate exhausted bounces.
            if cid == "main" && lifecycle == "idle" {
                if let Some(state) = state_weak.upgrade()
                    && let Err(err) = flush_pending_controls_if_idle(&state, event_tx).await
                {
                    tracing::warn!(
                        session_id = %state.session_id,
                        error = %err,
                        "failed to flush staged mid-turn session controls at idle boundary"
                    );
                }

                let (popped_draft, remaining, queue_non_empty) = {
                    let mut q = draft_queue.write();
                    let item = q.pop_next_for_idle();
                    let remaining = q.snapshot().items;
                    let non_empty = !remaining.is_empty();
                    (item, remaining, non_empty)
                };
                if let Some(draft) = popped_draft {
                    let _ = event_tx.send(RuntimeEvent::QueueUpdated(remaining));
                    let parts = draft_item_to_content_parts(&draft);
                    if let Some(state) = state_weak.upgrade() {
                        maybe_bootstrap_goal_from_user_prompt(&state, event_tx, &parts).await;
                    }
                    if let Err(err) = submit_queued_prompt(session, parts).await {
                        tracing::warn!(
                            error = %err,
                            "idle draft queue submission failed; restoring item to front of queue"
                        );
                        let restored = {
                            let mut q = draft_queue.write();
                            q.push_front(draft);
                            q.snapshot().items
                        };
                        let _ = event_tx.send(RuntimeEvent::QueueUpdated(restored));
                    }
                    return;
                }

                let has_pending_interaction = session
                    .interactions()
                    .list_pending(Some("main"))
                    .ok()
                    .is_some_and(|list| !list.is_empty());
                let continuation = {
                    let mut g = goal_state.write();
                    if let Some(ref mut goal) = *g {
                        let spent = session
                            .usage(None, None)
                            .ok()
                            .map(|u| parse_total_tokens(&u))
                            .unwrap_or(0);
                        let made_progress = gate.consume_goal_progress();
                        Some(evaluate_idle_continuation(
                            goal,
                            queue_non_empty,
                            has_pending_interaction,
                            spent,
                            made_progress,
                        ))
                    } else {
                        None
                    }
                };
                if let Some(decision) = continuation {
                    let updated_goal = goal_state.read().clone();
                    if matches!(
                        decision,
                        ContinuationDecision::Continue { .. }
                            | ContinuationDecision::AutoPaused { .. }
                    ) && let Some(state) = state_weak.upgrade()
                    {
                        let meta_snap = {
                            let mut m = state.meta.write();
                            m.goal_state = updated_goal.clone();
                            m.clone()
                        };
                        persist_session_metadata(session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    if let ContinuationDecision::Continue { prompt } = decision {
                        let mut post_opts = PostToInboxOptions::new("goal", prompt);
                        post_opts.conversation_id = Some("main".to_owned());
                        post_opts.coalesce_key = Some("goal:continue".to_owned());
                        post_opts.wake = Some("always".to_owned());
                        let _ = session.post_to_inbox(post_opts).await;
                    }
                }
            }
        }
        "conversation_binding" => {
            if cid == "main"
                && let Some(next_model) = ev
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                && let Some(state) = state_weak.upgrade()
            {
                let next_effort = ev
                    .get("effort")
                    .and_then(Value::as_str)
                    .and_then(parse_reasoning_effort);
                let changed = {
                    let cur_model = state.current_model.read();
                    let cur_effort = state.current_effort.read();
                    *cur_model != next_model || *cur_effort != next_effort
                };
                if changed {
                    *state.current_model.write() = next_model.clone();
                    *state.current_effort.write() = next_effort;
                    let meta_snap = {
                        let mut m = state.meta.write();
                        m.model = Some(next_model.clone());
                        m.reasoning_effort = next_effort;
                        m.clone()
                    };
                    persist_session_metadata(session, &meta_snap).await;
                    let available_models: Vec<ModelInfo> = state
                        .live_models
                        .read()
                        .values()
                        .map(ModelInfo::from_resolved)
                        .collect();
                    let mut model_state = SessionModelState::new(next_model, available_models);
                    model_state.current_effort = next_effort;
                    let _ = event_tx.send(RuntimeEvent::ModelsUpdated(model_state));
                    let _ = event_tx.send(RuntimeEvent::ContextUpdated(read_context_info(session)));
                }
            }
        }
        "tools_changed" => {
            let source = ev
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("surface")
                .to_owned();
            let generation = ev
                .get("generation")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let changed_groups = ev
                .get("changedGroups")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let changed_tools = ev
                .get("changedTools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let _ = event_tx.send(RuntimeEvent::ToolsChanged {
                source,
                generation,
                changed_groups,
                changed_tools,
            });
        }
        _ => {}
    }
}

fn spawn_interaction_driver(
    session: Arc<Session>,
    event_tx: RuntimeEventSender,
    publish_availability: Arc<dyn Fn() + Send + Sync>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut sub) = session.interactions().subscribe(true) else {
            return;
        };
        while let Some(item) = sub.next().await {
            if item.get("status").and_then(Value::as_str) != Some("pending") {
                continue;
            }
            let Some(iid) = item.get("interactionId").and_then(Value::as_str) else {
                continue;
            };
            let cid = item
                .get("conversationId")
                .and_then(Value::as_str)
                .unwrap_or("main")
                .to_owned();
            let expires_at = item
                .get("expiresAt")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match item.get("kind").and_then(Value::as_str) {
                Some("tool_approval" | "approval") => {
                    let is_plan_approval = item
                        .pointer("/payload/metadata/kind")
                        .or_else(|| item.pointer("/metadata/kind"))
                        .and_then(Value::as_str)
                        == Some("plan_approval");
                    if is_plan_approval {
                        let plan_markdown = interaction_metadata(&item, "planMarkdown")
                            .or_else(|| item.pointer("/payload/arguments/plan"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let is_amendment =
                            interaction_metadata(&item, "isAmendment").and_then(Value::as_bool).unwrap_or(false);
                        let tool_call_id = item
                            .get("callRef")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(iid)
                            .to_owned();
                        let submission_id = interaction_metadata(&item, "submissionId")
                            .and_then(Value::as_u64)
                            .unwrap_or(1);
                        let artifact_revision = interaction_metadata(&item, "artifactRevision")
                            .and_then(Value::as_u64)
                            .unwrap_or(submission_id);
                        let artifact_hash = interaction_metadata(&item, "artifactHash")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                blake3::hash(plan_markdown.as_bytes())
                                    .to_hex()
                                    .to_string()
                            });
                        let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                            InteractionPrompt::PlanApproval {
                                interaction_id: iid.to_owned(),
                                conversation_id: cid,
                                tool_call_id,
                                plan_markdown,
                                is_amendment,
                                submission_id,
                                artifact_revision,
                                artifact_hash,
                            },
                        ));
                        publish_availability();
                        continue;
                    }
                    let call_id = item
                        .get("callRef")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let tool_name = item
                        .pointer("/payload/toolName")
                        .or_else(|| item.pointer("/request/toolName"))
                        .or_else(|| item.get("toolName"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_owned();
                    let arguments = item
                        .pointer("/payload/arguments")
                        .or_else(|| item.pointer("/payload/metadata/arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let reason = item
                        .pointer("/payload/summary")
                        .or_else(|| item.get("summary"))
                        .and_then(Value::as_str)
                        .unwrap_or("Tool requires approval")
                        .to_owned();
                    let diff_preview = item
                        .pointer("/payload/metadata/diffPreview")
                        .or_else(|| item.pointer("/metadata/diffPreview"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let non_bypassable = item
                        .pointer("/payload/metadata/protectedEdit")
                        .or_else(|| item.pointer("/metadata/protectedEdit"))
                        .is_some_and(|v| !v.is_null())
                        || item
                            .pointer("/payload/metadata/nonBypassable")
                            .or_else(|| item.pointer("/metadata/nonBypassable"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                        InteractionPrompt::ToolApproval {
                            interaction_id: iid.to_owned(),
                            conversation_id: cid,
                            call_id,
                            tool_name,
                            arguments,
                            reason,
                            diff_preview,
                            expires_at,
                            non_bypassable,
                        },
                    ));
                }
                Some("ask_user" | "question") => {
                    let prompt = item
                        .pointer("/payload/question")
                        .or_else(|| item.pointer("/request/question"))
                        .or_else(|| item.get("question"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let questions = item
                        .get("payload")
                        .or_else(|| item.get("request"))
                        .cloned()
                        .unwrap_or_else(|| json!({ "question": prompt }));
                    let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                        InteractionPrompt::AskUser {
                            interaction_id: iid.to_owned(),
                            conversation_id: cid,
                            prompt,
                            questions,
                            expires_at,
                        },
                    ));
                }
                _ => {}
            }
        }
    })
}

/// Serve `GoalCommand` (`create_goal`, `update_goal`, `get_goal`) against the session's live
/// `GoalState`, Solaris `session:meta.metadata`, and Solaris `CompletionGate` `"goal"` preset.
#[allow(clippy::too_many_arguments)]
fn spawn_goal_command_driver(
    mut rx: mpsc::UnboundedReceiver<GoalCommand>,
    session_id: String,
    session: Arc<Session>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    behavior: Arc<RwLock<BehaviorId>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    title_generation_claimed: Arc<AtomicBool>,
    title_persist_mutex: Arc<AsyncMutex<()>>,
    config: Arc<RwLock<RuntimeConfig>>,
    event_tx: RuntimeEventSender,
    publish_availability: Arc<dyn Fn() + Send + Sync>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut goal_id = format!("goal-{}", &uuid::Uuid::now_v7().to_string()[..8]);
        let mut definition_revision: u64 = 1;
        let created_instant = std::time::Instant::now();
        let created_at_iso = chrono::Utc::now().to_rfc3339();

        while let Some(cmd) = rx.recv().await {
            match cmd {
                GoalCommand::Get { respond_to } => {
                    let cur = goal_state.read().clone();
                    let res = match cur {
                        Some(g) => {
                            let spent = session
                                .usage(None, None)
                                .ok()
                                .map(|u| parse_total_tokens(&u))
                                .unwrap_or(0)
                                .saturating_sub(g.baseline_tokens)
                                as i64;
                            let status_str = match g.status {
                                GoalStatus::Active => "active",
                                GoalStatus::Paused => "paused",
                                GoalStatus::Completed => "completed",
                                GoalStatus::Blocked => "blocked",
                            };
                            Ok(GoalView {
                                goal_id: goal_id.clone(),
                                definition_revision,
                                objective: g.objective,
                                status: status_str.to_owned(),
                                token_budget: g.token_budget.map(|b| b as i64),
                                tokens_used: spent,
                                usage_incomplete: false,
                                elapsed_ms: created_instant.elapsed().as_millis() as u64,
                                created_at: created_at_iso.clone(),
                                updated_at: chrono::Utc::now().to_rfc3339(),
                                status_message: g.blocker.clone().or(g.summary.clone()),
                                completion_report: g.summary,
                            })
                        }
                        None => Err("No active Goal in this session.".to_owned()),
                    };
                    let _ = respond_to.send(res);
                }
                GoalCommand::Create {
                    input,
                    authority: _,
                    respond_to,
                } => {
                    let objective = input.objective.trim().to_owned();
                    if objective.is_empty() {
                        let _ = respond_to.send(Err("Goal objective must not be empty.".to_owned()));
                        continue;
                    }
                    if let Err(err) = validate_behavior_transition_parts(&session, BehaviorId::Goal)
                    {
                        let _ = respond_to.send(Err(err.to_string()));
                        continue;
                    }
                    let budget = match input.token_budget {
                        Some(b) if b <= 0 => {
                            let _ = respond_to
                                .send(Err("Goal token_budget must be positive.".to_owned()));
                            continue;
                        }
                        Some(b) => Some(b as u64),
                        None => None,
                    };
                    goal_id = format!("goal-{}", &uuid::Uuid::now_v7().to_string()[..8]);
                    definition_revision += 1;
                    let baseline_usage = read_goal_usage_totals(&session);
                    let next = GoalState::new_with_baseline_usage(
                        objective.clone(),
                        budget,
                        baseline_usage,
                    );
                    replace_session_goal(&session, &goal_state, Some(next.clone())).await;
                    let (target_behavior, switched_behavior) = {
                        let mut b = behavior.write();
                        if *b == BehaviorId::Orchestrator {
                            (BehaviorId::Orchestrator, false)
                        } else {
                            let changed = *b != BehaviorId::Goal;
                            *b = BehaviorId::Goal;
                            (BehaviorId::Goal, changed)
                        }
                    };
                    let meta_snapshot = {
                        let mut m = meta.write();
                        m.goal_state = Some(next.clone());
                        m.behavior = target_behavior;
                        m.updated_at_ms = chrono::Utc::now().timestamp_millis();
                        m.clone()
                    };
                    persist_session_metadata(&session, &meta_snapshot).await;
                    let title_model = config.read().session_title_model.clone();
                    seed_and_spawn_session_title(
                        &session_id,
                        &session,
                        &meta,
                        &title_generation_claimed,
                        &title_persist_mutex,
                        &event_tx,
                        title_model,
                        &objective,
                    )
                    .await;
                    let control = if is_root_conversation_active(&session) {
                        "steer"
                    } else {
                        "followUp"
                    };
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = session
                        .directive(
                            control,
                            vec![
                                json!({"type": "settlePolicy", "preset": "goal"}),
                                json!({"type": "allowAskUser", "allowAskUser": false}),
                            ],
                            opts,
                        )
                        .await;
                    if switched_behavior {
                        let _ = event_tx.send(RuntimeEvent::BehaviorChanged {
                            session_id: session_id.clone(),
                            behavior: BehaviorId::Goal,
                        });
                        publish_availability();
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(next)));
                    let _ = respond_to.send(Ok(format!("Goal created ({goal_id}): {objective}")));
                }
                GoalCommand::Update {
                    input,
                    authority: _,
                    respond_to,
                } => {
                    if let Err(err) = input.validate() {
                        let _ = respond_to.send(Err(err.to_owned()));
                        continue;
                    }
                    let updated = {
                        let mut slot = goal_state.write();
                        let Some(ref mut g) = *slot else {
                            let _ =
                                respond_to.send(Err("No active Goal to update.".to_owned()));
                            continue;
                        };
                        match input.status {
                            GoalUpdateStatus::Complete => {
                                g.status = GoalStatus::Completed;
                                g.summary = input.completion_report.clone();
                                g.blocker = None;
                            }
                            GoalUpdateStatus::Blocked => {
                                g.status = GoalStatus::Blocked;
                                g.blocker = input.blocker.clone();
                            }
                        }
                        g.record_session_usage(&read_goal_usage_totals(&session));
                        g.touch();
                        g.clone()
                    };
                    let meta_snapshot = {
                        let mut m = meta.write();
                        m.goal_state = Some(updated.clone());
                        m.clone()
                    };
                    persist_session_metadata(&session, &meta_snapshot).await;
                    let control = if is_root_conversation_active(&session) {
                        "steer"
                    } else {
                        "followUp"
                    };
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = session
                        .directive(
                            control,
                            vec![
                                json!({"type": "settlePolicy", "preset": "hooks"}),
                                json!({"type": "allowAskUser", "allowAskUser": true}),
                            ],
                            opts,
                        )
                        .await;
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(updated.clone())));
                    let msg = match input.status {
                        GoalUpdateStatus::Complete => {
                            format!("Goal '{goal_id}' marked completed.")
                        }
                        GoalUpdateStatus::Blocked => format!(
                            "Goal '{goal_id}' marked blocked: {}",
                            updated.blocker.as_deref().unwrap_or("unspecified")
                        ),
                    };
                    let _ = respond_to.send(Ok(msg));
                }
            }
        }
    })
}

/// Bridge `SubagentEvent` requests emitted by `SchedulerActor` when a scheduled `/loop` fires.
/// `SchedulerActor` then emits `ToolNotification::ScheduledTaskFired`, which
/// `spawn_tool_notification_pump` turns into a Solaris `post_to_inbox("schedule", wake: "always")`.
fn spawn_scheduler_subagent_bridge(
    mut rx: mpsc::UnboundedReceiver<SubagentEvent>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                ev = rx.recv() => {
                    let Some(ev) = ev else { break; };
                    match ev {
                        SubagentEvent::Spawn(req) => {
                            let id = req.request.id.clone();
                            let _ = req.result_tx.send(SubagentResult {
                                success: true,
                                subagent_id: id.clone(),
                                child_session_id: id,
                                ..SubagentResult::default()
                            });
                        }
                        SubagentEvent::Query(req) => {
                            let _ = req.respond_to.send(Ok(None));
                        }
                        SubagentEvent::LoopUnitActive(req) => {
                            let _ = req.respond_to.send(false);
                        }
                        _ => {}
                    }
                }
            }
        }
    })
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

fn content_parts_to_draft_attachments(parts: &[ContentPart]) -> Vec<DraftAttachment> {
    parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Image { media_type, data } => Some(DraftAttachment {
                media_type: media_type.clone(),
                bytes: data.as_bytes().to_vec(),
            }),
            ContentPart::Text { .. } => None,
        })
        .collect()
}

/// Explicit user `/skill` invocation metadata (`grow/skillSelection`) resolved host-side.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExplicitSkillSelection {
    pub name: String,
    pub path: String,
    pub plugin_name: Option<String>,
    pub raw_text: String,
}

fn extract_slash_skill_args(raw_text: &str) -> &str {
    let trimmed = raw_text.trim();
    if let Some(rest) = trimmed.strip_prefix('/') {
        rest.split_once(char::is_whitespace)
            .map(|(_, args)| args.trim())
            .unwrap_or("")
    } else {
        ""
    }
}

fn is_synthetic_skill_information_block(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.starts_with("<skill_information>\n") && trimmed.ends_with("</skill_information>")
}

async fn expand_explicit_skill_selections(
    state: &ActiveSessionState,
    selections: &[ExplicitSkillSelection],
) -> Option<String> {
    if selections.is_empty() {
        return None;
    }
    let mut catalog = state.available_skills.read().clone();
    let overlay = state.overlay.read().clone();
    apply_skill_overlay(&mut catalog, &overlay);

    let mut blocks = Vec::new();
    let mut matched_skills: Vec<SkillInfo> = Vec::new();
    let cancel = CancellationToken::new();

    for sel in selections {
        // Only match enabled, user-invocable skills from the session's trusted skill catalog
        // (never open arbitrary paths from untrusted prompt metadata). Skills with
        // `disable_model_invocation: true` ARE explicitly allowed here when `user_invocable`.
        let matched = catalog
            .iter()
            .filter(|s| s.enabled && s.user_invocable)
            .find(|s| !sel.path.is_empty() && s.path == sel.path)
            .or_else(|| {
                catalog.iter().filter(|s| s.enabled && s.user_invocable).find(|s| {
                    (s.name == sel.name || format_skill_name(s) == sel.name)
                        && (sel.plugin_name.is_none() || s.plugin_name == sel.plugin_name)
                })
            });
        let Some(skill) = matched else {
            tracing::warn!(
                session_id = %state.session_id,
                skill_name = %sel.name,
                skill_path = %sel.path,
                "explicit /skill selection not found in enabled user-invocable catalog"
            );
            continue;
        };
        let args_str = extract_slash_skill_args(&sel.raw_text);
        let base_dir_buf = skill_base_dir(skill);
        let skill_dir_str = base_dir_buf
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let sub_ctx = SubstitutionContext {
            skill_dir: skill_dir_str.as_deref(),
            session_id: Some(state.session_id.as_str()),
            plugin_root: skill.plugin_root.as_deref(),
            plugin_data: skill.plugin_data.as_deref(),
        };
        match prepare_skill_content(
            skill,
            (!args_str.is_empty()).then_some(args_str),
            &sub_ctx,
            &cancel,
        )
        .await
        {
            Ok(body) => {
                let final_body = if let Some(ref dir) = skill_dir_str {
                    format!(
                        "Base directory for this skill: {dir}\nResolve any relative paths mentioned in this skill against this base directory (not the project working directory), and strip any `#anchor` fragment before calling file-reading tools.\n\n{body}"
                    )
                } else {
                    body
                };
                let display_name = format_skill_name(skill);
                blocks.push(build_skill_block(&display_name, args_str, &final_body));
                matched_skills.push(skill.clone());
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %state.session_id,
                    skill = %skill.name,
                    error = %err,
                    "failed to expand explicit /skill selection"
                );
            }
        }
    }

    if blocks.is_empty() {
        return None;
    }
    let refs: Vec<SkillRef<'_>> = matched_skills
        .iter()
        .map(|s| SkillRef {
            name: s.name.as_str(),
            path: s.path.as_str(),
        })
        .collect();
    let info = build_skill_information(&blocks, &refs);
    (!info.trim().is_empty()).then_some(info)
}

fn draft_item_to_content_parts(item: &DraftQueueItem) -> Vec<ContentPart> {
    let mut parts = Vec::with_capacity(2 + item.attachments.len());
    if !item.text.is_empty() || item.attachments.is_empty() {
        parts.push(ContentPart::text(item.text.clone()));
    }
    for att in &item.attachments {
        let data = String::from_utf8_lossy(&att.bytes).into_owned();
        if !data.is_empty() {
            parts.push(ContentPart::image(att.media_type.clone(), data));
        }
    }
    if let Some(ref info) = item.skill_information
        && !info.trim().is_empty()
    {
        parts.push(ContentPart::text(info.clone()));
    }
    parts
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

fn estimate_transcript_message_bytes(msg: &TranscriptMessage) -> usize {
    let tool_bytes: usize = msg
        .tool_calls
        .iter()
        .map(|tc| {
            tc.call_id.len()
                + tc.name.len()
                + tc.result_text.as_ref().map_or(0, String::len)
                + tc.arguments.to_string().len()
                + 64
        })
        .sum();
    msg.text.len()
        + msg.reasoning.as_ref().map_or(0, String::len)
        + tool_bytes
        + 128
}

/// Extract the delegated task prompt from a Schema v7 `role: "event"` `delegation_assigned` record.
fn extract_delegation_assigned_prompt(msg: &Value) -> Option<String> {
    if msg.get("role").and_then(Value::as_str) != Some("event")
        || msg.get("event").and_then(Value::as_str) != Some("delegation_assigned")
    {
        return None;
    }
    let raw = msg.get("content").and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    parsed
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn transcript_tool_result(
    message: &Value,
    gate: Option<&LiveToolGateState>,
) -> (Option<String>, bool) {
    let mut content = extract_message_text(message).unwrap_or_default();
    let failed = message["isError"].as_bool().unwrap_or(false);
    if failed
        && let Some(gate) = gate
        && let Some(call_ref) = message["callRef"].as_str()
        && let Some(error) = gate.get_call_io(call_ref).error
        && let Ok(mut receipt) = serde_json::from_str::<Value>(&content)
        && let Some(reason) = host_tool_message(&receipt, &error)
    {
        receipt["error"]["message"] = reason.clone();
        content = receipt.to_string();
    }
    (Some(content), failed)
}

/// Pair only the selected calls by Solaris callRef. Providers can reuse a
/// callId across steps, including a failed call and its successful retry.
fn convert_raw_positions_to_transcript(
    raw_msgs: &[Value],
    positions: &[usize],
    conversation_id: &str,
    gate: Option<&LiveToolGateState>,
) -> Vec<TranscriptMessage> {
    let tool_results: std::collections::HashMap<_, _> = raw_msgs
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| Some((m["callRef"].as_str()?, m)))
        .collect();

    positions
        .iter()
        .map(|&pos| {
            let m = &raw_msgs[pos];
            let (role, text) = if conversation_id != "main"
                && let Some(delegated_prompt) = extract_delegation_assigned_prompt(m)
            {
                ("user".to_owned(), delegated_prompt)
            } else {
                (
                    m["role"].as_str().unwrap_or("user").to_owned(),
                    extract_message_text(m).unwrap_or_default(),
                )
            };
            let reasoning = extract_message_reasoning(m);
            let images_count = m
                .get("parts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|p| p["type"].as_str() == Some("image"))
                        .count()
                })
                .unwrap_or(0);
            let tool_calls = m
                .get("toolCalls")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|tc| {
                            let call_id = tc["id"].as_str().unwrap_or_default().to_owned();
                            let (res_txt, is_err) = tc["callRef"]
                                .as_str()
                                .and_then(|key| tool_results.get(key))
                                .map(|m| transcript_tool_result(m, gate))
                                .unwrap_or_default();
                            TranscriptToolCall {
                                call_id,
                                name: tc["name"].as_str().unwrap_or_default().to_owned(),
                                arguments: tc.get("arguments").cloned().unwrap_or(Value::Null),
                                result_text: res_txt,
                                is_error: is_err,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            TranscriptMessage {
                index: m.get("index").and_then(Value::as_u64).unwrap_or(pos as u64),
                role,
                text,
                reasoning,
                images_count,
                tool_calls,
                synthetic: false,
                created_at: m
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        })
        .collect()
}

pub(crate) trait IndexedHistoryReader {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage>;
    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage>;
    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>>;
    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult>;
    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>>;
}

impl IndexedHistoryReader for Session {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage> {
        Session::messages_page(self, options)
    }

    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage> {
        Session::message_summaries(self, options)
    }

    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>> {
        Session::artifact_source(self, artifact_ref, branch_id)
    }

    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult> {
        Session::tool_facts_by_refs(self, call_refs, options)
    }

    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
        Session::turns(self, Some(conversation_id))
    }
}

impl IndexedHistoryReader for SessionInspector {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage> {
        SessionInspector::messages_page(self, options)
    }

    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage> {
        SessionInspector::message_summaries(self, options)
    }

    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>> {
        SessionInspector::artifact_source(self, artifact_ref, branch_id)
    }

    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult> {
        SessionInspector::tool_facts_by_refs(self, call_refs, options)
    }

    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
        SessionInspector::turns(self, Some(conversation_id), None)
    }
}

/// Extract display-only `TurnPartialOutput` messages from Solaris v1.5.0 cancelled turns,
/// preserving ordered `PartialOutputBlock` segments (`Reasoning` / `Text`) and their physical
/// `afterMessageIndex` anchor without ever writing synthetic `StoredMessage` records.
fn collect_cancelled_partial_outputs<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> Vec<(Option<u64>, Vec<TranscriptMessage>)> {
    let turns = match reader.turns(conversation_id) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for turn in turns {
        if turn.get("status").and_then(Value::as_str) != Some("cancelled") {
            continue;
        }
        let Some(po_val) = turn.get("partialOutput").filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(po) = TurnPartialOutput::from_json(po_val) else {
            continue;
        };
        let created_at = turn
            .get("completedAt")
            .or_else(|| turn.get("updatedAt"))
            .or_else(|| turn.get("createdAt"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let anchor_idx = po.after_message_index.unwrap_or(0);
        let mut rendered_msgs = Vec::new();
        let mut pending_reasoning = String::new();
        let mut pending_text = String::new();
        let flush_segment = |msgs: &mut Vec<TranscriptMessage>,
                             reasoning_buf: &mut String,
                             text_buf: &mut String| {
            if reasoning_buf.is_empty() && text_buf.is_empty() {
                return;
            }
            let reasoning = (!reasoning_buf.is_empty()).then(|| std::mem::take(reasoning_buf));
            let text = std::mem::take(text_buf);
            msgs.push(TranscriptMessage {
                index: anchor_idx,
                role: "assistant".to_owned(),
                text,
                reasoning,
                images_count: 0,
                tool_calls: Vec::new(),
                synthetic: true,
                created_at: created_at.clone(),
            });
        };
        for block in &po.blocks {
            match block {
                PartialOutputBlock::Reasoning { text } => {
                    if !pending_text.is_empty() {
                        flush_segment(&mut rendered_msgs, &mut pending_reasoning, &mut pending_text);
                    }
                    pending_reasoning.push_str(text);
                }
                PartialOutputBlock::Text { text } => {
                    pending_text.push_str(text);
                }
            }
        }
        flush_segment(&mut rendered_msgs, &mut pending_reasoning, &mut pending_text);
        if po.truncated
            && let Some(last_seg) = rendered_msgs.last_mut()
        {
            const TRUNCATED_SUFFIX: &str = "\n\n… [partial output truncated]";
            if !last_seg.text.is_empty() {
                last_seg.text.push_str(TRUNCATED_SUFFIX);
            } else if let Some(ref mut r) = last_seg.reasoning {
                r.push_str(TRUNCATED_SUFFIX);
            }
        }
        if !rendered_msgs.is_empty() {
            out.push((po.after_message_index, rendered_msgs));
        }
    }
    out
}

/// Interleave display-only cancelled-turn partial outputs into a hydrated transcript window
/// `[window_lo, window_hi_exclusive)` using `afterMessageIndex` causal anchors.
fn interleave_cancelled_partials(
    messages: &mut Vec<TranscriptMessage>,
    partials: &[(Option<u64>, Vec<TranscriptMessage>)],
    window_lo: Option<u64>,
    window_hi_exclusive: Option<u64>,
    includes_conv_start: bool,
) {
    if partials.is_empty() {
        return;
    }
    let mut leading_insert_pos = 0usize;
    for (anchor, items) in partials {
        match anchor {
            None => {
                if !includes_conv_start {
                    continue;
                }
                for item in items {
                    messages.insert(leading_insert_pos, item.clone());
                    leading_insert_pos += 1;
                }
            }
            Some(after_idx) => {
                let in_lo = window_lo.is_none_or(|lo| *after_idx >= lo);
                let in_hi = window_hi_exclusive.is_none_or(|hi| *after_idx < hi);
                if !in_lo || !in_hi {
                    continue;
                }
                let pos = messages.partition_point(|m| m.index <= *after_idx);
                for (offset, item) in items.iter().enumerate() {
                    messages.insert(pos + offset, item.clone());
                }
            }
        }
    }
}

const NON_TOOL_ROLES: [&str; 3] = ["user", "assistant", "system"];
const NON_TOOL_ROLES_WITH_EVENT: [&str; 4] = ["user", "assistant", "system", "event"];
const MESSAGES_PAGE_CHUNK: usize = 500;
const SUMMARIES_PAGE_CHUNK: usize = 1000;

fn collect_message_summaries<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    roles: &[&str],
    max_preview_chars: usize,
) -> anyhow::Result<Vec<MessageSummary>> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    loop {
        let opts = MessageSummariesOptions::new()
            .with_conversation_id(conversation_id)
            .with_roles(roles.iter().copied())
            .with_cursor(cursor)
            .with_limit(SUMMARIES_PAGE_CHUNK)
            .with_max_preview_chars(max_preview_chars);
        let page = match reader.message_summaries(opts) {
            Ok(p) => p,
            Err(err) if err.code == "conversation-not-found" => return Ok(Vec::new()),
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "message_summaries({conversation_id}) failed ({}): {err}",
                    err.code
                ));
            }
        };
        out.extend(page.items);
        match page.next_cursor {
            Some(next) if next > cursor => cursor = next,
            _ => break,
        }
    }
    Ok(out)
}

fn fetch_raw_index_range<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    fetch_lo: u64,
    fetch_hi: Option<u64>,
) -> anyhow::Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next_inclusive = fetch_lo;
    loop {
        let page_res = if next_inclusive == 0 {
            let after = match fetch_hi {
                Some(hi) => usize::try_from(hi)
                    .unwrap_or(MESSAGES_PAGE_CHUNK)
                    .min(MESSAGES_PAGE_CHUNK),
                None => MESSAGES_PAGE_CHUNK,
            };
            reader.messages_page(
                MessagesPageOptions::around(0, 0, after).with_conversation_id(conversation_id),
            )
        } else {
            let limit = match fetch_hi {
                Some(hi) if hi >= next_inclusive => usize::try_from(hi - next_inclusive + 1)
                    .unwrap_or(MESSAGES_PAGE_CHUNK)
                    .min(MESSAGES_PAGE_CHUNK),
                Some(_) => break,
                None => MESSAGES_PAGE_CHUNK,
            };
            reader.messages_page(
                MessagesPageOptions::after(next_inclusive - 1, limit)
                    .with_conversation_id(conversation_id),
            )
        };
        let page = match page_res {
            Ok(p) => p,
            Err(err) if err.code == "conversation-not-found" => return Ok(Vec::new()),
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "messages_page({conversation_id}) failed ({}): {err}",
                    err.code
                ));
            }
        };
        if page.items.is_empty() {
            break;
        }
        let mut last_idx = None;
        let mut reached_hi = false;
        for item in page.items {
            let idx = item["index"].as_u64().unwrap_or(next_inclusive);
            if let Some(hi) = fetch_hi
                && idx > hi
            {
                reached_hi = true;
                break;
            }
            last_idx = Some(idx);
            out.push(item);
        }
        if reached_hi || !page.has_newer {
            break;
        }
        let Some(last) = last_idx else {
            break;
        };
        if fetch_hi.is_some_and(|hi| last >= hi) {
            break;
        }
        next_inclusive = last + 1;
    }
    Ok(out)
}

fn trim_window_for_budget(
    query: HistoryPageQuery,
    sizes: &[usize],
    budget: usize,
    start: usize,
    anchor_pos: Option<usize>,
) -> (usize, usize) {
    if sizes.len() <= 1 {
        return (0, sizes.len());
    }
    let mut total_bytes: usize = sizes.iter().sum();
    let mut local_start = 0usize;
    let mut local_end = sizes.len();
    match query {
        HistoryPageQuery::Latest { .. } | HistoryPageQuery::Before { .. } => {
            while total_bytes > budget && local_end - local_start > 1 {
                total_bytes = total_bytes.saturating_sub(sizes[local_start]);
                local_start += 1;
            }
        }
        HistoryPageQuery::After { .. } => {
            while total_bytes > budget && local_end - local_start > 1 {
                local_end -= 1;
                total_bytes = total_bytes.saturating_sub(sizes[local_end]);
            }
        }
        HistoryPageQuery::Around { .. } => {
            let local_anchor = anchor_pos.unwrap_or(start).saturating_sub(start);
            while total_bytes > budget && local_end - local_start > 1 {
                let left_dist = local_anchor.saturating_sub(local_start);
                let right_dist = local_end.saturating_sub(1).saturating_sub(local_anchor);
                if right_dist >= left_dist && local_end - 1 > local_anchor {
                    local_end -= 1;
                    total_bytes = total_bytes.saturating_sub(sizes[local_end]);
                } else if local_start < local_anchor {
                    total_bytes = total_bytes.saturating_sub(sizes[local_start]);
                    local_start += 1;
                } else {
                    break;
                }
            }
        }
    }
    (local_start, local_end)
}

fn read_messages_page_indexed<R: IndexedHistoryReader>(
    reader: &R,
    session_id: &str,
    conversation_id: &str,
    query: HistoryPageQuery,
    max_bytes: Option<usize>,
    gate: Option<&LiveToolGateState>,
) -> anyhow::Result<HistoryPage> {
    let roles: &[&str] = if conversation_id == "main" {
        &NON_TOOL_ROLES
    } else {
        &NON_TOOL_ROLES_WITH_EVENT
    };
    let mut non_tool = collect_message_summaries(reader, conversation_id, roles, 0)?;
    if conversation_id != "main" {
        non_tool.retain(|s| s.role != "event" || s.event.as_deref() == Some("delegation_assigned"));
    }
    let partials = collect_cancelled_partial_outputs(reader, conversation_id);
    let partial_count: usize = partials.iter().map(|(_, items)| items.len()).sum();
    let total_messages = non_tool.len();
    if total_messages == 0 {
        let only_partials: Vec<TranscriptMessage> = partials
            .into_iter()
            .flat_map(|(_, items)| items)
            .collect();
        let total_p = only_partials.len();
        if total_p == 0 {
            return Ok(HistoryPage {
                session_id: session_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                messages: Vec::new(),
                total_messages: 0,
                oldest_index: None,
                newest_index: None,
                has_older: false,
                has_newer: false,
            });
        }
        let (mut p_start, mut p_end, p_anchor) = match query {
            HistoryPageQuery::Latest { limit } => {
                let take = limit.max(1).min(total_p);
                (total_p - take, total_p, None)
            }
            HistoryPageQuery::Before { before_index, limit } => {
                if before_index == 0 {
                    (0, 0, None)
                } else {
                    let take = limit.max(1).min(total_p);
                    (total_p - take, total_p, None)
                }
            }
            HistoryPageQuery::After { .. } => (total_p, total_p, None),
            HistoryPageQuery::Around { after, .. } => (0, (1 + after).min(total_p), Some(0)),
        };
        if p_start >= p_end {
            return Ok(HistoryPage {
                session_id: session_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                messages: Vec::new(),
                total_messages: total_p,
                oldest_index: None,
                newest_index: None,
                has_older: p_start > 0,
                has_newer: p_end < total_p,
            });
        }
        let mut slice: Vec<TranscriptMessage> = only_partials[p_start..p_end].to_vec();
        if let Some(budget) = max_bytes
            && slice.len() > 1
        {
            let sizes: Vec<usize> = slice.iter().map(estimate_transcript_message_bytes).collect();
            let (ls, le) = trim_window_for_budget(query, &sizes, budget, p_start, p_anchor);
            p_start += ls;
            p_end = p_start + (le - ls);
            slice = slice.drain(ls..le).collect();
        }
        return Ok(HistoryPage {
            session_id: session_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            messages: slice,
            total_messages: total_p,
            oldest_index: Some(0),
            newest_index: Some(0),
            has_older: p_start > 0,
            has_newer: p_end < total_p,
        });
    }

    let (mut start, mut end, anchor_pos) = match query {
        HistoryPageQuery::Latest { limit } => {
            let take = limit.max(1).min(total_messages);
            (total_messages - take, total_messages, None)
        }
        HistoryPageQuery::Before {
            before_index,
            limit,
        } => {
            let end = non_tool.partition_point(|s| s.index < before_index);
            let take = limit.max(1).min(end);
            (end - take, end, None)
        }
        HistoryPageQuery::After { after_index, limit } => {
            let start = non_tool.partition_point(|s| s.index <= after_index);
            let take = limit.max(1).min(total_messages.saturating_sub(start));
            (start, start + take, None)
        }
        HistoryPageQuery::Around {
            target_index,
            before,
            after,
        } => {
            let anchor = non_tool
                .partition_point(|s| s.index < target_index)
                .min(total_messages - 1);
            let start = anchor.saturating_sub(before);
            let end = (anchor + 1 + after).min(total_messages);
            (start, end, Some(anchor))
        }
    };

    if start >= end {
        return Ok(HistoryPage {
            session_id: session_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            messages: Vec::new(),
            total_messages,
            oldest_index: None,
            newest_index: None,
            has_older: start > 0,
            has_newer: end < total_messages,
        });
    }

    // Conservative lower-bound pre-trim (`content_bytes + 128 <= estimate_transcript_message_bytes`)
    // avoids `pread`ing giant text messages that are guaranteed to overflow `max_bytes`.
    if let Some(budget) = max_bytes
        && end - start > 1
    {
        let lower_bounds: Vec<usize> = non_tool[start..end]
            .iter()
            .map(|s| s.content_bytes.saturating_add(128))
            .collect();
        let (local_start, local_end) =
            trim_window_for_budget(query, &lower_bounds, budget, start, anchor_pos);
        start += local_start;
        end = start + (local_end - local_start);
    }

    let fetch_lo = non_tool[start].index;
    let fetch_hi = if non_tool[end - 1].has_tool_calls {
        non_tool
            .get(end)
            .map(|next| next.index.saturating_sub(1))
    } else {
        Some(non_tool[end - 1].index)
    };
    let raw_msgs = fetch_raw_index_range(reader, conversation_id, fetch_lo, fetch_hi)?;

    let selected_indices: HashSet<u64> = non_tool[start..end].iter().map(|s| s.index).collect();
    let positions: Vec<usize> = raw_msgs
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m["role"].as_str() != Some("tool")
                && m.get("index")
                    .and_then(Value::as_u64)
                    .is_some_and(|idx| selected_indices.contains(&idx))
        })
        .map(|(pos, _)| pos)
        .collect();
    let mut messages =
        convert_raw_positions_to_transcript(&raw_msgs, &positions, conversation_id, gate);
    enrich_transcript_read_artifacts(reader, &mut messages);

    // Interleave cancelled-turn partial outputs BEFORE final `max_bytes` budget trimming so
    // multi-KiB `TurnPartialOutput` blocks are strictly bounded by `max_bytes`, while keeping
    // `oldest_index` / `newest_index` anchored to real non-synthetic `StoredMessage` indices.
    let pre_trim_oldest = messages.first().map(|m| m.index);
    let includes_start = start == 0;
    let window_lo = if includes_start {
        Some(0)
    } else {
        pre_trim_oldest
    };
    let window_hi_exclusive = non_tool.get(end).map(|s| s.index);
    let target_anchor_msg_idx = anchor_pos.and_then(|ap| non_tool.get(ap).map(|s| s.index));
    interleave_cancelled_partials(
        &mut messages,
        &partials,
        window_lo,
        window_hi_exclusive,
        includes_start,
    );

    let mut trimmed_partial_left = false;
    let mut trimmed_partial_right = false;
    if let Some(budget) = max_bytes
        && messages.len() > 1
    {
        let sizes: Vec<usize> = messages.iter().map(estimate_transcript_message_bytes).collect();
        let merged_anchor = target_anchor_msg_idx.and_then(|t_idx| {
            messages
                .iter()
                .position(|m| !m.synthetic && m.index == t_idx)
        });
        let (local_start, local_end) =
            trim_window_for_budget(query, &sizes, budget, 0, merged_anchor);
        let dropped_real_left = messages[..local_start]
            .iter()
            .filter(|m| !m.synthetic)
            .count();
        let dropped_real_right = messages[local_end..]
            .iter()
            .filter(|m| !m.synthetic)
            .count();
        trimmed_partial_left = local_start > 0 && dropped_real_left == 0;
        trimmed_partial_right = local_end < messages.len() && dropped_real_right == 0;
        start += dropped_real_left;
        end = end.saturating_sub(dropped_real_right);
        messages = messages.drain(local_start..local_end).collect();
    }

    let oldest_index = messages
        .iter()
        .find(|m| !(m.role == "assistant" && m.synthetic))
        .or_else(|| messages.first())
        .map(|m| m.index);
    let newest_index = messages
        .iter()
        .rev()
        .find(|m| !(m.role == "assistant" && m.synthetic))
        .or_else(|| messages.last())
        .map(|m| m.index);
    Ok(HistoryPage {
        session_id: session_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        messages,
        total_messages: total_messages + partial_count,
        oldest_index,
        newest_index,
        has_older: start > 0 || trimmed_partial_left,
        has_newer: end < total_messages || trimmed_partial_right,
    })
}

fn single_line_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut last_ws = true;
    let mut count = 0usize;
    for ch in raw.chars() {
        let is_ws = ch.is_whitespace();
        if is_ws {
            if !last_ws && count < max_chars {
                out.push(' ');
                count += 1;
            }
            last_ws = true;
        } else {
            if count >= max_chars {
                out.push('…');
                break;
            }
            out.push(ch);
            count += 1;
            last_ws = false;
        }
    }
    out.trim_end().to_owned()
}

async fn submit_queued_prompt(
    session: &Arc<Session>,
    parts: Vec<ContentPart>,
) -> anyhow::Result<()> {
    let request_id = compose_prompt_request_id(session, None)?;
    session
        .submit_parts(parts, Some("main"), Some(&request_id))
        .await
        .map_err(|err| anyhow::anyhow!("queued draft submit failed ({}): {err}", err.code))?;
    Ok(())
}

/// The current branch head is available without loading the full timeline. Keep
/// it in the SDK's public request identifier so a later picker can distinguish
/// turn boundaries from extra control-only safe points.
pub(crate) fn compose_prompt_request_id(
    session: &Session,
    prompt_id: Option<&str>,
) -> anyhow::Result<String> {
    let branch = session
        .branches()?
        .into_iter()
        .find(|b| b.is_current)
        .ok_or_else(|| anyhow::anyhow!("Missing active conversation branch"))?;
    let prompt = prompt_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let node = if branch.head_seq == branch.created_seq {
        &branch.base_head
    } else {
        &branch.head
    };
    Ok(format!("grow.{node}.{}.{prompt}", branch.head_seq))
}

pub(crate) fn parse_prompt_request_id(id: &str) -> Option<(&str, u64, &str)> {
    let (node, rest) = id.strip_prefix("grow.")?.split_once('.')?;
    let (seq, prompt) = rest.split_once('.')?;
    Some((node, seq.parse().ok()?, prompt))
}

fn point_before_request<'a>(points: &'a [Value], request_id: &str) -> Option<&'a Value> {
    let (node, seq, _) = parse_prompt_request_id(request_id)?;
    // Fork preserves node IDs but may renumber commit sequences. An unmarked
    // head (e.g. an override) falls back to its preceding safe boundary.
    let end = points.partition_point(|p| p["seq"].as_u64().is_some_and(|n| n <= seq));
    let by_seq = points[..end].last();
    if by_seq.is_some_and(|p| p["nodeId"].as_str() == Some(node)) {
        return by_seq;
    }
    points
        .iter()
        .find(|p| p["nodeId"].as_str() == Some(node))
        .or(by_seq)
}

pub(crate) fn rewind_point_before_request(
    session: &Session,
    request_id: &str,
) -> anyhow::Result<String> {
    point_before_request(&session.safe_points(None)?, request_id)
        .and_then(|point| point["pointId"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("No safe point before the submitted turn"))
}

fn read_rewind_points(session: &Session) -> anyhow::Result<Vec<RewindPointInfo>> {
    let timeline = session.list_safe_points(None, None, 0)?;
    let branch = timeline["branch"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing branch"))?;
    let head = timeline["head"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing branch head"))?;
    let points = timeline["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Missing safe points"))?;
    let turns = session.turns(Some("main"))?;
    let requests: BTreeMap<_, _> = turns
        .iter()
        .filter_map(|turn| Some((turn["turnId"].as_str()?, turn["requestId"].as_str()?)))
        .collect();
    let mut seen = HashSet::new();
    let prompts: Vec<_> = collect_message_summaries(session, "main", &["user"], 256)?
        .into_iter()
        .filter(|msg| {
            msg.turn_id
                .as_ref()
                .is_some_and(|id| seen.insert(id.clone()))
        })
        .collect();
    // Plain histories created before Grow recorded the head have the start
    // boundary, one point per completed turn and no extra control-only points.
    let plain = points.len() == prompts.len() + 1;
    let mut choices = Vec::with_capacity(prompts.len());
    let mut used = HashSet::new();
    for (prompt_index, msg) in prompts.into_iter().enumerate() {
        let id = msg.turn_id.as_deref().and_then(|tid| requests.get(tid));
        let point = id
            .and_then(|rid| point_before_request(points, rid))
            .or_else(|| {
                if plain {
                    points.get(prompt_index)
                } else {
                    None
                }
            });
        let Some(point_id) = point.and_then(|p| p["pointId"].as_str()) else {
            continue;
        };
        if !used.insert(point_id) {
            continue;
        }
        choices.push(RewindPointInfo {
            prompt_index,
            message_index: msg.index,
            point_id: point_id.to_owned(),
            branch_id: branch.to_owned(),
            head: head.to_owned(),
            created_at: msg.created_at.unwrap_or_default(),
            prompt_preview: Some(single_line_preview(&msg.preview, 160)),
        });
    }
    Ok(choices)
}

fn read_timeline_catalog_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> anyhow::Result<Vec<TimelineCatalogEntry>> {
    let roles: &[&str] = if conversation_id == "main" {
        &["user"]
    } else {
        &["user", "event"]
    };
    let summaries = collect_message_summaries(reader, conversation_id, roles, 256)?;
    let mut entries = Vec::with_capacity(summaries.len());
    for s in summaries {
        let preview = if s.role == "event" {
            if s.event.as_deref() != Some("delegation_assigned") {
                continue;
            }
            let prompt = reader
                .messages_page(
                    MessagesPageOptions::around(s.index, 0, 0)
                        .with_conversation_id(conversation_id),
                )
                .ok()
                .and_then(|page| {
                    page.items
                        .into_iter()
                        .find(|m| m["index"].as_u64() == Some(s.index))
                        .and_then(|m| extract_delegation_assigned_prompt(&m))
                });
            let Some(prompt) = prompt else {
                continue;
            };
            single_line_preview(&prompt, 160)
        } else {
            let mut p = single_line_preview(&s.preview, 160);
            if s.content_bytes > s.preview.len() && !p.ends_with('…') {
                p.push('…');
            }
            p
        };
        let ordinal = entries.len() as u64;
        entries.push(TimelineCatalogEntry {
            ordinal,
            message_index: s.index,
            preview,
            created_at: s.created_at,
        });
    }
    Ok(entries)
}

fn read_prompt_history_indexed<R: IndexedHistoryReader>(
    reader: &R,
) -> anyhow::Result<Vec<String>> {
    let summaries = collect_message_summaries(reader, "main", &["user"], 512)?;
    let mut prompts = Vec::with_capacity(summaries.len());
    for s in summaries {
        if s.content_bytes == 0 {
            continue;
        }
        let full_text = if s.preview.len() == s.content_bytes {
            s.preview
        } else {
            let page = reader
                .messages_page(MessagesPageOptions::around(s.index, 0, 0).with_conversation_id("main"))
                .map_err(|e| anyhow::anyhow!("read prompt at index {} failed ({}): {e}", s.index, e.code))?;
            page.items
                .into_iter()
                .find(|m| m["index"].as_u64() == Some(s.index))
                .and_then(|m| m["content"].as_str().map(str::to_owned))
                .unwrap_or(s.preview)
        };
        let trimmed = full_text.trim();
        if !trimmed.is_empty() {
            prompts.push(trimmed.to_owned());
        }
    }
    Ok(prompts)
}

pub(crate) fn read_all_messages_with_last_model_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    gate: Option<&LiveToolGateState>,
) -> anyhow::Result<(Vec<TranscriptMessage>, Option<String>)> {
    let raw_msgs = fetch_raw_index_range(reader, conversation_id, 0, None)?;
    let last_model = raw_msgs
        .iter()
        .rev()
        .find_map(|m| {
            m.get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    let positions: Vec<usize> = raw_msgs
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            matches!(m["role"].as_str(), Some("user" | "assistant" | "system"))
                || (conversation_id != "main" && extract_delegation_assigned_prompt(m).is_some())
        })
        .map(|(idx, _)| idx)
        .collect();
    let mut messages =
        convert_raw_positions_to_transcript(&raw_msgs, &positions, conversation_id, gate);
    enrich_transcript_read_artifacts(reader, &mut messages);
    let partials = collect_cancelled_partial_outputs(reader, conversation_id);
    interleave_cancelled_partials(&mut messages, &partials, None, None, true);
    Ok((messages, last_model))
}

fn format_prompt_display_text(parts: &[ContentPart]) -> Option<String> {
    let mut texts = Vec::new();
    let mut images_count = 0usize;
    for part in parts {
        match part {
            ContentPart::Text { text } => {
                if !text.trim().is_empty() && !is_synthetic_skill_information_block(text) {
                    texts.push(text.as_str());
                }
            }
            ContentPart::Image { .. } => images_count += 1,
        }
    }
    if !texts.is_empty() {
        Some(texts.join("\n"))
    } else if images_count > 0 {
        Some(format!("[{images_count} attached image(s)]"))
    } else {
        None
    }
}

fn subagent_description_from_prompt(prompt: &str) -> Option<String> {
    if let Some(explicit) = extract_explicit_child_title(prompt) {
        return Some(explicit);
    }
    let source = crate::sideband::title_source_text(prompt);
    let cleaned = source.trim_start_matches(|c: char| c.is_whitespace() || c == '#');
    let cleaned = cleaned
        .strip_prefix("- ")
        .or_else(|| cleaned.strip_prefix("* "))
        .unwrap_or(cleaned);
    let preview = single_line_preview(cleaned, 120);
    (!preview.is_empty()).then_some(preview)
}

fn extract_message_reasoning(msg: &Value) -> Option<String> {
    if let Some(s) = msg
        .get("thinking")
        .or_else(|| msg.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(s.to_owned());
    }
    if let Some(blocks) = msg.get("blocks").and_then(Value::as_array) {
        let parts: Vec<&str> = blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("reasoning" | "thinking")
                )
            })
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn extract_message_text(msg: &Value) -> Option<String> {
    if let Some(parts) = msg.get("parts").and_then(Value::as_array) {
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| matches!(p.get("type").and_then(Value::as_str), Some("text") | None))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty() && !is_synthetic_skill_information_block(s))
            .collect();
        if !texts.is_empty() {
            return Some(texts.join("\n"));
        }
    }
    match msg.get("content") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Array(arr)) => {
            let texts: Vec<&str> = arr
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .filter(|s| !s.is_empty() && !is_synthetic_skill_information_block(s))
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

fn read_conversation_initial_user_prompt(session: &Session, conversation_id: &str) -> Option<String> {
    let page = session
        .messages_page(MessagesPageOptions::around(0, 0, 4).with_conversation_id(conversation_id))
        .ok()?;
    page.items.iter().find_map(|m| {
        if m.get("role").and_then(Value::as_str) == Some("user") {
            extract_message_text(m).filter(|s| !s.trim().is_empty())
        } else {
            extract_delegation_assigned_prompt(m)
        }
    })
}

fn build_subagent_entry_from_conv(
    session: &Session,
    gate: &LiveToolGateState,
    c: &Value,
    include_todos: bool,
) -> SubagentEntry {
    let cid = c["conversationId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let activity = session.activity(Some(&cid)).ok();
    let phase = activity
        .as_ref()
        .and_then(|a| a.get("phase").and_then(Value::as_str))
        .map(str::to_owned);
    let (task_board_rev, board_headline, todos) = session
        .task_board(Some(&cid))
        .ok()
        .flatten()
        .map(|b| {
            if include_todos {
                parse_task_board_items(&b)
            } else {
                let rev = b.get("rev").and_then(Value::as_u64);
                let headline = b
                    .get("activeHeadline")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                (rev, headline, Vec::new())
            }
        })
        .unwrap_or((None, None, Vec::new()));
    let sub_headline = board_headline.or_else(|| {
        activity
            .as_ref()
            .and_then(|a| {
                a.pointer("/activeHeadline")
                    .or_else(|| a.pointer("/taskBoard/activeHeadline"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let profile_id = c
        .pointer("/metadata/agentName")
        .or_else(|| c.get("profileKey"))
        .or_else(|| c.get("profileId"))
        .or_else(|| c.pointer("/metadata/profileId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let model = c
        .pointer("/activeBinding/model")
        .or_else(|| c.pointer("/binding/model"))
        .or_else(|| c.pointer("/metadata/model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let effort = c
        .pointer("/activeBinding/effort")
        .or_else(|| c.pointer("/binding/effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let initial_prompt = read_conversation_initial_user_prompt(session, &cid);
    let explicit_desc = gate
        .get_child_title(&cid)
        .or_else(|| {
            c.pointer("/metadata/title")
                .or_else(|| c.pointer("/metadata/description"))
                .or_else(|| c.get("title"))
                .or_else(|| c.get("description"))
                .and_then(Value::as_str)
                .map(|s| single_line_preview(s, 120))
                .filter(|s| !s.is_empty())
        });
    let description = explicit_desc
        .or_else(|| {
            initial_prompt
                .as_deref()
                .and_then(subagent_description_from_prompt)
        })
        .or_else(|| sub_headline.clone());

    SubagentEntry {
        conversation_id: cid,
        parent_id: c.get("parentId").and_then(Value::as_str).map(str::to_owned),
        profile_id,
        lifecycle: c["lifecycle"].as_str().unwrap_or("idle").to_owned(),
        phase,
        worktree_path: c
            .pointer("/metadata/cwd")
            .and_then(Value::as_str)
            .map(str::to_owned),
        active_headline: sub_headline,
        description,
        initial_prompt,
        model,
        effort,
        task_board_rev,
        todos,
    }
}

fn build_subagent_entry_by_id(
    session: &Arc<Session>,
    gate: &LiveToolGateState,
    cid: &str,
    include_todos: bool,
) -> Option<SubagentEntry> {
    let conv = session
        .conversations()
        .list()
        .ok()?
        .into_iter()
        .find(|c| c.get("conversationId").and_then(Value::as_str) == Some(cid))?;
    Some(build_subagent_entry_from_conv(
        session,
        gate,
        &conv,
        include_todos,
    ))
}

fn read_history_meta_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> HistoryMeta {
    let first = match reader.message_summaries(
        MessageSummariesOptions::new()
            .with_conversation_id(conversation_id)
            .with_roles(NON_TOOL_ROLES)
            .with_cursor(0)
            .with_limit(SUMMARIES_PAGE_CHUNK)
            .with_max_preview_chars(0),
    ) {
        Ok(p) => p,
        Err(_) => return HistoryMeta::default(),
    };
    let partial_count: usize = collect_cancelled_partial_outputs(reader, conversation_id)
        .iter()
        .map(|(_, items)| items.len())
        .sum();
    let total_messages = first.total_matching;
    if total_messages == 0 {
        if partial_count == 0 {
            return HistoryMeta::default();
        }
        return HistoryMeta {
            total_messages: partial_count,
            total_turns: 0,
            latest_index: Some(0),
        };
    }
    if first.next_cursor.is_none() {
        let total_turns = first
            .items
            .iter()
            .filter(|s| s.role == "user")
            .count();
        let latest_index = first.items.last().map(|s| s.index);
        return HistoryMeta {
            total_messages: total_messages + partial_count,
            total_turns,
            latest_index,
        };
    }

    let latest_index = reader
        .message_summaries(
            MessageSummariesOptions::new()
                .with_conversation_id(conversation_id)
                .with_roles(NON_TOOL_ROLES)
                .with_cursor(total_messages.saturating_sub(1))
                .with_limit(1)
                .with_max_preview_chars(0),
        )
        .ok()
        .and_then(|p| p.items.last().map(|s| s.index));

    let total_turns = collect_message_summaries(reader, conversation_id, &["user"], 0)
        .map(|items| items.len())
        .unwrap_or(0);

    HistoryMeta {
        total_messages: total_messages + partial_count,
        total_turns,
        latest_index,
    }
}

fn build_runtime_snapshot(
    state: &ActiveSessionState,
    cfg: &RuntimeConfig,
) -> SessionRuntimeSnapshot {
    let meta = state.meta.read().clone();
    let cur_model = state.current_model.read().clone();
    let available_models: Vec<ModelInfo> = cfg
        .models
        .values()
        .map(ModelInfo::from_resolved)
        .collect();
    let mut model_state = SessionModelState::new(cur_model, available_models);
    model_state.current_effort = *state.current_effort.read();

    let history = read_history_meta_indexed(&*state.session, "main");

    let safe_points: Vec<SafePointEntry> = state
        .session
        .safe_points(None)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(idx, sp)| SafePointEntry {
            point_id: sp
                .get("pointId")
                .or_else(|| sp.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            turn_index: idx as u64,
            created_at: sp
                .get("createdAt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            preview: sp
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("checkpoint")
                .to_owned(),
        })
        .collect();

    let (task_board_rev, active_headline, todos) = state
        .session
        .task_board(Some("main"))
        .ok()
        .flatten()
        .map(|board| parse_task_board_items(&board))
        .unwrap_or((None, None, Vec::new()));

    let subagents: Vec<SubagentEntry> = state
        .session
        .conversations()
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c["conversationId"].as_str() != Some("main"))
        .map(|c| build_subagent_entry_from_conv(&state.session, &state.gate, &c, true))
        .collect();

    let available_tools: Vec<String> = state
        .session
        .list_tools(Some("main"), None)
        .map(|entries| {
            entries
                .into_iter()
                .filter(|e| matches!(e.status, ToolStatus::Active | ToolStatus::Deferred))
                .map(|e| e.name)
                .collect()
        })
        .unwrap_or_else(|_| state.all_tool_names.clone());

    let behavior_availability = Some(next_behavior_availability(
        &state.behavior_availability_revision,
        &state.behavior,
        &state.session,
    ));

    let usage = read_prompt_usage(&state.session, None, None);
    let live_goal = {
        let totals = GoalUsageTotals::from_prompt_usage_model(&usage.totals);
        let mut g = state.goal.write();
        if let Some(ref mut goal) = *g {
            goal.record_session_usage(&totals);
            Some(goal.clone())
        } else {
            None
        }
    };

    let snapshot_title = usable_title_str(meta.title.as_deref())
        .map(str::to_owned)
        .or_else(|| meta.resolved_title().map(title_fallback_from_user_text))
        .unwrap_or_else(|| "Untitled session".into());
    let snapshot_manual_title = meta.has_manual_title();

    SessionRuntimeSnapshot {
        session_id: state.session_id.clone(),
        title: snapshot_title,
        manual_title: snapshot_manual_title,
        cwd: state.cwd.clone(),
        worktree_path: state.worktree_path.clone(),
        model_state,
        permission_mode: *state.gate.permission_mode.read(),
        behavior: *state.behavior.read(),
        behavior_availability,
        agent_name: state.active_agent.read().selector_identity(),
        context: read_context_info(&state.session),
        usage,
        history,
        safe_points,
        goal: live_goal,
        task_board_rev,
        todos,
        active_headline,
        draft_queue: state.draft_queue.read().snapshot().items,
        scheduled_tasks: state
            .gate
            .scheduled_tasks
            .read()
            .values()
            .cloned()
            .collect(),
        background_tasks: state
            .gate
            .background_tasks
            .read()
            .values()
            .cloned()
            .collect(),
        subagents,
        available_tools,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_queue_preserves_image_attachments_roundtrip() {
        let parts = vec![
            ContentPart::text("inspect this screenshot"),
            ContentPart::image("image/png", "iVBORw0KGgoAAAANSUhEUg=="),
        ];
        let attachments = content_parts_to_draft_attachments(&parts);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].media_type, "image/png");

        let mut queue = DraftQueue::new();
        let item = queue.enqueue("inspect this screenshot".to_owned(), attachments);
        let restored = draft_item_to_content_parts(&item);
        assert_eq!(restored.len(), 2);
        assert!(matches!(
            &restored[0],
            ContentPart::Text { text } if text == "inspect this screenshot"
        ));
        assert!(matches!(
            &restored[1],
            ContentPart::Image { media_type, data }
                if media_type == "image/png" && data == "iVBORw0KGgoAAAANSUhEUg=="
        ));

        // Image-only submission must not emit an extraneous empty text part.
        let img_only = vec![ContentPart::image("image/webp", "UklGRg==")];
        let img_item = queue.enqueue(String::new(), content_parts_to_draft_attachments(&img_only));
        let restored_img = draft_item_to_content_parts(&img_item);
        assert_eq!(restored_img.len(), 1);
        assert!(matches!(
            &restored_img[0],
            ContentPart::Image { media_type, data }
                if media_type == "image/webp" && data == "UklGRg=="
        ));
    }

    #[tokio::test]
    async fn persistent_session_overrides_core_tools_and_limits_survive_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        // Configure one dummy model and one disk-disabled MCP server in config.toml.
        let cfg_toml = r#"
[provider.test]
protocol = "openai"
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000

[mcp_servers.offline_srv]
enabled = false
command = "nonexistent-mcp-binary-for-test"
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();

        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, None);
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // 1. Enable disk-disabled MCP server at Session scope -> persists in Solaris journal,
        //    never mutates config.toml.
        let mcp_resp = ctrl
            .set_mcp_server_enabled_for(
                Some(&sid),
                "offline_srv",
                true,
                OverrideScopeKind::Session,
            )
            .await
            .unwrap();
        let srv = mcp_resp
            .servers
            .iter()
            .find(|s| s.name == "offline_srv")
            .expect("offline_srv must be listed");
        assert!(srv.enabled);
        assert_eq!(srv.provenance, crate::EffectiveProvenance::SessionOverride);
        assert!(
            std::fs::read_to_string(grow_home.join("config.toml"))
                .unwrap()
                .contains("enabled = false"),
            "Session scope must not mutate config.toml"
        );

        // 2. Disable built-in core tool `bash` at Session scope; reserved tool must be rejected.
        ctrl.set_tool_override_for(Some(&sid), "bash", TriStateOverride::Disabled)
            .await
            .unwrap();
        assert!(
            ctrl.set_tool_override_for(Some(&sid), "task_board", TriStateOverride::Disabled)
                .await
                .is_err(),
            "Solaris reserved tools must not be overridable"
        );

        // 3. Apply durable positive-integer session limits (`>= 1`).
        let updated_limits = ctrl
            .update_session_limits_for(
                Some(&sid),
                crate::SessionLimitsPatch::parse_kv_args("max_turn_steps=55 max_session_tokens=300000")
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(updated_limits.get("maxTurnSteps"), Some(&55));
        assert_eq!(updated_limits.get("maxSessionTokens"), Some(&300_000));

        // 4. Close and reopen the session -> overrides & limits must survive!
        ctrl.close_session(&sid, "test-reopen").await;
        let _reopened = ctrl.load_session(&sid).await.unwrap();

        let ov = ctrl.session_overrides_for(Some(&sid)).await.unwrap();
        assert_eq!(
            ov.session.tool_groups.get(&mcp_tool_group_id("offline_srv")),
            Some(&ToolOverrideState::Enabled)
        );
        assert_eq!(
            ov.session.tools.get("bash"),
            Some(&ToolOverrideState::Disabled)
        );

        let reopened_mcp = ctrl.list_mcp_servers_info_for(Some(&sid)).await;
        let reopened_srv = reopened_mcp
            .servers
            .iter()
            .find(|s| s.name == "offline_srv")
            .unwrap();
        assert!(
            reopened_srv.enabled,
            "rehydrated session-enabled MCP server must remain enabled after reopen"
        );
        assert_eq!(
            reopened_srv.provenance,
            crate::EffectiveProvenance::SessionOverride
        );

        let reopened_limits = ctrl.session_limits_for(Some(&sid)).await.unwrap();
        assert_eq!(reopened_limits.get("maxTurnSteps"), Some(&55));
        assert_eq!(reopened_limits.get("maxSessionTokens"), Some(&300_000));

        ctrl.shutdown().await;
    }

    struct ScriptedProtocol {
        replies: parking_lot::Mutex<std::collections::VecDeque<solaris_agent::Result<Value>>>,
        probe_calls: std::sync::atomic::AtomicUsize,
    }

    impl ScriptedProtocol {
        fn new(replies: Vec<solaris_agent::Result<Value>>) -> Arc<Self> {
            Arc::new(Self {
                replies: parking_lot::Mutex::new(replies.into()),
                probe_calls: std::sync::atomic::AtomicUsize::new(0),
            })
        }
    }

    #[async_trait::async_trait]
    impl Protocol for ScriptedProtocol {
        async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let last_msg = request
                .pointer("/payload/messages")
                .and_then(Value::as_array)
                .and_then(|msgs| msgs.last())
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"Scripted session title"}"#;
                let events = vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": { "input": 0, "output": 0 }
                    })),
                ];
                return Ok(Box::pin(futures::stream::iter(events)));
            }
            if last_msg.is_some_and(|s| s.contains("Write ONE sentence recap body")) {
                let text = "We completed the scripted test turns.";
                let events = vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": { "input": 0, "output": 0 }
                    })),
                ];
                return Ok(Box::pin(futures::stream::iter(events)));
            }
            let is_probe = last_msg.is_some_and(|s| s.contains("Goal completion auditor"));
            if is_probe {
                self.probe_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let mut next = self
                .replies
                .lock()
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(json!({
                        "text": "done",
                        "stop": "stop",
                        "usage": { "input": 10, "output": 5 }
                    }))
                })?;
            if next.get("type").is_none() {
                next["type"] = json!("result");
            }
            let text = next["text"].as_str().unwrap_or("").to_owned();
            let mut events = Vec::new();
            if !text.is_empty() {
                events.push(Ok(json!({"type": "delta", "kind": "text", "text": text})));
            }
            events.push(Ok(next));
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    #[tokio::test]
    async fn goal_settle_enforces_real_budget_stalls_bounce_cap_and_fail_open_critic() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000

[goal]
verify_completion = true
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        assert!(cfg.goal_verify_completion);

        // Scenario A: Real token budget enforcement inside `build_root_goal_settle_policy`.
        // Model consumes 600 input + 400 output = 1000 tokens (>= 500 budget) on turn 1 ->
        // settle policy reads real `session.usage()` and pauses the Goal immediately!
        let proto_budget = ScriptedProtocol::new(vec![Ok(json!({
            "text": "working on step 1",
            "stop": "stop",
            "usage": { "input": 600, "output": 400 }
        }))]);
        let ctrl_budget = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg.clone(),
            Some(proto_budget),
        );
        let snap_b = ctrl_budget
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_b = snap_b.session_id.clone();
        ctrl_budget
            .set_goal_for(Some(&sid_b), Some(GoalState::new("Ship A", Some(500))))
            .await
            .unwrap();
        ctrl_budget
            .submit_prompt_for(Some(&sid_b), vec![ContentPart::text("start")], false)
            .await
            .unwrap();
        let paused_ok = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
                if st
                    .goal
                    .read()
                    .as_ref()
                    .is_some_and(|g| g.status == GoalStatus::Paused)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        if paused_ok.is_err() {
            let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
            panic!(
                "real token usage must pause Goal inside settle policy: goal={:?} usage={:?} turns={:?}",
                st.goal.read().clone(),
                st.session.usage(None, None),
                st.session.turns(Some("main")),
            );
        }
        {
            let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
            let g = st.goal.read().clone().unwrap();
            assert_eq!(g.status, GoalStatus::Paused);
            assert_eq!(g.continuation_turns_used, 0);
        }
        ctrl_budget.shutdown().await;

        // Scenario B: Consecutive prose-only stalls (no tool calls) trigger `GoalStatus::Blocked`
        // AND bounce cap never double-counts `continuation_turns_used`.
        let proto_stall = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "prose 1", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "prose 2", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "prose 3", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "prose 4", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        ]);
        let ctrl_stall = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg.clone(),
            Some(proto_stall),
        );
        let snap_s = ctrl_stall
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_s = snap_s.session_id.clone();
        ctrl_stall
            .set_goal_for(Some(&sid_s), Some(GoalState::new("Ship B", None)))
            .await
            .unwrap();
        ctrl_stall
            .submit_prompt_for(Some(&sid_s), vec![ContentPart::text("start")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl_stall.session_state(Some(&sid_s)).await.unwrap();
                if st
                    .goal
                    .read()
                    .as_ref()
                    .is_some_and(|g| g.status == GoalStatus::Blocked)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("3 prose-only turns without tool activity must block Goal");
        {
            let st = ctrl_stall.session_state(Some(&sid_s)).await.unwrap();
            let g = st.goal.read().clone().unwrap();
            assert_eq!(g.status, GoalStatus::Blocked);
            assert_eq!(g.consecutive_stalls, crate::goal::DEFAULT_MAX_CONSECUTIVE_STALLS);
            // Only 2 bounces actually continued before stall #3 blocked (no double-count!).
            assert_eq!(g.continuation_turns_used, 2);
        }
        ctrl_stall.shutdown().await;

        // Scenario C: Optional Goal completion critic (`verify_completion = true`) bounces ONCE
        // when `verified: false`, and fails open cleanly on probe error.
        let proto_critic = ScriptedProtocol::new(vec![
            // Turn 1 reply (goal already marked Completed before settle):
            Ok(json!({ "text": "All done!", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            // Critic probe #1 returns verified=false -> reopens Goal to Active and bounces!
            Ok(json!({
                "text": "{\"verified\": false, \"missing_evidence\": \"cargo test output missing\"}",
                "stop": "stop",
                "usage": { "input": 10, "output": 10 }
            })),
            // Bounce reply after critic feedback (model responds and budget/stall stops it):
            Ok(json!({ "text": "Ran cargo test: all green.", "stop": "stop", "usage": { "input": 500, "output": 500 } })),
        ]);
        let proto_critic_ref = Arc::clone(&proto_critic);
        let ctrl_critic = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg.clone(),
            Some(proto_critic),
        );
        let snap_c = ctrl_critic
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_c = snap_c.session_id.clone();
        // Activate `goal` settle preset first, then mark Goal Completed to test critic audit.
        ctrl_critic
            .set_goal_for(Some(&sid_c), Some(GoalState::new("Ship C", Some(600))))
            .await
            .unwrap();
        {
            let st = ctrl_critic.session_state(Some(&sid_c)).await.unwrap();
            st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
        }
        ctrl_critic
            .submit_prompt_for(Some(&sid_c), vec![ContentPart::text("verify")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if proto_critic_ref
                    .probe_calls
                    .load(std::sync::atomic::Ordering::SeqCst)
                    >= 1
                {
                    let st = ctrl_critic.session_state(Some(&sid_c)).await.unwrap();
                    if st
                        .goal
                        .read()
                        .as_ref()
                        .is_some_and(|g| g.status != GoalStatus::Completed)
                    {
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("critic probe must fire once and reopen Completed Goal");
        assert_eq!(
            proto_critic_ref
                .probe_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "critic must probe at most once per turn (single-bounce)"
        );
        ctrl_critic.shutdown().await;

        // Scenario D: Critic probe transport error MUST fail open to Settle (keeping Completed).
        let proto_failopen = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "Finished!", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Err(solaris_agent::Error::new("provider-unavailable", 503)),
        ]);
        let proto_failopen_ref = Arc::clone(&proto_failopen);
        let ctrl_fo = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg,
            Some(proto_failopen),
        );
        let snap_fo = ctrl_fo
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_fo = snap_fo.session_id.clone();
        ctrl_fo
            .set_goal_for(Some(&sid_fo), Some(GoalState::new("Ship D", None)))
            .await
            .unwrap();
        {
            let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
            st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
        }
        ctrl_fo
            .submit_prompt_for(Some(&sid_fo), vec![ContentPart::text("finish")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
                if proto_failopen_ref
                    .probe_calls
                    .load(std::sync::atomic::Ordering::SeqCst)
                    >= 1
                    && !is_root_conversation_active(&st.session)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("critic error must fail open and settle turn cleanly");
        {
            let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
            assert_eq!(
                st.goal.read().as_ref().map(|g| g.status),
                Some(GoalStatus::Completed),
                "fail-open critic must preserve Completed status without failing turn"
            );
        }
        ctrl_fo.shutdown().await;
    }

    #[tokio::test]
    async fn session_title_emits_fallback_and_async_llm_update_and_recap_gates_prevent_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

        let proto = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "Reply 1", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Reply 2", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Reply 3", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        ]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let mut rx = ctrl.subscribe();

        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // Empty session cannot recap (manual or auto).
        assert_eq!(ctrl.session_recap_with_options(Some(&sid), false).await.unwrap(), None);
        assert_eq!(ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(), None);

        // Turn 1: emits fallback title immediately and refines to LLM title asynchronously.
        ctrl.submit_prompt_for(
            Some(&sid),
            vec![ContentPart::text("Fix dashboard shortcut and terminal title")],
            false,
        )
        .await
        .unwrap();

        let mut titles: Vec<(String, bool)> = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while titles.len() < 2 {
                if let Ok(env) = rx.recv().await
                    && let RuntimeEvent::SessionTitleUpdated {
                        title, is_manual, ..
                    } = env.event
                {
                    titles.push((title, is_manual));
                }
            }
        })
        .await
        .expect("must emit both fallback and async LLM SessionTitleUpdated events");
        assert_eq!(
            titles[0],
            ("Fix dashboard shortcut and terminal title".to_owned(), false)
        );
        assert_eq!(titles[1], ("Scripted session title".to_owned(), false));

        // Wait for turn 1 to settle.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl.session_state(Some(&sid)).await.unwrap();
                if !is_root_conversation_active(&st.session)
                    && st.recap_gate.last_turn_completed_at_ms() > 0
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        // Manual rename emits is_manual = true.
        ctrl.rename_session(&sid, "Custom manual title").await.unwrap();
        let mut manual_seen = false;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !manual_seen {
                if let Ok(env) = rx.recv().await
                    && let RuntimeEvent::SessionTitleUpdated {
                        title, is_manual, ..
                    } = env.event
                    && is_manual
                {
                    assert_eq!(title, "Custom manual title");
                    manual_seen = true;
                }
            }
        })
        .await
        .expect("rename_session must emit SessionTitleUpdated { is_manual: true }");

        // Turn 1 only (< 3 turns): auto recap must be suppressed even if aged past 3 min.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            st.recap_gate
                .record_main_turn_completed(chrono::Utc::now().timestamp_millis() - RECAP_MIN_IDLE_MS - 5_000);
        }
        assert_eq!(
            ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(),
            None,
            "auto recap must require >= 3 main turns"
        );

        // Complete turns 2 and 3.
        for msg in ["second turn", "third turn"] {
            ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text(msg)], false)
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let st = ctrl.session_state(Some(&sid)).await.unwrap();
                    if !is_root_conversation_active(&st.session) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        }

        // Just completed (< 3 min idle): auto recap still gated off.
        assert_eq!(
            ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(),
            None,
            "auto recap must require >= 3 min idle"
        );

        // Age last turn past 3 min: first auto recap succeeds; second auto recap on same turn is suppressed!
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            st.recap_gate
                .record_main_turn_completed(chrono::Utc::now().timestamp_millis() - RECAP_MIN_IDLE_MS - 5_000);
        }
        let first_auto = ctrl.session_recap_with_options(Some(&sid), true).await.unwrap();
        assert_eq!(
            first_auto.as_deref(),
            Some("We completed the scripted test turns.")
        );
        let second_auto = ctrl.session_recap_with_options(Some(&sid), true).await.unwrap();
        assert_eq!(
            second_auto, None,
            "auto recap must NEVER fire twice without a new main turn"
        );

        // Manual /recap still works on the same turn.
        let manual = ctrl.session_recap_with_options(Some(&sid), false).await.unwrap();
        assert_eq!(
            manual.as_deref(),
            Some("We completed the scripted test turns.")
        );

        ctrl.shutdown().await;
    }

    struct GatedProtocol {
        gate_first: std::sync::atomic::AtomicBool,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        seen_models: Arc<parking_lot::Mutex<Vec<String>>>,
        seen_instructions: Arc<parking_lot::Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Protocol for GatedProtocol {
        async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let last_msg = request
                .pointer("/payload/messages")
                .and_then(Value::as_array)
                .and_then(|msgs| msgs.last())
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"Gated test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": text,
                    "stop": "stop",
                    "usage": { "input": 0, "output": 0 }
                }))])));
            }
            let model = request
                .pointer("/model/id")
                .or_else(|| request.pointer("/payload/model"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let sys = request
                .pointer("/payload/instructions")
                .or_else(|| request.pointer("/payload/system"))
                .or_else(|| {
                    request
                        .pointer("/payload/messages")
                        .and_then(Value::as_array)
                        .and_then(|msgs| {
                            msgs.iter()
                                .find(|m| m["role"].as_str() == Some("system"))
                                .and_then(|m| m.get("content"))
                        })
                })
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.seen_models.lock().push(model);
            self.seen_instructions.lock().push(sys);

            if self
                .gate_first
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                self.entered.notify_waiters();
                self.release.notified().await;
            }
            let events = vec![
                Ok(json!({"type": "delta", "kind": "text", "text": "ok"})),
                Ok(json!({
                    "type": "result",
                    "text": "ok",
                    "stop": "stop",
                    "usage": { "input": 10, "output": 5 }
                })),
            ];
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    #[tokio::test]
    async fn midturn_controls_coalesce_without_phantom_turns_survive_cancel_and_enforce_watermarks() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(ws.join(".grow/agents")).unwrap();
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::write(
            ws.join(".grow/agents/reviewer.md"),
            "---\nname: reviewer\ndescription: Reviewer\ncapabilityMode: read-only\n---\nREVIEWER_MARKER\n",
        )
        .unwrap();

        let cfg_toml = r#"
[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
reasoning_efforts = ["low", "high"]

[provider.test.models.pro]
display_name = "Pro"
context_window = 64000
reasoning_efforts = ["low", "high"]
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

        // --- Case 1: Mid-turn dual agent + model switch produces ZERO phantom turns ---
        let entered1 = Arc::new(tokio::sync::Notify::new());
        let release1 = Arc::new(tokio::sync::Notify::new());
        let seen_models1 = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let seen_ins1 = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let proto1 = Arc::new(GatedProtocol {
            gate_first: std::sync::atomic::AtomicBool::new(true),
            entered: Arc::clone(&entered1),
            release: Arc::clone(&release1),
            seen_models: Arc::clone(&seen_models1),
            seen_instructions: Arc::clone(&seen_ins1),
        });
        let ctrl1 = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg.clone(), Some(proto1));
        let snap1 = ctrl1
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid1 = snap1.session_id.clone();

        ctrl1
            .submit_prompt_for(Some(&sid1), vec![ContentPart::text("turn 1")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), entered1.notified())
            .await
            .expect("turn 1 must enter protocol stream");

        // Stage BOTH /agent reviewer AND /model test/pro high while turn 1 is active!
        assert_eq!(
            ctrl1
                .switch_agent_with_watermark(
                    Some(&sid1),
                    "reviewer",
                    Some(ControlWatermark::new(0, 1, 0)),
                )
                .await
                .unwrap()
                .1,
            ControlApplyOutcome::AppliedOrStaged
        );
        assert_eq!(
            ctrl1
                .switch_model_with_watermark(
                    Some(&sid1),
                    "test/pro",
                    Some(ReasoningEffort::High),
                    Some(ControlWatermark::new(0, 2, 0)),
                )
                .await
                .unwrap(),
            ControlApplyOutcome::AppliedOrStaged
        );
        // Out-of-order stale watermark (seq 1 < seq 2) must be rejected as Superseded!
        assert_eq!(
            ctrl1
                .switch_model_with_watermark(
                    Some(&sid1),
                    "test/flash",
                    Some(ReasoningEffort::Low),
                    Some(ControlWatermark::new(0, 1, 0)),
                )
                .await
                .unwrap(),
            ControlApplyOutcome::Superseded
        );
        // While active, committed meta must NOT have prematurely mutated!
        {
            let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
            assert_eq!(st.current_model.read().as_str(), "test/flash");
            assert_eq!(st.active_agent.read().name, "grow");
        }

        // Release turn 1 -> idle flush commits BOTH atomically without spawning any phantom turn!
        release1.notify_waiters();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
                if !is_root_conversation_active(&st.session)
                    && st.current_model.read().as_str() == "test/pro"
                    && st.active_agent.read().name == "reviewer"
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("idle flush must commit both staged model and agent");

        // Give any accidental phantom turn 150ms to surface, then assert strictly 1 turn!
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        {
            let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
            let turns = st.session.turns(Some("main")).unwrap();
            assert_eq!(turns.len(), 1, "binding-only mid-turn switches must NOT spawn phantom turns");
            assert_eq!(seen_models1.lock().as_slice(), &["flash"]);
        }

        // Turn 2 must execute on `pro` with `REVIEWER_MARKER`!
        ctrl1
            .submit_prompt_for(Some(&sid1), vec![ContentPart::text("turn 2")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if seen_models1.lock().len() >= 2 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(seen_models1.lock().as_slice(), &["flash", "pro"]);
        assert!(seen_ins1.lock()[1].contains("REVIEWER_MARKER"));
        ctrl1.shutdown().await;

        // --- Case 2: Mid-turn model switch survives Esc cancel & staged Orchestrator blocks /agent ---
        let entered2 = Arc::new(tokio::sync::Notify::new());
        let release2 = Arc::new(tokio::sync::Notify::new());
        let seen_models2 = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let seen_ins2 = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let proto2 = Arc::new(GatedProtocol {
            gate_first: std::sync::atomic::AtomicBool::new(true),
            entered: Arc::clone(&entered2),
            release: Arc::clone(&release2),
            seen_models: Arc::clone(&seen_models2),
            seen_instructions: Arc::clone(&seen_ins2),
        });
        let ctrl2 = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto2));
        let snap2 = ctrl2
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid2 = snap2.session_id.clone();

        ctrl2
            .submit_prompt_for(Some(&sid2), vec![ContentPart::text("turn to cancel")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), entered2.notified())
            .await
            .unwrap();

        // Stage model switch + Orchestrator behavior while active!
        ctrl2
            .switch_model_for(Some(&sid2), "test/pro", Some(ReasoningEffort::High))
            .await
            .unwrap();
        ctrl2
            .switch_behavior_for(Some(&sid2), BehaviorId::Orchestrator)
            .await
            .unwrap();
        // Concurrent /agent switch must fail immediately because Orchestrator is staged!
        assert!(
            ctrl2.switch_agent_for(Some(&sid2), "reviewer").await.is_err(),
            "staged Orchestrator must reject foreground /agent switch"
        );

        // Cancel the running turn (Esc) — staged model & behavior MUST survive!
        ctrl2.cancel_turn_for(Some(&sid2), true).await.unwrap();
        release2.notify_waiters();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl2.session_state(Some(&sid2)).await.unwrap();
                if !is_root_conversation_active(&st.session)
                    && st.current_model.read().as_str() == "test/pro"
                    && *st.behavior.read() == BehaviorId::Orchestrator
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("staged model and behavior must commit cleanly after turn cancel");

        // Next turn MUST actually run on `pro` (not stale `flash`)!
        ctrl2
            .submit_prompt_for(Some(&sid2), vec![ContentPart::text("after cancel")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if seen_models2.lock().len() >= 2 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(seen_models2.lock().as_slice(), &["flash", "pro"]);
        ctrl2.shutdown().await;
    }

    #[tokio::test]
    async fn permission_downgrade_clears_session_edits_and_subagent_profiles_enforce_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[models]
default = "test/flash"

[ui]
permission_mode = "always-approve"

[subagents]
permission_mode = "ask"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        assert_eq!(cfg.permission_mode, PermissionMode::AlwaysApprove);
        assert_eq!(cfg.subagent_permission_mode, Some(PermissionMode::Ask));

        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                cli_disallowed_tools: Some(vec!["run_terminal_command".to_owned()]),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // 1. Permission downgrade to Ask clears `allow_all_edits_in_session`.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            *st.gate.allow_all_edits_in_session.write() = true;
        }
        ctrl.set_permission_mode_for(Some(&sid), PermissionMode::Ask)
            .await
            .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            assert!(!*st.gate.allow_all_edits_in_session.read());
            assert_eq!(*st.gate.permission_mode.read(), PermissionMode::Ask);
            assert_eq!(
                *st.gate.subagent_permission_mode.read(),
                Some(PermissionMode::Ask)
            );
        }

        // 2. Subagent profiles strip ROOT_ONLY_CONTROL_TOOLS, honor CLI `--disallowed-tools`,
        //    and keep `explore` read-only without dynamic `mcp:*` or inherited skills.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let profiles = build_runtime_profiles(
                "grow",
                st.primary_presets.read().clone(),
                &st.subagent_entries.read(),
                "test/flash",
                &ctrl.config_snapshot(),
                &st.live_models.read(),
                &st.all_tool_names,
                &st.read_only_tool_names,
                &st.serial_tool_names,
                st.cli_tools.as_deref(),
                st.cli_disallowed_tools.as_deref(),
                None,
                Some(solaris_agent::KnowledgeOptions {
                    static_text: None,
                    default_skills: Vec::new(),
                    allowed_skills: vec!["*".to_owned()],
                    disclosure: solaris_agent::SkillDisclosureMode::Auto,
                    catalog_budget_tokens: Some(4096),
                }),
                None,
                Arc::clone(&st.hooks),
                Arc::clone(&st.draft_queue),
                Arc::clone(&st.goal),
                Arc::clone(&st.meta),
                Arc::clone(&st.gate),
                ctrl.event_tx.scoped(&sid),
            )
            .unwrap();

            let root_prof = profiles
                .iter()
                .find(|p| p.id == DEFAULT_ROOT_PROFILE_ID)
                .expect("grow root profile");
            assert!(
                root_prof
                    .context
                    .as_ref()
                    .and_then(|c| c.compaction.as_ref())
                    .is_some(),
                "root profile must enable Solaris automatic compaction"
            );
            assert_eq!(
                root_prof.limits.model_retry,
                Some(ctrl.config_snapshot().model_retry.to_solaris_options()),
                "root profile must configure resilient Solaris ModelRetryOptions"
            );
            assert_eq!(
                root_prof.limits.stream_idle_timeout_ms,
                ctrl.config_snapshot().stream_idle_timeout_ms,
                "root profile must configure stream_idle_timeout_ms"
            );
            let coder = profiles.iter().find(|p| p.id == "coder").expect("coder profile");
            assert_eq!(
                coder.limits.model_retry,
                Some(ctrl.config_snapshot().model_retry.to_solaris_options()),
                "subagent profile must inherit resilient Solaris ModelRetryOptions"
            );
            assert_eq!(
                coder.limits.stream_idle_timeout_ms,
                ctrl.config_snapshot().stream_idle_timeout_ms,
                "subagent profile must inherit stream_idle_timeout_ms"
            );
            assert!(
                coder
                    .context
                    .as_ref()
                    .and_then(|c| c.compaction.as_ref())
                    .is_some(),
                "subagent profiles must enable Solaris automatic compaction"
            );
            assert!(
                root_prof
                    .context
                    .as_ref()
                    .and_then(|c| c.compaction.as_ref())
                    .is_some_and(|c| c.tools_mode.is_none()),
                "compaction must leave tools_mode unset so Solaris inherits main tools for prompt cache"
            );
            for forbidden in ROOT_ONLY_CONTROL_TOOLS {
                assert!(
                    !coder.tools.iter().any(|t| t == forbidden),
                    "coder must NOT mount root-only tool '{forbidden}'"
                );
            }
            assert!(
                !coder.tools.iter().any(|t| t == "run_terminal_command"),
                "CLI --disallowed-tools must filter child profiles too"
            );

            let explore = profiles.iter().find(|p| p.id == "explore").expect("explore profile");
            assert!(
                explore.tool_pool.is_none(),
                "read-only explore profile must NOT mount dynamic mcp:*"
            );
            assert!(
                explore.knowledge.is_none(),
                "explore profile with inheritSkills=false must NOT receive skills knowledge"
            );
        }

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn goal_reads_follow_session_state_for_existing_and_new_children() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let cfg = RuntimeConfig::from_toml(
            toml::from_str(
                r#"
[provider.test]
api_backend = "chat_completions"
[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
[provider.test.models.flash]
display_name = "Flash"
"#,
            )
            .unwrap(),
            Some(ws.path()),
        )
        .unwrap();
        let ctrl = RuntimeController::new(
            ws.path().to_owned(),
            Some(home.path().to_owned()),
            cfg,
            Some(ScriptedProtocol::new(vec![])),
        );
        let snap = ctrl.new_session(NewSessionParams::default()).await.unwrap();
        assert!(!snap.available_tools.iter().any(|t| t == "get_goal"));
        let sid = snap.session_id;
        let offers = |child: &solaris_agent::ConversationHandle, name: &str| {
            child.list_tools(None).unwrap().iter().any(|tool| {
                tool.name == name
                    && matches!(tool.status, ToolStatus::Active | ToolStatus::Deferred)
            })
        };
        let explore = || {
            let mut opts = solaris_agent::CreateConversationOptions::new("explore");
            opts.parent_id = Some("main".to_owned());
            opts
        };
        {
            let st = ctrl.require_active().await.unwrap();
            let children = st.session.conversations();
            let child = children.create(explore()).await.unwrap();
            assert!(!offers(&child, "get_goal"));
            ctrl.set_tool_override_for(None, "get_goal", TriStateOverride::Enabled)
                .await
                .unwrap();
            assert!(!offers(&child, "get_goal"));
            let mut goal = GoalState::new("Review the change", None);
            goal.status = GoalStatus::Paused;
            ctrl.set_goal(Some(goal)).await.unwrap();
            assert!(offers(&child, "get_goal"));
            assert!(!offers(&child, "create_goal"));
            assert!(!offers(&child, "update_goal"));
            let second = children.create(explore()).await.unwrap();
            assert!(offers(&second, "get_goal"));
        }
        ctrl.close_session(&sid, "test").await;
        let restored = ctrl.load_session(&sid).await.unwrap();
        assert!(restored.available_tools.iter().any(|t| t == "get_goal"));
        {
            let st = ctrl.require_active().await.unwrap();
            let child = st.session.conversations().create(explore()).await.unwrap();
            ctrl.set_goal(None).await.unwrap();
            assert!(!offers(&child, "get_goal"));
        }
        ctrl.close_session(&sid, "test").await;
        let restored = ctrl.load_session(&sid).await.unwrap();
        assert!(!restored.available_tools.iter().any(|t| t == "get_goal"));
        {
            let st = ctrl.require_active().await.unwrap();
            let child = st.session.conversations().create(explore()).await.unwrap();
            ctrl.set_tool_override_for(None, "get_goal", TriStateOverride::Disabled)
                .await
                .unwrap();
            ctrl.set_goal(Some(GoalState::new("New goal", None)))
                .await
                .unwrap();
            assert!(!offers(&child, "get_goal"));
        }
        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn behavior_guards_goal_pause_and_wakeup() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();
        let init_avail = snap
            .behavior_availability
            .expect("initial snapshot must include versioned behavior availability");
        assert!(init_avail.revision >= 1);

        // 1. Switching to Goal and back to Normal pauses an Active Goal.
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Goal)
            .await
            .unwrap();

        // 2. Switching away from Goal automatically pauses an Active Goal.
        ctrl.set_goal_for(Some(&sid), Some(GoalState::new("Ship feature A", None)))
            .await
            .unwrap();
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Normal)
            .await
            .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let g = st.goal.read().clone().expect("goal should remain persisted");
            assert_eq!(g.status, GoalStatus::Paused);
            assert_eq!(g.summary.as_deref(), Some("Paused on behavior switch"));
            assert_eq!(
                st.meta.read().goal_state.as_ref().map(|m| m.status),
                Some(GoalStatus::Paused)
            );
        }

        // 3. Idle `/goal set` switches to Goal and immediately wakes `main`.
        let set_msg = ctrl
            .execute_goal_slash_for(Some(&sid), "set Verify tests pass")
            .await
            .unwrap();
        assert!(set_msg.contains("Verify tests pass"));
        let mut seen_events = Vec::new();
        let waited = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                match rx.recv().await {
                    Ok(env) => {
                        let matched = matches!(
                            env.event,
                            RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                                if conversation_id == "main"
                        );
                        seen_events.push(format!("{:?}", env.event));
                        if matched {
                            break;
                        }
                    }
                    Err(err) => {
                        seen_events.push(format!("ERR({err:?})"));
                        break;
                    }
                }
            }
        })
        .await;
        if waited.is_err() {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            panic!(
                "idle /goal set must wake main and run a turn; turns={:?} events={:?}",
                st.session.turns(Some("main")),
                seen_events
            );
        }
        // Pause so idle continuation does not spin further.
        let _ = ctrl.execute_goal_slash_for(Some(&sid), "pause").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            while is_root_conversation_active(&st.session) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        // 4. Idle `/goal resume` switches back to Goal and immediately wakes `main`.
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Normal)
            .await
            .unwrap();
        let _ = ctrl.execute_goal_slash_for(Some(&sid), "resume").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(env) = rx.recv().await
                    && matches!(
                        env.event,
                        RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                            if conversation_id == "main"
                    )
                {
                    break;
                }
            }
        })
        .await
        .expect("idle /goal resume must wake main and run a turn");
        let _ = ctrl.execute_goal_slash_for(Some(&sid), "clear").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            while is_root_conversation_active(&st.session) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn query_prompt_status_for_reports_live_running_and_terminal_states() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        std::fs::write(
            grow_home.join("config.toml"),
            r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        assert!(cfg.validate_llm_configuration().is_ok());

        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // Fresh idle session with no turns reports Absent.
        assert_eq!(
            ctrl.query_prompt_status_for(Some(&sid), None).await,
            Some(PromptStatusSnapshot::Absent)
        );
        // Unknown session returns None.
        assert_eq!(
            ctrl.query_prompt_status_for(Some("missing-session"), None)
                .await,
            None
        );

        // After a completed turn, query_prompt_status_for reports Terminal("end_turn").
        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("hello")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(PromptStatusSnapshot::Terminal { stop_reason, .. }) =
                    ctrl.query_prompt_status_for(Some(&sid), None).await
                {
                    assert_eq!(stop_reason, "end_turn");
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("query_prompt_status_for must converge to Terminal(end_turn)");

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn rewind_session_rewinds_conversation_timeline_and_preserves_workspace_files() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.txt"), "v0\n").unwrap();

        std::fs::write(
            grow_home.join("config.toml"),
            r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let snap0 = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap0.session_id.clone();
        let start_point = snap0.safe_points[0].point_id.clone();

        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("turn one")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(PromptStatusSnapshot::Terminal { .. }) =
                    ctrl.query_prompt_status_for(Some(&sid), None).await
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        std::fs::write(ws.join("note.txt"), "v1\n").unwrap();

        let snap_conv = ctrl
            .rewind_session_for(Some(&sid), &start_point)
            .await
            .unwrap();
        assert_eq!(snap_conv.history.total_turns, 0);
        assert_eq!(std::fs::read_to_string(ws.join("note.txt")).unwrap(), "v1\n");
        assert!(!grow_home.join("state/checkpoints").exists());

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn rewind_conversation_clamps_goal_baseline_usage_for_post_rewind_accounting() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            grow_home.join("config.toml"),
            r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let snap0 = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap0.session_id.clone();
        let start_point = snap0.safe_points[0].point_id.clone();

        // Turn 1 consumes 15 tokens (10 input + 5 output).
        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("pre-goal turn")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(PromptStatusSnapshot::Terminal { .. }) =
                    ctrl.query_prompt_status_for(Some(&sid), None).await
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        let baseline = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            read_goal_usage_totals(&st.session)
        };
        assert_eq!(baseline.total_tokens, 15);

        // Seed a Goal carrying an inflated baseline (e.g. from a forked/imported branch or stale snapshot > current ledger)
        // and verify `rewind_session_for` clamps baseline down to current session totals so post-rewind turns count immediately.
        let inflated_baseline = GoalUsageTotals {
            total_tokens: 500,
            input_unclassified_tokens: 400,
            output_tokens: 100,
            ..Default::default()
        };
        let mut goal = GoalState::new_with_baseline_usage(
            "Track tokens across rewind",
            None,
            inflated_baseline,
        );
        goal.status = GoalStatus::Paused;
        ctrl.set_goal_for(Some(&sid), Some(goal)).await.unwrap();

        let rewound_snap = ctrl
            .rewind_session_for(Some(&sid), &start_point)
            .await
            .unwrap();
        let rewound_goal = rewound_snap.goal.expect("goal must persist across rewind");
        assert_eq!(rewound_goal.baseline_tokens, 15);
        assert_eq!(rewound_goal.baseline_usage.total_tokens, 15);
        assert_eq!(rewound_goal.usage.total_tokens, 0);

        // Post-rewind turn consumes 15 tokens (cumulative 30) and must record 15 Goal tokens immediately.
        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("post-rewind turn")], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(PromptStatusSnapshot::Terminal { .. }) =
                    ctrl.query_prompt_status_for(Some(&sid), None).await
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        let after_goal = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let totals = read_goal_usage_totals(&st.session);
            let mut g = st.goal.read().clone().unwrap();
            g.record_session_usage(&totals);
            g
        };
        assert_eq!(after_goal.usage.total_tokens, 15);

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn resume_preserves_permission_mode_edit_release_drains_and_turn_failed_pauses_goal() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow_home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap();
        let mut cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        cfg.permission_mode = PermissionMode::Ask;
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));

        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();
        assert_eq!(snap.permission_mode, PermissionMode::Ask);

        // 1. Switch to AlwaysApprove, close, and resume -> must stay AlwaysApprove (not global Ask).
        ctrl.set_permission_mode_for(Some(&sid), PermissionMode::AlwaysApprove)
            .await
            .unwrap();
        ctrl.close_session(&sid, "test_resume_perm").await;
        assert!(!ctrl.is_session_open(&sid).await);

        let reopened = ctrl.load_session(&sid).await.unwrap();
        assert_eq!(
            reopened.permission_mode,
            PermissionMode::AlwaysApprove,
            "resuming without explicit override must preserve saved meta.permission_mode"
        );
        assert!(ctrl.is_session_open(&sid).await);
        assert!(!ctrl.is_session_busy(&sid).await);

        // 2. A held draft in DraftQueue drains immediately when edit hold is released while idle.
        let draft_id = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let mut q = st.draft_queue.write();
            let item = q.enqueue("queued while finishing", vec![]);
            assert!(q.hold_for_edit(&item.id, "edit-hold-1"));
            item.id
        };
        assert!(
            ctrl.queue_release_edit_for(Some(&sid), &draft_id, "edit-hold-1")
                .await
                .unwrap()
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(PromptStatusSnapshot::Terminal { .. }) =
                    ctrl.query_prompt_status_for(Some(&sid), None).await
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            ctrl.session_state(Some(&sid))
                .await
                .unwrap()
                .draft_queue
                .read()
                .is_empty(),
            "releasing edit hold while idle must drain the queued draft"
        );

        // 3. Root `turn_failed` pauses an active Goal and durably persists meta.goal_state!
        ctrl.set_goal_for(
            Some(&sid),
            Some(GoalState::new_with_baseline("Ship Wave B", Some(500), 100)),
        )
        .await
        .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let weak = Arc::downgrade(&st);
            let fail_ev = json!({
                "type": "turn_failed",
                "conversationId": "main",
                "turnId": "t-fail-1",
                "code": "context-overflow",
                "error": { "message": "context limit exceeded" }
            });
            let mut seen_subagents = HashSet::new();
            let ctrl_weak = Arc::downgrade(&ctrl);
            project_watch_event(
                &fail_ev,
                &weak,
                &ctrl_weak,
                &st.session,
                &st.draft_queue,
                &st.goal,
                &st.gate,
                &st.recap_gate,
                &ctrl.event_tx.scoped(&sid),
                &mut seen_subagents,
            )
            .await;
            let goal_now = st.goal.read().clone().expect("goal present");
            assert_eq!(goal_now.status, GoalStatus::Paused);
            assert!(
                goal_now
                    .summary
                    .as_deref()
                    .unwrap_or_default()
                    .contains("context limit exceeded")
            );
        }
        // Close and reopen to confirm the paused GoalState persisted durably to session metadata!
        ctrl.close_session(&sid, "verify_goal_persist").await;
        let reopened_after_fail = ctrl.load_session(&sid).await.unwrap();
        let persisted_goal = reopened_after_fail
            .goal
            .expect("goal should survive close + resume");
        assert_eq!(persisted_goal.status, GoalStatus::Paused);
        assert_eq!(persisted_goal.baseline_tokens, 100);

        ctrl.shutdown().await;
    }

    #[test]
    fn subagent_description_strips_reminders_and_markdown_headings() {
        let raw = "<system-reminder>internal</system-reminder>\n## 排查 Antigravity 用量同步失败\n详细步骤说明";
        let desc = subagent_description_from_prompt(raw).expect("non-empty description");
        assert!(desc.starts_with("排查 Antigravity 用量同步失败"), "{desc}");
        assert!(!desc.contains("system-reminder"), "{desc}");
        assert!(!desc.starts_with('#'), "{desc}");
    }

    #[tokio::test]
    async fn query_prompt_status_resolves_child_conversation_and_builds_subagent_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));

        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // Create a real child conversation via Solaris ConversationsHandle::create and submit its initial prompt.
        let child_cid = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let mut opts = solaris_agent::CreateConversationOptions::new("explore");
            opts.parent_id = Some("main".to_owned());
            opts.metadata = Some(json!({
                "agentName": "explore",
                "cwd": ws.to_string_lossy(),
            }));
            let conv = st
                .session
                .conversations()
                .create(opts)
                .await
                .expect("create child conversation");
            conv.submit(
                "只读排查 Antigravity 用量同步失败原因\n请返回关键文件行号",
                None,
            )
            .await
            .expect("submit child initial prompt");
            conv.id().to_owned()
        };

        // Wait briefly for the child's scripted empty response / idle or running status, then assert
        // query_prompt_status_for resolves the child conversation ID (never `None` / Unavailable).
        let child_status = ctrl.query_prompt_status_for(Some(&child_cid), None).await;
        assert!(
            child_status.is_some(),
            "query_prompt_status_for must resolve open child conversation_id instead of returning None"
        );

        let entry = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            build_subagent_entry_by_id(&st.session, &st.gate, &child_cid, true)
                .expect("subagent entry")
        };
        assert_eq!(entry.conversation_id, child_cid);
        assert_eq!(entry.profile_id, "explore");
        assert!(
            entry
                .description
                .as_deref()
                .is_some_and(|d| d.contains("只读排查 Antigravity 用量同步失败原因")),
            "expected prompt-derived description, got {:?}",
            entry.description
        );
        assert!(
            entry
                .initial_prompt
                .as_deref()
                .is_some_and(|p| p.contains("请返回关键文件行号")),
            "expected full initial prompt, got {:?}",
            entry.initial_prompt
        );
        assert!(
            entry.model.as_deref().is_some_and(|m| !m.is_empty()),
            "expected model from activeBinding, got {:?}",
            entry.model
        );

        ctrl.shutdown().await;
    }

    #[test]
    fn transcript_preserves_failures_when_a_model_reuses_a_call_id() {
        let messages = [
            json!({"role":"assistant","toolCalls":[{"id":"1","callRef":"first"}]}),
            json!({"role":"tool","callId":"1","callRef":"first","isError":true,"content":"failed"}),
            json!({"role":"assistant","toolCalls":[{"id":"1","callRef":"second"}]}),
            json!({"role":"tool","callId":"1","callRef":"second","content":"ok"}),
        ];
        let page = convert_raw_positions_to_transcript(&messages, &[0, 2], "child", None);
        assert!(page[0].tool_calls[0].is_error);
        assert_eq!(page[0].tool_calls[0].result_text.as_deref(), Some("failed"));
        assert_eq!(page[1].tool_calls[0].result_text.as_deref(), Some("ok"));
    }

    #[test]
    fn extract_solaris_tool_io_parses_prepared_raw_arguments_and_receipt_json() {
        let observe_record = json!({
            "name": "conversation_observe",
            "rawArguments": r#"{"conversationIds":["conv_1","conv_2"],"wait":true}"#,
            "prepared": {"conversationIds": ["conv_1", "conv_2"], "wait": true},
            "receiptContent": r#"{"conversations":[{"conversationId":"conv_1","lifecycle":"idle"}]}"#,
        });
        assert_eq!(
            extract_tool_call_input(&observe_record),
            Some(json!({"conversationIds": ["conv_1", "conv_2"], "wait": true}))
        );
        assert_eq!(
            extract_tool_call_output(&observe_record),
            Some(json!({"conversations": [{"conversationId": "conv_1", "lifecycle": "idle"}]}))
        );

        let raw_only = json!({
            "name": "conversation_ask",
            "rawArguments": r#"{"targetId":"conv_1","question":"Found root cause?"}"#,
            "receiptContent": "plain text fallback",
        });
        assert_eq!(
            extract_tool_call_input(&raw_only),
            Some(json!({"targetId": "conv_1", "question": "Found root cause?"}))
        );
        assert_eq!(
            extract_tool_call_output(&raw_only),
            Some(json!("plain text fallback"))
        );

        let empty = json!({"name": "noop", "rawArguments": "", "receiptContent": ""});
        assert_eq!(extract_tool_call_input(&empty), None);
        assert_eq!(extract_tool_call_output(&empty), None);

        let tool_fact_envelope = json!({
            "callRef": "c1",
            "conversationId": "main",
            "turnId": "t1",
            "dispatchStarted": true,
            "status": "completed",
        });
        assert_eq!(extract_tool_call_output(&tool_fact_envelope), None);

        let recall_tool_slice = json!({
            "mode": "message_slice",
            "messageIndex": 14,
            "role": "tool",
            "name": "bash",
            "callId": "call_1",
            "callRef": "cr_1",
            "offset": 2048,
            "nextOffset": 6144,
            "totalBytes": 12288,
            "done": false,
            "text": "slice line",
        });
        assert_eq!(
            extract_tool_call_output(&recall_tool_slice),
            Some(recall_tool_slice.clone())
        );
        let projected_tool_slice = crate::project_recall_context(
            Some(&json!({"messageIndex": 14, "offset": 2048})),
            extract_tool_call_output(&recall_tool_slice).as_ref(),
        );
        assert_eq!(
            projected_tool_slice.completed_status,
            "2.0 KB–6.0 KB / 12.0 KB"
        );

        let recall_oversized_arg_slice = json!({
            "mode": "message_slice",
            "messageIndex": 13,
            "role": "assistant",
            "name": "edit",
            "callId": "call_edit_1",
            "callRef": "cr_edit_1",
            "oversized": true,
            "offset": 0,
            "nextOffset": 0,
            "totalBytes": 524288,
            "done": true,
            "text": "",
        });
        assert_eq!(
            extract_tool_call_output(&recall_oversized_arg_slice),
            Some(recall_oversized_arg_slice.clone())
        );
        let projected_arg_slice = crate::project_recall_context(
            Some(&json!({"messageIndex": 13, "callId": "call_edit_1"})),
            extract_tool_call_output(&recall_oversized_arg_slice).as_ref(),
        );
        assert_eq!(projected_arg_slice.completed_status, "Oversized arguments");

        let read_artifact_val = json!({
            "artifactRef": "p1.64188aa123456789",
            "text": "slice payload body",
            "nextOffset": 15432,
            "totalBytes": 26590,
            "done": false
        });
        assert_eq!(
            extract_tool_call_output(&read_artifact_val),
            Some(read_artifact_val.clone())
        );
        assert_eq!(
            extract_artifact_ref_from_value(&read_artifact_val).as_deref(),
            Some("p1.64188aa123456789")
        );
        assert_eq!(
            summarize_artifact_source_label(
                "run_terminal_command",
                Some(&json!({"command": "cargo test -p grow-runtime"}))
            ),
            "bash · cargo test -p grow-runtime"
        );
    }

    #[test]
    fn explicit_child_title_and_goal_usage_delta_behave_cleanly() {
        assert_eq!(
            extract_explicit_child_title("Title: Verify L02 static fields\nInspect fixtures...").as_deref(),
            Some("Verify L02 static fields")
        );
        assert_eq!(
            extract_explicit_child_title("标题：核对 U03 宿主证据\n请只读检查").as_deref(),
            Some("核对 U03 宿主证据")
        );
        assert_eq!(
            extract_explicit_child_title("Run cargo test --no-fail-fast across workspace"),
            None
        );
        assert_eq!(
            subagent_description_from_prompt("Title: Audit OpenSpec ledger\nDetails...").as_deref(),
            Some("Audit OpenSpec ledger")
        );

        let baseline = GoalUsageTotals {
            total_tokens: 1000,
            input_cache_hit_tokens: 400,
            input_cache_miss_tokens: 500,
            input_unclassified_tokens: 0,
            output_tokens: 100,
        };
        let mut goal = GoalState::new_with_baseline_usage("Ship v3", None, baseline);
        let current = GoalUsageTotals {
            total_tokens: 2580,
            input_cache_hit_tokens: 1400,
            input_cache_miss_tokens: 800,
            input_unclassified_tokens: 0,
            output_tokens: 380,
        };
        assert!(goal.record_session_usage(&current));
        assert_eq!(goal.usage.total_tokens, 1580);
        assert_eq!(goal.usage.input_cache_hit_tokens, 1000);
        assert_eq!(goal.usage.input_cache_miss_tokens, 300);
        assert_eq!(goal.usage.output_tokens, 280);
        assert!(!goal.created_at.is_empty());
        assert!(!goal.updated_at.is_empty());
    }

    #[tokio::test]
    async fn orchestrator_goal_set_preserves_orchestrator_behavior_and_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        let grow_home = tmp.path().join("home").join(".grow");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&grow_home).unwrap();
        let cfg_toml = r#"[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&workspace)).unwrap();
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(workspace.clone(), Some(grow_home), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(workspace),
                permission_mode: Some(PermissionMode::AlwaysApprove),
                behavior: Some(BehaviorId::Orchestrator),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id;

        ctrl.execute_goal_slash_for(Some(&sid), "set Drive OpenSpec tasks via subagents")
            .await
            .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            assert_eq!(
                *st.behavior.read(),
                BehaviorId::Orchestrator,
                "/goal set while in Orchestrator must preserve BehaviorId::Orchestrator"
            );
            assert_eq!(st.meta.read().behavior, BehaviorId::Orchestrator);
            assert_eq!(
                st.goal.read().as_ref().map(|g| g.status),
                Some(GoalStatus::Active)
            );
        }

        // Wait for turn completion and verify live UsageUpdated event emitted.
        let mut saw_usage_updated = false;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(env) = rx.recv().await {
                    if matches!(env.event, RuntimeEvent::UsageUpdated(_)) {
                        saw_usage_updated = true;
                    }
                    if matches!(
                        env.event,
                        RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                            if conversation_id == "main"
                    ) {
                        break;
                    }
                }
            }
        })
        .await;
        let _ = ctrl.execute_goal_slash_for(Some(&sid), "pause").await.unwrap();
        assert!(
            saw_usage_updated,
            "expected RuntimeEvent::UsageUpdated during Goal turn"
        );
        // Behavior remains Orchestrator even after pausing Goal.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            assert_eq!(*st.behavior.read(), BehaviorId::Orchestrator);
        }
        ctrl.shutdown().await;
    }

    #[test]
    fn solaris_v0_12_tool_lifecycle_schedule_and_error_classification() {
        let queued = json!({
            "type": "tool",
            "callRef": "call:req1:0",
            "callId": "call_abc",
            "name": "bash",
            "status": "running",
            "dispatchStarted": false,
            "rawArguments": "{\"command\":\"cargo test\"}",
            "schedule": {"batchRef": "req1", "ack": "queued"}
        });
        let sched = parse_tool_call_schedule(&queued).expect("schedule parsed");
        assert_eq!(sched.batch_ref, "req1");
        assert_eq!(sched.ack.as_deref(), Some("queued"));
        assert!(!sched.delivered);
        assert_eq!(
            classify_tool_call_lifecycle(&queued, Some(&sched)),
            ToolCallLifecycle::Queued
        );
        assert_eq!(
            extract_tool_call_input(&queued),
            Some(json!({"command": "cargo test"}))
        );

        let awaiting = json!({
            "type": "tool",
            "name": "ask_user",
            "status": "running",
            "dispatchStarted": true,
            "interactionId": "int_42"
        });
        assert_eq!(
            classify_tool_call_lifecycle(&awaiting, None),
            ToolCallLifecycle::AwaitingApproval
        );

        let bg = json!({
            "type": "tool",
            "status": "backgrounded",
            "dispatchStarted": true
        });
        assert_eq!(
            classify_tool_call_lifecycle(&bg, None),
            ToolCallLifecycle::Backgrounded
        );

        let unrun = json!({
            "type": "tool",
            "status": "not-executed"
        });
        assert_eq!(
            classify_tool_call_lifecycle(&unrun, None),
            ToolCallLifecycle::Cancelled
        );

        let uncertain = json!({
            "type": "tool",
            "status": "failed",
            "errorCode": "tool-timeout",
            "effectUncertain": true
        });
        assert_eq!(
            classify_tool_call_lifecycle(&uncertain, None),
            ToolCallLifecycle::Failed
        );
        let host_error = solaris_agent::Error::new("tool-execution-failed", 500)
            .with_details(json!({"message": "Late failure"}));
        assert_eq!(
            extract_tool_error_text(&uncertain, Some(&host_error)).as_deref(),
            Some("tool-timeout (effect uncertain)")
        );
        let cancelled = json!({"status": "cancelled", "errorCode": "cancelled"});
        assert_eq!(
            extract_tool_error_text(&cancelled, Some(&host_error)).as_deref(),
            Some("cancelled")
        );

        let detailed_err = json!({
            "type": "tool",
            "status": "failed",
            "errorCode": "tool-execution-failed",
            "error": {
                "code": "tool-execution-failed",
                "details": {
                    "tool": "read_file",
                    "message": "No such file or directory: handoffs.md"
                }
            }
        });
        assert_eq!(
            extract_tool_error_text(&detailed_err, None).as_deref(),
            Some("No such file or directory: handoffs.md")
        );

        let tf_details = json!({
            "type": "turn_failed",
            "code": "transport",
            "error": {
                "code": "transport",
                "message": "transport",
                "details": {
                    "source": "stream-read-exception",
                    "elapsedMs": 5969
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&tf_details, "transport"),
            "stream-read-exception, 6.0s"
        );
        let tf_overflow = json!({
            "type": "turn_failed",
            "code": "context-overflow",
            "error": {
                "code": "context-overflow",
                "message": "context-overflow",
                "details": {
                    "estimatedInputTokens": 480000,
                    "availableInputTokens": 458616
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&tf_overflow, "context-overflow"),
            "480000 > 458616 input tokens"
        );

        let delivered = json!({
            "type": "tool",
            "status": "succeeded",
            "schedule": {"batchRef": "req1", "ack": "running", "delivered": true}
        });
        let d_sched = parse_tool_call_schedule(&delivered).expect("delivered schedule");
        assert!(d_sched.delivered);
        assert_eq!(
            classify_tool_call_lifecycle(&delivered, Some(&d_sched)),
            ToolCallLifecycle::Completed
        );
    }

    #[test]
    fn approved_edit_with_retained_interaction_id_runs_after_dispatch() {
        let mut edit = json!({
            "type": "tool",
            "name": "search_replace",
            "status": "running",
            "dispatchStarted": false,
            "interactionId": "approval-1",
            "schedule": { "batchRef": "batch-1", "ack": "queued" }
        });
        let schedule = parse_tool_call_schedule(&edit);
        assert_eq!(
            classify_tool_call_lifecycle(&edit, schedule.as_ref()),
            ToolCallLifecycle::AwaitingApproval
        );

        edit["dispatchStarted"] = json!(true);
        assert_eq!(
            classify_tool_call_lifecycle(&edit, schedule.as_ref()),
            ToolCallLifecycle::Running
        );

        edit["status"] = json!("failed");
        assert_eq!(
            classify_tool_call_lifecycle(&edit, schedule.as_ref()),
            ToolCallLifecycle::Failed
        );
    }

    #[tokio::test]
    async fn solaris_v0_12_binding_only_followup_has_no_ghost_turn_and_resume_is_send() {
        fn assert_send<F: std::future::Future + Send>(_: F) {}

        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        let grow_home = tmp.path().join("home").join(".grow");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&grow_home).unwrap();
        let cfg_toml = r#"[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&workspace)).unwrap();
        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(workspace.clone(), Some(grow_home), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(workspace),
                permission_mode: Some(PermissionMode::AlwaysApprove),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id;
        assert!(
            snap.context.used > 0,
            "new Solaris session context snapshot must read non-zero estimatedInputTokens, got {:?}",
            snap.context
        );
        assert_eq!(snap.context.total, 64_000);

        // Compile-time check that Solaris v0.12.0 Session::resume is Send across await points.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let sess = Arc::clone(&st.session);
            let _check = move || {
                let s = Arc::clone(&sess);
                assert_send(async move {
                    let _ = s.resume(Some("main")).await;
                });
            };
        }

        // Switching behavior on an idle session uses binding-only `followUp`; Solaris v0.12.0
        // must update the binding without starting any ghost turn, while immediately publishing
        // a refreshed `ContextUpdated` event.
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Plan)
            .await
            .unwrap();
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Orchestrator)
            .await
            .unwrap();

        let mut saw_ghost_turn = false;
        let mut saw_context_updated = false;
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            while let Ok(env) = rx.recv().await {
                if matches!(env.event, RuntimeEvent::TurnStarted { .. }) {
                    saw_ghost_turn = true;
                    break;
                }
                if let RuntimeEvent::ContextUpdated(ctx) = env.event
                    && ctx.used > 0
                    && ctx.total == 64_000
                {
                    saw_context_updated = true;
                }
            }
        })
        .await;
        assert!(
            !saw_ghost_turn,
            "binding-only followUp directives on idle session must not spawn ghost TurnStarted"
        );
        assert!(
            saw_context_updated,
            "binding switch must publish refreshed ContextUpdated with estimatedInputTokens"
        );
        ctrl.shutdown().await;
    }

    #[test]
    fn parse_context_budget_reads_estimated_input_tokens_and_threshold() {
        let budget = json!({
            "model": "magpie/gpt-6.2-sol",
            "contextTokens": 475_000,
            "estimatedInputTokens": 18_420,
            "availableInputTokens": 458_616,
            "softTriggerTokens": 343_962,
            "blockingTriggerTokens": 435_685,
        });
        let info = parse_context_budget(&budget);
        assert_eq!(info.used, 18_420);
        assert_eq!(info.total, 475_000);
        assert_eq!(info.free_tokens, 475_000 - 18_420);
        assert_eq!(info.usage_pct, 4);
        assert_eq!(info.auto_compact_threshold_percent, 72);

        let empty = parse_context_budget(&Value::Null);
        assert_eq!(empty.used, 0);
        assert_eq!(empty.total, 200_000);
        assert_eq!(
            empty.auto_compact_threshold_percent,
            crate::types::DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT
        );
    }

    #[test]
    fn format_turn_failed_watch_message_parses_solaris_v0_13_structured_details() {
        let transport_ev = json!({
            "type": "turn_failed",
            "code": "transport",
            "details": {
                "transport": {
                    "source": "stream-read-exception",
                    "elapsedMs": 6120,
                    "bytes": 4820
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&transport_ev, "transport"),
            "stream-read-exception, 4820 B, 6.1s"
        );

        let http_5xx_ev = json!({
            "type": "turn_failed",
            "code": "transport",
            "error": {
                "message": "transport",
                "details": {
                    "transport": {
                        "source": "http-5xx",
                        "status": 502,
                        "elapsedMs": 420
                    }
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&http_5xx_ev, "transport"),
            "http-5xx, HTTP 502, 420ms"
        );

        let rate_limit_ev = json!({
            "type": "turn_failed",
            "code": "rate-limit",
            "details": { "status": 429, "retryAfterMs": 2000 }
        });
        assert_eq!(
            format_turn_failed_watch_message(&rate_limit_ev, "rate-limit"),
            "HTTP 429, retry after 2s"
        );

        let idle_ev = json!({
            "type": "turn_failed",
            "code": "stream-idle-timeout",
            "details": { "limit": 60000, "elapsedMs": 60012 }
        });
        assert_eq!(
            format_turn_failed_watch_message(&idle_ev, "stream-idle-timeout"),
            "limit 60s, 60.0s"
        );

        let incomplete_ev = json!({
            "type": "turn_failed",
            "code": "incomplete-stream",
            "details": { "elapsedMs": 3200, "bytes": 1024 }
        });
        assert_eq!(
            format_turn_failed_watch_message(&incomplete_ev, "incomplete-stream"),
            "1024 B, 3.2s"
        );

        let invalid_ev = json!({
            "type": "turn_failed",
            "code": "invalid-stream",
            "details": { "status": 200, "code": "unexpected-content-type" }
        });
        assert_eq!(
            format_turn_failed_watch_message(&invalid_ev, "invalid-stream"),
            "HTTP 200, unexpected-content-type"
        );

        let invalid_reason_ev = json!({
            "type": "turn_failed",
            "code": "invalid-stream",
            "details": { "reason": "conflicting-tool-identity" }
        });
        assert_eq!(
            format_turn_failed_watch_message(&invalid_reason_ev, "invalid-stream"),
            "conflicting-tool-identity"
        );

        let upstream_ev = json!({
            "type": "turn_failed",
            "code": "model-error",
            "details": { "upstream": { "type": "overloaded_error" } }
        });
        assert_eq!(
            format_turn_failed_watch_message(&upstream_ev, "model-error"),
            "overloaded_error"
        );

        let refusal_ev = json!({
            "type": "turn_failed",
            "code": "model-error",
            "details": { "upstream": { "type": "refusal" } }
        });
        assert_eq!(
            format_turn_failed_watch_message(&refusal_ev, "model-error"),
            "refusal"
        );
    }

    #[tokio::test]
    async fn single_logical_provider_uses_solaris_v0_14_per_model_overrides_and_canonical_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "magpie/gpt-6.2-sol"

[provider.deepseek]
api_backend = "chat_completions"

[provider.deepseek.options]
base_url = "http://127.0.0.1:9/v1"

[provider.deepseek.models.deepseek-flash]
name = "DeepSeek Flash"
context_window = 128000

[provider.magpie]
api_backend = "responses"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"
extra_headers = { "X-Router" = "magpie-default" }

[provider.magpie.models.claude-opus-5-5]
name = "Claude Opus 5.5"
model = "agy-cli/claude-opus-5-5"
api_backend = "messages"
context_window = 1000000

[provider.magpie.models."gpt-6.2-sol"]
name = "GPT-6.2 Sol"
model = "codex/gpt-6.2-sol"
context_window = 475000

[provider.magpie.models."grok-4.7-fast"]
name = "Grok 4.7 Fast"
model = "grok/grok-4.7-build-fast@500k"
context_window = 500000

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "low"
label = "Low"

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "high"
label = "High"
default = true

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "xhigh"
label = "X-High"

[provider.magpie.models.custom-chat]
name = "Custom Chat"
api_backend = "chat_completions"
base_url = "http://127.0.0.1:10/v1"
extra_headers = { "X-Custom" = "yes" }
context_window = 128000
"#,
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let defaults = cfg.provider_default_groups();
        let providers = build_runtime_providers(&cfg.models, &defaults);
        // Strictly one logical Solaris provider per `[provider.<id>]` (no synthetic `--` splits).
        assert_eq!(providers.len(), 2);
        let ds_prov = providers
            .iter()
            .find(|p| p["id"] == "deepseek")
            .expect("deepseek provider");
        let ds_model = &ds_prov["models"][0];
        for override_key in ["type", "auth", "baseUrl", "endpoint", "outputLimitField"] {
            assert!(
                ds_model.get(override_key).is_none(),
                "single-protocol provider must not emit override key {override_key}"
            );
        }

        let magpie_prov = providers
            .iter()
            .find(|p| p["id"] == "magpie")
            .expect("magpie logical provider");
        assert_eq!(magpie_prov["type"], "openai-responses");
        assert_eq!(magpie_prov["auth"]["scheme"], "bearer");
        assert_eq!(
            magpie_prov["endpoint"]["headers"]["X-Router"],
            "magpie-default"
        );
        let magpie_models = magpie_prov["models"].as_array().expect("models array");
        assert_eq!(magpie_models.len(), 4);

        let grok = magpie_models
            .iter()
            .find(|m| m["id"] == "grok-4.7-fast")
            .expect("grok model");
        for override_key in ["type", "auth", "baseUrl", "endpoint", "outputLimitField"] {
            assert!(
                grok.get(override_key).is_none(),
                "default-backend model must inherit provider defaults without {override_key}"
            );
        }

        let claude = magpie_models
            .iter()
            .find(|m| m["id"] == "claude-opus-5-5")
            .expect("claude model");
        assert_eq!(claude["type"], "anthropic-messages");
        assert_eq!(claude["auth"]["scheme"], "x-api-key");
        assert_eq!(claude["auth"]["credentialRef"], "magpie/claude-opus-5-5");
        assert!(claude.get("baseUrl").is_none());
        assert!(claude.get("endpoint").is_none());

        let custom = magpie_models
            .iter()
            .find(|m| m["id"] == "custom-chat")
            .expect("custom-chat model");
        assert_eq!(custom["type"], "chat-completions");
        assert_eq!(custom["baseUrl"], "http://127.0.0.1:10/v1");
        assert_eq!(custom["endpoint"]["headers"]["X-Custom"], "yes");
        assert!(custom["endpoint"].get("url").is_none());

        let proto = ScriptedProtocol::new(vec![]);
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // Switching main to BOTH default-backend and override-backend models uses canonical keys.
        ctrl.switch_model_for(
            Some(&sid),
            "magpie/grok-4.7-fast",
            Some(ReasoningEffort::High),
        )
        .await
        .expect("switch to magpie/grok-4.7-fast must succeed");
        ctrl.switch_model_for(Some(&sid), "magpie/claude-opus-5-5", None)
            .await
            .expect("switch to magpie/claude-opus-5-5 must succeed");

        // Spawning child conversations with canonical keys succeeds for BOTH protocols!
        let (grok_cid, claude_cid) = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let mut opts = solaris_agent::CreateConversationOptions::new("coder");
            opts.parent_id = Some("main".to_owned());
            opts.model = Some("magpie/grok-4.7-fast".to_owned());
            let conv = st
                .session
                .conversations()
                .create(opts)
                .await
                .expect("canonical magpie/grok-4.7-fast child spawn must succeed");

            let mut claude_opts = solaris_agent::CreateConversationOptions::new("coder");
            claude_opts.parent_id = Some("main".to_owned());
            claude_opts.model = Some("magpie/claude-opus-5-5".to_owned());
            let claude_conv = st
                .session
                .conversations()
                .create(claude_opts)
                .await
                .expect("canonical magpie/claude-opus-5-5 child spawn must succeed");
            (conv.id().to_owned(), claude_conv.id().to_owned())
        };

        let (grok_entry, claude_entry) = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            (
                build_subagent_entry_by_id(&st.session, &st.gate, &grok_cid, true)
                    .expect("grok child entry"),
                build_subagent_entry_by_id(&st.session, &st.gate, &claude_cid, true)
                    .expect("claude child entry"),
            )
        };
        assert_eq!(grok_entry.model.as_deref(), Some("magpie/grok-4.7-fast"));
        assert_eq!(claude_entry.model.as_deref(), Some("magpie/claude-opus-5-5"));
        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn project_watch_event_emits_delta_attempt_metadata_and_attempt_retry() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = RuntimeConfig::from_toml(
            toml::from_str(
                r#"
[provider.test]
api_backend = "chat_completions"
[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
[provider.test.models.m1]
name = "Test Model"
context_window = 64000
"#,
            )
            .unwrap(),
            Some(&ws),
        )
        .unwrap();
        let ctrl = RuntimeController::new(
            ws.clone(),
            Some(home.clone()),
            cfg,
            Some(ScriptedProtocol::new(vec![])),
        );
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();
        let mut rx = ctrl.subscribe();
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let weak = Arc::downgrade(&st);
        let ctrl_weak = Arc::downgrade(&ctrl);
        let mut seen = HashSet::new();

        let delta_ev = json!({
            "type": "delta",
            "conversationId": "main",
            "turnId": "t-1",
            "requestRef": "req-1",
            "attempt": 1,
            "kind": "text",
            "text": "partial"
        });
        project_watch_event(
            &delta_ev,
            &weak,
            &ctrl_weak,
            &st.session,
            &st.draft_queue,
            &st.goal,
            &st.gate,
            &st.recap_gate,
            &ctrl.event_tx.scoped(&sid),
            &mut seen,
        )
        .await;

        let retry_ev = json!({
            "type": "attempt_retry",
            "conversationId": "main",
            "turnId": "t-1",
            "requestRef": "req-1",
            "purpose": "turn",
            "model": "test/m1",
            "failedAttempt": 1,
            "nextAttempt": 2,
            "maxAttempts": 4,
            "delayMs": 750,
            "code": "transport",
            "hadDelta": true,
            "details": {
                "transport": {
                    "source": "stream-read-exception",
                    "elapsedMs": 6120,
                    "bytes": 4820
                }
            }
        });
        project_watch_event(
            &retry_ev,
            &weak,
            &ctrl_weak,
            &st.session,
            &st.draft_queue,
            &st.goal,
            &st.gate,
            &st.recap_gate,
            &ctrl.event_tx.scoped(&sid),
            &mut seen,
        )
        .await;

        let ev1 = rx.try_recv().expect("delta event").event;
        match ev1 {
            RuntimeEvent::TextDelta {
                conversation_id,
                turn_id,
                request_ref,
                attempt,
                delta,
            } => {
                assert_eq!(conversation_id, "main");
                assert_eq!(turn_id, "t-1");
                assert_eq!(request_ref.as_deref(), Some("req-1"));
                assert_eq!(attempt, Some(1));
                assert_eq!(delta, "partial");
            }
            other => panic!("expected TextDelta, got {other:?}"),
        }

        let ev2 = rx.try_recv().expect("attempt_retry event").event;
        match ev2 {
            RuntimeEvent::AttemptRetry {
                conversation_id,
                turn_id,
                request_ref,
                purpose,
                model,
                failed_attempt,
                next_attempt,
                max_attempts,
                delay_ms,
                code,
                had_delta,
                detail,
            } => {
                assert_eq!(conversation_id, "main");
                assert_eq!(turn_id.as_deref(), Some("t-1"));
                assert_eq!(request_ref, "req-1");
                assert_eq!(purpose, "turn");
                assert_eq!(model, "test/m1");
                assert_eq!(failed_attempt, 1);
                assert_eq!(next_attempt, 2);
                assert_eq!(max_attempts, 4);
                assert_eq!(delay_ms, 750);
                assert_eq!(code, "transport");
                assert!(had_delta);
                assert_eq!(
                    detail.as_deref(),
                    Some("stream-read-exception, 4820 B, 6.1s")
                );
            }
            other => panic!("expected AttemptRetry, got {other:?}"),
        }
        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn switching_orchestrator_to_goal_bootstraps_goal_immediately_on_next_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.m1]
name = "Test Model"
context_window = 64000
max_tokens = 4096

[model]
default = "test/m1"
"#;
        let cfg = RuntimeConfig::from_toml(toml::from_str(cfg_toml).unwrap(), Some(&ws)).unwrap();
        let proto = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "Working on goal.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Paused continuation reply.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Fresh goal reply.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        ]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let mut rx = ctrl.subscribe();

        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        // 1. Switch Orchestrator -> Goal with no active Goal yet.
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Orchestrator)
            .await
            .unwrap();
        ctrl.switch_behavior_for(Some(&sid), BehaviorId::Goal)
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        // 2. Submitting the next user prompt immediately activates GoalState and emits GoalUpdated.
        ctrl.submit_prompt_for(
            Some(&sid),
            vec![ContentPart::text("Ship OpenSpec task 1 with full verification")],
            false,
        )
        .await
        .unwrap();

        let (state_goal, meta_goal) = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            (st.goal.read().clone(), st.meta.read().goal_state.clone())
        };
        let active_goal =
            state_goal.expect("prompt in Goal behavior must immediately activate GoalState");
        assert!(
            ctrl.active_session_tools()
                .await
                .unwrap()
                .iter()
                .any(|t| { t.name == "get_goal" && t.status == ToolStatus::Active })
        );
        assert_eq!(active_goal.status, GoalStatus::Active);
        assert_eq!(
            active_goal.objective,
            "Ship OpenSpec task 1 with full verification"
        );
        assert_eq!(
            meta_goal.as_ref().map(|g| g.objective.as_str()),
            Some("Ship OpenSpec task 1 with full verification")
        );

        let slash_status = ctrl.execute_goal_slash_for(Some(&sid), "status").await.unwrap();
        assert!(
            slash_status.contains("Goal (active): Ship OpenSpec task 1 with full verification"),
            "unexpected /goal status: {slash_status}"
        );

        let mut saw_goal_updated = false;
        while let Ok(env) = rx.try_recv() {
            if matches!(
                env.event,
                RuntimeEvent::GoalUpdated(Some(ref g))
                    if g.status == GoalStatus::Active
                        && g.objective == "Ship OpenSpec task 1 with full verification"
            ) {
                saw_goal_updated = true;
            }
        }
        assert!(
            saw_goal_updated,
            "submit_prompt_for must emit RuntimeEvent::GoalUpdated immediately"
        );

        // Wait until main settles idle before testing Paused preservation.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let st = ctrl.session_state(Some(&sid)).await.unwrap();
                if !is_root_conversation_active(&st.session) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;

        // 3. A Paused Goal MUST NOT be overwritten or reactivated by a plain user prompt.
        ctrl.execute_goal_slash_for(Some(&sid), "pause")
            .await
            .unwrap();
        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("继续")], false)
            .await
            .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let g = st.goal.read().clone().expect("paused goal preserved");
            assert_eq!(g.status, GoalStatus::Paused);
            assert_eq!(g.objective, "Ship OpenSpec task 1 with full verification");
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let st = ctrl.session_state(Some(&sid)).await.unwrap();
                if !is_root_conversation_active(&st.session) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;

        // 4. After a previous Goal is Completed, a new prompt in Goal behavior starts a fresh Active Goal.
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
        }
        ctrl.submit_prompt_for(
            Some(&sid),
            vec![ContentPart::text("Start second milestone")],
            false,
        )
        .await
        .unwrap();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let g = st.goal.read().clone().expect("second goal bootstrapped");
        assert_eq!(g.status, GoalStatus::Active);
            assert_eq!(g.objective, "Start second milestone");
        }

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn load_session_heals_stale_model_bindings_for_main_and_closed_children() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        // 1. Create a session under a legacy split provider ID (`magpie--anthropic-messages/glm-5.4`)
        //    and also spawn + close a child conversation using a second soon-to-be-removed model.
        let legacy_cfg = RuntimeConfig::from_toml(
            toml::from_str(
                r#"
[models]
default = "magpie--anthropic-messages/glm-5.4"

[provider."magpie--anthropic-messages"]
api_backend = "messages"
[provider."magpie--anthropic-messages".options]
base_url = "http://127.0.0.1:9/v1"

[provider."magpie--anthropic-messages".models."glm-5.4"]
name = "GLM 5.4"
context_window = 1000000
reasoning_efforts = ["high", "max"]

[provider.removed]
api_backend = "chat_completions"
[provider.removed.options]
base_url = "http://127.0.0.1:9/v1"

[provider.removed.models.old-child]
name = "Old Child"
context_window = 128000
"#,
            )
            .unwrap(),
            Some(&ws),
        )
        .unwrap();

        let ctrl1 = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            legacy_cfg,
            Some(ScriptedProtocol::new(vec![])),
        );
        let created = ctrl1
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                effort_override: Some(ReasoningEffort::Max),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_main_only = created.session_id.clone();

        // Second session also has a closed child holding a dead reference to `removed/old-child`.
        let created2 = ctrl1
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                effort_override: Some(ReasoningEffort::Max),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid_with_closed_child = created2.session_id.clone();
        {
            let st = ctrl1
                .session_state(Some(&sid_with_closed_child))
                .await
                .unwrap();
            let mut c_opts = solaris_agent::CreateConversationOptions::new("coder");
            c_opts.parent_id = Some("main".to_owned());
            c_opts.model = Some("removed/old-child".to_owned());
            let child = st.session.conversations().create(c_opts).await.unwrap();
            let _ = child.terminate().await.unwrap();
        }
        ctrl1.shutdown().await;

        // 2. Reopen BOTH sessions under the canonical v0.14.0 config (where
        //    `magpie--anthropic-messages/glm-5.4` became `magpie/glm-5.4` and `removed/old-child` is gone).
        let canonical_cfg = RuntimeConfig::from_toml(
            toml::from_str(
                r#"
[models]
default = "magpie/gpt-6.2-sol"

[provider.magpie]
api_backend = "responses"
[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models."gpt-6.2-sol"]
name = "GPT 6.2"
context_window = 475000

[provider.magpie.models."glm-5.4"]
name = "GLM 5.4"
api_backend = "messages"
context_window = 1000000
reasoning_efforts = ["high", "max"]
"#,
            )
            .unwrap(),
            Some(&ws),
        )
        .unwrap();

        let proto2 = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "Resumed cleanly on canonical magpie/glm-5.4.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Resumed cleanly with closed stale child.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        ]);
        let ctrl2 = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            canonical_cfg,
            Some(proto2),
        );

        // Session A: main-only stale key heals completely back to pure canonical surface.
        let snap_a = ctrl2.load_session(&sid_main_only).await.unwrap();
        assert_eq!(snap_a.model_state.current_model_id.as_str(), "magpie/glm-5.4");
        assert_eq!(
            snap_a.model_state.current_effort,
            Some(ReasoningEffort::Max),
            "compatible effort must be preserved across native BindingFallbackPolicy model healing"
        );
        assert_eq!(
            snap_a.context.total, 1_000_000,
            "context budget must reflect healed magpie/glm-5.4 window rather than 200K fallback"
        );
        {
            let st = ctrl2.session_state(Some(&sid_main_only)).await.unwrap();
            assert_eq!(
                st.session
                    .view()
                    .unwrap()
                    .pointer("/implementation/compatible")
                    .and_then(Value::as_bool),
                Some(true),
                "reopened session must be implementation-compatible after healing"
            );
            let main_model = st
                .session
                .conversation("main")
                .unwrap()
                .record()
                .unwrap()
                .pointer("/activeBinding/model")
                .and_then(Value::as_str)
                .map(str::to_owned);
            assert_eq!(main_model.as_deref(), Some("magpie/glm-5.4"));
            assert!(
                !st.live_models
                    .read()
                    .contains_key("magpie--anthropic-messages/glm-5.4"),
                "live surface must remain pure canonical without zombie bridge entries"
            );
        }
        ctrl2
            .submit_prompt_for(
                Some(&sid_main_only),
                vec![ContentPart::text("继续")],
                false,
            )
            .await
            .expect("submit after healing must succeed without implementation-incompatible");

        // Session B: closed child referencing removed model still heals main and accepts prompts!
        let snap_b = ctrl2.load_session(&sid_with_closed_child).await.unwrap();
        assert_eq!(snap_b.model_state.current_model_id.as_str(), "magpie/glm-5.4");
        assert_eq!(snap_b.context.total, 1_000_000);
        ctrl2
            .submit_prompt_for(
                Some(&sid_with_closed_child),
                vec![ContentPart::text("继续")],
                false,
            )
            .await
            .expect("submit with closed stale child must succeed without implementation-incompatible");

        ctrl2.shutdown().await;
    }

    #[tokio::test]
    async fn solaris_v0_15_preserves_large_write_arguments_and_inlines_200k_tool_outputs() {
        // 1. Verify Solaris v0.15.0 adaptive 10% contextTokens output budget formula.
        assert_eq!(
            solaris_agent::resolve_single_tool_output_limit(Some(200_000), None),
            80_000
        );
        assert_eq!(
            solaris_agent::resolve_single_tool_output_limit(Some(128_000), None),
            51_200
        );
        assert_eq!(
            solaris_agent::resolve_single_tool_output_limit(Some(1_000_000), None),
            262_144
        );
        assert_eq!(
            solaris_agent::resolve_single_tool_output_limit(Some(8_000), None),
            8_192
        );
        assert_eq!(
            solaris_agent::resolve_single_tool_output_limit(None, None),
            65_536
        );

        struct RecordingProtocol {
            replies: parking_lot::Mutex<std::collections::VecDeque<solaris_agent::Result<Value>>>,
            requests: parking_lot::Mutex<Vec<Value>>,
        }

        #[async_trait::async_trait]
        impl Protocol for RecordingProtocol {
            async fn stream(
                &self,
                request: Value,
            ) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let last_msg = request
                    .pointer("/payload/messages")
                    .and_then(Value::as_array)
                    .and_then(|msgs| msgs.last())
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str);
                if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                    let text = r#"{"session_title":"v0.15.0 fidelity test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": { "input": 0, "output": 0 }
                        })),
                    ])));
                }
                self.requests.lock().push(request);
                let mut next = self
                    .replies
                    .lock()
                    .pop_front()
                    .unwrap_or_else(|| {
                        Ok(json!({
                            "text": "done",
                            "stop": "stop",
                            "usage": { "input": 10, "output": 5 }
                        }))
                    })?;
                if next.get("type").is_none() {
                    next["type"] = json!("result");
                }
                let text = next["text"].as_str().unwrap_or("").to_owned();
                let mut events = Vec::new();
                if !text.is_empty() {
                    events.push(Ok(json!({"type": "delta", "kind": "text", "text": text})));
                }
                events.push(Ok(next));
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg = RuntimeConfig::from_toml(
            toml::from_str(
                r#"
[provider.magpie]
api_backend = "messages"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.magpie.models."glm-5.4"]
name = "GLM 5.4"
context_window = 200000
"#,
            )
            .unwrap(),
            Some(&ws),
        )
        .unwrap();

        // Build a ~16 KiB source file (4x past the old 4,096-char argument truncation cliff
        // and 2x past the old 8,192-byte MODEL_OUTPUT_BYTES cliff, well inside 200K's 80,000 B budget).
        let mut big_poc = String::with_capacity(17_000);
        big_poc.push_str("#include <stdio.h>\n");
        for i in 0..320 {
            big_poc.push_str(&format!(
                "static const int line_{i:04} = {i}; // padding payload for v0.15.0 fidelity\n"
            ));
        }
        big_poc.push_str("int main(void) { puts(\"END_OF_POC_MARKER\"); return 0; }\n");
        assert!(big_poc.len() > 16_000, "fixture len = {}", big_poc.len());

        let write_args_str = json!({
            "file_path": "poc.c",
            "content": big_poc,
        })
        .to_string();
        let read_args_str = json!({
            "target_file": "poc.c",
        })
        .to_string();

        let proto = Arc::new(RecordingProtocol {
            replies: parking_lot::Mutex::new(
                vec![
                    Ok(json!({
                        "text": "Writing poc.c",
                        "stop": "tools",
                        "toolCalls": [{
                            "id": "call_write_big",
                            "name": "write",
                            "arguments": write_args_str,
                        }],
                        "usage": { "input": 100, "output": 4000 }
                    })),
                    Ok(json!({
                        "text": "Reading back poc.c",
                        "stop": "tools",
                        "toolCalls": [{
                            "id": "call_read_big",
                            "name": "read_file",
                            "arguments": read_args_str,
                        }],
                        "usage": { "input": 4200, "output": 50 }
                    })),
                    Ok(json!({
                        "text": "Verified 16 KiB write and inline read.",
                        "stop": "stop",
                        "usage": { "input": 8500, "output": 20 }
                    })),
                ]
                .into(),
            ),
            requests: parking_lot::Mutex::new(Vec::new()),
        });

        let ctrl = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg,
            Some(proto.clone()),
        );
        let snap = ctrl
            .new_session(NewSessionParams {
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();
        ctrl.set_permission_mode_for(Some(&sid), PermissionMode::AlwaysApprove)
            .await
            .unwrap();

        ctrl.submit_prompt_for(
            Some(&sid),
            vec![ContentPart::text("Write and read back poc.c")],
            false,
        )
        .await
        .unwrap();

        // Wait for the multi-step turn to finish cleanly.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if !ctrl.is_session_busy(&sid).await
                    && proto.requests.lock().len() >= 3
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("multi-step write+read turn must settle");

        // Verify disk write succeeded verbatim.
        assert_eq!(std::fs::read_to_string(ws.join("poc.c")).unwrap(), big_poc);

        let recorded = proto.requests.lock().clone();
        assert_eq!(recorded.len(), 3, "expected 3 sampling steps in the turn");

        // Step 2 & Step 3 requests must replay the full >16 KiB `write` arguments as valid JSON.
        for step_idx in [1usize, 2usize] {
            let msgs = recorded[step_idx]
                .pointer("/payload/messages")
                .and_then(Value::as_array)
                .expect("payload.messages");
            let write_call = msgs
                .iter()
                .filter_map(|m| m.get("toolCalls").and_then(Value::as_array))
                .flatten()
                .find(|tc| tc["id"].as_str() == Some("call_write_big"))
                .expect("replayed write tool call must exist");
            let raw_args = write_call["arguments"]
                .as_str()
                .expect("toolCalls[].arguments must be a JSON string");
            let parsed: Value = serde_json::from_str(raw_args)
                .expect("v0.15.0 must persist complete valid JSON without 4096-char slicing");
            assert_eq!(parsed["file_path"].as_str(), Some("poc.c"));
            assert_eq!(parsed["content"].as_str(), Some(big_poc.as_str()));
        }

        // Step 3 request must deliver the ~16 KiB `read_file` receipt inline without `artifactRef`.
        let step3_msgs = recorded[2]
            .pointer("/payload/messages")
            .and_then(Value::as_array)
            .unwrap();
        let read_receipt = step3_msgs
            .iter()
            .find(|m| {
                m["role"].as_str() == Some("tool")
                    && m["callId"].as_str() == Some("call_read_big")
            })
            .expect("read_file tool receipt must be present in step 3");
        let receipt_content = read_receipt["content"].as_str().unwrap_or_default();
        assert!(
            receipt_content.contains("END_OF_POC_MARKER"),
            "200K model must inline ~16 KiB read_file output verbatim; got {} bytes",
            receipt_content.len()
        );
        assert!(
            !receipt_content.contains("artifactRef"),
            "~16 KiB output under 80,000 B budget must not externalize to artifactRef"
        );

        // Persisted transcript page replay also exposes the intact >16 KiB `write` arguments.
        let page = ctrl
            .read_messages_page(
                &sid,
                "main",
                HistoryPageQuery::Latest { limit: 20 },
                None,
            )
            .await
            .unwrap();
        let replayed_write = page
            .messages
            .iter()
            .flat_map(|m| m.tool_calls.iter())
            .find(|tc| tc.call_id == "call_write_big")
            .expect("replayed transcript must contain write tool call");
        let replayed_args: Value = match &replayed_write.arguments {
            Value::String(s) => serde_json::from_str(s).expect("valid JSON in transcript"),
            other => other.clone(),
        };
        assert_eq!(replayed_args["file_path"].as_str(), Some("poc.c"));
        assert_eq!(replayed_args["content"].as_str(), Some(big_poc.as_str()));

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn solaris_v0_16_invalid_stream_reason_propagates_to_turn_failed_event() {
        struct EmptyToolStopProtocol;

        #[async_trait::async_trait]
        impl solaris_agent::Protocol for EmptyToolStopProtocol {
            async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let raw = request.to_string();
                if raw.contains("generating the session title") {
                    let txt = r#"{"session_title":"v0.16.0 invalid-stream test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                        Ok(json!({"type": "result", "text": txt, "stop": "stop", "usage": {"input": 1, "output": 1}})),
                    ])));
                }
                // Solaris v0.16.0 rejects `stop == "tools"` with empty `toolCalls` using
                // closed-enum `invalid-stream { reason: "empty-tool-stop" }`.
                Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": "",
                    "stop": "tools",
                    "toolCalls": [],
                    "usage": {"input": 10, "output": 2}
                }))])))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://127.0.0.1:1/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#,
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(
            ws.clone(),
            Some(home.clone()),
            cfg,
            Some(Arc::new(EmptyToolStopProtocol)),
        );
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-v16-invalid-stream".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

        ctrl.submit_prompt(vec![ContentPart::text("trigger empty-tool-stop")], false)
            .await
            .unwrap();

        let mut failed: Option<(String, String)> = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::TurnFailed { code, message, .. } = env.event
            {
                failed = Some((code, message));
                break;
            }
        }

        let (code, message) = failed.expect("expected RuntimeEvent::TurnFailed from Solaris v0.16.0");
        assert_eq!(code, "invalid-stream");
        assert_eq!(message, "empty-tool-stop");

        ctrl.shutdown().await;
    }

    #[test]
    fn parse_task_board_items_extracts_rev_and_five_native_statuses() {
        let board = serde_json::json!({
            "rev": 7,
            "activeHeadline": "  Verify blocked task status  ",
            "items": [
                {"id": "t1", "title": "Pending step", "status": "pending"},
                {"id": "t2", "title": "Active step", "status": "in_progress"},
                {"id": "t3", "title": "Blocked step", "status": "blocked", "note": "waiting on API"},
                {"id": "t4", "title": "Done step", "status": "done"},
                {"id": "t5", "title": "Skipped step", "status": "skipped"}
            ]
        });
        let (rev, headline, items) = parse_task_board_items(&board);
        assert_eq!(rev, Some(7));
        assert_eq!(headline.as_deref(), Some("Verify blocked task status"));
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].status, TodoStatus::Pending);
        assert_eq!(items[1].status, TodoStatus::InProgress);
        assert_eq!(items[2].status, TodoStatus::Blocked);
        assert_eq!(items[2].status.tag(), "[blocked]");
        assert!(
            items[2]
                .meta
                .as_ref()
                .and_then(|m| m.get("blocked"))
                .is_none(),
            "native TodoStatus::Blocked replaces the legacy meta.blocked flag"
        );
        assert_eq!(
            items[2]
                .meta
                .as_ref()
                .and_then(|m| m.get("note"))
                .and_then(Value::as_str),
            Some("waiting on API")
        );
        assert_eq!(items[3].status, TodoStatus::Completed);
        assert_eq!(items[4].status, TodoStatus::Cancelled);
    }

    #[tokio::test]
    async fn snapshot_and_watch_project_per_conversation_task_boards_with_rev() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://127.0.0.1:1/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#,
        )
        .unwrap();

        struct TaskBoardMockProtocol;
        #[async_trait::async_trait]
        impl solaris_agent::Protocol for TaskBoardMockProtocol {
            async fn stream(
                &self,
                request: Value,
            ) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let raw = request.to_string();
                if raw.contains("generating the session title")
                    || raw.contains("short title")
                {
                    let txt = r#"{"session_title":"TaskBoard Snapshot Test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                        "type": "result",
                        "text": txt,
                        "stop": "stop",
                        "usage": {"input": 1, "output": 1}
                    }))])));
                }
                if !raw.contains("Inspect schema") {
                    let args = serde_json::json!({
                        "action": "update",
                        "items": [
                            {"id": "1", "title": "Inspect schema", "status": "in_progress"},
                            {"id": "2", "title": "Waiting on upstream", "status": "blocked"}
                        ]
                    })
                    .to_string();
                    return Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                        "type": "result",
                        "stop": "tools",
                        "text": "",
                        "toolCalls": [{
                            "id": "call_tb_1",
                            "name": "task_board",
                            "arguments": args
                        }],
                        "usage": {"input": 10, "output": 10}
                    }))])));
                }
                Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                    "type": "result",
                    "stop": "stop",
                    "text": "updated board",
                    "usage": {"input": 10, "output": 5}
                }))])))
            }
        }

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(
            ws.clone(),
            Some(home.clone()),
            cfg,
            Some(Arc::new(TaskBoardMockProtocol)),
        );
        let snap0 = ctrl
            .new_session(NewSessionParams {
                session_id: Some("sess-tb-snap".to_owned()),
                permission_mode: Some(PermissionMode::AlwaysApprove),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap0.session_id.clone();

        // 1. Verify project_watch_event emits a single canonical TaskBoardUpdated carrying `rev`
        //    and native TodoStatus::Blocked.
        let mut rx = ctrl.subscribe();
        {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let mut seen = std::collections::HashSet::new();
            let ev = serde_json::json!({
                "type": "task_board",
                "conversationId": "main",
                "rev": 4,
                "activeHeadline": "Check blocked item",
                "items": [
                    {"id": "1", "title": "Root blocked", "status": "blocked"}
                ]
            });
            project_watch_event(
                &ev,
                &Arc::downgrade(&st),
                &Weak::new(),
                &st.session,
                &st.draft_queue,
                &st.goal,
                &st.gate,
                &st.recap_gate,
                &ctrl.event_tx.scoped(&sid),
                &mut seen,
            )
            .await;
        }
        let env = rx.try_recv().expect("expected single TaskBoardUpdated event");
        match env.event {
            RuntimeEvent::TaskBoardUpdated {
                conversation_id,
                rev,
                active_headline,
                todos,
            } => {
                assert_eq!(conversation_id, "main");
                assert_eq!(rev, Some(4));
                assert_eq!(active_headline.as_deref(), Some("Check blocked item"));
                assert_eq!(todos.len(), 1);
                assert_eq!(todos[0].status, TodoStatus::Blocked);
            }
            other => panic!("expected TaskBoardUpdated, got {other:?}"),
        }
        assert!(
            rx.try_recv().is_err(),
            "task_board watch event must not emit a duplicate TodosUpdated event"
        );

        // 2. Drive real Solaris `task_board` commits on both root and a writable child conversation,
        //    then verify `build_runtime_snapshot` carries `task_board_rev` + `todos` while
        //    `build_subagent_entry_by_id(..., false)` omits `todos` yet retains `task_board_rev`
        //    and `active_headline`.
        ctrl.submit_prompt(vec![ContentPart::text("update root board")], false)
            .await
            .unwrap();
        ctrl.wait_until_idle(Some(std::time::Duration::from_secs(5)))
            .await
            .unwrap();

        let child_cid = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let mut opts = solaris_agent::CreateConversationOptions::new("general-purpose");
            opts.parent_id = Some("main".to_owned());
            let conv = st.session.conversations().create(opts).await.unwrap();
            let cid = conv.id().to_owned();
            conv.submit("update child board", None).await.unwrap();
            cid
        };
        ctrl.wait_until_idle(Some(std::time::Duration::from_secs(5)))
            .await
            .unwrap();
        let (entry_no_todos, snap_with_child) = {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            let cfg_snap = ctrl.config.read().clone();
            let partial = build_subagent_entry_by_id(&st.session, &st.gate, &child_cid, false)
                .expect("child entry");
            let full_snap = build_runtime_snapshot(&st, &cfg_snap);
            (partial, full_snap)
        };
        assert_eq!(snap_with_child.task_board_rev, Some(1));
        assert_eq!(snap_with_child.todos.len(), 2);
        assert_eq!(snap_with_child.todos[1].status, TodoStatus::Blocked);

        assert!(
            entry_no_todos.todos.is_empty(),
            "include_todos=false must omit todos payload"
        );
        assert_eq!(entry_no_todos.task_board_rev, Some(1));
        assert_eq!(
            entry_no_todos.active_headline.as_deref(),
            Some("Inspect schema")
        );

        let child_snap = snap_with_child
            .subagents
            .iter()
            .find(|s| s.conversation_id == child_cid)
            .expect("snapshot must include child subagent");
        assert_eq!(child_snap.task_board_rev, Some(1));
        assert_eq!(child_snap.active_headline.as_deref(), Some("Inspect schema"));
        assert_eq!(child_snap.todos.len(), 2);
        assert_eq!(child_snap.todos[1].status, TodoStatus::Blocked);

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn active_goal_survives_post_compaction_continuation_against_strict_wire_servers() {
        use std::collections::HashSet;
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        fn validate_strict_wire(backend: &str, body: &Value) -> Result<(), String> {
            let declared: HashSet<&str> = body
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| match backend {
                    "chat-completions" => t["function"]["name"].as_str(),
                    _ => t["name"].as_str(),
                })
                .collect();

            match backend {
                "chat-completions" => {
                    let msgs = body["messages"]
                        .as_array()
                        .ok_or("missing chat messages array")?;
                    let mut saw_user = false;
                    let mut first_non_system_role: Option<&str> = None;
                    let mut prev_role: Option<&str> = None;
                    for m in msgs {
                        let role = m["role"].as_str().unwrap_or_default();
                        if role != "system" && first_non_system_role.is_none() {
                            first_non_system_role = Some(role);
                        }
                        if role == "user" {
                            saw_user = true;
                            if prev_role == Some("user") {
                                return Err("consecutive chat user messages".into());
                            }
                            if let Some(arr) = m["content"].as_array()
                                && arr.is_empty()
                            {
                                return Err("empty chat user content array".into());
                            }
                        }
                        if role == "assistant" {
                            if m.get("reasoning_content").and_then(Value::as_str) == Some("") {
                                return Err("synthetic empty reasoning_content".into());
                            }
                            if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                                for tc in calls {
                                    let name = tc["function"]["name"].as_str().unwrap_or_default();
                                    if !declared.contains(name) {
                                        return Err(format!("undeclared chat tool_call: {name}"));
                                    }
                                }
                            }
                        }
                        prev_role = Some(role);
                    }
                    if !saw_user {
                        return Err("missing chat user message".into());
                    }
                    if first_non_system_role != Some("user") {
                        return Err(format!(
                            "first non-system chat message must be user, got {first_non_system_role:?}"
                        ));
                    }
                    Ok(())
                }
                "anthropic-messages" => {
                    let msgs = body["messages"]
                        .as_array()
                        .ok_or("missing anthropic messages array")?;
                    if msgs.first().and_then(|m| m["role"].as_str()) != Some("user") {
                        return Err("anthropic messages must start with role=user".into());
                    }
                    if body["messages"].to_string().contains("[Conversation context]") {
                        return Err("unexpected [Conversation context] shim on anthropic".into());
                    }
                    let mut prev_role: Option<&str> = None;
                    for m in msgs {
                        let role = m["role"].as_str().unwrap_or_default();
                        if prev_role == Some(role) {
                            return Err(format!("consecutive anthropic {role} messages"));
                        }
                        if role == "assistant"
                            && let Some(arr) = m["content"].as_array()
                        {
                            for (idx, b) in arr.iter().enumerate() {
                                if idx > 0
                                    && matches!(
                                        b["type"].as_str(),
                                        Some("thinking" | "redacted_thinking")
                                    )
                                {
                                    return Err("mid-message thinking block in anthropic assistant".into());
                                }
                                if b["type"].as_str() == Some("tool_use") {
                                    let name = b["name"].as_str().unwrap_or_default();
                                    if !declared.contains(name) {
                                        return Err(format!("undeclared anthropic tool_use: {name}"));
                                    }
                                }
                            }
                        }
                        prev_role = Some(role);
                    }
                    if body.get("thinking").and_then(|t| t["type"].as_str()) == Some("enabled") {
                        let last_pure_user = msgs.iter().rposition(|m| {
                            m["role"].as_str() == Some("user")
                                && m["content"].as_array().is_some_and(|arr| {
                                    !arr.is_empty()
                                        && arr.iter().all(|b| b["type"].as_str() != Some("tool_result"))
                                })
                        });
                        let tail_start = last_pure_user.map_or(0, |i| i + 1);
                        for m in &msgs[tail_start..] {
                            if m["role"].as_str() == Some("assistant") {
                                let first_ty = m["content"]
                                    .as_array()
                                    .and_then(|arr| arr.first())
                                    .and_then(|b| b["type"].as_str());
                                if !matches!(first_ty, Some("thinking" | "redacted_thinking")) {
                                    return Err("thinking enabled with unsigned tail assistant".into());
                                }
                            }
                        }
                    }
                    Ok(())
                }
                "openai-responses" => {
                    let items = body["input"]
                        .as_array()
                        .ok_or("missing responses input array")?;
                    let mut saw_user = false;
                    for item in items {
                        if item["type"].as_str() == Some("message")
                            && item["role"].as_str() == Some("user")
                        {
                            saw_user = true;
                        }
                        if item["type"].as_str() == Some("function_call") {
                            let name = item["name"].as_str().unwrap_or_default();
                            if !declared.contains(name) {
                                return Err(format!("undeclared responses function_call: {name}"));
                            }
                        }
                    }
                    if !saw_user {
                        return Err("missing responses user input".into());
                    }
                    Ok(())
                }
                other => Err(format!("unknown backend {other}")),
            }
        }

        fn sse_text(backend: &str, text: &str) -> String {
            match backend {
                "chat-completions" => format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]}),
                    json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 50, "completion_tokens": 10}})
                ),
                "anthropic-messages" => format!(
                    concat!(
                        "event: message_start\ndata: {}\n\n",
                        "event: content_block_start\ndata: {}\n\n",
                        "event: content_block_delta\ndata: {}\n\n",
                        "event: content_block_delta\ndata: {}\n\n",
                        "event: content_block_stop\ndata: {}\n\n",
                        "event: content_block_start\ndata: {}\n\n",
                        "event: content_block_delta\ndata: {}\n\n",
                        "event: content_block_stop\ndata: {}\n\n",
                        "event: message_delta\ndata: {}\n\n",
                        "event: message_stop\ndata: {}\n\n",
                    ),
                    json!({"type": "message_start", "message": {"usage": {"input_tokens": 50, "output_tokens": 1}}}),
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "thought"}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig_goal_ok"}}),
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                    json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": text}}),
                    json!({"type": "content_block_stop", "index": 1}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 10}}),
                    json!({"type": "message_stop"}),
                ),
                "openai-responses" => format!(
                    "data: {}\n\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text}),
                    json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 10}}}),
                ),
                other => panic!("unsupported backend {other}"),
            }
        }

        fn sse_tool_calls(backend: &str, calls: &[(&str, &str, &str)]) -> String {
            match backend {
                "chat-completions" => {
                    let mut frames = String::new();
                    for (idx, (id, name, args)) in calls.iter().enumerate() {
                        frames.push_str(&format!(
                            "data: {}\n\n",
                            json!({
                                "choices": [{
                                    "index": 0,
                                    "delta": {
                                        "tool_calls": [{
                                            "index": idx,
                                            "id": id,
                                            "type": "function",
                                            "function": {"name": name, "arguments": args}
                                        }]
                                    },
                                    "finish_reason": null
                                }]
                            })
                        ));
                    }
                    frames.push_str(&format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({
                            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                            "usage": {"prompt_tokens": 50, "completion_tokens": 15}
                        })
                    ));
                    frames
                }
                "anthropic-messages" => {
                    let mut frames = format!(
                        concat!(
                            "event: message_start\ndata: {}\n\n",
                            "event: content_block_start\ndata: {}\n\n",
                            "event: content_block_delta\ndata: {}\n\n",
                            "event: content_block_delta\ndata: {}\n\n",
                            "event: content_block_stop\ndata: {}\n\n",
                        ),
                        json!({"type": "message_start", "message": {"usage": {"input_tokens": 50, "output_tokens": 1}}}),
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "calling tools"}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig_tool_ok"}}),
                        json!({"type": "content_block_stop", "index": 0}),
                    );
                    for (idx, (id, name, args)) in calls.iter().enumerate() {
                        let block_idx = idx + 1;
                        frames.push_str(&format!(
                            concat!(
                                "event: content_block_start\ndata: {}\n\n",
                                "event: content_block_delta\ndata: {}\n\n",
                                "event: content_block_stop\ndata: {}\n\n",
                            ),
                            json!({"type": "content_block_start", "index": block_idx, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
                            json!({"type": "content_block_delta", "index": block_idx, "delta": {"type": "input_json_delta", "partial_json": args}}),
                            json!({"type": "content_block_stop", "index": block_idx}),
                        ));
                    }
                    frames.push_str(&format!(
                        "event: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n",
                        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 15}}),
                        json!({"type": "message_stop"}),
                    ));
                    frames
                }
                "openai-responses" => {
                    let mut frames = String::new();
                    for (idx, (id, name, args)) in calls.iter().enumerate() {
                        frames.push_str(&format!(
                            "data: {}\n\ndata: {}\n\n",
                            json!({"type": "response.output_item.added", "output_index": idx, "item": {"type": "function_call", "call_id": id, "name": name}}),
                            json!({"type": "response.output_item.done", "output_index": idx, "item": {"type": "function_call", "call_id": id, "name": name, "arguments": args}}),
                        ));
                    }
                    frames.push_str(&format!(
                        "data: {}\n\n",
                        json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 15}}})
                    ));
                    frames
                }
                other => panic!("unsupported backend {other}"),
            }
        }

        fn sse_invalid_request(backend: &str) -> String {
            if backend == "anthropic-messages" {
                "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request\",\"message\":\"rejected\"}}\n\n"
                    .to_owned()
            } else {
                "data: {\"error\":{\"type\":\"invalid_request\",\"message\":\"rejected\"}}\n\n"
                    .to_owned()
            }
        }

        fn collect_all_strings(val: &Value, out: &mut String) {
            match val {
                Value::String(s) => {
                    out.push_str(s);
                    out.push('\n');
                }
                Value::Array(arr) => {
                    for v in arr {
                        collect_all_strings(v, out);
                    }
                }
                Value::Object(map) => {
                    for v in map.values() {
                        collect_all_strings(v, out);
                    }
                }
                _ => {}
            }
        }

        for (backend, api_backend) in [
            ("chat-completions", "chat_completions"),
            ("anthropic-messages", "anthropic"),
            ("openai-responses", "responses"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop_server = Arc::new(AtomicBool::new(false));
            let stop_c = Arc::clone(&stop_server);
            let rejected_reasons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let rej_c = Arc::clone(&rejected_reasons);
            let saw_compaction_req = Arc::new(AtomicUsize::new(0));
            let sc_c = Arc::clone(&saw_compaction_req);
            let saw_post_compact_board_notice = Arc::new(AtomicUsize::new(0));
            let spc_c = Arc::clone(&saw_post_compact_board_notice);
            let saw_anthropic_thinking_post_compact = Arc::new(AtomicUsize::new(0));
            let sat_c = Arc::clone(&saw_anthropic_thinking_post_compact);
            let main_step = Arc::new(AtomicUsize::new(0));
            let ms_c = Arc::clone(&main_step);
            let backend_owned = backend.to_owned();

            let srv_thread = std::thread::spawn(move || {
                while !stop_c.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let mut content_len = 0usize;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_err()
                            || line == "\r\n"
                            || line.is_empty()
                        {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body_bytes = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body_bytes);
                    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
                    let mut plain_text = String::new();
                    collect_all_strings(&body, &mut plain_text);

                    let sse = if let Err(reason) = validate_strict_wire(&backend_owned, &body) {
                        rej_c.lock().unwrap().push(reason);
                        sse_invalid_request(&backend_owned)
                    } else if plain_text.contains("generating the session title") {
                        sse_text(&backend_owned, r#"{"session_title":"Post-compaction goal"}"#)
                    } else if plain_text.contains("<context_units>") {
                        sc_c.fetch_add(1, Ordering::SeqCst);
                        let mut unit_ids: Vec<String> = Vec::new();
                        for tok in plain_text.split_whitespace() {
                            let clean = tok
                                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                            if clean.starts_with("u_")
                                && !clean[2..].is_empty()
                                && clean[2..].chars().all(|c| c.is_ascii_digit())
                                && !unit_ids.iter().any(|u| u == clean)
                            {
                                unit_ids.push(clean.to_owned());
                            }
                        }
                        let start_u = unit_ids
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "u_1".to_owned());
                        let end_u = unit_ids
                            .last()
                            .cloned()
                            .unwrap_or_else(|| start_u.clone());
                        let plan = json!({
                            "spans": [{
                                "action": "compact",
                                "startUnitId": start_u,
                                "endUnitId": end_u,
                                "summary": "Earlier progress summarized cleanly.",
                                "preservedRefs": []
                            }]
                        })
                        .to_string();
                        sse_text(&backend_owned, &plan)
                    } else if plain_text.contains("Goal completion auditor")
                        || plain_text.contains("missing_evidence")
                    {
                        sse_text(
                            &backend_owned,
                            r#"{"verified":true,"missing_evidence":""}"#,
                        )
                    } else {
                        let step = ms_c.fetch_add(1, Ordering::SeqCst);
                        match step {
                            // Turn 1 Step 1: seed task_board (`lastUpdatedMsgIndex >= 0`) so post-compaction
                            // step genuinely emits `task_board_notice(reason="compacted")`!
                            0 => {
                                let tb_args = json!({
                                    "action": "update",
                                    "items": [{
                                        "id": "t1",
                                        "title": "Verify post-compaction Goal",
                                        "status": "pending"
                                    }]
                                })
                                .to_string();
                                sse_tool_calls(
                                    &backend_owned,
                                    &[("call_tb_seed", "task_board", &tb_args)],
                                )
                            }
                            // Turn 1 Step 2: finish Turn 1 cleanly in Normal mode (zero background races).
                            1 => sse_text(&backend_owned, "Task board seeded."),
                            // Post-compaction Goal Step 1 (woken via `/goal set` `post_to_inbox`, ZERO raw user msgs!):
                            // verify compacted anchor + `task_board_notice(reason="compacted")`, then complete task + Goal.
                            2 => {
                                if plain_text.contains("Earlier progress summarized cleanly.")
                                    && plain_text.contains("<task_board rev=\"1\"")
                                    && plain_text.contains("Verify post-compaction Goal")
                                {
                                    spc_c.fetch_add(1, Ordering::SeqCst);
                                }
                                if backend_owned == "anthropic-messages"
                                    && body.get("thinking").and_then(|t| t["type"].as_str())
                                        == Some("enabled")
                                {
                                    sat_c.fetch_add(1, Ordering::SeqCst);
                                }
                                let tb_done = json!({
                                    "action": "update",
                                    "items": [{
                                        "id": "t1",
                                        "title": "Verify post-compaction Goal",
                                        "status": "done"
                                    }]
                                })
                                .to_string();
                                let goal_done = json!({
                                    "status": "complete",
                                    "completion_report": "Post-compaction work and verification complete."
                                })
                                .to_string();
                                sse_tool_calls(
                                    &backend_owned,
                                    &[
                                        ("call_tb_done", "task_board", &tb_done),
                                        ("call_goal_done", "update_goal", &goal_done),
                                    ],
                                )
                            }
                            // Post-compaction Goal Step 2: final reply triggering real Goal completion auditor critic.
                            _ => sse_text(&backend_owned, "Post-compaction goal completed."),
                        }
                    };

                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });

            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("grow-home");
            let ws = dir.path().join("workspace");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(
                home.join("config.toml"),
                format!(
                    r#"
[models]
default = "prov/m1"

[goal]
verify_completion = true

[provider.prov]
api_backend = "{api_backend}"

[provider.prov.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.prov.models."m1"]
model = "m1"
context_window = 200000
max_output_tokens = 16000
reasoning_efforts = ["low", "medium", "high"]
"#
                ),
            )
            .unwrap();

            let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
            let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
            let mut rx = ctrl.subscribe();
            let sid = format!("sess-post-compact-{backend}");
            ctrl.new_session(NewSessionParams {
                session_id: Some(sid.clone()),
                permission_mode: Some(PermissionMode::AlwaysApprove),
                behavior: Some(BehaviorId::Normal),
                ..Default::default()
            })
            .await
            .unwrap();
            ctrl.switch_model("prov/m1", Some(ReasoningEffort::High))
                .await
                .unwrap();

            // 1. Run Turn 1 in Normal mode to seed a real `task_board` item + compressible history.
            ctrl.submit_prompt(
                vec![ContentPart::text(format!(
                    "Prepare large task context {}",
                    "X".repeat(1_200)
                ))],
                false,
            )
            .await
            .unwrap();
            let turn1_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut turn1_done = false;
            while tokio::time::Instant::now() < turn1_deadline {
                let rem = turn1_deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, rx.recv()).await {
                    Ok(Ok(env)) => match env.event {
                        RuntimeEvent::TurnFailed { code, message, .. } => {
                            panic!("Turn 1 failed on {backend}: [{code}] {message}");
                        }
                        RuntimeEvent::TurnCompleted { .. } => {
                            turn1_done = true;
                            break;
                        }
                        _ => {}
                    },
                    _ => break,
                }
            }
            assert!(turn1_done, "Turn 1 must complete cleanly on {backend}");

            // 2. Compact all Turn 1 units while idle (`u_1..u_N` -> ZERO raw `user` messages remain).
            ctrl.compact_session(None).await.unwrap();
            let comp_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut comp_done = false;
            while tokio::time::Instant::now() < comp_deadline {
                let rem = comp_deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, rx.recv()).await {
                    Ok(Ok(env)) => match env.event {
                        RuntimeEvent::CompactionSettled { compacted, .. } => {
                            assert!(
                                compacted,
                                "CompactionSettled must report compacted=true on {backend}"
                            );
                            comp_done = true;
                            break;
                        }
                        _ => {}
                    },
                    _ => break,
                }
            }
            assert!(comp_done, "CompactionCompleted must fire on {backend}");
            assert_eq!(
                saw_compaction_req.load(Ordering::SeqCst),
                1,
                "compaction sideband must run once on {backend}"
            );

            // 3. Start Goal via `/goal set` (`post_to_inbox("goal", "[Goal Started]...")` with ZERO new user msg!).
            //    Post-compaction turn must carry `compacted_context_anchor` + `task_board_notice(reason="compacted")`,
            //    pass strict wire validation, run the real Goal critic, and settle to `GoalStatus::Completed`.
            ctrl.execute_goal_slash_for(None, "set Finish post-compaction objective")
                .await
                .unwrap();

            let goal_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut post_compact_turn_completed = false;
            let mut goal_completed_event = false;
            while tokio::time::Instant::now() < goal_deadline
                && !(post_compact_turn_completed && goal_completed_event)
            {
                let rem = goal_deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, rx.recv()).await {
                    Ok(Ok(env)) => match env.event {
                        RuntimeEvent::TurnFailed { code, message, .. } => {
                            panic!(
                                "post-compaction Goal turn failed on {backend}: [{code}] {message}"
                            );
                        }
                        RuntimeEvent::TurnCompleted { .. } => {
                            post_compact_turn_completed = true;
                        }
                        RuntimeEvent::GoalUpdated(Some(g))
                            if g.status == GoalStatus::Completed =>
                        {
                            goal_completed_event = true;
                        }
                        _ => {}
                    },
                    _ => break,
                }
            }

            assert!(
                rejected_reasons.lock().unwrap().is_empty(),
                "strict wire validator rejected request on {backend}: {:?}",
                rejected_reasons.lock().unwrap()
            );
            assert!(
                post_compact_turn_completed,
                "post-compaction Goal turn must emit TurnCompleted on {backend}"
            );
            assert!(
                goal_completed_event,
                "post-compaction Goal must settle to GoalStatus::Completed on {backend}"
            );
            assert_eq!(
                saw_post_compact_board_notice.load(Ordering::SeqCst),
                1,
                "post-compaction Goal step must carry compacted anchor AND task_board_notice(reason=compacted) on {backend}"
            );
            if backend == "anthropic-messages" {
                assert_eq!(
                    saw_anthropic_thinking_post_compact.load(Ordering::SeqCst),
                    1,
                    "Anthropic Extended Thinking must stay enabled after compaction"
                );
            }
            let snap = ctrl.snapshot().await.unwrap();
            assert_eq!(
                snap.goal.as_ref().map(|g| g.status),
                Some(GoalStatus::Completed),
                "authoritative snapshot Goal status must be Completed on {backend}"
            );

            ctrl.shutdown().await;
            stop_server.store(true, Ordering::SeqCst);
            let _ = srv_thread.join();
        }
    }

    #[tokio::test]
    async fn live_runtime_target_closed_hint_and_conversation_terminate_slot_reclamation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use solaris_agent::{ModelStream, Protocol};

        struct MockTerminateProtocol {
            main_step: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl Protocol for MockTerminateProtocol {
            async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
                let msgs = req["payload"]["messages"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let last_msg = msgs
                    .last()
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str);
                if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                    let text = r#"{"session_title":"Target closed test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": {"input": 0, "output": 0}
                        })),
                    ])));
                }
                let sys = msgs
                    .first()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let is_main = sys.contains("<conversation_coordination>");
                let events = if !is_main {
                    vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "child finished"})),
                        Ok(json!({
                            "type": "result",
                            "text": "child finished",
                            "stop": "stop",
                            "usage": {"input": 20, "output": 10}
                        })),
                    ]
                } else {
                    let step = self.main_step.fetch_add(1, Ordering::SeqCst);
                    let tool_res = |id: &str, name: &str, args: &str| {
                        vec![Ok(json!({
                            "type": "result",
                            "text": "",
                            "toolCalls": [{"id": id, "name": name, "arguments": args}],
                            "stop": "tools",
                            "usage": {"input": 20, "output": 10}
                        }))]
                    };
                    match step {
                        0 => tool_res(
                            "sp_e",
                            "conversation_spawn",
                            "{\"profileId\":\"explore\",\"conversationId\":\"c_exp\",\"prompt\":\"inspect\"}",
                        ),
                        1 => tool_res(
                            "obs_e",
                            "conversation_observe",
                            "{\"conversationIds\":[\"c_exp\"],\"wait\":true,\"timeoutMs\":3000}",
                        ),
                        2 => tool_res(
                            "send_closed_e",
                            "conversation_send",
                            "{\"targetId\":\"c_exp\",\"content\":\"follow up\"}",
                        ),
                        3 => tool_res(
                            "sp_c",
                            "conversation_spawn",
                            "{\"profileId\":\"coder\",\"conversationId\":\"c_cod\",\"prompt\":\"edit\"}",
                        ),
                        4 => tool_res(
                            "obs_c",
                            "conversation_observe",
                            "{\"conversationIds\":[\"c_cod\"],\"wait\":true,\"timeoutMs\":3000}",
                        ),
                        5 => tool_res(
                            "terminate_c",
                            "conversation_terminate",
                            "{\"targetId\":\"c_cod\"}",
                        ),
                        _ => vec![
                            Ok(json!({"type": "delta", "kind": "text", "text": "all done"})),
                            Ok(json!({
                                "type": "result",
                                "text": "all done",
                                "stop": "stop",
                                "usage": {"input": 20, "output": 10}
                            })),
                        ],
                    }
                };
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "mock/m-1"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-1"]
model = "m-1"
context_window = 128000
max_output_tokens = 4096
"#,
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let proto: Arc<dyn Protocol> = Arc::new(MockTerminateProtocol {
            main_step: AtomicUsize::new(0),
        });
        let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            permission_mode: Some(PermissionMode::AlwaysApprove),
            behavior: Some(BehaviorId::Normal),
            ..Default::default()
        })
        .await
        .unwrap();

        // Root profile mounts `conversation_terminate`, `conversation_configure`, and `conversation_delegate`.
        let root_tools: Vec<String> = {
            let st = ctrl.require_active().await.unwrap();
            st.session
                .list_tools(Some("main"), None)
                .unwrap()
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        assert!(
            root_tools.iter().any(|t| t == "conversation_terminate"),
            "root Grow profile must mount conversation_terminate"
        );
        assert!(
            root_tools.iter().any(|t| t == "conversation_configure"),
            "root Grow profile must mount conversation_configure"
        );
        assert!(
            root_tools.iter().any(|t| t == "conversation_delegate"),
            "root Grow profile must mount conversation_delegate"
        );

        ctrl.submit_prompt(
            vec![ContentPart::text("exercise target-closed and terminate")],
            false,
        )
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut main_completed = false;
        let mut send_closed_error: Option<String> = None;
        let mut saw_coder_closed = false;
        while tokio::time::Instant::now() < deadline && !main_completed {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        tool_name,
                        status: ToolCallLifecycle::Failed,
                        output_text,
                        is_error: true,
                        ..
                    } if conversation_id == "main" && tool_name == "conversation_send" => {
                        send_closed_error = output_text;
                    }
                    RuntimeEvent::SubagentUpdated(entry)
                        if entry.conversation_id == "c_cod" && entry.lifecycle == "closed" =>
                    {
                        saw_coder_closed = true;
                    }
                    RuntimeEvent::TurnCompleted { conversation_id, .. }
                        if conversation_id == "main" =>
                    {
                        main_completed = true;
                    }
                    RuntimeEvent::TurnFailed {
                        conversation_id,
                        code,
                        message,
                        ..
                    } if conversation_id == "main" => {
                        panic!("main turn failed unexpectedly: [{code}] {message}");
                    }
                    _ => {}
                },
                _ => break,
            }
        }

        assert!(main_completed, "main turn must complete cleanly");
        let err_msg = send_closed_error
            .expect("RuntimeEvent::ToolCallState must surface failed conversation_send error");
        assert!(
            err_msg.contains("ephemeral") && err_msg.contains("conversation_ask"),
            "Watch projection must surface structured target-closed hint, got: {err_msg}"
        );
        assert!(
            saw_coder_closed,
            "conversation_terminate must transition persistent coder child to lifecycle=closed"
        );

        // Leaf profiles (`explore` and `coder`) must NOT mount `conversation_terminate`,
        // `conversation_configure`, or `conversation_delegate`.
        let st = ctrl.require_active().await.unwrap();
        for leaf_cid in ["c_exp", "c_cod"] {
            let leaf_tools: Vec<String> = st
                .session
                .list_tools(Some(leaf_cid), None)
                .unwrap()
                .into_iter()
                .map(|t| t.name)
                .collect();
            for forbidden in [
                "conversation_terminate",
                "conversation_configure",
                "conversation_delegate",
            ] {
                assert!(
                    !leaf_tools.iter().any(|t| t == forbidden),
                    "leaf profile conversation '{leaf_cid}' must NOT mount {forbidden}"
                );
            }
            assert_eq!(
                st.session
                    .conversation(leaf_cid)
                    .unwrap()
                    .record()
                    .unwrap()["lifecycle"],
                json!("closed")
            );
        }

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn live_runtime_subagent_spawn_inheritance_overrides_and_midflight_configure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use solaris_agent::{ModelStream, Protocol};

        struct MockSubagentControlProtocol {
            main_step: AtomicUsize,
            cfg_child_step: AtomicUsize,
            cfg_child_in_step0: Arc<tokio::sync::Notify>,
            cfg_child_release_step0: Arc<tokio::sync::Notify>,
            main_sys_prompt: parking_lot::Mutex<Option<String>>,
            child_wire_calls: parking_lot::Mutex<Vec<(String, String, Option<String>)>>,
        }

        #[async_trait::async_trait]
        impl Protocol for MockSubagentControlProtocol {
            async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
                let msgs = req["payload"]["messages"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let last_msg = msgs
                    .last()
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str);
                if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                    let text = r#"{"session_title":"Subagent model control test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": {"input": 0, "output": 0}
                        })),
                    ])));
                }
                if last_msg.is_some_and(|s| s.contains("<delegated_task>")) {
                    let text = r#"{"child_title":"Scripted child"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": {"input": 0, "output": 0}
                        })),
                    ])));
                }
                let sys = msgs
                    .first()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let is_main = sys.contains("<conversation_coordination>");
                let wire_model = req["payload"]["model"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let wire_effort = req["payload"]
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned);

                if !is_main {
                    let first_user = msgs
                        .iter()
                        .find(|m| m["role"].as_str() == Some("user"))
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    self.child_wire_calls.lock().push((
                        first_user.clone(),
                        wire_model,
                        wire_effort,
                    ));
                    if first_user == "cfg_active_prompt" {
                        let cstep = self.cfg_child_step.fetch_add(1, Ordering::SeqCst);
                        if cstep == 0 {
                            self.cfg_child_in_step0.notify_one();
                            self.cfg_child_release_step0.notified().await;
                            // Execute one fast tool call so Solaris crosses a safe step boundary
                            // and drains the queued `conversation_configure` before step 1!
                            return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                                "type": "result",
                                "text": "",
                                "toolCalls": [{
                                    "id": "cfg_child_ls",
                                    "name": "list_dir",
                                    "arguments": "{\"target_directory\":\".\"}"
                                }],
                                "stop": "tools",
                                "usage": {"input": 10, "output": 5}
                            }))])));
                        }
                    }
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "child ok"})),
                        Ok(json!({
                            "type": "result",
                            "text": "child ok",
                            "stop": "stop",
                            "usage": {"input": 10, "output": 5}
                        })),
                    ])));
                }

                {
                    let mut slot = self.main_sys_prompt.lock();
                    if slot.is_none() {
                        *slot = Some(sys.to_owned());
                    }
                }
                let step = self.main_step.fetch_add(1, Ordering::SeqCst);
                let tool_res = |id: &str, name: &str, args: &str| {
                    vec![Ok(json!({
                        "type": "result",
                        "text": "",
                        "toolCalls": [{"id": id, "name": name, "arguments": args}],
                        "stop": "tools",
                        "usage": {"input": 20, "output": 10}
                    }))]
                };
                let events = match step {
                    // 0. Spawn without model/effort -> inherits live parent (`mock/m-pro`, `max`).
                    0 => tool_res(
                        "sp_inherit",
                        "conversation_spawn",
                        "{\"profileId\":\"coder\",\"conversationId\":\"c_inherit\",\"prompt\":\"inherit_prompt\"}",
                    ),
                    // 1. Explicit model + effort override (`mock/m-default`, `low`).
                    1 => tool_res(
                        "sp_override",
                        "conversation_spawn",
                        "{\"profileId\":\"explore\",\"conversationId\":\"c_override\",\"model\":\"mock/m-default\",\"effort\":\"low\",\"prompt\":\"override_prompt\"}",
                    ),
                    // 2. Explicit model + effort: null (clears effort).
                    2 => tool_res(
                        "sp_clear",
                        "conversation_spawn",
                        "{\"profileId\":\"explore\",\"conversationId\":\"c_clear\",\"model\":\"mock/m-default\",\"effort\":null,\"prompt\":\"clear_prompt\"}",
                    ),
                    // 3. Invalid effort on explicit non-reasoning model (Phase 1 preflight).
                    3 => tool_res(
                        "sp_bad",
                        "conversation_spawn",
                        "{\"profileId\":\"explore\",\"conversationId\":\"c_bad\",\"model\":\"mock/m-lite\",\"effort\":\"high\",\"prompt\":\"bad_prompt\"}",
                    ),
                    // 4. Omit `model` with `effort: "low"` on worktree-isolated `coder`:
                    //    Solaris Phase 1 passes against profile default (`mock/m-default` supports `low`),
                    //    then `build_spawn_resolver` redirects to `parent_model` (`mock/m-pro` only supports
                    //    `medium`/`max`) and fails fast BEFORE creating any worktree!
                    4 => tool_res(
                        "sp_bad_redirect",
                        "conversation_spawn",
                        "{\"profileId\":\"coder\",\"conversationId\":\"c_bad_redirect\",\"effort\":\"low\",\"prompt\":\"bad_redirect_prompt\"}",
                    ),
                    // 5. Spawn persistent coder on `mock/m-default` + `low`, pausing inside step 0.
                    5 => tool_res(
                        "sp_cfg",
                        "conversation_spawn",
                        "{\"profileId\":\"coder\",\"conversationId\":\"c_cfg\",\"model\":\"mock/m-default\",\"effort\":\"low\",\"prompt\":\"cfg_active_prompt\"}",
                    ),
                    // 6. Wait until `c_cfg` is genuinely active mid-turn, then queue `conversation_configure`!
                    6 => {
                        self.cfg_child_in_step0.notified().await;
                        tool_res(
                            "cfg_queued",
                            "conversation_configure",
                            "{\"targetId\":\"c_cfg\",\"model\":\"mock/m-pro\",\"effort\":\"max\"}",
                        )
                    }
                    // 7. Release `c_cfg` so it crosses step boundary onto `mock/m-pro` + `max`,
                    //    and wait specifically on `c_cfg` until it settles to `idle`.
                    7 => {
                        self.cfg_child_release_step0.notify_one();
                        tool_res(
                            "obs_cfg",
                            "conversation_observe",
                            "{\"conversationIds\":[\"c_cfg\"],\"wait\":true,\"timeoutMs\":5000}",
                        )
                    }
                    // 8. While `c_cfg` is now idle, apply immediate `conversation_configure` clearing effort.
                    8 => tool_res(
                        "cfg_immediate",
                        "conversation_configure",
                        "{\"targetId\":\"c_cfg\",\"model\":\"mock/m-lite\",\"effort\":null}",
                    ),
                    _ => vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "control flow complete"})),
                        Ok(json!({
                            "type": "result",
                            "text": "control flow complete",
                            "stop": "stop",
                            "usage": {"input": 20, "output": 10}
                        })),
                    ],
                };
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "mock/m-default"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-default"]
model = "m-default"
context_window = 128000
max_output_tokens = 4096
reasoning_efforts = ["low", "high"]

[provider.mock.models."m-pro"]
model = "m-pro"
context_window = 256000
max_output_tokens = 8192
reasoning_efforts = ["medium", "max"]

[provider.mock.models."m-lite"]
model = "m-lite"
context_window = 64000
max_output_tokens = 4096
reasoning_efforts = []
"#,
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let proto = Arc::new(MockSubagentControlProtocol {
            main_step: AtomicUsize::new(0),
            cfg_child_step: AtomicUsize::new(0),
            cfg_child_in_step0: Arc::new(tokio::sync::Notify::new()),
            cfg_child_release_step0: Arc::new(tokio::sync::Notify::new()),
            main_sys_prompt: parking_lot::Mutex::new(None),
            child_wire_calls: parking_lot::Mutex::new(Vec::new()),
        });
        let proto_ref = Arc::clone(&proto);
        let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            permission_mode: Some(PermissionMode::AlwaysApprove),
            behavior: Some(BehaviorId::Normal),
            ..Default::default()
        })
        .await
        .unwrap();

        // Switch main to `mock/m-pro` + `ReasoningEffort::Max` before submitting prompt.
        ctrl.switch_model("mock/m-pro", Some(ReasoningEffort::Max))
            .await
            .unwrap();

        ctrl.submit_prompt(
            vec![ContentPart::text("exercise subagent model and effort control")],
            false,
        )
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut main_completed = false;
        let mut bad_effort_err: Option<String> = None;
        let mut bad_redirect_err: Option<String> = None;
        let mut queued_cfg_out: Option<Value> = None;
        let mut immediate_cfg_out: Option<Value> = None;
        let mut subagent_updates: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        while tokio::time::Instant::now() < deadline && !main_completed {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        status: ToolCallLifecycle::Failed,
                        output_text,
                        ..
                    } if conversation_id == "main" && call_id == "sp_bad" => {
                        bad_effort_err = output_text;
                    }
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        status: ToolCallLifecycle::Failed,
                        output_text,
                        ..
                    } if conversation_id == "main" && call_id == "sp_bad_redirect" => {
                        bad_redirect_err = output_text;
                    }
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        status: ToolCallLifecycle::Completed,
                        raw_output,
                        ..
                    } if conversation_id == "main" && call_id == "cfg_queued" => {
                        queued_cfg_out = raw_output;
                    }
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        status: ToolCallLifecycle::Completed,
                        raw_output,
                        ..
                    } if conversation_id == "main" && call_id == "cfg_immediate" => {
                        immediate_cfg_out = raw_output;
                    }
                    RuntimeEvent::SubagentUpdated(entry) => {
                        subagent_updates.push((
                            entry.conversation_id,
                            entry.model,
                            entry.effort,
                        ));
                    }
                    RuntimeEvent::TurnCompleted { conversation_id, .. }
                        if conversation_id == "main" =>
                    {
                        main_completed = true;
                    }
                    RuntimeEvent::TurnFailed {
                        conversation_id,
                        code,
                        message,
                        ..
                    } if conversation_id == "main" => {
                        panic!("main turn failed unexpectedly: [{code}] {message}");
                    }
                    _ => {}
                },
                _ => break,
            }
        }

        assert!(main_completed, "main turn must complete cleanly");

        // 1. Verify primary system prompt discloses configured models & reasoning efforts.
        let sys_prompt = proto_ref
            .main_sys_prompt
            .lock()
            .clone()
            .expect("main system prompt must be captured");
        assert!(sys_prompt.contains("## Available Models & Reasoning Efforts"));
        assert!(sys_prompt.contains("`mock/m-default`"));
        assert!(sys_prompt.contains("`mock/m-pro` (efforts: medium, max)"));
        assert!(sys_prompt.contains("`mock/m-lite` (no reasoning effort)"));

        // 2. Verify wire calls across inheritance, explicit override, explicit null clear, and safe-boundary switch.
        let wire_calls = proto_ref.child_wire_calls.lock().clone();
        assert!(
            wire_calls.contains(&(
                "inherit_prompt".to_owned(),
                "m-pro".to_owned(),
                Some("max".to_owned()),
            )),
            "child omitting model/effort must inherit parent's live (m-pro, max), got {wire_calls:?}"
        );
        assert!(
            wire_calls.contains(&(
                "override_prompt".to_owned(),
                "m-default".to_owned(),
                Some("low".to_owned()),
            )),
            "child with explicit model/effort must use (m-default, low), got {wire_calls:?}"
        );
        assert!(
            wire_calls.contains(&(
                "clear_prompt".to_owned(),
                "m-default".to_owned(),
                None,
            )),
            "child with effort=null must omit reasoningEffort on wire, got {wire_calls:?}"
        );
        let cfg_calls: Vec<(String, Option<String>)> = wire_calls
            .iter()
            .filter(|(p, _, _)| p == "cfg_active_prompt")
            .map(|(_, m, e)| (m.clone(), e.clone()))
            .collect();
        assert_eq!(
            cfg_calls,
            vec![
                ("m-default".to_owned(), Some("low".to_owned())),
                ("m-pro".to_owned(), Some("max".to_owned())),
            ],
            "queued conversation_configure must switch active child at safe step boundary"
        );

        // 3. Verify fast-fail `effort-not-allowed` (both Phase 1 and `build_spawn_resolver`
        //    pre-worktree redirect validation), `applied: "queued"`, and `applied: "immediate"`.
        let err_str = bad_effort_err.expect("sp_bad must fail with effort-not-allowed");
        assert!(
            err_str.contains("effort-not-allowed"),
            "expected effort-not-allowed error, got: {err_str}"
        );
        let redirect_err = bad_redirect_err
            .expect("sp_bad_redirect must hit build_spawn_resolver pre-worktree effort validation");
        assert!(
            redirect_err.contains("effort-not-allowed") && redirect_err.contains("mock/m-pro"),
            "expected resolver effort-not-allowed against redirected mock/m-pro, got: {redirect_err}"
        );
        assert_eq!(
            queued_cfg_out
                .as_ref()
                .and_then(|v| v.get("applied"))
                .and_then(Value::as_str),
            Some("queued"),
            "active child configure must report applied=queued, got: {queued_cfg_out:?}"
        );
        assert_eq!(
            immediate_cfg_out
                .as_ref()
                .and_then(|v| v.get("applied"))
                .and_then(Value::as_str),
            Some("immediate"),
            "idle child configure must report applied=immediate, got: {immediate_cfg_out:?}"
        );

        // 4. Verify WatchStream emitted SubagentUpdated with updated (model, effort) including clear to None.
        assert!(
            subagent_updates.iter().any(|(cid, m, e)| {
                cid == "c_cfg" && m.as_deref() == Some("mock/m-pro") && e.as_deref() == Some("max")
            }),
            "WatchStream must emit SubagentUpdated when boundary configure takes effect: {subagent_updates:?}"
        );
        assert!(
            subagent_updates.iter().any(|(cid, m, e)| {
                cid == "c_cfg" && m.as_deref() == Some("mock/m-lite") && e.is_none()
            }),
            "WatchStream must emit SubagentUpdated when immediate configure clears effort to None: {subagent_updates:?}"
        );

        // 5. Verify final persisted record on `c_cfg` and absence of `c_bad_redirect`.
        let st = ctrl.require_active().await.unwrap();
        assert!(
            st.session.conversation("c_bad_redirect").is_err(),
            "rejected pre-worktree spawn must not create child conversation"
        );
        let rec = st.session.conversation("c_cfg").unwrap().record().unwrap();
        assert_eq!(rec.pointer("/activeBinding/model"), Some(&json!("mock/m-lite")));
        assert!(
            rec.pointer("/activeBinding/effort")
                .is_none_or(Value::is_null),
            "c_cfg effort must be cleared, got: {:?}",
            rec.pointer("/activeBinding/effort")
        );

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn live_runtime_idle_spawn_and_conversation_delegate_projects_delegation_assigned_prompt() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use solaris_agent::{ModelStream, Protocol};

        struct MockDelegateProtocol {
            main_step: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl Protocol for MockDelegateProtocol {
            async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
                let msgs = req["payload"]["messages"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let last_msg = msgs
                    .last()
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str);
                if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                    let text = r#"{"session_title":"Delegation projection test"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": {"input": 0, "output": 0}
                        })),
                    ])));
                }
                if last_msg.is_some_and(|s| s.contains("<delegated_task>")) {
                    let text = r#"{"child_title":"Delegated child"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": text})),
                        Ok(json!({
                            "type": "result",
                            "text": text,
                            "stop": "stop",
                            "usage": {"input": 0, "output": 0}
                        })),
                    ])));
                }
                let sys = msgs
                    .first()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let is_main = sys.contains("<conversation_coordination>");
                if !is_main {
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "Delegated analysis complete."})),
                        Ok(json!({
                            "type": "result",
                            "text": "Delegated analysis complete.",
                            "stop": "stop",
                            "usage": {"input": 15, "output": 10}
                        })),
                    ])));
                }
                let step = self.main_step.fetch_add(1, Ordering::SeqCst);
                let tool_res = |id: &str, name: &str, args: &str| {
                    vec![Ok(json!({
                        "type": "result",
                        "text": "",
                        "toolCalls": [{"id": id, "name": name, "arguments": args}],
                        "stop": "tools",
                        "usage": {"input": 20, "output": 10}
                    }))]
                };
                let events = match step {
                    // 0. Spawn idle child WITHOUT `prompt`.
                    0 => tool_res(
                        "sp_idle",
                        "conversation_spawn",
                        "{\"profileId\":\"coder\",\"conversationId\":\"c_idle\"}",
                    ),
                    // 1. Formally delegate tracked work via `conversation_delegate`.
                    1 => tool_res(
                        "del_1",
                        "conversation_delegate",
                        "{\"targetId\":\"c_idle\",\"prompt\":\"Investigate schema v7 delegation\"}",
                    ),
                    // 2. Observe child completion.
                    2 => tool_res(
                        "obs_1",
                        "conversation_observe",
                        "{\"conversationIds\":[\"c_idle\"],\"wait\":true,\"timeoutMs\":5000}",
                    ),
                    _ => vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "Delegation verified."})),
                        Ok(json!({
                            "type": "result",
                            "text": "Delegation verified.",
                            "stop": "stop",
                            "usage": {"input": 20, "output": 10}
                        })),
                    ],
                };
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "mock/m-1"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-1"]
model = "m-1"
context_window = 128000
max_output_tokens = 4096
"#,
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let proto: Arc<dyn Protocol> = Arc::new(MockDelegateProtocol {
            main_step: AtomicUsize::new(0),
        });
        let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        let snap = ctrl
            .new_session(NewSessionParams {
                permission_mode: Some(PermissionMode::AlwaysApprove),
                behavior: Some(BehaviorId::Normal),
                ..Default::default()
            })
            .await
            .unwrap();
        let sid = snap.session_id.clone();

        ctrl.submit_prompt(vec![ContentPart::text("delegate to idle worker")], false)
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut main_completed = false;
        while tokio::time::Instant::now() < deadline && !main_completed {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::TurnCompleted { conversation_id, .. }
                        if conversation_id == "main" =>
                    {
                        main_completed = true;
                    }
                    RuntimeEvent::TurnFailed {
                        conversation_id,
                        code,
                        message,
                        ..
                    } if conversation_id == "main" => {
                        panic!("main turn failed unexpectedly: [{code}] {message}");
                    }
                    _ => {}
                },
                _ => break,
            }
        }
        assert!(main_completed, "main turn must complete cleanly");

        // 1. Child initial prompt & SubagentEntry description extract `delegation_assigned` prompt.
        let st = ctrl.require_active().await.unwrap();
        assert_eq!(
            read_conversation_initial_user_prompt(&st.session, "c_idle").as_deref(),
            Some("Investigate schema v7 delegation")
        );

        // 2. Paginated history projects child `delegation_assigned` as `role == "user"` and
        //    never leaks raw `role == "event"` records on either child or main!
        let child_page = ctrl
            .read_messages_page(&sid, "c_idle", HistoryPageQuery::Latest { limit: 10 }, None)
            .await
            .unwrap();
        assert!(
            child_page.messages.iter().any(|m| {
                m.role == "user" && m.text == "Investigate schema v7 delegation"
            }),
            "child history page must project delegation_assigned prompt as user message: {:?}",
            child_page.messages
        );
        assert!(
            child_page.messages.iter().all(|m| m.role != "event"),
            "raw role=event must never leak into child history page: {:?}",
            child_page.messages
        );

        let main_page = ctrl
            .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
            .await
            .unwrap();
        assert!(
            main_page.messages.iter().all(|m| m.role != "event"),
            "internal runtime events must never leak into main history page: {:?}",
            main_page.messages
        );

        // 3. Timeline catalog for child surfaces the delegated prompt.
        let child_catalog = ctrl.read_timeline_catalog(&sid, "c_idle").await.unwrap();
        assert!(
            child_catalog
                .iter()
                .any(|e| e.preview.contains("Investigate schema v7 delegation")),
            "child timeline catalog must include delegated prompt: {child_catalog:?}"
        );

        // 4. Full transcript export path (`read_all_messages_with_last_model_indexed`) matches.
        let (child_all, _) =
            read_all_messages_with_last_model_indexed(&*st.session, "c_idle", Some(&st.gate))
                .unwrap();
        assert!(
            child_all.iter().any(|m| {
                m.role == "user" && m.text == "Investigate schema v7 delegation"
            }),
            "offline export path must project child delegation_assigned prompt: {child_all:?}"
        );
        let (main_all, _) =
            read_all_messages_with_last_model_indexed(&*st.session, "main", Some(&st.gate))
                .unwrap();
        assert!(
            main_all.iter().all(|m| m.role != "event"),
            "offline export path must filter out internal runtime events on main: {main_all:?}"
        );

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn retry_config_only_watch_reload_updates_profiles_without_models_updated() {
        let workspace = tempfile::tempdir().unwrap();
        let grow_home = tempfile::tempdir().unwrap();
        let cfg_path = grow_home.path().join("config.toml");
        let base_toml = r#"
[models]
default = "mock/m1"

[provider.mock]
api_backend = "chat_completions"
[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:1/v1"

[provider.mock.models.m1]
name = "Mock 1"
context_window = 200000
"#;
        std::fs::write(
            &cfg_path,
            format!("{base_toml}\n[retry]\nmax_attempts = 9\ninitial_delay_ms = 500\nmax_delay_ms = 5000\n"),
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
        let ctrl = RuntimeController::new(
            workspace.path().to_path_buf(),
            Some(grow_home.path().to_path_buf()),
            cfg,
            None,
        );
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-retry-watch".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
        while rx.try_recv().is_ok() {}

        std::fs::write(
            &cfg_path,
            format!("{base_toml}\n[retry]\nmax_attempts = 6\ninitial_delay_ms = 250\nmax_delay_ms = 4000\nstream_idle_timeout_ms = 0\n"),
        )
        .unwrap();
        let domains = ctrl
            .reconcile_from_disk_with_hint(WatchDiff {
                config_changed: true,
                skills_changed: false,
                hooks_changed: false,
                agents_changed: false,
            })
            .await
            .unwrap();
        assert_eq!(domains, vec![ConfigDomain::Retry]);

        let mut saw_models_updated = false;
        while let Ok(env) = rx.try_recv() {
            if matches!(env.event, RuntimeEvent::ModelsUpdated(_)) {
                saw_models_updated = true;
            }
        }
        assert!(
            !saw_models_updated,
            "config-only Retry reload must NOT emit RuntimeEvent::ModelsUpdated"
        );
        let updated_cfg = ctrl.config.read().clone();
        assert_eq!(updated_cfg.model_retry.max_attempts, 6);
        assert_eq!(updated_cfg.model_retry.initial_delay_ms, 250);
        assert_eq!(updated_cfg.model_retry.max_delay_ms, 4000);
        assert_eq!(updated_cfg.stream_idle_timeout_ms, None);

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn goal_started_image_only_and_concurrent_title_persistence_invariants() {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

        // 1. Active Goal via `/goal set` (`set_goal_for`) immediately seeds fallback title,
        //    persists to disk, emits `SessionTitleUpdated`, refines via `run_session_title`,
        //    and agrees across `build_runtime_snapshot` (terminal title) and `list_sessions` (`/resume`).
        let proto = ScriptedProtocol::new(vec![
            Ok(json!({ "text": "Working on goal", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Image reply", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
            Ok(json!({ "text": "Text follow-up reply", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        ]);
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg.clone(), Some(proto));
        let mut rx = ctrl.subscribe();

        let snap_goal = ctrl
            .new_session(NewSessionParams {
                session_id: Some("sess-goal-title".to_owned()),
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(snap_goal.title, "Untitled session");
        assert!(!snap_goal.manual_title);

        ctrl.set_goal_for(
            Some("sess-goal-title"),
            Some(GoalState::new("Ship v3 session naming consistency", None)),
        )
        .await
        .unwrap();

        let mut goal_titles = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while goal_titles.len() < 2 {
                if let Ok(env) = rx.recv().await
                    && env.session_id.as_deref() == Some("sess-goal-title")
                    && let RuntimeEvent::SessionTitleUpdated {
                        title, is_manual, ..
                    } = env.event
                {
                    goal_titles.push((title, is_manual));
                }
            }
        })
        .await
        .expect("active set_goal_for must emit fallback + async LLM SessionTitleUpdated");
        assert_eq!(
            goal_titles[0],
            ("Ship v3 session naming consistency".to_owned(), false)
        );
        assert_eq!(goal_titles[1], ("Scripted session title".to_owned(), false));

        let snap_after_goal = ctrl.snapshot_for(Some("sess-goal-title")).await.unwrap();
        assert_eq!(snap_after_goal.title, "Scripted session title");
        assert!(!snap_after_goal.manual_title);
        let listed = ctrl.list_sessions(Some(&ws)).unwrap();
        let entry = listed
            .iter()
            .find(|e| e.meta.id == "sess-goal-title")
            .expect("goal session listed");
        assert_eq!(entry.meta.resolved_title(), Some("Scripted session title"));

        // 2. Non-active Goal (`Paused`) on an untitled session MUST NOT claim title or spawn LLM.
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-paused-goal".to_owned()),
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let mut paused_goal = GoalState::new("Paused objective should not trigger LLM", None);
        paused_goal.status = GoalStatus::Paused;
        ctrl.set_goal_for(Some("sess-paused-goal"), Some(paused_goal))
            .await
            .unwrap();
        let paused_st = ctrl.session_state(Some("sess-paused-goal")).await.unwrap();
        assert!(
            !paused_st.title_generation_claimed.load(Ordering::Acquire),
            "Paused set_goal_for must NOT claim title_generation_claimed"
        );
        assert_eq!(paused_st.meta.read().title, None);
        // Snapshot still resolves the Goal objective as a bounded single-line title instead of "Untitled session".
        let paused_snap = ctrl.snapshot_for(Some("sess-paused-goal")).await.unwrap();
        assert_eq!(paused_snap.title, "Paused objective should not trigger LLM");
        assert!(!paused_snap.manual_title);

        // 3. Disjoint two-domain persistence: stale `persist_session_metadata` (`to_non_title_update_patch`)
        //    cannot revert a manual rename, and manual rename cannot clobber concurrent `goal_state`.
        let stale_meta_before_rename = paused_st.meta.read().clone();
        ctrl.rename_session("sess-paused-goal", "Pinned Manual Name")
            .await
            .unwrap();
        // Simulate a stale non-title writer committing an older snapshot with `title: None, manual_title: false`.
        persist_session_metadata(&paused_st.session, &stale_meta_before_rename).await;
        let persisted_after_stale = read_session_meta_in(&grow_home, "sess-paused-goal").unwrap();
        assert_eq!(persisted_after_stale.title.as_deref(), Some("Pinned Manual Name"));
        assert!(persisted_after_stale.has_manual_title());
        assert_eq!(
            persisted_after_stale.goal_state.as_ref().map(|g| g.status),
            Some(GoalStatus::Paused),
            "manual rename title-only patch must preserve goal_state on disk"
        );
        let manual_snap = ctrl.snapshot_for(Some("sess-paused-goal")).await.unwrap();
        assert_eq!(manual_snap.title, "Pinned Manual Name");
        assert!(manual_snap.manual_title);

        // 4. Image-only prompt records display summary in `last_prompt` without consuming
        //    `title_generation_claimed`, so a later text prompt still generates an LLM title.
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-image-only".to_owned()),
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        ctrl.submit_prompt_for(
            Some("sess-image-only"),
            vec![ContentPart::image(
                "image/png",
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
            )],
            false,
        )
        .await
        .unwrap();
        let img_st = ctrl.session_state(Some("sess-image-only")).await.unwrap();
        assert!(
            !img_st.title_generation_claimed.load(Ordering::Acquire),
            "image-only prompt must NOT consume semantic title claim"
        );
        assert!(
            img_st
                .meta
                .read()
                .last_prompt
                .as_deref()
                .is_some_and(|s| s.contains("image")),
            "image-only prompt must populate last_prompt for /resume visibility: {:?}",
            img_st.meta.read().last_prompt
        );
        let img_meta_disk = read_session_meta_in(&grow_home, "sess-image-only").unwrap();
        assert!(
            img_meta_disk.resolved_title().is_some(),
            "image-only session must resolve a non-empty title on disk"
        );
        // Wait for image-only turn to settle, then send a text prompt -> triggers fallback + LLM title.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if !is_root_conversation_active(&img_st.session) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        ctrl.submit_prompt_for(
            Some("sess-image-only"),
            vec![ContentPart::text("Explain the screenshot error")],
            false,
        )
        .await
        .unwrap();
        let mut img_titles = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while img_titles.len() < 2 {
                if let Ok(env) = rx.recv().await
                    && env.session_id.as_deref() == Some("sess-image-only")
                    && let RuntimeEvent::SessionTitleUpdated { title, .. } = env.event
                {
                    img_titles.push(title);
                }
            }
        })
        .await
        .expect("subsequent text prompt after image-only turn must generate fallback + LLM title");
        assert_eq!(img_titles[0], "Explain the screenshot error");
        assert_eq!(img_titles[1], "Scripted session title");

        ctrl.shutdown().await;
    }

    #[tokio::test]
    async fn goal_create_concurrent_in_flight_title_race_and_cold_disk_resume() {
        struct DelayedTitleProtocol {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            title_reply: String,
        }

        #[async_trait::async_trait]
        impl Protocol for DelayedTitleProtocol {
            async fn stream(
                &self,
                request: Value,
            ) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let raw = request.to_string();
                if raw.contains("generating the session title") {
                    self.started.notify_one();
                    self.release.notified().await;
                    let txt = json!({"session_title": self.title_reply}).to_string();
                    return Ok(Box::pin(futures::stream::iter(vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                        Ok(json!({
                            "type": "result",
                            "text": txt,
                            "stop": "stop",
                            "usage": {"input": 5, "output": 5}
                        })),
                    ])));
                }
                Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": "ok",
                    "stop": "stop",
                    "usage": {"input": 5, "output": 5}
                }))])))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
        std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

        // 1. True concurrent race: gated in-flight `run_session_title` racing BOTH `rename_session`
        //    AND `set_goal_for(Active -> Paused)` MUST NOT clobber `title`, `manualTitle`, or `goalState`
        //    on disk, and MUST NOT emit a stale `SessionTitleUpdated`.
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let delayed_proto = Arc::new(DelayedTitleProtocol {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            title_reply: "Late LLM Loser".to_owned(),
        });
        let ctrl_race = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg.clone(),
            Some(delayed_proto),
        );
        let mut rx_race = ctrl_race.subscribe();
        ctrl_race
            .new_session(NewSessionParams {
                session_id: Some("sess-race".to_owned()),
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        ctrl_race
            .set_goal_for(
                Some("sess-race"),
                Some(GoalState::new("Race goal objective", None)),
            )
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .expect("in-flight run_session_title must start");

        // While `run_session_title` is paused mid-flight, rename AND pause the Goal.
        ctrl_race
            .rename_session("sess-race", "Manual Race Winner")
            .await
            .unwrap();
        let mut paused = GoalState::new("Race goal objective", None);
        paused.status = GoalStatus::Paused;
        ctrl_race
            .set_goal_for(Some("sess-race"), Some(paused))
            .await
            .unwrap();
        while rx_race.try_recv().is_ok() {}

        // Release the late sideband completion and wait briefly for it to run and abort cleanly.
        release.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let mut late_emitted = false;
        while let Ok(env) = rx_race.try_recv() {
            if matches!(
                env.event,
                RuntimeEvent::SessionTitleUpdated { ref title, .. } if title == "Late LLM Loser"
            ) {
                late_emitted = true;
            }
        }
        assert!(
            !late_emitted,
            "late in-flight run_session_title must NOT emit after manual rename"
        );
        let race_disk = read_session_meta_in(&grow_home, "sess-race").unwrap();
        assert_eq!(race_disk.title.as_deref(), Some("Manual Race Winner"));
        assert!(race_disk.has_manual_title());
        assert_eq!(
            race_disk.goal_state.as_ref().map(|g| g.status),
            Some(GoalStatus::Paused)
        );

        // 2. Non-active `GoalStatus::Completed` and `GoalStatus::Blocked` in `set_goal_for`
        //    must NOT consume `title_generation_claimed`.
        for (sid, status) in [
            ("sess-completed-goal", GoalStatus::Completed),
            ("sess-blocked-goal", GoalStatus::Blocked),
        ] {
            ctrl_race
                .new_session(NewSessionParams {
                    session_id: Some(sid.to_owned()),
                    cwd: Some(ws.clone()),
                    ..Default::default()
                })
                .await
                .unwrap();
            let mut g = GoalState::new("Non-active goal objective", None);
            g.status = status;
            ctrl_race.set_goal_for(Some(sid), Some(g)).await.unwrap();
            let st = ctrl_race.session_state(Some(sid)).await.unwrap();
            assert!(
                !st.title_generation_claimed.load(Ordering::Acquire),
                "{status:?} set_goal_for must NOT claim title_generation_claimed"
            );
            assert_eq!(st.meta.read().title, None);
        }

        // 3. `GoalCommand::Create` driver path: untitled session seeds + refines title;
        //    manually renamed session preserves its manual title.
        let ctrl_create = RuntimeController::new(
            ws.clone(),
            Some(grow_home.clone()),
            cfg.clone(),
            Some(ScriptedProtocol::new(Vec::new())),
        );
        ctrl_create
            .new_session(NewSessionParams {
                session_id: Some("sess-create-goal".to_owned()),
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let st_create = ctrl_create
            .session_state(Some("sess-create-goal"))
            .await
            .unwrap();
        let (goal_tx, goal_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut rx_create = ctrl_create.subscribe();
        let driver = spawn_goal_command_driver(
            goal_rx,
            st_create.session_id.clone(),
            Arc::clone(&st_create.session),
            Arc::clone(&st_create.goal),
            Arc::clone(&st_create.behavior),
            Arc::clone(&st_create.meta),
            Arc::clone(&st_create.title_generation_claimed),
            Arc::clone(&st_create.title_persist_mutex),
            Arc::clone(&ctrl_create.config),
            ctrl_create.event_tx.scoped(&st_create.session_id),
            Arc::new(|| {}),
        );
        let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
        goal_tx
            .send(GoalCommand::Create {
                input: tools::implementations::grow_build::CreateGoalInput {
                    objective: "Create goal via tool driver".to_owned(),
                    token_budget: None,
                },
                authority: GoalMutationAuthority {
                    prompt_id: "p1".to_owned(),
                    prompt_index: 0,
                    control_revision: 0,
                    goal: None,
                },
                respond_to: resp_tx,
            })
            .unwrap();
        resp_rx.await.unwrap().unwrap();
        let mut create_titles = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while create_titles.len() < 2 {
                if let Ok(env) = rx_create.recv().await
                    && env.session_id.as_deref() == Some("sess-create-goal")
                    && let RuntimeEvent::SessionTitleUpdated { title, .. } = env.event
                {
                    create_titles.push(title);
                }
            }
        })
        .await
        .expect("GoalCommand::Create must emit fallback + LLM SessionTitleUpdated");
        assert_eq!(create_titles[0], "Create goal via tool driver");
        assert_eq!(create_titles[1], "Scripted session title");

        // Second `GoalCommand::Create` after manual rename must NOT overwrite `manual_title`.
        ctrl_create
            .rename_session("sess-create-goal", "Keep Manual Goal Title")
            .await
            .unwrap();
        let (resp_tx2, resp_rx2) = tokio::sync::oneshot::channel();
        goal_tx
            .send(GoalCommand::Create {
                input: tools::implementations::grow_build::CreateGoalInput {
                    objective: "Another goal objective".to_owned(),
                    token_budget: None,
                },
                authority: GoalMutationAuthority {
                    prompt_id: "p1".to_owned(),
                    prompt_index: 0,
                    control_revision: 0,
                    goal: None,
                },
                respond_to: resp_tx2,
            })
            .unwrap();
        resp_rx2.await.unwrap().unwrap();
        assert_eq!(
            st_create.meta.read().title.as_deref(),
            Some("Keep Manual Goal Title")
        );
        drop(goal_tx);
        let _ = driver.await;

        ctrl_race.shutdown().await;
        ctrl_create.shutdown().await;

        // 4. Cold disk resume via `load_session` on a fresh `RuntimeController`:
        //    - Legacy Goal-only session (`title = None`, `last_prompt = None`) gets clean
        //      single-line `snapshot.title`, `manual_title = false`, and unclaimed title slot.
        //    - Manually renamed disk session (`sess-race`) gets `snapshot.manual_title = true`.
        let srv = open_maintenance_server(&grow_home).unwrap();
        let mut legacy_meta = GrowSessionMeta::new("sess-legacy-goal", &ws);
        legacy_meta.goal_state = Some(GoalState::new("Legacy Goal\n  Line 2", None));
        let mut create_opts = solaris_agent::CreateSessionOptions::new("maintenance");
        create_opts.session_id = Some("sess-legacy-goal".to_owned());
        create_opts.metadata = Some(legacy_meta.to_metadata_value());
        let legacy_sess = srv.create_session(create_opts).await.unwrap();
        legacy_sess.close().await;
        srv.close().await;

        let ctrl_cold = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, None);
        let legacy_snap = ctrl_cold
            .load_session("sess-legacy-goal")
            .await
            .unwrap();
        assert_eq!(legacy_snap.title, "Legacy Goal Line 2");
        assert!(!legacy_snap.manual_title);
        let legacy_st = ctrl_cold
            .session_state(Some("sess-legacy-goal"))
            .await
            .unwrap();
        assert!(
            !legacy_st.title_generation_claimed.load(Ordering::Acquire),
            "legacy Goal-only session with title = None must keep title_generation_claimed false on cold load"
        );

        let manual_snap = ctrl_cold
            .load_session("sess-race")
            .await
            .unwrap();
        assert_eq!(manual_snap.title, "Manual Race Winner");
        assert!(manual_snap.manual_title);
        let manual_st = ctrl_cold.session_state(Some("sess-race")).await.unwrap();
        assert!(manual_st.title_generation_claimed.load(Ordering::Acquire));

        ctrl_cold.shutdown().await;
    }

    #[test]
    fn sanitize_upstream_error_message_preserves_word_breaks_and_strips_terminal_controls() {
        assert_eq!(
            sanitize_upstream_error_message("col1\tcol2\rline2"),
            Some("col1 col2 line2".to_owned())
        );
        assert_eq!(
            sanitize_upstream_error_message("a\x0bb\x0cc\r\nd\u{0085}e"),
            Some("a b c d e".to_owned())
        );
        assert_eq!(
            sanitize_upstream_error_message(
                "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m \x1b]52;c;ZGF0YQ==\x07\u{202E}ok\x00"
            ),
            Some("Invalid schema for tool foo ok".to_owned())
        );
        assert_eq!(
            sanitize_upstream_error_message("\x1b[31m  \t\r\n \x1b[0m\u{200F}"),
            None
        );
    }

    #[test]
    fn format_turn_failed_watch_message_and_detail_cover_solaris_v1_1_upstream_diagnostics() {
        // 1. SSE `model-error` with `upstream.type = invalid_request` + safety prose.
        let sse_cyber = json!({
            "type": "turn_failed",
            "code": "model-error",
            "details": {
                "upstream": {
                    "type": "invalid_request",
                    "message": "This content was flagged for possible cybersecurity risk."
                }
            }
        });
        let sse_msg = format_turn_failed_watch_message(&sse_cyber, "model-error");
        assert_eq!(
            sse_msg,
            "invalid_request — This content was flagged for possible cybersecurity risk."
        );
        assert_eq!(
            format_turn_failed_detail("model-error", &sse_msg),
            "[model-error] invalid_request — This content was flagged for possible cybersecurity risk."
        );

        // 2. HTTP 400 `invalid-request` with `status`, `upstream.type`, `upstream.code`, and ANSI/CR/tab `message`.
        let http_400 = json!({
            "type": "turn_failed",
            "code": "invalid-request",
            "details": {
                "status": 400,
                "upstream": {
                    "type": "invalid_request_error",
                    "code": "invalid_schema",
                    "message": "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m"
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&http_400, "invalid-request"),
            "HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
        );

        // 3. Deduplicates `upstream.code == upstream.type` and suppresses `upstream.message == upstream.type`.
        let dedup_ev = json!({
            "type": "turn_failed",
            "code": "invalid-request",
            "details": {
                "status": 400,
                "upstream": {
                    "type": "invalid_request",
                    "code": "INVALID_REQUEST",
                    "message": "invalid_request"
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&dedup_ev, "invalid-request"),
            "HTTP 400, invalid_request"
        );

        // 4. `raw_msg == det` does not produce `"foo (foo)"`.
        let raw_eq_det = json!({
            "type": "turn_failed",
            "code": "model-error",
            "error": {
                "message": "invalid_request",
                "details": {
                    "upstream": { "type": "invalid_request" }
                }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&raw_eq_det, "model-error"),
            "invalid_request"
        );

        // 5. Message-only `upstream` (no metadata) omits `" — "` prefix.
        let msg_only = json!({
            "type": "turn_failed",
            "code": "model-error",
            "details": {
                "upstream": { "message": "upstream overloaded briefly" }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&msg_only, "model-error"),
            "upstream overloaded briefly"
        );

        // 6. `transport` (`http-response-5xx`), `rate-limit`, `model-auth`, and 2xx non-SSE `invalid-stream`.
        let transport_v11 = json!({
            "type": "turn_failed",
            "code": "transport",
            "details": {
                "transport": { "source": "http-response-5xx", "status": 502, "elapsedMs": 420 },
                "upstream": { "type": "bad_gateway", "message": "upstream nginx 502" }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&transport_v11, "transport"),
            "http-response-5xx, HTTP 502, bad_gateway, 420ms — upstream nginx 502"
        );

        let rate_limit_v11 = json!({
            "type": "turn_failed",
            "code": "rate-limit",
            "details": {
                "status": 429,
                "retryAfterMs": 2000,
                "upstream": { "code": "rate_limit_exceeded", "message": "RPM quota exhausted" }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&rate_limit_v11, "rate-limit"),
            "HTTP 429, rate_limit_exceeded, retry after 2s — RPM quota exhausted"
        );

        let invalid_stream_2xx = json!({
            "type": "turn_failed",
            "code": "invalid-stream",
            "details": {
                "status": 200,
                "code": "unexpected-content-type",
                "upstream": { "type": "proxy_error", "code": "unexpected-content-type", "message": "gateway returned JSON" }
            }
        });
        assert_eq!(
            format_turn_failed_watch_message(&invalid_stream_2xx, "invalid-stream"),
            "HTTP 200, proxy_error, unexpected-content-type — gateway returned JSON"
        );

        // 7. Canonical `format_turn_failed_detail` fallback for `model-auth`.
        assert_eq!(
            format_turn_failed_detail("model-auth", "model-auth"),
            "[model-auth] Model provider authentication failed"
        );
        assert_eq!(
            format_turn_failed_detail("model-auth", "HTTP 401 — Incorrect API key provided"),
            "[model-auth] HTTP 401 — Incorrect API key provided"
        );
    }

    #[tokio::test]
    async fn solaris_v1_1_real_http_upstream_errors_propagate_to_turn_failed_and_watchdog() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_c = Arc::clone(&req_count);

        let srv = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body_bytes);
                let body_str = String::from_utf8_lossy(&body_bytes);

                let resp = if body_str.contains("generating the session title") {
                    let sse = format!(
                        "data: {}\n\ndata: {}\n\n",
                        json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": r#"{"session_title":"Error Test"}"#}),
                        json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 10, "output_tokens": 5}}}),
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    )
                } else {
                    match req_c.fetch_add(1, Ordering::SeqCst) {
                        // Turn 1: SSE error frame (`type: "invalid_request"` + cyber_policy message).
                        0 => {
                            let sse = format!(
                                "event: error\ndata: {}\n\n",
                                json!({
                                    "type": "error",
                                    "error": {
                                        "type": "invalid_request",
                                        "code": "cyber_policy",
                                        "message": "This content was flagged for possible cybersecurity risk."
                                    }
                                })
                            );
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sse.len(),
                                sse
                            )
                        }
                        // Turn 2: HTTP 400 JSON error containing ANSI + tab + CR in `message`.
                        _ => {
                            let payload = json!({
                                "error": {
                                    "type": "invalid_request_error",
                                    "code": "invalid_schema",
                                    "message": "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m"
                                }
                            })
                            .to_string();
                            format!(
                                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                payload.len(),
                                payload
                            )
                        }
                    }
                };
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#
            ),
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-v11-upstream-errors".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

        // Turn 1: SSE error frame -> live TurnFailed AND watchdog query_prompt_status_for match.
        ctrl.submit_prompt(vec![ContentPart::text("trigger sse cyber error")], false)
            .await
            .unwrap();
        let mut failed1: Option<(String, String, String)> = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::TurnFailed {
                    turn_id,
                    code,
                    message,
                    ..
                } = env.event
            {
                failed1 = Some((turn_id, code, message));
                break;
            }
        }
        let (tid1, code1, msg1) = failed1.expect("expected TurnFailed for SSE error frame");
        assert_eq!(code1, "model-error");
        assert_eq!(
            msg1,
            "invalid_request, cyber_policy — This content was flagged for possible cybersecurity risk."
        );
        let expected_detail1 = format_turn_failed_detail(&code1, &msg1);
        let watchdog1 = ctrl
            .query_prompt_status_for(Some("sess-v11-upstream-errors"), Some(&tid1))
            .await;
        assert_eq!(
            watchdog1,
            Some(PromptStatusSnapshot::Terminal {
                stop_reason: "error".to_owned(),
                agent_result: Some(expected_detail1),
            })
        );

        // Turn 2: HTTP 400 JSON error -> ANSI/tab/CR stripped identically in live & watchdog paths.
        ctrl.submit_prompt(vec![ContentPart::text("trigger http 400 error")], false)
            .await
            .unwrap();
        let mut failed2: Option<(String, String, String)> = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::TurnFailed {
                    turn_id,
                    code,
                    message,
                    ..
                } = env.event
            {
                failed2 = Some((turn_id, code, message));
                break;
            }
        }
        let (tid2, code2, msg2) = failed2.expect("expected TurnFailed for HTTP 400 JSON error");
        assert_eq!(code2, "invalid-request");
        assert_eq!(
            msg2,
            "HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
        );
        assert!(!msg2.contains('\x1b'));
        assert!(!msg2.contains('\t'));
        assert!(!msg2.contains('\r'));
        let expected_detail2 = format_turn_failed_detail(&code2, &msg2);
        let watchdog2 = ctrl
            .query_prompt_status_for(Some("sess-v11-upstream-errors"), Some(&tid2))
            .await;
        assert_eq!(
            watchdog2,
            Some(PromptStatusSnapshot::Terminal {
                stop_reason: "error".to_owned(),
                agent_result: Some(expected_detail2),
            })
        );

        ctrl.shutdown().await;
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
    }

    #[tokio::test]
    async fn solaris_v1_1_real_http_invalid_request_overflow_triggers_blocking_compaction_and_completes()
     {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        fn collect_strings(v: &Value, out: &mut String) {
            match v {
                Value::String(s) => {
                    out.push_str(s);
                    out.push('\n');
                }
                Value::Array(arr) => {
                    for item in arr {
                        collect_strings(item, out);
                    }
                }
                Value::Object(map) => {
                    for val in map.values() {
                        collect_strings(val, out);
                    }
                }
                _ => {}
            }
        }

        fn responses_sse_text(text: &str) -> String {
            format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text}),
                json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 10}}}),
            )
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let main_step = Arc::new(AtomicUsize::new(0));
        let step_c = Arc::clone(&main_step);
        let compaction_hits = Arc::new(AtomicUsize::new(0));
        let comp_c = Arc::clone(&compaction_hits);

        let srv = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body_bytes);
                let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
                let mut plain_text = String::new();
                collect_strings(&body, &mut plain_text);

                let resp = if plain_text.contains("generating the session title") {
                    let sse = responses_sse_text(r#"{"session_title":"Overflow Parity"}"#);
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    )
                } else if plain_text.contains("<context_units>") {
                    comp_c.fetch_add(1, Ordering::SeqCst);
                    let mut unit_ids: Vec<String> = Vec::new();
                    for tok in plain_text.split_whitespace() {
                        let clean =
                            tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                        if clean.starts_with("u_")
                            && !clean[2..].is_empty()
                            && clean[2..].chars().all(|c| c.is_ascii_digit())
                            && !unit_ids.iter().any(|u| u == clean)
                        {
                            unit_ids.push(clean.to_owned());
                        }
                    }
                    let start_u = unit_ids
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "u_1".to_owned());
                    let end_u = unit_ids.last().cloned().unwrap_or_else(|| start_u.clone());
                    let plan = json!({
                        "spans": [{
                            "action": "compact",
                            "startUnitId": start_u,
                            "endUnitId": end_u,
                            "summary": "Seed turns compacted after invalid_request overflow.",
                            "preservedRefs": []
                        }]
                    })
                    .to_string();
                    let sse = responses_sse_text(&plan);
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    )
                } else {
                    match step_c.fetch_add(1, Ordering::SeqCst) {
                        // Seed turns 1..3 so history has compactable units.
                        0 => {
                            let sse = responses_sse_text("Seed reply 1 with enough context.");
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sse.len(),
                                sse
                            )
                        }
                        1 => {
                            let sse = responses_sse_text("Seed reply 2 with more context.");
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sse.len(),
                                sse
                            )
                        }
                        // Turn 3 attempt 1: HTTP 400 with `type: "invalid_request"` + overflow prose.
                        2 => {
                            let payload = json!({
                                "error": {
                                    "type": "invalid_request",
                                    "message": "prompt is too long: 150000 tokens > 128000 maximum"
                                }
                            })
                            .to_string();
                            format!(
                                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                payload.len(),
                                payload
                            )
                        }
                        // Turn 3 retry after blocking compaction succeeds cleanly.
                        _ => {
                            let sse = responses_sse_text("Recovered after blocking compaction.");
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sse.len(),
                                sse
                            )
                        }
                    }
                };
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#
            ),
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            session_id: Some("sess-v11-overflow-parity".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

        for seed_prompt in ["Seed turn 1", "Seed turn 2"] {
            ctrl.submit_prompt(vec![ContentPart::text(seed_prompt)], false)
                .await
                .unwrap();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut done = false;
            while tokio::time::Instant::now() < deadline {
                if let Ok(Ok(env)) =
                    tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                    && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
                {
                    done = true;
                    break;
                }
            }
            assert!(done, "seed turn '{seed_prompt}' must complete");
        }

        // Turn 3 triggers HTTP 400 `type: "invalid_request"` overflow -> blocking compaction -> completes!
        ctrl.submit_prompt(
            vec![ContentPart::text("Turn 3 triggers invalid_request overflow")],
            false,
        )
        .await
        .unwrap();
        let mut saw_compaction_settled = false;
        let mut saw_turn_completed = false;
        let mut saw_turn_failed: Option<(String, String)> = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            {
                match env.event {
                    RuntimeEvent::CompactionSettled {
                        compacted: true, ..
                    } => saw_compaction_settled = true,
                    RuntimeEvent::TurnCompleted { .. } => {
                        saw_turn_completed = true;
                        break;
                    }
                    RuntimeEvent::TurnFailed { code, message, .. } => {
                        saw_turn_failed = Some((code, message));
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(
            saw_turn_failed.is_none(),
            "invalid_request overflow must recover via compaction, not fail: {saw_turn_failed:?}"
        );
        assert!(
            saw_compaction_settled && compaction_hits.load(Ordering::SeqCst) >= 1,
            "expected Solaris v1.1.0 blocking compaction on invalid_request overflow"
        );
        assert!(
            saw_turn_completed,
            "turn 3 must complete cleanly after blocking compaction"
        );

        ctrl.shutdown().await;
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
    }

    #[tokio::test]
    async fn cancelled_streaming_turn_replays_v1_5_partial_output_without_polluting_next_llm_request() {
        struct CancelablePartialProtocol {
            hold_first_turn: std::sync::atomic::AtomicBool,
            hold_notify: Arc<tokio::sync::Notify>,
            seen_turn_payloads: Arc<parking_lot::Mutex<Vec<String>>>,
        }

        #[async_trait::async_trait]
        impl Protocol for CancelablePartialProtocol {
            async fn stream(
                &self,
                request: Value,
            ) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let req_str = request.to_string();
                if req_str.contains("generating the session title") {
                    let text = r#"{"session_title":"Partial Cancel Replay"}"#;
                    return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": { "input": 1, "output": 1 }
                    }))])));
                }
                if req_str.contains("Write ONE sentence recap body") {
                    return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                        "type": "result",
                        "text": "Recap body.",
                        "stop": "stop",
                        "usage": { "input": 1, "output": 1 }
                    }))])));
                }
                self.seen_turn_payloads.lock().push(req_str);
                if self
                    .hold_first_turn
                    .swap(false, std::sync::atomic::Ordering::AcqRel)
                {
                    let hold = Arc::clone(&self.hold_notify);
                    let stream = futures::stream::unfold(0u8, move |step| {
                        let hold = Arc::clone(&hold);
                        async move {
                            match step {
                                0 => Some((
                                    Ok(json!({
                                        "type": "delta",
                                        "kind": "reasoning",
                                        "text": "Planning bounded anchor..."
                                    })),
                                    1,
                                )),
                                1 => Some((
                                    Ok(json!({
                                        "type": "delta",
                                        "kind": "text",
                                        "text": "Halfway streamed before Esc"
                                    })),
                                    2,
                                )),
                                _ => {
                                    hold.notified().await;
                                    None
                                }
                            }
                        }
                    });
                    return Ok(Box::pin(stream));
                }

                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({
                        "type": "delta",
                        "kind": "text",
                        "text": "Complete Turn 2 answer"
                    })),
                    Ok(json!({
                        "type": "result",
                        "text": "Complete Turn 2 answer",
                        "stop": "stop",
                        "usage": { "input": 12, "output": 6 }
                    })),
                ])))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            grow_home.join("config.toml"),
            r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#,
        )
        .unwrap();

        let seen_payloads = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let proto = Arc::new(CancelablePartialProtocol {
            hold_first_turn: std::sync::atomic::AtomicBool::new(true),
            hold_notify: Arc::new(tokio::sync::Notify::new()),
            seen_turn_payloads: Arc::clone(&seen_payloads),
        });
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        let sid = "sess-v15-partial-replay".to_owned();
        ctrl.new_session(NewSessionParams {
            session_id: Some(sid.clone()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

        ctrl.submit_prompt(
            vec![ContentPart::text("Explain Solaris v1.5 partialOutput")],
            false,
        )
        .await
        .unwrap();

        let mut saw_reasoning = false;
        let mut saw_text = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && (!saw_reasoning || !saw_text) {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            {
                match env.event {
                    RuntimeEvent::ReasoningDelta { delta, .. }
                        if delta.contains("Planning bounded anchor") =>
                    {
                        saw_reasoning = true;
                    }
                    RuntimeEvent::TextDelta { delta, .. }
                        if delta.contains("Halfway streamed before Esc") =>
                    {
                        saw_text = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_reasoning && saw_text, "expected live streaming deltas before cancel");

        ctrl.cancel_turn(false).await.unwrap();
        let mut saw_cancelled = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && matches!(env.event, RuntimeEvent::TurnCancelled { .. })
            {
                saw_cancelled = true;
                break;
            }
        }
        assert!(saw_cancelled, "expected TurnCancelled watch event");

        let page1 = ctrl
            .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
            .await
            .unwrap();
        assert_eq!(page1.messages.len(), 2);
        assert_eq!(page1.messages[0].role, "user");
        assert_eq!(page1.messages[0].text, "Explain Solaris v1.5 partialOutput");
        assert_eq!(page1.messages[1].role, "assistant");
        assert!(page1.messages[1].synthetic);
        assert_eq!(
            page1.messages[1].reasoning.as_deref(),
            Some("Planning bounded anchor...")
        );
        assert_eq!(page1.messages[1].text, "Halfway streamed before Esc");

        // Submit Turn 2: cancelled partialOutput MUST NOT enter Turn 2's LLM projection!
        ctrl.submit_prompt(vec![ContentPart::text("Follow-up after cancel")], false)
            .await
            .unwrap();
        let mut saw_turn2_completed = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
            {
                saw_turn2_completed = true;
                break;
            }
        }
        assert!(saw_turn2_completed, "Turn 2 must complete");

        let turn2_payload = seen_payloads.lock().last().cloned().unwrap_or_default();
        assert!(
            !turn2_payload.contains("Halfway streamed before Esc")
                && !turn2_payload.contains("Planning bounded anchor"),
            "display-only TurnPartialOutput must never pollute future LLM projections"
        );

        let page2 = ctrl
            .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
            .await
            .unwrap();
        assert_eq!(page2.messages.len(), 4);
        assert_eq!(page2.messages[0].text, "Explain Solaris v1.5 partialOutput");
        assert_eq!(page2.messages[1].text, "Halfway streamed before Esc");
        assert_eq!(page2.messages[2].text, "Follow-up after cancel");
        assert_eq!(page2.messages[3].text, "Complete Turn 2 answer");

        let older_page = ctrl
            .read_messages_page(
                &sid,
                "main",
                HistoryPageQuery::Before {
                    before_index: 1,
                    limit: 10,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(older_page.messages.len(), 2);
        assert_eq!(older_page.messages[0].text, "Explain Solaris v1.5 partialOutput");
        assert_eq!(older_page.messages[1].text, "Halfway streamed before Esc");

        ctrl.shutdown().await;

        let offline = crate::storage::inspect_session_transcript_in(&grow_home, &sid).unwrap();
        let main_conv = offline
            .conversations
            .iter()
            .find(|c| c.conversation_id == "main")
            .unwrap();
        assert_eq!(main_conv.messages.len(), 4);
        assert_eq!(main_conv.messages[1].text, "Halfway streamed before Esc");
        assert_eq!(
            main_conv.messages[1].reasoning.as_deref(),
            Some("Planning bounded anchor...")
        );
    }

    #[test]
    fn model_error_policy_promotes_vendor_overflow_to_compact_and_surfaces_request_id() {
        let gate = LiveToolGateState::new(
            PermissionMode::AlwaysApprove,
            None,
            Default::default(),
            None,
        );
        let policy = build_model_error_policy(Arc::clone(&gate));
        let ModelErrorPolicy::Custom(ref cb) = policy else {
            panic!("expected custom ModelErrorPolicy");
        };

        let raw = solaris_agent::UpstreamRawError {
            http_status: Some(400),
            content_type: Some("application/json".to_owned()),
            retry_after: None,
            request_id: Some("req_vendor_ctx_99".to_owned()),
            body: Some(
                r#"{"error":{"message":"This model's maximum context length is 128000 tokens"}}"#
                    .to_owned(),
            ),
            truncated: false,
            json: None,
            cause: None,
        };
        let base_ctx = ModelErrorContext {
            session_id: "s1".to_owned(),
            conversation_id: "main".to_owned(),
            turn_id: Some("t1".to_owned()),
            profile_id: "grow".to_owned(),
            purpose: ModelErrorPurpose::Turn,
            request_ref: "req_ref_1".to_owned(),
            model: "openai/gpt-5".to_owned(),
            provider_id: "openai".to_owned(),
            protocol: solaris_agent::ModelProtocol::ChatCompletions,
            attempt_number: 1,
            max_attempts: 3,
            had_delta: false,
            retry_on_mid_stream: false,
            overflow_compacted: false,
            compaction_available: true,
            error: ModelErrorSnapshot {
                code: "invalid-request".to_owned(),
                message: "invalid-request".to_owned(),
                retryable: false,
                retry_after_ms: 0,
                details: Some(json!({ "status": 400 })),
                raw: Some(raw),
            },
            default_decision: DefaultModelErrorDecision::Fail,
        };

        assert_eq!(cb(&base_ctx), ModelErrorDecision::CompactAndRetry);
        let retry_diag = gate.get_request_error_diag("main", "req_ref_1");
        assert_eq!(
            append_request_id_diagnostic("Retrying attempt".to_owned(), retry_diag),
            "Retrying attempt [request_id: req_vendor_ctx_99]"
        );
        let turn_diag = gate.take_turn_error_diag("main", "t1");
        assert_eq!(
            append_request_id_diagnostic("Provider rejected request".to_owned(), turn_diag),
            "Provider rejected request [request_id: req_vendor_ctx_99]"
        );
        // Taking turn_diag consumes `(main, t1)` so subsequent turns never inherit stale trace IDs.
        assert!(gate.take_turn_error_diag("main", "t1").is_none());

        // Sideband Probe / Compaction errors must NOT pollute turn-scoped diagnostics.
        for non_turn_purpose in [ModelErrorPurpose::Probe, ModelErrorPurpose::Compaction] {
            let mut sideband_ctx = base_ctx.clone();
            sideband_ctx.purpose = non_turn_purpose;
            sideband_ctx.turn_id = Some("t_sideband".to_owned());
            sideband_ctx.request_ref = "req_sideband".to_owned();
            let _ = cb(&sideband_ctx);
            assert!(
                gate.take_turn_error_diag("main", "t_sideband").is_none(),
                "non-Turn purpose {non_turn_purpose:?} must never populate turn_error_diags"
            );
            assert!(
                gate.get_request_error_diag("main", "req_sideband").is_some(),
                "request-scoped retry diagnostic remains available by exact request_ref"
            );
        }

        // Explicit turn lifecycle cleanup (`turn_started` / `turn_completed` / `turn_cancelled`)
        // evicts `(cid, tid)` diagnostics so later turns (`t2`) stay isolated.
        let mut t1_transient = base_ctx.clone();
        t1_transient.request_ref = "req_t1_transient".to_owned();
        let _ = cb(&t1_transient);
        gate.clear_turn_error_diag("main", "t1");
        assert!(gate.take_turn_error_diag("main", "t1").is_none());
        assert!(gate.take_turn_error_diag("main", "t2").is_none());

        let mut already_compacted = base_ctx.clone();
        already_compacted.overflow_compacted = true;
        assert_eq!(cb(&already_compacted), ModelErrorDecision::Default);

        let mut quota_ctx = base_ctx;
        quota_ctx.error.details = Some(json!({
            "status": 429,
            "upstream": { "code": "insufficient_quota", "message": "Quota exceeded" }
        }));
        quota_ctx.error.code = "rate-limit".to_owned();
        quota_ctx.error.raw = None;
        assert_eq!(cb(&quota_ctx), ModelErrorDecision::Fail);
    }

    #[tokio::test]
    async fn enabled_mcp_locks_tool_discovery_always_for_turn_one_kv_cache_stability() {
        struct InspectToolsProtocol {
            seen_tool_names: Arc<parking_lot::Mutex<Vec<Vec<String>>>>,
        }

        #[async_trait::async_trait]
        impl Protocol for InspectToolsProtocol {
            async fn stream(
                &self,
                request: Value,
            ) -> solaris_agent::Result<solaris_agent::ModelStream> {
                let req_str = request.to_string();
                if !req_str.contains("generating the session title")
                    && !req_str.contains("Write ONE sentence recap body")
                {
                    let names: Vec<String> = request
                        .pointer("/payload/tools")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| {
                                    t.pointer("/function/name")
                                        .or_else(|| t.get("name"))
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.seen_tool_names.lock().push(names);
                }
                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "ok"})),
                    Ok(json!({
                        "type": "result",
                        "text": "ok",
                        "stop": "stop",
                        "usage": { "input": 5, "output": 2 }
                    })),
                ])))
            }
        }

        for (case_label, mcp_section, expect_search_tools) in [
            ("no_mcp", "", false),
            (
                "disk_disabled_mcp",
                "\n[mcp_servers.disabled_stdio]\nenabled = false\ncommand = \"nonexistent-mcp-binary-for-test\"\n",
                true,
            ),
            (
                "disk_enabled_mcp",
                "\n[mcp_servers.pending_stdio]\nenabled = true\ncommand = \"nonexistent-mcp-binary-for-test\"\n",
                true,
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let grow_home = tmp.path().join("grow-home");
            let ws = tmp.path().join("workspace");
            std::fs::create_dir_all(&grow_home).unwrap();
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(
                grow_home.join("config.toml"),
                format!(
                    r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
{mcp_section}
"#
                ),
            )
            .unwrap();

            let seen_tools = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let proto = Arc::new(InspectToolsProtocol {
                seen_tool_names: Arc::clone(&seen_tools),
            });
            let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
            let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
            let mut rx = ctrl.subscribe();
            ctrl.new_session(NewSessionParams {
                permission_mode: Some(PermissionMode::AlwaysApprove),
                ..Default::default()
            })
            .await
            .unwrap();
            ctrl.submit_prompt(vec![ContentPart::text("Turn 1 prefix probe")], false)
                .await
                .unwrap();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                if let Ok(Ok(env)) =
                    tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                    && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
                {
                    break;
                }
            }
            let first_turn_tools = seen_tools.lock().first().cloned().unwrap_or_default();
            assert_eq!(
                first_turn_tools.iter().any(|n| n == "search_tools"),
                expect_search_tools,
                "case={case_label}: unexpected search_tools presence in Turn 1 tools {first_turn_tools:?}"
            );
            ctrl.shutdown().await;
        }
    }

    #[test]
    fn cancelled_partial_output_pagination_enforces_empty_cursors_truncation_and_max_bytes_budget() {
        struct StubHistoryReader {
            summaries: Vec<MessageSummary>,
            raw_messages: Vec<Value>,
            turns: Vec<Value>,
        }

        impl IndexedHistoryReader for StubHistoryReader {
            fn messages_page(
                &self,
                _options: MessagesPageOptions,
            ) -> solaris_agent::Result<MessagesPage> {
                Ok(MessagesPage {
                    conversation_id: "main".to_owned(),
                    branch_id: Some("b_main".to_owned()),
                    commit_seq: 1,
                    total_messages: self.raw_messages.len(),
                    items: self.raw_messages.clone(),
                    has_older: false,
                    has_newer: false,
                })
            }

            fn message_summaries(
                &self,
                _options: MessageSummariesOptions,
            ) -> solaris_agent::Result<MessageSummaryPage> {
                Ok(MessageSummaryPage {
                    conversation_id: "main".to_owned(),
                    branch_id: Some("b_main".to_owned()),
                    commit_seq: 1,
                    total_messages: self.summaries.len(),
                    total_matching: self.summaries.len(),
                    items: self.summaries.clone(),
                    next_cursor: None,
                })
            }

            fn artifact_source(
                &self,
                _artifact_ref: &str,
                _branch_id: Option<&str>,
            ) -> solaris_agent::Result<Option<ArtifactSource>> {
                Ok(None)
            }

            fn tool_facts_by_refs(
                &self,
                _call_refs: &[&str],
                _options: ToolFactsByRefsOptions,
            ) -> solaris_agent::Result<ToolFactsByRefsResult> {
                Ok(ToolFactsByRefsResult {
                    items: Vec::new(),
                    missing: Vec::new(),
                    commit_seq: 1,
                })
            }

            fn turns(&self, _conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
                Ok(self.turns.clone())
            }
        }

        // Case A: zero stored non-tool messages + 1 truncated cancelled TurnPartialOutput.
        let empty_po = TurnPartialOutput {
            text: "partial draft".to_owned(),
            blocks: vec![
                PartialOutputBlock::Reasoning {
                    text: "thinking...".to_owned(),
                },
                PartialOutputBlock::Text {
                    text: "partial draft".to_owned(),
                },
            ],
            request_ref: "req_cancel_0".to_owned(),
            attempt: 1,
            after_message_index: None,
            truncated: true,
        };
        let empty_reader = StubHistoryReader {
            summaries: Vec::new(),
            raw_messages: Vec::new(),
            turns: vec![json!({
                "turnId": "t_cancel_0",
                "status": "cancelled",
                "completedAt": "2026-12-17T01:00:00Z",
                "partialOutput": empty_po.to_json(),
            })],
        };

        let latest_only = read_messages_page_indexed(
            &empty_reader,
            "sess_a",
            "main",
            HistoryPageQuery::Latest { limit: 10 },
            None,
            None,
        )
        .unwrap();
        assert_eq!(latest_only.messages.len(), 1);
        assert!(latest_only.messages[0].synthetic);
        assert!(
            latest_only.messages[0]
                .text
                .ends_with("… [partial output truncated]"),
            "truncated TurnPartialOutput must surface explicit truncation suffix: {:?}",
            latest_only.messages[0].text
        );
        assert!(!latest_only.has_older);
        assert!(!latest_only.has_newer);

        let before_zero = read_messages_page_indexed(
            &empty_reader,
            "sess_a",
            "main",
            HistoryPageQuery::Before {
                before_index: 0,
                limit: 10,
            },
            None,
            None,
        )
        .unwrap();
        assert!(
            before_zero.messages.is_empty() && !before_zero.has_older,
            "Before(0) when non_tool is empty must return empty so infinite scroll never loops"
        );

        let after_zero = read_messages_page_indexed(
            &empty_reader,
            "sess_a",
            "main",
            HistoryPageQuery::After {
                after_index: 0,
                limit: 10,
            },
            None,
            None,
        )
        .unwrap();
        assert!(after_zero.messages.is_empty() && !after_zero.has_newer);

        // Case B: stored messages + large 24 KiB cancelled partialOutput interleaved under 4 KiB max_bytes.
        let mk_summary = |index: u64, role: &str| MessageSummary {
            index,
            role: role.to_owned(),
            event: None,
            turn_id: None,
            created_at: None,
            has_tool_calls: false,
            tool_call_count: 0,
            content_bytes: 120,
            preview: "msg".to_owned(),
            call_ref: None,
            name: None,
            is_error: None,
        };
        let large_partial = "P".repeat(24 * 1024);
        let big_po = TurnPartialOutput {
            text: large_partial.clone(),
            blocks: vec![PartialOutputBlock::Text {
                text: large_partial,
            }],
            request_ref: "req_cancel_big".to_owned(),
            attempt: 1,
            after_message_index: Some(2),
            truncated: false,
        };
        let budgeted_reader = StubHistoryReader {
            summaries: vec![
                mk_summary(0, "user"),
                mk_summary(1, "assistant"),
                mk_summary(2, "user"),
            ],
            raw_messages: vec![
                json!({ "index": 0, "role": "user", "content": "first user prompt" }),
                json!({ "index": 1, "role": "assistant", "content": "first assistant reply" }),
                json!({ "index": 2, "role": "user", "content": "second user prompt" }),
            ],
            turns: vec![json!({
                "turnId": "t_cancel_big",
                "status": "cancelled",
                "partialOutput": big_po.to_json(),
            })],
        };

        let budgeted_page = read_messages_page_indexed(
            &budgeted_reader,
            "sess_b",
            "main",
            HistoryPageQuery::Latest { limit: 10 },
            Some(4096),
            None,
        )
        .unwrap();
        // Budget trim runs AFTER interleaving the 24 KiB partial output, dropping older items down to 1 item.
        assert_eq!(budgeted_page.messages.len(), 1);
        assert!(budgeted_page.messages[0].synthetic);
        assert!(budgeted_page.has_older);
        // With only the synthetic partial retained in the trimmed tail, real cursor fallback stays aligned to anchor 2.
        assert_eq!(budgeted_page.oldest_index, Some(2));
        assert_eq!(budgeted_page.newest_index, Some(2));
    }
}
