//! Canonical, ACP-free runtime view and control types shared between `grow-runtime`,
//! `pager`, `pager-minimal`, and `cli`.

use std::fmt;
use std::sync::Arc;

use client_support::tokens::{estimate_tokens, free_tokens, usage_percentage_u8};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tool_types::ReasoningEffort;

use crate::config::{ProviderProtocol, ResolvedModelEntry};

pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT: u8 = 75;

// ── Model Catalog View Types ──────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ModelId(pub Arc<str>);

impl ModelId {
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ModelId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ModelId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for ModelId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl Serialize for ModelId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ModelId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::new(s))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningEffortOption {
    pub id: String,
    pub label: String,
    pub effort: ReasoningEffort,
}

impl ReasoningEffortOption {
    pub fn from_effort(effort: ReasoningEffort) -> Self {
        let id = effort.to_string();
        let label = match effort {
            ReasoningEffort::None => "None",
            ReasoningEffort::Minimal => "Minimal",
            ReasoningEffort::Low => "Low",
            ReasoningEffort::Medium => "Medium",
            ReasoningEffort::High => "High",
            ReasoningEffort::Xhigh => "Extra High",
            ReasoningEffort::Max => "Max",
        }
        .to_owned();
        Self { id, label, effort }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub model_id: ModelId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default = "default_true")]
    pub accepts_images: bool,
    #[serde(default)]
    pub reasoning_efforts: Vec<ReasoningEffortOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
}

const fn default_true() -> bool {
    true
}

impl ModelInfo {
    pub fn new(model_id: impl Into<ModelId>, name: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            name: name.into(),
            description: None,
            provider_id: None,
            protocol: None,
            context_window: None,
            accepts_images: true,
            reasoning_efforts: Vec::new(),
            meta: None,
        }
    }

    pub fn meta(
        mut self,
        meta: impl Into<Option<serde_json::Map<String, serde_json::Value>>>,
    ) -> Self {
        self.meta = meta.into();
        self
    }

    pub fn from_resolved(entry: &ResolvedModelEntry) -> Self {
        let reasoning_efforts: Vec<ReasoningEffortOption> = entry
            .reasoning_efforts
            .iter()
            .copied()
            .map(ReasoningEffortOption::from_effort)
            .collect();
        let mut meta = serde_json::Map::new();
        meta.insert(
            "totalContextTokens".into(),
            serde_json::json!(entry.context_window),
        );
        meta.insert(
            "acceptsImages".into(),
            serde_json::json!(entry.supports_images),
        );
        Self {
            model_id: ModelId::new(entry.key.as_str()),
            name: entry.display_name.clone(),
            description: None,
            provider_id: Some(entry.provider_id.clone()),
            protocol: Some(entry.protocol),
            context_window: Some(entry.context_window),
            accepts_images: entry.supports_images,
            reasoning_efforts,
            meta: Some(meta),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModelState {
    pub current_model_id: ModelId,
    pub available_models: Vec<ModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
}

impl SessionModelState {
    pub fn new(current_model_id: impl Into<ModelId>, available_models: Vec<ModelInfo>) -> Self {
        Self {
            current_model_id: current_model_id.into(),
            available_models,
            current_effort: None,
            meta: None,
        }
    }
}

// ── Context & Usage Projection Types ──────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageCategory {
    pub label: String,
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl TokenUsageCategory {
    pub fn skills_listing(text: &str, skill_count: usize) -> Self {
        Self {
            label: "Skills".to_string(),
            tokens: estimate_tokens(text),
            detail: Some(count_detail(skill_count as u64, "skill")),
        }
    }

    pub fn mcp_servers(text: &str, server_count: usize) -> Self {
        Self {
            label: "MCP servers".to_string(),
            tokens: estimate_tokens(text),
            detail: Some(count_detail(server_count as u64, "server")),
        }
    }
}

pub fn count_detail(count: u64, noun: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{suffix}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextInfo {
    pub used: u64,
    pub total: u64,
    pub system_prompt_tokens: u64,
    pub tool_definitions_count: u64,
    pub tool_definitions_tokens: u64,
    pub compaction_count: u64,
    pub turn_count: u64,
    pub tool_call_count: u64,
    pub message_count: u64,
    pub message_tokens: u64,
    pub free_tokens: u64,
    pub usage_pct: u8,
    pub auto_compact_threshold_percent: u8,
    #[serde(default)]
    pub usage_categories: Vec<TokenUsageCategory>,
}

impl ContextInfo {
    pub fn from_notification(used: u64, total: u64) -> Self {
        Self {
            used,
            total,
            usage_pct: usage_percentage_u8(used, total),
            free_tokens: free_tokens(total, used),
            auto_compact_threshold_percent: DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_display_name: Option<String>,
    pub resolved_model_id: Option<String>,
    pub model_fingerprint: Option<String>,
    #[serde(default)]
    pub show_model_fingerprint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    pub turns: u64,
    #[serde(default)]
    pub turn_index: u64,
    pub context: ContextInfo,
}

pub fn should_show_model_fingerprint(catalog_flag: bool, model_slug: &str) -> bool {
    catalog_flag || matches!(model_slug, "grow-build" | "grow-4.5")
}

pub fn model_display_name(
    name: Option<&str>,
    model: &str,
    resolved: Option<&str>,
    show_resolved: bool,
) -> String {
    if let Some(n) = name
        && !n.trim().is_empty()
    {
        return n.to_string();
    }
    if show_resolved
        && let Some(r) = resolved
        && !r.trim().is_empty()
    {
        return r.to_string();
    }
    model.to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptUsageModel {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub cached_read_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default)]
    pub cache_read_known_input_tokens: u64,
    #[serde(default)]
    pub cache_read_unknown_calls: u64,
    #[serde(default)]
    pub cache_write_unknown_calls: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub model_calls: u64,
    #[serde(default)]
    pub api_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cost_is_partial: bool,
    #[serde(default, skip_serializing)]
    pub cost_missing_calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptUsage {
    #[serde(flatten)]
    pub totals: PromptUsageModel,
    #[serde(
        default,
        rename = "modelUsage",
        skip_serializing_if = "IndexMap::is_empty"
    )]
    pub model_usage: IndexMap<String, PromptUsageModel>,
    #[serde(default, rename = "numTurns")]
    pub num_turns: u64,
    #[serde(
        default,
        rename = "usageIsIncomplete",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub usage_is_incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageSegment {
    pub index: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    pub usage: PromptUsage,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdownEntry {
    pub label: String,
    pub usage: PromptUsageModel,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageResponse {
    pub usage: PromptUsage,
    #[serde(default)]
    pub segments: Vec<SessionUsageSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_conversation: Vec<UsageBreakdownEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_purpose: Vec<UsageBreakdownEntry>,
}

/// Parse one Solaris `usage-statistics@0.4.0` `UsageBucket` JSON object
/// (`{ "attempts": N, "incompleteAttempts": M, "tokens": { input: { observed, ... }, ... }, "cache": { ... } }`).
pub fn parse_usage_bucket(bucket: &serde_json::Value) -> PromptUsageModel {
    let tokens = &bucket["tokens"];
    let observed = |key: &str| {
        tokens[key]["observed"]
            .as_u64()
            .or_else(|| tokens[key].as_u64())
            .unwrap_or(0)
    };
    let input = observed("input");
    let output = observed("output");
    let cache_write = observed("cacheWrite");
    let reasoning = observed("reasoning");
    let cache = &bucket["cache"];
    let cache_read = cache["hitTokens"]
        .as_u64()
        .unwrap_or_else(|| observed("cacheRead"));
    let total = tokens["total"]
        .as_u64()
        .unwrap_or_else(|| input.saturating_add(output));
    let attempts = bucket["attempts"].as_u64().unwrap_or(0);
    let eligible_attempts = cache["eligibleAttempts"].as_u64().unwrap_or(0);
    let eligible_input = cache["eligibleInputTokens"].as_u64().unwrap_or(0);
    let cache_write_final = tokens["cacheWrite"]["finalAttempts"].as_u64().unwrap_or(0);
    PromptUsageModel {
        input_tokens: input,
        output_tokens: output,
        total_tokens: total,
        cached_read_tokens: cache_read,
        cache_creation_tokens: cache_write,
        cache_read_known_input_tokens: eligible_input,
        cache_read_unknown_calls: attempts.saturating_sub(eligible_attempts),
        cache_write_unknown_calls: attempts.saturating_sub(cache_write_final),
        reasoning_tokens: reasoning,
        model_calls: attempts,
        ..Default::default()
    }
}

/// Extract canonical total tokens (`totals.tokens.total`, falling back to `input + output`)
/// from a Solaris `Session::usage` / `SessionInspector::usage` JSON payload.
pub fn parse_total_tokens(val: &serde_json::Value) -> u64 {
    parse_usage_bucket(&val["totals"]).total_tokens
}

/// Parse a Solaris `Session::usage` JSON payload into [`PromptUsage`] (including `model_usage`).
pub fn parse_prompt_usage(val: &serde_json::Value) -> PromptUsage {
    let totals = parse_usage_bucket(&val["totals"]);
    let usage_is_incomplete = val["totals"]["incompleteAttempts"].as_u64().unwrap_or(0) > 0;
    let mut model_usage = IndexMap::new();
    if let Some(entries) = val["byModel"].as_array() {
        for entry in entries {
            if let Some(model) = entry["model"].as_str().filter(|s| !s.is_empty()) {
                model_usage.insert(model.to_owned(), parse_usage_bucket(&entry["usage"]));
            }
        }
    }
    PromptUsage {
        totals,
        model_usage,
        usage_is_incomplete,
        ..Default::default()
    }
}

/// Parse a Solaris `Session::usage` JSON payload into a full 5D [`SessionUsageResponse`]
/// including per-model, per-conversation, and per-purpose breakdowns.
pub fn parse_usage_response(val: &serde_json::Value) -> SessionUsageResponse {
    let usage = parse_prompt_usage(val);
    let mut by_conversation = Vec::new();
    if let Some(entries) = val["byConversation"].as_array() {
        for entry in entries {
            if let Some(cid) = entry["conversationId"].as_str().filter(|s| !s.is_empty()) {
                by_conversation.push(UsageBreakdownEntry {
                    label: cid.to_owned(),
                    usage: parse_usage_bucket(&entry["usage"]),
                });
            }
        }
    }
    let mut by_purpose = Vec::new();
    if let Some(entries) = val["byPurpose"].as_array() {
        for entry in entries {
            if let Some(purpose) = entry["purpose"].as_str().filter(|s| !s.is_empty()) {
                by_purpose.push(UsageBreakdownEntry {
                    label: purpose.to_owned(),
                    usage: parse_usage_bucket(&entry["usage"]),
                });
            }
        }
    }
    SessionUsageResponse {
        usage,
        segments: Vec::new(),
        by_conversation,
        by_purpose,
    }
}

// ── Session Search Hit ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSessionHit {
    pub session_id: String,
    pub cwd: String,
    pub summary: String,
    pub updated_at: String,
    pub score: f32,
    pub matched_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

// ── Local Hooks Modal DTOs (Plugin-Free) ──────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    Stop,
    StopFailure,
    StopCancelled,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionDenied,
    UserPromptSubmit,
    Notification,
    SubagentStart,
    SubagentStop,
    PreCompact,
    PostCompact,
}

impl fmt::Display for HookEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionStart => write!(f, "Session Start"),
            Self::PreToolUse => write!(f, "Pre-Tool Use"),
            Self::PostToolUse => write!(f, "Post-Tool Use"),
            Self::PostToolUseFailure => write!(f, "Post-Tool Use Failure"),
            Self::SessionEnd => write!(f, "Session End"),
            Self::Stop => write!(f, "Stop"),
            Self::StopFailure => write!(f, "Stop Failure"),
            Self::StopCancelled => write!(f, "Stop Cancelled"),
            Self::Notification => write!(f, "Notification"),
            Self::UserPromptSubmit => write!(f, "Prompt Submit"),
            Self::PermissionDenied => write!(f, "Permission Denied"),
            Self::SubagentStart => write!(f, "Subagent Start"),
            Self::SubagentStop => write!(f, "Subagent Stop"),
            Self::PreCompact => write!(f, "Pre-Compact"),
            Self::PostCompact => write!(f, "Post-Compact"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookHandlerType {
    Command,
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookStatus {
    Active,
    ActiveInline,
    Blocked,
    None,
}

pub use crate::live_config::{
    ConfigDomain, EffectiveProvenance, OverrideScopeKind, TriStateOverride,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookInfo {
    pub name: String,
    pub event: HookEvent,
    pub handler_type: HookHandlerType,
    pub matcher: Option<String>,
    pub command: Option<String>,
    pub url: Option<String>,
    pub timeout_ms: u64,
    pub source_dir: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub disk_disabled: bool,
    #[serde(default)]
    pub provenance: EffectiveProvenance,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksListResponse {
    pub hooks: Vec<HookInfo>,
    pub project_trusted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub load_errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HooksAction {
    Reload,
    TrustProject,
    Add {
        path: String,
    },
    Remove {
        path: String,
    },
    Enable {
        hook_name: String,
    },
    Disable {
        hook_name: String,
    },
    ToggleSource {
        hook_names: Vec<String>,
        disable: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSessionStatus {
    Ready,
    Initializing,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub disk_enabled: bool,
    #[serde(default)]
    pub provenance: EffectiveProvenance,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInfo {
    pub name: String,
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub disk_enabled: bool,
    #[serde(default)]
    pub provenance: EffectiveProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<McpSessionStatus>,
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpToolInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_source: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServersListResponse {
    pub servers: Vec<McpServerInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Success,
    ValidationError,
    ConfirmationRequired,
    NotFound,
    InternalError,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    pub status: OutcomeStatus,
    pub message: String,
    #[serde(default)]
    pub requires_reload: bool,
    #[serde(default)]
    pub requires_restart: bool,
}

// ── Permission UI Helpers ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequestPermissionMode {
    Ask,
    #[default]
    Auto,
    AlwaysApprove,
}

pub use crate::bash_splitting::BashCommandHighlights;

/// Durable positive-integer runtime hard limits patch for Solaris `Session::update_limits`.
///
/// Decoupled from resettable soft Goal budgets: every supplied field must be `>= 1`, and Solaris
/// does not support deleting a limit key via `null` (values can only be raised or lowered to
/// another positive integer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLimitsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_session_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_steps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_model_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_tool_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_queued_inputs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_timeout_ms: Option<u64>,
}

impl SessionLimitsPatch {
    pub const KNOWN_KEYS: &'static [&'static str] = &[
        "max_session_tokens",
        "max_turn_steps",
        "max_turn_model_calls",
        "max_turn_tool_calls",
        "turn_duration_ms",
        "max_queued_inputs",
        "stream_idle_timeout_ms",
        "tool_execution_timeout_ms",
    ];

    pub fn is_empty(&self) -> bool {
        self.max_session_tokens.is_none()
            && self.max_turn_steps.is_none()
            && self.max_turn_model_calls.is_none()
            && self.max_turn_tool_calls.is_none()
            && self.turn_duration_ms.is_none()
            && self.max_queued_inputs.is_none()
            && self.stream_idle_timeout_ms.is_none()
            && self.tool_execution_timeout_ms.is_none()
    }

    /// Validate that every supplied field is `>= 1` (Solaris rejects `0` and `null` unsets).
    pub fn validate(&self) -> Result<(), String> {
        let fields = [
            ("max_session_tokens", self.max_session_tokens),
            ("max_turn_steps", self.max_turn_steps),
            ("max_turn_model_calls", self.max_turn_model_calls),
            ("max_turn_tool_calls", self.max_turn_tool_calls),
            ("turn_duration_ms", self.turn_duration_ms),
            ("max_queued_inputs", self.max_queued_inputs),
            ("stream_idle_timeout_ms", self.stream_idle_timeout_ms),
            ("tool_execution_timeout_ms", self.tool_execution_timeout_ms),
        ];
        for (name, val) in fields {
            if let Some(n) = val
                && n == 0
            {
                return Err(format!(
                    "Invalid limit `{name}=0`: Session::update_limits requires positive integers (>= 1) and does not support clearing keys with 0/null."
                ));
            }
        }
        Ok(())
    }

    /// Parse whitespace-separated `key=value` pairs (accepting canonical snake_case or camelCase).
    pub fn parse_kv_args(args: &str) -> Result<Self, String> {
        let mut patch = Self::default();
        for token in args.split_whitespace() {
            let Some((raw_key, raw_val)) = token.split_once('=') else {
                return Err(format!(
                    "Invalid limit argument `{token}`. Expected `key=value` (e.g. `max_turn_steps=60`)."
                ));
            };
            let val: u64 = raw_val.parse().map_err(|_| {
                format!(
                    "Invalid value `{raw_val}` for `{raw_key}`: expected a positive integer (>= 1)."
                )
            })?;
            if val == 0 {
                return Err(format!(
                    "Invalid value `{raw_key}=0`: session limits must be >= 1 and cannot be unset."
                ));
            }
            match raw_key {
                "max_session_tokens" | "maxSessionTokens" => patch.max_session_tokens = Some(val),
                "max_turn_steps" | "maxTurnSteps" => patch.max_turn_steps = Some(val),
                "max_turn_model_calls" | "maxTurnModelCalls" => {
                    patch.max_turn_model_calls = Some(val)
                }
                "max_turn_tool_calls" | "maxTurnToolCalls" => {
                    patch.max_turn_tool_calls = Some(val)
                }
                "turn_duration_ms" | "turnDurationMs" => patch.turn_duration_ms = Some(val),
                "max_queued_inputs" | "maxQueuedInputs" => patch.max_queued_inputs = Some(val),
                "stream_idle_timeout_ms" | "streamIdleTimeoutMs" => {
                    patch.stream_idle_timeout_ms = Some(val)
                }
                "tool_execution_timeout_ms" | "toolExecutionTimeoutMs" => {
                    patch.tool_execution_timeout_ms = Some(val)
                }
                _ => {
                    return Err(format!(
                        "Unknown limit `{raw_key}`. Supported keys: {}.",
                        Self::KNOWN_KEYS.join(", ")
                    ));
                }
            }
        }
        patch.validate()?;
        Ok(patch)
    }

    /// Serialize into the camelCase JSON object expected by Solaris `Session::update_limits`.
    pub fn to_runtime_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        let fields = [
            ("maxSessionTokens", self.max_session_tokens),
            ("maxTurnSteps", self.max_turn_steps),
            ("maxTurnModelCalls", self.max_turn_model_calls),
            ("maxTurnToolCalls", self.max_turn_tool_calls),
            ("turnDurationMs", self.turn_duration_ms),
            ("maxQueuedInputs", self.max_queued_inputs),
            ("streamIdleTimeoutMs", self.stream_idle_timeout_ms),
            ("toolExecutionTimeoutMs", self.tool_execution_timeout_ms),
        ];
        for (k, v) in fields {
            if let Some(n) = v {
                map.insert(k.to_owned(), serde_json::Value::from(n));
            }
        }
        serde_json::Value::Object(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_canonical_solaris_five_dimensional_usage() {
        // Matches real Solaris v0.20.0 `usage-statistics@0.4.0` wire contract:
        // - `tokens.total` is `null` whenever `incompleteAttempts > 0`
        // - `cache.hitTokens` is `0` when `eligibleAttempts == 0` even if `cacheRead.observed > 0`
        // - unreported metrics emit `"observed": null`
        let bucket = |attempts: u64,
                      incomplete: u64,
                      input: u64,
                      output: u64,
                      cache_read_observed: u64,
                      cache_hit_tokens: u64,
                      cache_write_observed: Option<u64>,
                      reasoning: u64,
                      eligible_attempts: u64,
                      eligible_input: u64,
                      write_final: u64| {
            let total_json = if incomplete > 0 {
                serde_json::Value::Null
            } else {
                json!(input + output)
            };
            json!({
                "attempts": attempts,
                "incompleteAttempts": incomplete,
                "tokens": {
                    "input": { "observed": input, "reportedAttempts": attempts, "finalAttempts": attempts - incomplete },
                    "output": { "observed": output, "reportedAttempts": attempts, "finalAttempts": attempts - incomplete },
                    "cacheRead": { "observed": cache_read_observed, "reportedAttempts": attempts, "finalAttempts": eligible_attempts },
                    "cacheWrite": { "observed": cache_write_observed, "reportedAttempts": write_final, "finalAttempts": write_final },
                    "reasoning": { "observed": reasoning, "reportedAttempts": attempts, "finalAttempts": attempts - incomplete },
                    "total": total_json
                },
                "cache": {
                    "eligibleAttempts": eligible_attempts,
                    "eligibleInputTokens": eligible_input,
                    "hitTokens": cache_hit_tokens,
                    "hitRate": if eligible_input > 0 { Some(cache_hit_tokens as f64 / eligible_input as f64) } else { None },
                    "attemptCoverage": if attempts > 0 { Some(eligible_attempts as f64 / attempts as f64) } else { None },
                    "inputCoverage": if input > 0 { Some(eligible_input as f64 / input as f64) } else { None },
                    "nonReadInputTokens": eligible_input.saturating_sub(cache_hit_tokens)
                }
            })
        };

        let raw = json!({
            "totals": bucket(4, 1, 1200, 300, 800, 700, Some(150), 90, 3, 1000, 3),
            "byModel": [
                {
                    "model": "anthropic/claude",
                    "usage": bucket(3, 0, 1000, 250, 700, 700, Some(150), 80, 3, 1000, 3)
                },
                {
                    "model": "openai/gpt-5-mini",
                    "usage": bucket(1, 1, 200, 50, 100, 0, None, 10, 0, 0, 0)
                }
            ],
            "byConversation": [
                {
                    "conversationId": "main",
                    "usage": bucket(3, 0, 900, 200, 600, 600, Some(150), 70, 3, 900, 3)
                },
                {
                    "conversationId": "child-1",
                    "usage": bucket(1, 0, 300, 100, 200, 200, Some(0), 20, 1, 300, 1)
                }
            ],
            "byPurpose": [
                {
                    "purpose": "turn",
                    "usage": bucket(3, 0, 1000, 250, 700, 700, Some(150), 80, 3, 1000, 3)
                },
                {
                    "purpose": "probe",
                    "usage": bucket(1, 0, 200, 50, 100, 100, Some(0), 10, 1, 200, 1)
                }
            ]
        });

        assert_eq!(parse_total_tokens(&raw), 1500);
        let resp = parse_usage_response(&raw);
        assert!(resp.usage.usage_is_incomplete);
        assert_eq!(resp.usage.totals.input_tokens, 1200);
        assert_eq!(resp.usage.totals.output_tokens, 300);
        assert_eq!(resp.usage.totals.total_tokens, 1500);
        // `cached_read_tokens` uses `cache.hitTokens` (700) to stay paired with `eligibleInputTokens` (1000).
        assert_eq!(resp.usage.totals.cached_read_tokens, 700);
        assert_eq!(resp.usage.totals.cache_creation_tokens, 150);
        assert_eq!(resp.usage.totals.cache_read_known_input_tokens, 1000);
        assert_eq!(resp.usage.totals.cache_read_unknown_calls, 1);
        assert_eq!(resp.usage.totals.cache_write_unknown_calls, 1);
        assert_eq!(resp.usage.totals.reasoning_tokens, 90);
        assert_eq!(resp.usage.totals.model_calls, 4);
        assert_eq!(resp.usage.model_usage.len(), 2);
        assert_eq!(resp.usage.model_usage["anthropic/claude"].model_calls, 3);
        assert_eq!(resp.usage.model_usage["anthropic/claude"].cache_read_unknown_calls, 0);
        // Incomplete model with `total: null`, `cacheWrite.observed: null`, `hitTokens: 0`:
        let mini = &resp.usage.model_usage["openai/gpt-5-mini"];
        assert_eq!(mini.total_tokens, 250);
        assert_eq!(mini.cached_read_tokens, 0);
        assert_eq!(mini.cache_creation_tokens, 0);
        assert_eq!(mini.cache_read_known_input_tokens, 0);
        assert_eq!(mini.cache_read_unknown_calls, 1);
        assert_eq!(mini.cache_write_unknown_calls, 1);
        assert_eq!(resp.by_conversation.len(), 2);
        assert_eq!(resp.by_conversation[0].label, "main");
        assert_eq!(resp.by_conversation[1].usage.total_tokens, 400);
        assert_eq!(resp.by_purpose.len(), 2);
        assert_eq!(resp.by_purpose[1].label, "probe");
        assert_eq!(resp.by_purpose[1].usage.total_tokens, 250);
    }

    #[test]
    fn session_limits_patch_parses_validates_and_serializes_solaris_keys() {
        let patch = SessionLimitsPatch::parse_kv_args(
            "max_turn_steps=60 maxSessionTokens=250000 tool_execution_timeout_ms=90000",
        )
        .expect("valid limits must parse");
        assert_eq!(patch.max_turn_steps, Some(60));
        assert_eq!(patch.max_session_tokens, Some(250_000));
        assert_eq!(patch.tool_execution_timeout_ms, Some(90_000));
        assert_eq!(
            patch.to_runtime_json(),
            serde_json::json!({
                "maxSessionTokens": 250_000,
                "maxTurnSteps": 60,
                "toolExecutionTimeoutMs": 90_000
            })
        );

        assert!(SessionLimitsPatch::parse_kv_args("max_turn_steps=0").is_err());
        assert!(SessionLimitsPatch::parse_kv_args("unknown_key=10").is_err());
        assert!(SessionLimitsPatch::parse_kv_args("max_turn_steps=abc").is_err());
    }
}
