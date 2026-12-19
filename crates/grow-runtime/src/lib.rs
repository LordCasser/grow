//! `grow-runtime` — Thin local coding host orchestration layer for Grow v3.
//!
//! Owns host-level local coding capabilities around `solaris-agent` `v2.0.1`:
//! - A session-wide filtered watch with lossless delta coalescing and snapshot recovery;
//! - Declarative `PerSessionDir` storage with session-scoped locks (`StorageLockScope::Session`)
//!   at `$GROW_HOME/state/sessions/<id>/{journal.jsonl, artifacts/, index/, .lock}` (with separated host runtime files under `$GROW_HOME/state/session-files/<id>/`),
//!   native cross-process safe-point `/fork`, atomic `delete_session`, and conversation-timeline `/rewind`;
//! - Layered BYOK provider/model catalog (`chat-completions`, `openai-responses`, `anthropic-messages`),
//!   folder trust, permission rules, and conservative command safety checks;
//! - Process-scoped MCP connection pool (`mcp::McpPool`), local Coding tools, and native Lane-1 `TaskBoard`;
//! - `CompletionGate` unified `Stop`/`SubagentStop` hooks + `Goal` settle gate, `resolve_spawn_metadata`
//!   dynamic child worktree isolation, host-owned `QueuePane` draft buffer,
//!   `/btw` / `/recap` sideband helpers, and `/trajectory` local HTTP causal viewer.

pub mod auto_classifier;
pub mod bash_splitting;
pub mod config;
pub mod controller;
pub mod events;
pub mod goal;
pub mod hooks_bridge;
pub mod live_config;
pub mod permission;
pub mod presets;
pub mod queue;
pub mod sideband;
pub mod storage;
pub mod tools;
pub mod trajectory;
pub mod trust;
pub mod types;
pub mod ui_settings;
pub mod worktree;

pub use config::{
    FileToolsetMode, ModelRetryConfig, PermissionMode, PermissionRules, ProviderProtocol,
    RecallConfig, ResolvedModelEntry, RuntimeConfig,
};
pub use controller::{
    ControlApplyOutcome, ControlWatermark, DEFAULT_ROOT_PROFILE_ID, ExplicitSkillSelection,
    NewSessionParams, PromptStatusSnapshot, RuntimeController, format_turn_failed_detail,
};
pub use events::{
    DEFAULT_HISTORY_PAGE_LIMIT, DEFAULT_HISTORY_PAGE_MAX_BYTES, HistoryMeta, HistoryPage,
    HistoryPageQuery, InteractionPrompt, InteractionResolution, MonitorTaskEntry,
    PlanApprovalOutcome, PlanDecisionReceipt, RecallContextMode, RecallContextProjection,
    RuntimeEvent, RuntimeEventEnvelope, RuntimeEventSender, SafePointEntry,
    SessionRuntimeSnapshot, SubagentEntry, TimelineCatalogEntry, ToolCallLifecycle,
    ToolCallSchedule, TranscriptMessage, TranscriptToolCall, project_recall_context,
};
pub use goal::{GoalState, GoalStatus, GoalUsageTotals};
pub use live_config::{
    ConfigDomain, EffectiveProvenance, OverrideScopeKind, SessionOverlay, TriStateOverride,
    mcp_tool_group_id,
};
pub use solaris_agent::ContentPart;
pub use storage::StorageError;
pub use tool_types::{BehaviorId, ReasoningEffort};
pub use types::SessionLimitsPatch;
pub use ::tools::implementations::grow_build::scheduler::types::ScheduledTask;

#[cfg(test)]
#[ctor::ctor]
fn install_rustls_provider() {
    diagnostics::tls::install_ring_provider_once();
}
