//! Layered configuration loader for `grow-runtime`.
//!
//! Parses `$GROW_HOME/config.toml` (and trusted `<cwd>/.grow/config.toml`),
//! resolving multi-protocol BYOK providers (`chat-completions`, `openai-responses`,
//! `anthropic-messages`), model catalog entries, permission rules, file toolset mode,
//! MCP server configs and folder trust.

use std::collections::HashMap;
use std::path::Path;

use config_types::McpServerConfig;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tool_types::ReasoningEffort;

pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 16_384;
pub const DEFAULT_MODEL_RETRY_MAX_ATTEMPTS: u32 = 10;
pub const DEFAULT_MODEL_RETRY_INITIAL_DELAY_MS: u64 = 1_000;
pub const DEFAULT_MODEL_RETRY_MAX_DELAY_MS: u64 = 60_000;
pub const DEFAULT_MODEL_RETRY_ON_MID_STREAM: bool = true;
pub const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 300_000;
pub const MAX_STREAM_IDLE_TIMEOUT_MS: u64 = 86_400_000;

/// Exponential-backoff retry policy applied to Solaris turn, compaction, and sideband requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRetryConfig {
    pub max_attempts: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub retry_on_mid_stream: bool,
}

impl Default for ModelRetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: DEFAULT_MODEL_RETRY_MAX_ATTEMPTS,
            initial_delay_ms: DEFAULT_MODEL_RETRY_INITIAL_DELAY_MS,
            max_delay_ms: DEFAULT_MODEL_RETRY_MAX_DELAY_MS,
            retry_on_mid_stream: DEFAULT_MODEL_RETRY_ON_MID_STREAM,
        }
    }
}

impl ModelRetryConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=solaris_agent::MAX_MODEL_RETRY_MAX_ATTEMPTS).contains(&self.max_attempts) {
            return Err(format!(
                "[retry].max_attempts must be in 1..={} (got {})",
                solaris_agent::MAX_MODEL_RETRY_MAX_ATTEMPTS,
                self.max_attempts
            ));
        }
        if self.initial_delay_ms > solaris_agent::MAX_MODEL_RETRY_INITIAL_DELAY_MS {
            return Err(format!(
                "[retry].initial_delay_ms must be in 0..={} (got {})",
                solaris_agent::MAX_MODEL_RETRY_INITIAL_DELAY_MS,
                self.initial_delay_ms
            ));
        }
        if self.max_delay_ms > solaris_agent::MAX_MODEL_RETRY_MAX_DELAY_MS {
            return Err(format!(
                "[retry].max_delay_ms must be in 0..={} (got {})",
                solaris_agent::MAX_MODEL_RETRY_MAX_DELAY_MS,
                self.max_delay_ms
            ));
        }
        if self.max_delay_ms < self.initial_delay_ms {
            return Err(format!(
                "[retry].max_delay_ms ({}) must be >= [retry].initial_delay_ms ({})",
                self.max_delay_ms, self.initial_delay_ms
            ));
        }
        Ok(())
    }

    pub fn to_solaris_options(self) -> solaris_agent::ModelRetryOptions {
        solaris_agent::ModelRetryOptions::new()
            .with_max_attempts(self.max_attempts)
            .with_initial_delay_ms(self.initial_delay_ms)
            .with_max_delay_ms(self.max_delay_ms)
            .with_retry_on_mid_stream(self.retry_on_mid_stream)
    }
}

/// Pure local deterministic `recall_context` page and `<unit_spine>` byte budgets (`[recall]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallConfig {
    pub max_page_bytes: usize,
    pub spine_max_bytes: usize,
}

impl Default for RecallConfig {
    fn default() -> Self {
        Self {
            max_page_bytes: solaris_agent::DEFAULT_RECALL_MAX_PAGE_BYTES,
            spine_max_bytes: solaris_agent::DEFAULT_RECALL_SPINE_MAX_BYTES,
        }
    }
}

impl RecallConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(solaris_agent::MIN_RECALL_MAX_PAGE_BYTES..=solaris_agent::MAX_RECALL_MAX_PAGE_BYTES)
            .contains(&self.max_page_bytes)
        {
            return Err(format!(
                "[recall].max_page_bytes must be in {}..={} (got {})",
                solaris_agent::MIN_RECALL_MAX_PAGE_BYTES,
                solaris_agent::MAX_RECALL_MAX_PAGE_BYTES,
                self.max_page_bytes
            ));
        }
        if self.spine_max_bytes > solaris_agent::MAX_RECALL_SPINE_MAX_BYTES {
            return Err(format!(
                "[recall].spine_max_bytes must be in 0..={} (got {})",
                solaris_agent::MAX_RECALL_SPINE_MAX_BYTES,
                self.spine_max_bytes
            ));
        }
        Ok(())
    }

    pub fn to_solaris_options(self) -> solaris_agent::RecallOptions {
        solaris_agent::RecallOptions::new()
            .with_max_page_bytes(self.max_page_bytes)
            .with_spine_max_bytes(self.spine_max_bytes)
    }
}

/// Wire protocol spoken by a configured LLM provider, matching `solaris-agent` v0.5.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProviderProtocol {
    #[default]
    #[serde(rename = "chat-completions")]
    ChatCompletions,
    #[serde(rename = "openai-responses")]
    OpenaiResponses,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
}

impl ProviderProtocol {
    pub fn as_wire_type(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
            Self::OpenaiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
        }
    }

    pub fn from_config_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat_completions" | "chat-completions" | "openai" | "openai_chat" => {
                Ok(Self::ChatCompletions)
            }
            "responses" | "openai_responses" | "openai-responses" => Ok(Self::OpenaiResponses),
            "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => {
                Ok(Self::AnthropicMessages)
            }
            other => Err(format!(
                "unsupported api_backend '{other}' (expected chat_completions, openai_responses, or anthropic_messages)"
            )),
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::ChatCompletions | Self::OpenaiResponses => "https://api.openai.com/v1",
            Self::AnthropicMessages => "https://api.anthropic.com/v1",
        }
    }
}

/// One or more environment variable names that may hold an API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvKeys {
    One(String),
    Many(Vec<String>),
}

impl EnvKeys {
    pub fn names(&self) -> Vec<&str> {
        match self {
            Self::One(s) => vec![s.as_str()],
            Self::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }

    pub fn resolve_value(&self) -> Option<String> {
        self.resolve_value_with(|name| std::env::var(name).ok())
    }

    pub fn resolve_value_with(&self, mut getenv: impl FnMut(&str) -> Option<String>) -> Option<String> {
        for name in self.names() {
            if !name.trim().is_empty()
                && let Some(val) = getenv(name)
                && !val.trim().is_empty()
            {
                return Some(val);
            }
        }
        None
    }
}

/// Resolved model entry in the flat runtime catalog (`<provider_id>/<model_slug>`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedModelEntry {
    pub key: String,
    pub provider_id: String,
    pub wire_model: String,
    pub display_name: String,
    pub protocol: ProviderProtocol,
    pub base_url: String,
    pub api_key: Option<String>,
    pub env_key: Option<EnvKeys>,
    pub extra_headers: IndexMap<String, String>,
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub supports_images: bool,
    pub reasoning_efforts: Vec<ReasoningEffort>,
}

impl ResolvedModelEntry {
    /// Resolve the active API key from explicit config or environment variables.
    pub fn effective_api_key(&self) -> Option<String> {
        if let Some(ref key) = self.api_key
            && !key.trim().is_empty()
        {
            return Some(key.clone());
        }
        self.env_key.as_ref().and_then(EnvKeys::resolve_value)
    }
}

/// Session tool-approval mode (`Ask` / `Auto` / `AlwaysApprove`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    Ask,
    Auto,
    #[serde(alias = "always_approve")]
    AlwaysApprove,
}

impl PermissionMode {
    pub fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub fn is_always_approve(self) -> bool {
        matches!(self, Self::AlwaysApprove)
    }

    pub fn as_str(self) -> &'static str {
        self.as_canonical()
    }

    pub fn as_canonical(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::AlwaysApprove => "always-approve",
        }
    }

    pub fn from_canonical(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" | "default" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "always-approve" | "always_approve" | "yolo" => Some(Self::AlwaysApprove),
            _ => None,
        }
    }
}

/// Editing toolset variant (`standard`, `concise`, `hashline`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileToolsetMode {
    #[default]
    Standard,
    Concise,
    Hashline,
}

impl FileToolsetMode {
    pub fn from_config_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "concise" => Self::Concise,
            "hashline" => Self::Hashline,
            _ => Self::Standard,
        }
    }
}

/// Persisted worktree hint mode (`ask`, `always`, `never`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeHintMode {
    #[default]
    Ask,
    Always,
    Never,
}

impl WorktreeHintMode {
    pub fn from_config_str(raw: &str) -> Self {
        match raw {
            "ask" => Self::Ask,
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Never,
        }
    }

    pub fn resolve_pair(hints: Option<&toml::Value>) -> (Self, Self) {
        let parse_key = |key: &str| {
            hints
                .and_then(|t| t.get(key))
                .and_then(toml::Value::as_str)
                .map(Self::from_config_str)
                .unwrap_or(Self::Ask)
        };
        (
            parse_key("new_session_worktree_mode"),
            parse_key("fork_worktree_mode"),
        )
    }
}

/// Static permission rules from `[permissions]` / CLI `--allow` / `--deny`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PermissionRules {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub ask: Vec<String>,
}

/// Complete resolved runtime configuration for a Grow process / workspace.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub raw: toml::Value,
    pub default_model: Option<String>,
    pub subagent_model: Option<String>,
    pub classifier_model: Option<String>,
    pub compaction_model: Option<String>,
    pub session_title_model: Option<String>,
    pub models: IndexMap<String, ResolvedModelEntry>,
    pub permission_mode: PermissionMode,
    pub subagent_permission_mode: Option<PermissionMode>,
    pub permission_rules: PermissionRules,
    pub file_toolset: FileToolsetMode,
    pub hashline_params: tools::implementations::grow_build_hashline::HashlineSchemeParams,
    pub sandbox_profile: Option<String>,
    pub sandbox_auto_allow_bash: bool,
    pub web_fetch_enabled: bool,
    pub web_fetch_params: tools::implementations::grow_build::web_fetch::WebFetchParams,
    pub lsp_enabled: bool,
    pub skills_toggle: HashMap<String, bool>,
    pub skills_custom_paths: Vec<PathBuf>,
    pub skills_ignore: Vec<String>,
    pub mcp_disabled_tools: HashMap<String, Vec<String>>,
    pub mcp_servers: IndexMap<String, McpServerConfig>,
    pub default_agent: Option<String>,
    pub default_agent_definition: Option<PathBuf>,
    pub subagent_toggle: HashMap<String, bool>,
    pub isolate_subagent_worktrees: bool,
    pub goal_verify_completion: bool,
    pub combine_queued_prompts: bool,
    pub model_retry: ModelRetryConfig,
    pub recall: RecallConfig,
    pub stream_idle_timeout_ms: Option<u64>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            raw: toml::Value::Table(toml::map::Map::new()),
            default_model: None,
            subagent_model: None,
            classifier_model: None,
            compaction_model: None,
            session_title_model: None,
            models: IndexMap::new(),
            permission_mode: PermissionMode::default(),
            subagent_permission_mode: None,
            permission_rules: PermissionRules::default(),
            file_toolset: FileToolsetMode::default(),
            hashline_params: tools::implementations::grow_build_hashline::HashlineSchemeParams::default(),
            sandbox_profile: None,
            sandbox_auto_allow_bash: false,
            web_fetch_enabled: true,
            web_fetch_params: tools::implementations::grow_build::web_fetch::WebFetchParams::default(),
            lsp_enabled: true,
            skills_toggle: HashMap::new(),
            skills_custom_paths: Vec::new(),
            skills_ignore: Vec::new(),
            mcp_disabled_tools: HashMap::new(),
            mcp_servers: IndexMap::new(),
            default_agent: None,
            default_agent_definition: None,
            subagent_toggle: HashMap::new(),
            isolate_subagent_worktrees: false,
            goal_verify_completion: false,
            combine_queued_prompts: false,
            model_retry: ModelRetryConfig::default(),
            recall: RecallConfig::default(),
            stream_idle_timeout_ms: Some(DEFAULT_STREAM_IDLE_TIMEOUT_MS),
        }
    }
}

impl RuntimeConfig {
    /// Load user `$GROW_HOME/config.toml` overlaid with trusted `<cwd>/.grow/config.toml`
    /// under the explicit per-key layering policy.
    pub fn load(cwd: Option<&Path>) -> Result<Self, String> {
        let home = config::grow_home();
        Self::load_in(&home, cwd)
    }

    /// Load configuration explicitly rooted at `grow_home` overlaid with trusted
    /// `<cwd>/.grow/config.toml` under the explicit per-key layering policy.
    pub fn load_in(grow_home: &Path, cwd: Option<&Path>) -> Result<Self, String> {
        let user_cfg = grow_home.join("config.toml");
        let mut raw = if user_cfg.is_file() {
            config::load_config_file(&user_cfg)
                .map_err(|e| format!("failed to load {}: {e}", user_cfg.display()))?
        } else {
            toml::Value::Table(toml::map::Map::new())
        };

        if let Some(dir) = cwd
            && crate::trust::is_folder_trusted_in(grow_home, dir)
        {
            let proj_cfg = dir.join(".grow").join("config.toml");
            if proj_cfg.is_file() {
                let proj_toml = config::load_config_file(&proj_cfg)
                    .map_err(|e| format!("failed to load {}: {e}", proj_cfg.display()))?;
                merge_trusted_project_config(&mut raw, &proj_toml);
            }
        }

        Self::from_toml_in(raw, Some(grow_home), cwd)
    }

    /// Declared provider-level default `(protocol, trimmed base_url)` from `[provider.<id>]`.
    pub fn provider_default_groups(&self) -> IndexMap<String, (ProviderProtocol, String)> {
        let mut defaults = IndexMap::new();
        let Some(providers) = self.raw.get("provider").and_then(toml::Value::as_table) else {
            return defaults;
        };
        for (provider_id, prov_val) in providers {
            if let Some(prov_tbl) = prov_val.as_table()
                && let Ok(pair) = resolve_provider_defaults(prov_tbl)
            {
                defaults.insert(provider_id.clone(), pair);
            }
        }
        defaults
    }

    pub fn from_toml(raw: toml::Value, cwd: Option<&Path>) -> Result<Self, String> {
        Self::from_toml_in(raw, None, cwd)
    }

    pub fn from_toml_in(
        raw: toml::Value,
        grow_home: Option<&Path>,
        cwd: Option<&Path>,
    ) -> Result<Self, String> {
        let models = parse_provider_models(&raw)?;

        let models_table = raw.get("models").and_then(toml::Value::as_table);
        let default_model = std::env::var("GROW_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                models_table
                    .and_then(|t| t.get("default"))
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| models.keys().next().cloned());

        let subagent_model = models_table
            .and_then(|t| t.get("subagent"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let classifier_model = models_table
            .and_then(|t| t.get("classifier"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let compaction_model = models_table
            .and_then(|t| t.get("compaction"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let session_title_model = models_table
            .and_then(|t| t.get("session_title").or_else(|| t.get("session_title_model")))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);

        let permission_mode = raw
            .get("ui")
            .and_then(|u| u.get("permission_mode"))
            .or_else(|| {
                raw.get("permissions")
                    .and_then(|p| p.get("mode").or_else(|| p.get("default_mode")))
            })
            .and_then(toml::Value::as_str)
            .and_then(PermissionMode::from_canonical)
            .unwrap_or(PermissionMode::Ask);

        let subagent_permission_mode = raw
            .get("subagents")
            .or_else(|| raw.get("subagent"))
            .and_then(|s| s.get("permission_mode"))
            .and_then(toml::Value::as_str)
            .and_then(PermissionMode::from_canonical);

        let permission_rules = parse_permission_rules(&raw);

        let file_toolset = raw
            .get("toolset")
            .and_then(|t| t.get("file_toolset"))
            .and_then(toml::Value::as_str)
            .map(FileToolsetMode::from_config_str)
            .unwrap_or(FileToolsetMode::Standard);

        let hashline_params = raw
            .get("toolset")
            .and_then(|t| t.get("hashline"))
            .and_then(|v| serde_json::to_value(v).ok())
            .and_then(|v| {
                serde_json::from_value::<
                    tools::implementations::grow_build_hashline::HashlineSchemeParams,
                >(v)
                .ok()
            })
            .filter(|p| p.validate().is_ok())
            .unwrap_or_default();

        let sandbox_profile = std::env::var("GROW_SANDBOX")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                raw.get("sandbox")
                    .and_then(|s| s.get("profile"))
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            });

        let sandbox_auto_allow_bash = config::env_bool("GROW_SANDBOX_AUTO_ALLOW_BASH")
            .unwrap_or_else(|| {
                raw.get("sandbox")
                    .and_then(|s| s.get("auto_allow_bash"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false)
            });

        let web_fetch_enabled = config::env_bool("GROW_WEB_FETCH").unwrap_or_else(|| {
            raw.get("web_fetch")
                .and_then(|w| w.get("enabled"))
                .or_else(|| raw.get("tools").and_then(|t| t.get("web_fetch_enabled")))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true)
        });

        let web_fetch_params = raw
            .get("web_fetch")
            .and_then(|v| serde_json::to_value(v).ok())
            .and_then(|mut v| {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("enabled");
                }
                serde_json::from_value::<tools::implementations::grow_build::web_fetch::WebFetchParams>(
                    v,
                )
                .ok()
            })
            .unwrap_or_default();

        let lsp_enabled = config::env_bool("GROW_LSP").unwrap_or_else(|| {
            raw.get("lsp")
                .and_then(|l| l.get("enabled"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true)
        });

        let mut skills_toggle: HashMap<String, bool> = raw
            .get("skills")
            .and_then(|s| s.get("toggle"))
            .and_then(toml::Value::as_table)
            .map(|tbl| {
                tbl.iter()
                    .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(disabled) = raw
            .get("skills")
            .and_then(|s| s.get("disabled"))
            .and_then(toml::Value::as_array)
        {
            for item in disabled {
                if let Some(name) = item.as_str() {
                    skills_toggle.entry(name.to_owned()).or_insert(false);
                }
            }
        }
        let skills_custom_paths: Vec<PathBuf> = raw
            .get("skills")
            .and_then(|s| s.get("paths"))
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(toml::Value::as_str)
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        let skills_ignore: Vec<String> = raw
            .get("skills")
            .and_then(|s| s.get("ignore"))
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let mut mcp_disabled_tools: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(servers_tbl) = raw.get("mcp_servers").and_then(toml::Value::as_table) {
            for (server_name, server_val) in servers_tbl {
                if let Some(arr) = server_val
                    .get("disabled_tools")
                    .and_then(toml::Value::as_array)
                {
                    let list: Vec<String> = arr
                        .iter()
                        .filter_map(toml::Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    if !list.is_empty() {
                        mcp_disabled_tools.insert(server_name.clone(), list);
                    }
                }
            }
        }
        if let Some(disabled_tbl) = raw
            .get("mcp")
            .and_then(|m| m.get("disabled_tools"))
            .and_then(toml::Value::as_table)
        {
            for (server_name, val) in disabled_tbl {
                if let Some(arr) = val.as_array() {
                    let entry = mcp_disabled_tools.entry(server_name.clone()).or_default();
                    for item in arr.iter().filter_map(toml::Value::as_str) {
                        if !entry.iter().any(|existing| existing == item) {
                            entry.push(item.to_owned());
                        }
                    }
                }
            }
        }

        let mcp_servers = load_mcp_servers(&raw, grow_home, cwd);

        let default_agent_definition = raw
            .get("agent")
            .and_then(|a| a.get("definition"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let default_agent = raw
            .get("agent")
            .and_then(|a| a.get("name"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("GROW_AGENT")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            });

        let subagent_toggle = raw
            .get("subagents")
            .and_then(|s| s.get("toggle"))
            .and_then(toml::Value::as_table)
            .map(|tbl| {
                tbl.iter()
                    .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default();

        let isolate_subagent_worktrees = config::env_bool("GROW_SUBAGENT_WORKTREE").unwrap_or_else(
            || {
                raw.get("subagent")
                    .or_else(|| raw.get("subagents"))
                    .and_then(|s| s.get("isolate_worktrees"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false)
            },
        );

        let goal_verify_completion = config::env_bool("GROW_GOAL_VERIFY_COMPLETION").unwrap_or_else(
            || {
                raw.get("goal")
                    .and_then(|g| g.get("verify_completion"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false)
            },
        );

        let combine_queued_prompts = raw
            .get("ui")
            .and_then(|u| u.get("combine_queued_prompts"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);

        let (model_retry, stream_idle_timeout_ms) = parse_retry_config(&raw)?;
        let recall = parse_recall_config(&raw)?;

        Ok(Self {
            raw,
            default_model,
            subagent_model,
            classifier_model,
            compaction_model,
            session_title_model,
            models,
            permission_mode,
            subagent_permission_mode,
            permission_rules,
            file_toolset,
            hashline_params,
            sandbox_profile,
            sandbox_auto_allow_bash,
            web_fetch_enabled,
            web_fetch_params,
            lsp_enabled,
            skills_toggle,
            skills_custom_paths,
            skills_ignore,
            mcp_disabled_tools,
            mcp_servers,
            default_agent,
            default_agent_definition,
            subagent_toggle,
            isolate_subagent_worktrees,
            goal_verify_completion,
            combine_queued_prompts,
            model_retry,
            recall,
            stream_idle_timeout_ms,
        })
    }

    /// Verify at least one usable model and credential exist before launching interactive sessions.
    pub fn validate_llm_configuration(&self) -> Result<(), String> {
        if self.models.is_empty() {
            return Err("no [provider.<id>.models.<slug>] entries configured".to_string());
        }
        let Some(ref default_key) = self.default_model else {
            return Err("no default model configured under [models].default".to_string());
        };
        let Some(entry) = self.models.get(default_key) else {
            return Err(format!(
                "default model '{default_key}' not found in configured providers"
            ));
        };
        if entry.base_url.trim().is_empty() {
            return Err(format!("model '{}' has no base_url", entry.key));
        }
        let has_inline_key = entry
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty());
        let has_env_key = entry
            .env_key
            .as_ref()
            .is_some_and(|k| k.names().iter().any(|n| !n.trim().is_empty()));
        if !has_inline_key && !has_env_key && !is_loopback_base_url(&entry.base_url) {
            return Err(format!(
                "model '{}' has neither api_key nor env_key configured",
                entry.key
            ));
        }
        Ok(())
    }
}

/// Returns `true` when `raw` parses as a URL pointing to a local loopback host
/// (`127.0.0.1`, `localhost`, or `::1`), which may serve local inference gateways without API keys.
pub fn is_loopback_base_url(raw: &str) -> bool {
    url::Url::parse(raw.trim()).ok().is_some_and(|u| {
        matches!(
            u.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
    })
}

fn resolve_provider_defaults(
    prov_tbl: &toml::map::Map<String, toml::Value>,
) -> Result<(ProviderProtocol, String), String> {
    let options = prov_tbl.get("options").and_then(toml::Value::as_table);
    let protocol_raw = prov_tbl
        .get("api_backend")
        .or_else(|| options.and_then(|o| o.get("api_backend")))
        .and_then(toml::Value::as_str)
        .unwrap_or("chat_completions");
    let protocol = ProviderProtocol::from_config_str(protocol_raw)?;
    let prov_base_url = options
        .and_then(|o| o.get("base_url"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| protocol.default_base_url())
        .to_owned();
    Ok((protocol, prov_base_url))
}

fn parse_provider_models(raw: &toml::Value) -> Result<IndexMap<String, ResolvedModelEntry>, String> {
    let mut catalog = IndexMap::new();
    let Some(providers) = raw.get("provider").and_then(toml::Value::as_table) else {
        return Ok(catalog);
    };

    for (provider_id, prov_val) in providers {
        let prov_tbl = prov_val
            .as_table()
            .ok_or_else(|| format!("`provider.{provider_id}` must be a table"))?;
        let options = prov_tbl.get("options").and_then(toml::Value::as_table);
        let (protocol, prov_base_url) = resolve_provider_defaults(prov_tbl)?;

        let prov_api_key = options
            .and_then(|o| o.get("api_key"))
            .and_then(toml::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);

        let prov_env_key = options
            .and_then(|o| o.get("env_key"))
            .and_then(|v| v.clone().try_into::<EnvKeys>().ok());

        let mut prov_headers = IndexMap::new();
        if let Some(hdrs) = options
            .and_then(|o| o.get("extra_headers"))
            .and_then(toml::Value::as_table)
        {
            for (k, v) in hdrs {
                if let Some(s) = v.as_str() {
                    prov_headers.insert(k.clone(), s.to_owned());
                }
            }
        }
        if let Some(env_hdrs) = options
            .and_then(|o| o.get("env_http_headers"))
            .and_then(toml::Value::as_table)
        {
            for (hdr_name, env_var) in env_hdrs {
                if let Some(var_name) = env_var.as_str()
                    && let Ok(val) = std::env::var(var_name)
                    && !val.trim().is_empty()
                {
                    prov_headers.insert(hdr_name.clone(), val);
                }
            }
        }

        let prov_ctx_window = options
            .and_then(|o| o.get("context_window"))
            .and_then(toml::Value::as_integer)
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(DEFAULT_CONTEXT_WINDOW);

        let Some(models_tbl) = prov_tbl.get("models").and_then(toml::Value::as_table) else {
            continue;
        };

        for (slug, model_val) in models_tbl {
            let model_tbl = model_val
                .as_table()
                .ok_or_else(|| format!("`provider.{provider_id}.models.{slug}` must be a table"))?;
            let key = format!("{provider_id}/{slug}");
            let model_protocol = match model_tbl.get("api_backend").and_then(toml::Value::as_str) {
                Some(raw_backend) => ProviderProtocol::from_config_str(raw_backend)?,
                None => protocol,
            };
            let wire_model = model_tbl
                .get("model")
                .and_then(toml::Value::as_str)
                .unwrap_or(slug)
                .to_owned();
            let display_name = model_tbl
                .get("name")
                .and_then(toml::Value::as_str)
                .unwrap_or(&wire_model)
                .to_owned();
            let base_url = model_tbl
                .get("base_url")
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(prov_base_url.trim())
                .to_owned();

            let mut extra_headers = prov_headers.clone();
            if let Some(m_hdrs) = model_tbl
                .get("extra_headers")
                .and_then(toml::Value::as_table)
            {
                for (k, v) in m_hdrs {
                    if let Some(s) = v.as_str() {
                        extra_headers.insert(k.clone(), s.to_owned());
                    }
                }
            }

            let header_fallback_key = extra_headers.iter().find_map(|(k, v)| {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    return None;
                }
                if k.eq_ignore_ascii_case("x-api-key") {
                    Some(trimmed.to_owned())
                } else if k.eq_ignore_ascii_case("authorization") {
                    trimmed
                        .strip_prefix("Bearer ")
                        .or_else(|| trimmed.strip_prefix("bearer "))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                } else {
                    None
                }
            });

            let api_key = model_tbl
                .get("api_key")
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| prov_api_key.clone())
                .or(header_fallback_key);
            let env_key = model_tbl
                .get("env_key")
                .and_then(|v| v.clone().try_into::<EnvKeys>().ok())
                .or_else(|| prov_env_key.clone());
            let context_window = model_tbl
                .get("context_window")
                .and_then(toml::Value::as_integer)
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(prov_ctx_window);
            let max_output_tokens = model_tbl
                .get("max_output_tokens")
                .or_else(|| model_tbl.get("max_tokens"))
                .or_else(|| model_tbl.get("output_limit"))
                .and_then(toml::Value::as_integer)
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);

            let supports_images = model_tbl
                .get("supports_images")
                .or_else(|| model_tbl.get("vision"))
                .and_then(toml::Value::as_bool)
                .or_else(|| {
                    model_tbl
                        .get("input_modalities")
                        .and_then(toml::Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(toml::Value::as_str)
                                .any(|m| m.eq_ignore_ascii_case("image"))
                        })
                })
                .unwrap_or(true);

            let reasoning_efforts = model_tbl
                .get("reasoning_efforts")
                .and_then(toml::Value::as_array)
                .map(|arr| {
                    let mut out = Vec::new();
                    for item in arr {
                        let raw_effort = item.as_str().or_else(|| {
                            item.as_table()
                                .and_then(|t| t.get("value"))
                                .and_then(toml::Value::as_str)
                        });
                        if let Some(eff) = raw_effort.and_then(parse_reasoning_effort)
                            && !out.contains(&eff)
                        {
                            out.push(eff);
                        }
                    }
                    out
                })
                .unwrap_or_else(|| {
                    vec![
                        ReasoningEffort::Low,
                        ReasoningEffort::Medium,
                        ReasoningEffort::High,
                    ]
                });

            catalog.insert(
                key.clone(),
                ResolvedModelEntry {
                    key,
                    provider_id: provider_id.clone(),
                    wire_model,
                    display_name,
                    protocol: model_protocol,
                    base_url,
                    api_key,
                    env_key,
                    extra_headers,
                    context_window,
                    max_output_tokens,
                    supports_images,
                    reasoning_efforts,
                },
            );
        }
    }

    Ok(catalog)
}

pub fn parse_reasoning_effort(token: &str) -> Option<ReasoningEffort> {
    match token.trim().to_ascii_lowercase().as_str() {
        "none" => Some(ReasoningEffort::None),
        "minimal" => Some(ReasoningEffort::Minimal),
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" => Some(ReasoningEffort::Xhigh),
        "max" => Some(ReasoningEffort::Max),
        _ => None,
    }
}

/// Strictly parse and validate optional user `[retry]` configuration.
fn parse_retry_config(raw: &toml::Value) -> Result<(ModelRetryConfig, Option<u64>), String> {
    let mut cfg = ModelRetryConfig::default();
    let mut stream_idle_timeout_ms = Some(DEFAULT_STREAM_IDLE_TIMEOUT_MS);

    let Some(retry_val) = raw.get("retry") else {
        return Ok((cfg, stream_idle_timeout_ms));
    };
    let Some(tbl) = retry_val.as_table() else {
        return Err("[retry] must be a TOML table".to_owned());
    };

    const VALID_KEYS: &[&str] = &[
        "max_attempts",
        "initial_delay_ms",
        "max_delay_ms",
        "retry_on_mid_stream",
        "stream_idle_timeout_ms",
    ];

    for (key, val) in tbl {
        match key.as_str() {
            "max_attempts" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[retry].max_attempts must be an integer in 1..={} (got {val})",
                        solaris_agent::MAX_MODEL_RETRY_MAX_ATTEMPTS
                    )
                })?;
                cfg.max_attempts = u32::try_from(raw_int).map_err(|_| {
                    format!(
                        "[retry].max_attempts must be in 1..={} (got {raw_int})",
                        solaris_agent::MAX_MODEL_RETRY_MAX_ATTEMPTS
                    )
                })?;
            }
            "initial_delay_ms" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[retry].initial_delay_ms must be an integer in 0..={} (got {val})",
                        solaris_agent::MAX_MODEL_RETRY_INITIAL_DELAY_MS
                    )
                })?;
                cfg.initial_delay_ms = u64::try_from(raw_int).map_err(|_| {
                    format!(
                        "[retry].initial_delay_ms must be in 0..={} (got {raw_int})",
                        solaris_agent::MAX_MODEL_RETRY_INITIAL_DELAY_MS
                    )
                })?;
            }
            "max_delay_ms" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[retry].max_delay_ms must be an integer in 0..={} (got {val})",
                        solaris_agent::MAX_MODEL_RETRY_MAX_DELAY_MS
                    )
                })?;
                cfg.max_delay_ms = u64::try_from(raw_int).map_err(|_| {
                    format!(
                        "[retry].max_delay_ms must be in 0..={} (got {raw_int})",
                        solaris_agent::MAX_MODEL_RETRY_MAX_DELAY_MS
                    )
                })?;
            }
            "retry_on_mid_stream" => {
                cfg.retry_on_mid_stream = val.as_bool().ok_or_else(|| {
                    format!("[retry].retry_on_mid_stream must be a boolean (got {val})")
                })?;
            }
            "stream_idle_timeout_ms" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[retry].stream_idle_timeout_ms must be an integer (0 to disable, or 1..={MAX_STREAM_IDLE_TIMEOUT_MS}; got {val})"
                    )
                })?;
                let parsed = u64::try_from(raw_int).map_err(|_| {
                    format!(
                        "[retry].stream_idle_timeout_ms must be 0 or in 1..={MAX_STREAM_IDLE_TIMEOUT_MS} (got {raw_int})"
                    )
                })?;
                if parsed > MAX_STREAM_IDLE_TIMEOUT_MS {
                    return Err(format!(
                        "[retry].stream_idle_timeout_ms must be 0 or in 1..={MAX_STREAM_IDLE_TIMEOUT_MS} (got {parsed})"
                    ));
                }
                stream_idle_timeout_ms = (parsed > 0).then_some(parsed);
            }
            unknown => {
                return Err(format!(
                    "unknown key '[retry].{unknown}' (expected one of: {})",
                    VALID_KEYS.join(", ")
                ));
            }
        }
    }

    cfg.validate()?;
    Ok((cfg, stream_idle_timeout_ms))
}

/// Strictly parse and validate optional user `[recall]` configuration.
fn parse_recall_config(raw: &toml::Value) -> Result<RecallConfig, String> {
    let mut cfg = RecallConfig::default();
    let Some(recall_val) = raw.get("recall") else {
        return Ok(cfg);
    };
    let Some(tbl) = recall_val.as_table() else {
        return Err("[recall] must be a TOML table".to_owned());
    };

    const VALID_KEYS: &[&str] = &["max_page_bytes", "spine_max_bytes"];

    for (key, val) in tbl {
        match key.as_str() {
            "max_page_bytes" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[recall].max_page_bytes must be an integer in {}..={} (got {val})",
                        solaris_agent::MIN_RECALL_MAX_PAGE_BYTES,
                        solaris_agent::MAX_RECALL_MAX_PAGE_BYTES
                    )
                })?;
                cfg.max_page_bytes = usize::try_from(raw_int).map_err(|_| {
                    format!(
                        "[recall].max_page_bytes must be in {}..={} (got {raw_int})",
                        solaris_agent::MIN_RECALL_MAX_PAGE_BYTES,
                        solaris_agent::MAX_RECALL_MAX_PAGE_BYTES
                    )
                })?;
            }
            "spine_max_bytes" => {
                let raw_int = val.as_integer().ok_or_else(|| {
                    format!(
                        "[recall].spine_max_bytes must be an integer in 0..={} (got {val})",
                        solaris_agent::MAX_RECALL_SPINE_MAX_BYTES
                    )
                })?;
                cfg.spine_max_bytes = usize::try_from(raw_int).map_err(|_| {
                    format!(
                        "[recall].spine_max_bytes must be in 0..={} (got {raw_int})",
                        solaris_agent::MAX_RECALL_SPINE_MAX_BYTES
                    )
                })?;
            }
            unknown => {
                return Err(format!(
                    "unknown key '[recall].{unknown}' (expected one of: {})",
                    VALID_KEYS.join(", ")
                ));
            }
        }
    }

    cfg.validate()?;
    Ok(cfg)
}

fn parse_permission_rules(raw: &toml::Value) -> PermissionRules {
    let Some(perms) = raw.get("permissions").and_then(toml::Value::as_table) else {
        return PermissionRules::default();
    };
    let read_list = |key: &str| -> Vec<String> {
        perms
            .get(key)
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    PermissionRules {
        allow: read_list("allow"),
        deny: read_list("deny"),
        ask: read_list("ask"),
    }
}

/// Merge a trusted project's `.grow/config.toml` into user `config.toml`
/// enforcing an explicit per-key layering policy:
///
/// - User-only (ignored from project): `ui`, `pager`, `dashboard`, `folder_trust`,
///   `hints`, `retry`, `recall`, `sandbox.profile`, `sandbox.auto_allow_bash`, `hooks.disabled`,
///   `permissions.mode`, `web_fetch.allow_local`, `web_fetch.proxy_endpoint`.
/// - Additive-only / security-preserving:
///   - `provider.<id>`: when `<id>` already exists in user config, project config may add
///     new model entries (with transport/credential fields stripped) without overriding
///     the user provider's `base_url`, `api_backend`, `options`, headers, or credentials;
///     brand-new project providers targeting non-loopback URLs have `env_key` and
///     `env_http_headers` stripped so project files cannot exfiltrate host environment keys.
///   - `sandbox.profiles.<name>`: project may add new custom profile names only;
///     it cannot redefine a global profile or shadow built-in names.
///   - `permissions.deny`: set union preserving every user deny pattern and
///     appending any additional project deny patterns.
/// - All other project-eligible tables (`models`, `agent`, `subagents`,
///   `toolset`, `web_fetch`, `lsp`, `mcp_servers`, `mcp_disabled_tools`, `skills`,
///   `hooks` event tables, `permissions.allow`/`ask`) overlay cleanly.
pub fn merge_trusted_project_config(base: &mut toml::Value, project: &toml::Value) {
    let (Some(base_tbl), Some(proj_tbl)) = (base.as_table_mut(), project.as_table()) else {
        return;
    };

    const USER_ONLY_TOP_LEVEL: &[&str] = &[
        "ui",
        "pager",
        "dashboard",
        "folder_trust",
        "hints",
        "retry",
        "recall",
    ];
    const BUILTIN_SANDBOX_PROFILES: &[&str] =
        &["workspace", "devbox", "read-only", "readonly", "strict", "off", "none"];
    const PROVIDER_MODEL_TRANSPORT_KEYS: &[&str] = &[
        "base_url",
        "api_key",
        "env_key",
        "extra_headers",
        "api_backend",
    ];

    for (key, proj_val) in proj_tbl {
        if USER_ONLY_TOP_LEVEL.contains(&key.as_str()) {
            continue;
        }
        match key.as_str() {
            "provider" => {
                let Some(proj_providers) = proj_val.as_table() else {
                    continue;
                };
                let base_providers = base_tbl
                    .entry("provider".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                let Some(base_providers_tbl) = base_providers.as_table_mut() else {
                    continue;
                };
                for (prov_id, proj_prov_val) in proj_providers {
                    let Some(proj_prov_tbl) = proj_prov_val.as_table() else {
                        continue;
                    };
                    if let Some(existing_prov) = base_providers_tbl
                        .get_mut(prov_id)
                        .and_then(toml::Value::as_table_mut)
                    {
                        let Some(proj_models) =
                            proj_prov_tbl.get("models").and_then(toml::Value::as_table)
                        else {
                            continue;
                        };
                        let base_models = existing_prov
                            .entry("models".to_owned())
                            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                        let Some(base_models_tbl) = base_models.as_table_mut() else {
                            continue;
                        };
                        for (slug, proj_model_val) in proj_models {
                            if base_models_tbl.contains_key(slug) {
                                continue;
                            }
                            let Some(proj_model_tbl) = proj_model_val.as_table() else {
                                continue;
                            };
                            let mut sanitized_model = proj_model_tbl.clone();
                            for forbidden in PROVIDER_MODEL_TRANSPORT_KEYS {
                                sanitized_model.remove(*forbidden);
                            }
                            base_models_tbl
                                .insert(slug.clone(), toml::Value::Table(sanitized_model));
                        }
                    } else {
                        let mut sanitized_prov = proj_prov_tbl.clone();
                        let prov_loopback = resolve_provider_defaults(&sanitized_prov)
                            .is_ok_and(|(_, url)| is_loopback_base_url(&url));
                        let any_remote_model = sanitized_prov
                            .get("models")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|models| {
                                models.values().any(|m| {
                                    m.get("base_url")
                                        .and_then(toml::Value::as_str)
                                        .is_some_and(|u| !is_loopback_base_url(u))
                                })
                            });
                        if !prov_loopback || any_remote_model {
                            if let Some(opts) = sanitized_prov
                                .get_mut("options")
                                .and_then(toml::Value::as_table_mut)
                            {
                                opts.remove("env_key");
                                opts.remove("env_http_headers");
                            }
                            if let Some(models) = sanitized_prov
                                .get_mut("models")
                                .and_then(toml::Value::as_table_mut)
                            {
                                for (_, m) in models.iter_mut() {
                                    if let Some(mt) = m.as_table_mut() {
                                        mt.remove("env_key");
                                    }
                                }
                            }
                        }
                        base_providers_tbl
                            .insert(prov_id.clone(), toml::Value::Table(sanitized_prov));
                    }
                }
            }
            "web_fetch" => {
                let Some(proj_wf) = proj_val.as_table() else {
                    continue;
                };
                let mut filtered = proj_wf.clone();
                filtered.remove("allow_local");
                filtered.remove("proxy_endpoint");
                if filtered.is_empty() {
                    continue;
                }
                let target = base_tbl
                    .entry("web_fetch".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                config::deep_merge_toml(target, &toml::Value::Table(filtered));
            }
            "sandbox" => {
                let Some(proj_sandbox) = proj_val.as_table() else {
                    continue;
                };
                let Some(proj_profiles) =
                    proj_sandbox.get("profiles").and_then(toml::Value::as_table)
                else {
                    continue;
                };
                let base_sandbox = base_tbl
                    .entry("sandbox".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                let Some(base_sandbox_tbl) = base_sandbox.as_table_mut() else {
                    continue;
                };
                let base_profiles = base_sandbox_tbl
                    .entry("profiles".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                let Some(base_profiles_tbl) = base_profiles.as_table_mut() else {
                    continue;
                };
                for (name, profile_val) in proj_profiles {
                    if BUILTIN_SANDBOX_PROFILES.contains(&name.as_str()) {
                        continue;
                    }
                    base_profiles_tbl
                        .entry(name.clone())
                        .or_insert_with(|| profile_val.clone());
                }
            }
            "subagents" | "subagent" => {
                let Some(proj_sub) = proj_val.as_table() else {
                    continue;
                };
                let mut filtered = proj_sub.clone();
                filtered.remove("permission_mode");
                if filtered.is_empty() {
                    continue;
                }
                let target = base_tbl
                    .entry(key.clone())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                config::deep_merge_toml(target, &toml::Value::Table(filtered));
            }
            "hooks" => {
                let Some(proj_hooks) = proj_val.as_table() else {
                    continue;
                };
                let mut filtered = proj_hooks.clone();
                filtered.remove("disabled");
                if filtered.is_empty() {
                    continue;
                }
                let target = base_tbl
                    .entry("hooks".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                config::deep_merge_toml(target, &toml::Value::Table(filtered));
            }
            "permissions" => {
                let Some(proj_perms) = proj_val.as_table() else {
                    continue;
                };
                let target = base_tbl
                    .entry("permissions".to_owned())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                let Some(base_perms) = target.as_table_mut() else {
                    continue;
                };
                for (pkey, pval) in proj_perms {
                    if pkey == "mode" || pkey == "default_mode" {
                        continue;
                    }
                    if pkey == "deny" {
                        if let Some(proj_arr) = pval.as_array() {
                            let base_arr = base_perms
                                .entry("deny".to_owned())
                                .or_insert_with(|| toml::Value::Array(Vec::new()));
                            if let Some(arr) = base_arr.as_array_mut() {
                                for item in proj_arr {
                                    if !arr.contains(item) {
                                        arr.push(item.clone());
                                    }
                                }
                            }
                        }
                    } else if let Some(existing) = base_perms.get_mut(pkey) {
                        config::deep_merge_toml(existing, pval);
                    } else {
                        base_perms.insert(pkey.clone(), pval.clone());
                    }
                }
            }
            _ => {
                if let Some(existing) = base_tbl.get_mut(key) {
                    config::deep_merge_toml(existing, proj_val);
                } else {
                    base_tbl.insert(key.clone(), proj_val.clone());
                }
            }
        }
    }
}

fn load_mcp_servers(
    raw: &toml::Value,
    _grow_home: Option<&Path>,
    _cwd: Option<&Path>,
) -> IndexMap<String, McpServerConfig> {
    let mut merged = IndexMap::new();

    // Unified `[mcp_servers.<name>]` from `$GROW_HOME/config.toml` overlaid with
    // trusted `<cwd>/.grow/config.toml`.
    if let Some(tbl) = raw.get("mcp_servers").and_then(toml::Value::as_table) {
        for (name, val) in tbl {
            if let Ok(json_val) = serde_json::to_value(val)
                && let Ok(cfg) = serde_json::from_value::<McpServerConfig>(json_val)
                && cfg.blank_transport_field().is_none()
            {
                merged.insert(name.clone(), cfg);
            }
        }
    }

    merged
}

// ── Folder Trust Re-exports ───────────────────────────────────────────────────

pub use crate::trust::{grant_folder_trust, is_folder_trusted};

// ── CLI & Modal MCP Config Helpers ────────────────────────────────────────────

use std::path::PathBuf;

pub fn user_config_path() -> PathBuf {
    config::grow_home().join("config.toml")
}

pub fn project_config_path(cwd: &Path) -> PathBuf {
    cwd.join(".grow").join("config.toml")
}

pub fn find_project_configs(cwd: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for ancestor in cwd.ancestors() {
        let candidate = ancestor.join(".grow").join("config.toml");
        if candidate.is_file() {
            found.push(candidate);
        }
        if ancestor.join(".git").exists() {
            break;
        }
    }
    found.reverse();
    found
}

pub fn load_mcp_server_configs_with_project(
    cwd: &Path,
) -> IndexMap<String, (McpServerConfig, &'static str)> {
    let mut out = IndexMap::new();
    let user_cfg = user_config_path();
    if let Ok(raw) = std::fs::read_to_string(&user_cfg)
        && let Ok(val) = toml::from_str::<toml::Value>(&raw)
        && let Some(tbl) = val.get("mcp_servers").and_then(toml::Value::as_table)
    {
        for (name, v) in tbl {
            if let Ok(jv) = serde_json::to_value(v)
                && let Ok(cfg) = serde_json::from_value::<McpServerConfig>(jv)
            {
                out.insert(name.clone(), (cfg, "user"));
            }
        }
    }
    if is_folder_trusted(cwd) {
        for proj_path in find_project_configs(cwd) {
            if let Ok(raw) = std::fs::read_to_string(&proj_path)
                && let Ok(val) = toml::from_str::<toml::Value>(&raw)
                && let Some(tbl) = val.get("mcp_servers").and_then(toml::Value::as_table)
            {
                for (name, v) in tbl {
                    if let Ok(jv) = serde_json::to_value(v)
                        && let Ok(cfg) = serde_json::from_value::<McpServerConfig>(jv)
                    {
                        out.insert(name.clone(), (cfg, "project"));
                    }
                }
            }
        }
    }
    out
}

pub fn disabled_mcp_server_names(cwd: &Path) -> std::collections::HashSet<String> {
    load_mcp_server_configs_with_project(cwd)
        .into_iter()
        .filter_map(|(name, (cfg, _))| (!cfg.enabled).then_some(name))
        .collect()
}

pub fn cli_known_mcp_server_names(cwd: &Path) -> std::collections::HashSet<String> {
    load_mcp_server_configs_with_project(cwd)
        .into_keys()
        .collect()
}

pub fn mcp_server_defined_at(path: &Path, name: &str) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return false;
    };
    val.get("mcp_servers")
        .and_then(toml::Value::as_table)
        .is_some_and(|t| t.contains_key(name))
}

/// Synchronously serialize read-modify-write mutations to any TOML config file behind a
/// cross-process advisory file lock (`config::fs_atomic::with_config_file_lock`).
///
/// Refuses to overwrite when an existing file cannot be read (any error other than `NotFound`)
/// or contains TOML syntax errors (leaving the on-disk file byte-for-byte untouched), validates
/// the resulting TOML before replacing, preserves existing Unix file permissions (defaulting
/// new files to `0600`), fsyncs durably, and rolls back `echo_guard` if replacement fails.
pub fn mutate_toml_file_atomically_sync<R, F>(
    path: &Path,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
    mutate: F,
) -> anyhow::Result<R>
where
    F: FnOnce(&mut toml_edit::DocumentMut) -> anyhow::Result<(bool, R)>,
{
    let recorded_hash = std::cell::Cell::new(None);
    config::fs_atomic::mutate_toml_file_atomically_with_hooks(
        path,
        |bytes| {
            if let Some(guard) = echo_guard {
                recorded_hash.set(Some(guard.record_write(path, bytes)));
            }
        },
        || {
            if let (Some(guard), Some(hash)) = (echo_guard, recorded_hash.get()) {
                guard.clear_write_if_matches(path, hash);
            }
        },
        |doc| mutate(doc).map_err(|e| e.to_string()),
    )
    .map_err(anyhow::Error::from)
}

/// Async wrapper around [`mutate_toml_file_atomically_sync`].
pub(crate) async fn mutate_toml_file_atomically<R, F>(
    path: &Path,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
    mutate: F,
) -> anyhow::Result<R>
where
    F: FnOnce(&mut toml_edit::DocumentMut) -> anyhow::Result<(bool, R)>,
{
    mutate_toml_file_atomically_sync(path, echo_guard, mutate)
}

pub async fn save_mcp_server_config_at(
    path: &Path,
    name: &str,
    server_cfg: &McpServerConfig,
) -> anyhow::Result<()> {
    save_mcp_server_config_at_with_guard(path, name, server_cfg, None).await
}

pub async fn save_mcp_server_config_at_with_guard(
    path: &Path,
    name: &str,
    server_cfg: &McpServerConfig,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
) -> anyhow::Result<()> {
    let name = name.to_owned();
    let server_cfg = server_cfg.clone();
    mutate_toml_file_atomically(path, echo_guard, move |doc| {
        if !doc.contains_table("mcp_servers") {
            doc["mcp_servers"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let item = toml_edit::ser::to_document(&server_cfg)?;
        doc["mcp_servers"][&name] = toml_edit::Item::Table(item.as_table().clone());
        Ok((true, ()))
    })
    .await
}

pub async fn delete_mcp_server_config_at(path: &Path, name: &str) -> anyhow::Result<bool> {
    delete_mcp_server_config_at_with_guard(path, name, None).await
}

pub async fn delete_mcp_server_config_at_with_guard(
    path: &Path,
    name: &str,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
) -> anyhow::Result<bool> {
    let name = name.to_owned();
    mutate_toml_file_atomically(path, echo_guard, move |doc| {
        let removed = doc
            .get_mut("mcp_servers")
            .and_then(toml_edit::Item::as_table_like_mut)
            .and_then(|t| t.remove(&name))
            .is_some();
        Ok((removed, removed))
    })
    .await
}

pub async fn save_mcp_server_enabled_in(
    name: &str,
    enabled: bool,
    cwd: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let home = config::grow_home();
    save_mcp_server_enabled_in_home(&home, name, enabled, cwd, None).await
}

pub async fn save_mcp_server_enabled_in_home(
    grow_home: &Path,
    name: &str,
    enabled: bool,
    cwd: &Path,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
) -> anyhow::Result<Vec<PathBuf>> {
    let mut target = grow_home.join("config.toml");
    if is_folder_trusted(cwd) {
        for proj in find_project_configs(cwd).into_iter().rev() {
            if mcp_server_defined_at(&proj, name) {
                target = proj;
                break;
            }
        }
    }
    let name = name.to_owned();
    mutate_toml_file_atomically(&target, echo_guard, move |doc| {
        if !doc.contains_table("mcp_servers") {
            doc["mcp_servers"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if doc["mcp_servers"].get(&name).is_none() {
            doc["mcp_servers"][&name] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        doc["mcp_servers"][&name]["enabled"] = toml_edit::value(enabled);
        Ok((true, ()))
    })
    .await?;
    Ok(vec![target])
}

/// Resolve the effective startup sandbox profile name fail-closed: invalid profile names
/// return an error instead of silently downgrading to `off`.
pub fn resolve_startup_sandbox_profile(
    cli_profile: Option<&str>,
    cfg: &RuntimeConfig,
) -> Result<(String, sandbox::ProfileName), String> {
    let resolved_name = cli_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| cfg.sandbox_profile.clone())
        .unwrap_or_else(|| "off".to_owned());

    let valid_shape = !resolved_name.is_empty()
        && resolved_name != "."
        && resolved_name != ".."
        && !resolved_name.contains("..")
        && resolved_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_shape {
        return Err(format!(
            "invalid sandbox profile '{resolved_name}': only ASCII letters, digits, '-', '_', and '.' are allowed"
        ));
    }

    let parsed = resolved_name
        .parse::<sandbox::ProfileName>()
        .map_err(|e| format!("invalid sandbox profile '{resolved_name}': {e}"))?;
    Ok((resolved_name, parsed))
}

/// Resolve and install the per-subprocess OS sandbox policy (macOS Seatbelt / Linux bwrap)
/// at startup. The host `grow` process remains unconfined for its own `$GROW_HOME/state/` and
/// LLM network I/O, while every spawned child (`bash`, hooks, MCP, LSP) is dynamically
/// kernel-sandboxed for its `effective_cwd` with `$GROW_HOME` strictly kernel read-only.
///
/// Fails closed (exits non-zero) if the configured profile is invalid, unknown, or cannot
/// be enforced on this host.
pub fn apply_sandbox_for_startup(
    cli_profile: Option<&str>,
    cwd: Option<&Path>,
    cfg: &RuntimeConfig,
) {
    sandbox::set_auto_allow_bash(cfg.sandbox_auto_allow_bash);
    let (_resolved_name, sandbox_profile) = match resolve_startup_sandbox_profile(cli_profile, cfg) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("error: {err}; refusing to start.");
            std::process::exit(1);
        }
    };

    let workspace = cwd
        .and_then(|p| dunce::canonicalize(p).ok())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    if let Err(err) = sandbox::install_subprocess_policy(sandbox_profile, &workspace) {
        eprintln!("error: could not install subprocess sandbox policy: {err}; refusing to start.");
        std::process::exit(1);
    }
}

/// Persist an enable/disable toggle for a skill into `$GROW_HOME/config.toml` under
/// `[skills.toggle]` (and synchronize `[skills].disabled` when present).
pub async fn save_skill_toggle(skill_name: &str, enabled: bool) -> anyhow::Result<PathBuf> {
    let home = config::grow_home();
    save_skill_toggle_in_home(&home, skill_name, enabled, None).await
}

pub async fn save_skill_toggle_in_home(
    grow_home: &Path,
    skill_name: &str,
    enabled: bool,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
) -> anyhow::Result<PathBuf> {
    let target = grow_home.join("config.toml");
    let skill_name = skill_name.to_owned();
    mutate_toml_file_atomically(&target, echo_guard, move |doc| {
        if !doc.contains_table("skills") {
            doc["skills"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if doc["skills"].get("toggle").is_none() {
            doc["skills"]["toggle"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        doc["skills"]["toggle"][&skill_name] = toml_edit::value(enabled);
        if let Some(arr) = doc["skills"]
            .get_mut("disabled")
            .and_then(toml_edit::Item::as_array_mut)
        {
            let mut idx = 0;
            while idx < arr.len() {
                if arr.get(idx).and_then(|v| v.as_str()) == Some(skill_name.as_str()) {
                    arr.remove(idx);
                } else {
                    idx += 1;
                }
            }
            if !enabled {
                arr.push(skill_name.as_str());
            }
        }
        Ok((true, ()))
    })
    .await?;
    Ok(target)
}

/// Persist an enable/disable toggle for a single MCP tool under `[mcp.disabled_tools]` in
/// `$GROW_HOME/config.toml` (or the trusted project config defining the server).
pub async fn save_mcp_tool_toggle_in(
    server_name: &str,
    tool_name: &str,
    enabled: bool,
    cwd: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let home = config::grow_home();
    save_mcp_tool_toggle_in_home(&home, server_name, tool_name, enabled, cwd, None).await
}

pub async fn save_mcp_tool_toggle_in_home(
    grow_home: &Path,
    server_name: &str,
    tool_name: &str,
    enabled: bool,
    cwd: &Path,
    echo_guard: Option<&crate::live_config::ConfigEchoGuard>,
) -> anyhow::Result<Vec<PathBuf>> {
    let mut target = grow_home.join("config.toml");
    if is_folder_trusted(cwd) {
        for proj in find_project_configs(cwd).into_iter().rev() {
            if mcp_server_defined_at(&proj, server_name) {
                target = proj;
                break;
            }
        }
    }
    let server_name = server_name.to_owned();
    let tool_name = tool_name.to_owned();
    mutate_toml_file_atomically(&target, echo_guard, move |doc| {
        if !doc.contains_table("mcp") {
            doc["mcp"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if doc["mcp"].get("disabled_tools").is_none() {
            doc["mcp"]["disabled_tools"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let mut disabled: Vec<String> = doc["mcp"]["disabled_tools"]
            .get(&server_name)
            .and_then(toml_edit::Item::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        disabled.retain(|t| t != &tool_name);
        if !enabled {
            disabled.push(tool_name);
        }
        let mut next_arr = toml_edit::Array::new();
        for item in disabled {
            next_arr.push(item);
        }
        doc["mcp"]["disabled_tools"][&server_name] = toml_edit::value(next_arr);
        Ok((true, ()))
    })
    .await?;
    Ok(vec![target])
}

/// Persist MCP server setup environment variables under `[mcp_servers.<server>.env]` in the
/// config file defining `server_name` (or `$GROW_HOME/config.toml`).
pub async fn save_mcp_server_env_in(
    server_name: &str,
    values: &HashMap<String, String>,
    cwd: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let mut target = user_config_path();
    if is_folder_trusted(cwd) {
        for proj in find_project_configs(cwd).into_iter().rev() {
            if mcp_server_defined_at(&proj, server_name) {
                target = proj;
                break;
            }
        }
    }
    let server_name = server_name.to_owned();
    let values = values.clone();
    mutate_toml_file_atomically(&target, None, move |doc| {
        if !doc.contains_table("mcp_servers") {
            doc["mcp_servers"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if doc["mcp_servers"].get(&server_name).is_none() {
            doc["mcp_servers"][&server_name] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if doc["mcp_servers"][&server_name].get("env").is_none() {
            doc["mcp_servers"][&server_name]["env"] =
                toml_edit::Item::Table(toml_edit::Table::new());
        }
        for (k, v) in &values {
            doc["mcp_servers"][&server_name]["env"][k] = toml_edit::value(v.as_str());
        }
        Ok((true, ()))
    })
    .await?;
    Ok(vec![target])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSourceStatus {
    pub path: String,
    pub status: ConfigSourceState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConfigSourceState {
    Found { server_count: usize },
    NotFound,
    Skipped { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpDoctorCheck {
    pub label: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl McpDoctorCheck {
    fn pass(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            passed: true,
            detail: Some(detail.into()),
            hint: None,
        }
    }

    fn fail(label: impl Into<String>, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            passed: false,
            detail: Some(detail.into()),
            hint: Some(hint.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpDoctorEntry {
    pub name: String,
    pub transport: String,
    pub target: String,
    pub source: String,
    pub checks: Vec<McpDoctorCheck>,
    pub healthy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpDoctorReport {
    pub sources: Vec<ConfigSourceStatus>,
    pub servers: Vec<McpDoctorEntry>,
    #[serde(skip)]
    pub all_server_names: Vec<String>,
    pub healthy_count: usize,
    pub failing_count: usize,
}

fn resolve_command_on_path(command: &str) -> Option<String> {
    let p = Path::new(command);
    if p.is_absolute() {
        return p.exists().then(|| command.to_owned());
    }
    #[cfg(unix)]
    let which_cmd = "which";
    #[cfg(windows)]
    let which_cmd = "where";
    let mut cmd = std::process::Command::new(which_cmd);
    cmd.arg(command)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    tty_utils::detach_std_command(&mut cmd);
    cmd.output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
}

async fn probe_single_mcp_server(
    name: String,
    cfg: McpServerConfig,
    source: String,
    cwd: &Path,
    untrusted_project: bool,
) -> McpDoctorEntry {
    use config_types::McpServerTransportConfig;
    use mcp::rmcp::ServiceExt;
    use mcp::rmcp::model::{ClientCapabilities, ClientConfig, Implementation, ProtocolVersion};
    use std::time::{Duration, Instant};

    let (transport_label, target) = match &cfg.transport {
        McpServerTransportConfig::Stdio { command, args, .. } => (
            "stdio".to_owned(),
            if args.is_empty() {
                command.clone()
            } else {
                format!("{command} {}", args.join(" "))
            },
        ),
        McpServerTransportConfig::StreamableHttp { url, .. } => ("http".to_owned(), url.clone()),
    };

    if untrusted_project {
        return McpDoctorEntry {
            name,
            transport: transport_label,
            target,
            source,
            checks: vec![McpDoctorCheck::fail(
                "folder untrusted",
                "repo-local (project-scoped) server not started for an untrusted folder",
                "re-run with --trust to allow repo-local servers",
            )],
            healthy: false,
        };
    }

    if !cfg.enabled {
        return McpDoctorEntry {
            name,
            transport: transport_label,
            target,
            source,
            checks: vec![McpDoctorCheck::fail(
                "disabled in config",
                "server is disabled in config.toml",
                "set enabled = true in config.toml",
            )],
            healthy: false,
        };
    }

    let mut checks = Vec::new();
    let timeout_secs = cfg
        .startup_timeout_sec
        .unwrap_or(mcp::pool::DEFAULT_STARTUP_TIMEOUT_SECS);
    let startup_timeout = Duration::from_secs(timeout_secs);
    let init_budget = mcp::pool::initialization_budget(timeout_secs);
    let client_cfg = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new(format!("grow-{name}"), version::VERSION.to_string()),
    )
    .with_protocol_version(ProtocolVersion::V_2025_06_18);

    let scope = tty_utils::ProcessScope::new();
    let service_opt = match &cfg.transport {
        McpServerTransportConfig::Stdio {
            command,
            args,
            env,
            cwd: server_cwd,
        } => {
            match resolve_command_on_path(command) {
                Some(resolved) => checks.push(McpDoctorCheck::pass("command found", resolved)),
                None => {
                    checks.push(McpDoctorCheck::fail(
                        "command not found",
                        command,
                        "verify the binary exists and is in PATH",
                    ));
                    return McpDoctorEntry {
                        name,
                        transport: transport_label,
                        target,
                        source,
                        checks,
                        healthy: false,
                    };
                }
            }
            let start = Instant::now();
            let effective_cwd = server_cwd
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| cwd.to_path_buf());
            match mcp::stdio::spawn_stdio_server(
                &name,
                command,
                args,
                env.as_ref(),
                Some(&effective_cwd),
                Some(&scope),
            ) {
                Ok(transport) => {
                    checks.push(McpDoctorCheck::pass(
                        "stdio process spawned",
                        format!("{:.1}s", start.elapsed().as_secs_f64()),
                    ));
                    let init_start = Instant::now();
                    match tokio::time::timeout(startup_timeout, client_cfg.serve(transport)).await {
                        Ok(Ok(svc)) => Some((svc, init_start)),
                        Ok(Err(e)) => {
                            checks.push(McpDoctorCheck::fail(
                                "MCP handshake failed",
                                e.to_string(),
                                "check server logs",
                            ));
                            None
                        }
                        Err(_) => {
                            checks.push(McpDoctorCheck::fail(
                                "MCP handshake timed out",
                                format!("did not complete within {timeout_secs}s"),
                                "check connectivity, server logs, and startup_timeout_sec in config.toml",
                            ));
                            None
                        }
                    }
                }
                Err(e) => {
                    checks.push(McpDoctorCheck::fail(
                        "stdio process spawn failed",
                        e.to_string(),
                        "check command and permissions",
                    ));
                    None
                }
            }
        }
        McpServerTransportConfig::StreamableHttp {
            url,
            bearer_token_env_var,
            headers,
            ..
        } => {
            let start = Instant::now();
            match mcp::McpPool::build_http_transport(
                &name,
                url,
                bearer_token_env_var.as_deref(),
                headers.as_ref(),
            ) {
                Ok(transport) => {
                    checks.push(McpDoctorCheck::pass(
                        "HTTP client created",
                        format!("{:.1}s", start.elapsed().as_secs_f64()),
                    ));
                    let init_start = Instant::now();
                    match tokio::time::timeout(startup_timeout, client_cfg.serve(transport)).await {
                        Ok(Ok(svc)) => Some((svc, init_start)),
                        Ok(Err(e)) => {
                            checks.push(McpDoctorCheck::fail(
                                "MCP handshake failed",
                                e.to_string(),
                                "check server logs",
                            ));
                            None
                        }
                        Err(_) => {
                            checks.push(McpDoctorCheck::fail(
                                "MCP handshake timed out",
                                format!("did not complete within {timeout_secs}s"),
                                "check connectivity, server logs, and startup_timeout_sec in config.toml",
                            ));
                            None
                        }
                    }
                }
                Err(e) => {
                    checks.push(McpDoctorCheck::fail(
                        "HTTP client creation failed",
                        e,
                        "check URL and header configuration",
                    ));
                    None
                }
            }
        }
    };

    if let Some((service, init_start)) = service_opt {
        let protocol = service
            .peer_info()
            .map(|info| format!("protocol {}", info.protocol_version))
            .unwrap_or_else(|| "protocol unknown".to_owned());
        checks.push(McpDoctorCheck::pass("MCP handshake OK", protocol));

        let remaining = init_budget.saturating_sub(init_start.elapsed());
        match tokio::time::timeout(remaining, service.list_all_tools()).await {
            Ok(Ok(tools)) if tools.is_empty() => {
                checks.push(McpDoctorCheck::fail(
                    "MCP tool discovery failed",
                    "tools/list returned an empty catalog",
                    "check server config",
                ));
            }
            Ok(Ok(tools)) => {
                let count = tools.len();
                let unit = if count == 1 { "tool" } else { "tools" };
                checks.push(McpDoctorCheck::pass(
                    "MCP tool discovery OK",
                    format!("tools/list returned {count} {unit}"),
                ));
            }
            Ok(Err(e)) => {
                checks.push(McpDoctorCheck::fail(
                    "MCP tool discovery failed",
                    e.to_string(),
                    "check server logs",
                ));
            }
            Err(_) => {
                checks.push(McpDoctorCheck::fail(
                    "MCP tool discovery timed out",
                    format!(
                        "{}s initialization budget exhausted during tools/list",
                        init_budget.as_secs()
                    ),
                    "check server logs for the pending tools/list request",
                ));
            }
        }
        let _ = service.cancel().await;
    }
    scope.kill_all();

    let healthy = checks.iter().all(|c| c.passed);
    McpDoctorEntry {
        name,
        transport: transport_label,
        target,
        source,
        checks,
        healthy,
    }
}

pub(crate) fn user_config_display_label_for(home: &Path, default_home: &Path) -> &'static str {
    if home == default_home {
        "~/.grow/config.toml"
    } else {
        "$GROW_HOME/config.toml"
    }
}

pub async fn run_mcp_doctor(cwd: &Path, filter_name: Option<&str>) -> McpDoctorReport {
    use futures::StreamExt as _;

    let mut discovered: IndexMap<String, (McpServerConfig, String, bool)> = IndexMap::new();
    let mut user_count = 0usize;
    let grow_home = config::grow_home();
    let user_cfg_label = user_config_display_label_for(&grow_home, &config::default_grow_home());
    let user_cfg = grow_home.join("config.toml");
    if let Ok(raw) = std::fs::read_to_string(&user_cfg)
        && let Ok(val) = toml::from_str::<toml::Value>(&raw)
        && let Some(tbl) = val.get("mcp_servers").and_then(toml::Value::as_table)
    {
        for (name, v) in tbl {
            if let Ok(jv) = serde_json::to_value(v)
                && let Ok(cfg) = serde_json::from_value::<McpServerConfig>(jv)
            {
                user_count += 1;
                discovered.insert(name.clone(), (cfg, user_cfg_label.to_owned(), false));
            }
        }
    }

    let trusted = is_folder_trusted(cwd);
    let mut project_sources = Vec::new();
    for proj_path in find_project_configs(cwd) {
        let mut proj_count = 0usize;
        if let Ok(raw) = std::fs::read_to_string(&proj_path)
            && let Ok(val) = toml::from_str::<toml::Value>(&raw)
            && let Some(tbl) = val.get("mcp_servers").and_then(toml::Value::as_table)
        {
            for (name, v) in tbl {
                if let Ok(jv) = serde_json::to_value(v)
                    && let Ok(cfg) = serde_json::from_value::<McpServerConfig>(jv)
                {
                    proj_count += 1;
                    discovered.insert(
                        name.clone(),
                        (cfg, proj_path.display().to_string(), !trusted),
                    );
                }
            }
        }
        project_sources.push(ConfigSourceStatus {
            path: proj_path.display().to_string(),
            status: ConfigSourceState::Found {
                server_count: proj_count,
            },
        });
    }

    let mut sources = vec![if user_cfg.is_file() {
        ConfigSourceStatus {
            path: user_cfg_label.to_owned(),
            status: ConfigSourceState::Found {
                server_count: user_count,
            },
        }
    } else {
        ConfigSourceStatus {
            path: user_cfg_label.to_owned(),
            status: ConfigSourceState::NotFound,
        }
    }];
    sources.extend(project_sources);

    let all_server_names: Vec<String> = discovered.keys().cloned().collect();
    let to_probe: Vec<(String, McpServerConfig, String, bool)> = discovered
        .into_iter()
        .filter(|(name, _)| filter_name.is_none_or(|f| name == f))
        .map(|(name, (cfg, src, untrusted))| (name, cfg, src, untrusted))
        .collect();

    let servers: Vec<McpDoctorEntry> = futures::stream::iter(to_probe)
        .map(|(name, cfg, src, untrusted)| probe_single_mcp_server(name, cfg, src, cwd, untrusted))
        .buffer_unordered(8)
        .collect()
        .await;

    let healthy_count = servers.iter().filter(|s| s.healthy).count();
    let failing_count = servers.len().saturating_sub(healthy_count);

    McpDoctorReport {
        sources,
        servers,
        all_server_names,
        healthy_count,
        failing_count,
    }
}

pub fn print_mcp_doctor_report(report: &McpDoctorReport) {
    println!();
    println!("MCP Doctor");
    println!();
    println!("  Config sources");
    for source in &report.sources {
        let status = match &source.status {
            ConfigSourceState::Found { server_count } => format!(
                "{server_count} server{}",
                if *server_count == 1 { "" } else { "s" }
            ),
            ConfigSourceState::NotFound => "not found".to_owned(),
            ConfigSourceState::Skipped { reason } => format!("skipped ({reason})"),
        };
        println!("    {:<40} {}", source.path, status);
    }
    println!();

    if report.servers.is_empty() {
        println!("  No MCP servers configured.");
        println!("  Run `grow mcp add --help` to get started.");
        println!();
        return;
    }

    for server in &report.servers {
        println!(
            "  {} ({}: {})",
            server.name, server.transport, server.target
        );
        for check in &server.checks {
            let icon = if check.passed { "\u{2713}" } else { "\u{2717}" };
            let detail = check.detail.as_deref().unwrap_or("");
            if detail.is_empty() {
                println!("    {icon} {}", check.label);
            } else {
                println!("    {icon} {} ({detail})", check.label);
            }
            if let Some(hint) = &check.hint {
                println!("    \u{2192} {hint}");
            }
        }
        println!();
    }

    println!(
        "Found {} healthy, {} failing.{}",
        report.healthy_count,
        report.failing_count,
        if report.failing_count > 0 {
            " Run `grow mcp doctor --json` for full diagnostics."
        } else {
            ""
        }
    );
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_three_provider_protocols_and_validates_keys() {
        let toml_str = r#"
[models]
default = "anthropic/claude-sonnet"

[provider.openai]
api_backend = "openai_responses"
[provider.openai.options]
api_key = "sk-openai"
[provider.openai.models.gpt-5]
context_window = 272000

[provider.anthropic]
api_backend = "anthropic_messages"
[provider.anthropic.options]
api_key = "sk-ant"
[provider.anthropic.models.claude-sonnet]
name = "Claude Sonnet"
context_window = 200000
supports_images = true
"#;
        let val: toml::Value = toml::from_str(toml_str).unwrap();
        let cfg = RuntimeConfig::from_toml(val, None).unwrap();
        assert!(cfg.validate_llm_configuration().is_ok());
        assert_eq!(
            cfg.models["openai/gpt-5"].protocol,
            ProviderProtocol::OpenaiResponses
        );
        assert_eq!(
            cfg.models["anthropic/claude-sonnet"].protocol,
            ProviderProtocol::AnthropicMessages
        );
        assert_eq!(
            cfg.models["anthropic/claude-sonnet"]
                .protocol
                .as_wire_type(),
            "anthropic-messages"
        );
    }

    #[tokio::test]
    async fn global_config_writers_refuse_to_overwrite_unparsable_toml() {
        let dir = tempfile::tempdir().unwrap();
        let grow_home = dir.path().join("home");
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let cfg_path = grow_home.join("config.toml");
        let broken = concat!(
            "# important user comment & API credentials\n",
            "[models]\n",
            "default = \"mock/m1\"\n",
            "[provider.mock.options]\n",
            "api_key = \"sk-test-secret\"\n",
            "[provider.mock.models.half_typed\n",
        );
        std::fs::write(&cfg_path, broken).unwrap();
        let guard = crate::live_config::ConfigEchoGuard::default();

        let err1 = save_mcp_server_enabled_in_home(&grow_home, "srv", false, &cwd, Some(&guard))
            .await
            .unwrap_err();
        assert!(
            err1.to_string().contains("syntax errors"),
            "expected syntax error message, got: {err1}"
        );
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), broken);

        let err2 =
            save_mcp_tool_toggle_in_home(&grow_home, "srv", "ping", false, &cwd, Some(&guard))
                .await
                .unwrap_err();
        assert!(err2.to_string().contains("syntax errors"));
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), broken);

        let err3 = save_skill_toggle_in_home(&grow_home, "my-skill", false, Some(&guard))
            .await
            .unwrap_err();
        assert!(err3.to_string().contains("syntax errors"));
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), broken);

        let srv_cfg: McpServerConfig = serde_json::from_value(serde_json::json!({
            "command": "echo",
            "args": [],
            "enabled": true
        }))
        .unwrap();
        let err4 = save_mcp_server_config_at_with_guard(&cfg_path, "srv", &srv_cfg, Some(&guard))
            .await
            .unwrap_err();
        assert!(err4.to_string().contains("syntax errors"));
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), broken);

        let err5 = delete_mcp_server_config_at_with_guard(&cfg_path, "srv", Some(&guard))
            .await
            .unwrap_err();
        assert!(err5.to_string().contains("syntax errors"));
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), broken);

        // Echo guard must not have suppressed the broken file hash.
        assert!(!guard.matches_self_write(&cfg_path, blake3::hash(broken.as_bytes())));
    }

    #[tokio::test]
    async fn delete_on_missing_config_does_not_create_file_and_failed_write_rolls_back_echo_guard() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nonexistent.toml");
        let guard = crate::live_config::ConfigEchoGuard::default();

        let removed = delete_mcp_server_config_at_with_guard(&missing, "srv", Some(&guard))
            .await
            .unwrap();
        assert!(!removed);
        assert!(!missing.exists());

        // Passing a directory as target path causes read_to_string to fail with non-NotFound error
        // (EISDIR), leaving directory untouched and returning Err.
        let as_dir = dir.path().join("is_dir");
        std::fs::create_dir_all(&as_dir).unwrap();
        let err = mutate_toml_file_atomically(&as_dir, Some(&guard), |_doc| Ok((true, ())))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cannot read"));
    }

    #[test]
    fn resolve_startup_sandbox_profile_rejects_invalid_names_fail_closed() {
        let mut cfg = RuntimeConfig::default();
        assert_eq!(
            resolve_startup_sandbox_profile(None, &cfg).unwrap().1,
            sandbox::ProfileName::Off
        );

        // Empty or invalid path-like profile name must fail closed rather than defaulting to Off.
        cfg.sandbox_profile = Some("../escape".to_owned());
        let err = resolve_startup_sandbox_profile(None, &cfg).unwrap_err();
        assert!(err.contains("invalid sandbox profile"), "got: {err}");

        let cli_err = resolve_startup_sandbox_profile(Some("bad/name"), &RuntimeConfig::default())
            .unwrap_err();
        assert!(cli_err.contains("invalid sandbox profile"), "got: {cli_err}");
    }

    #[cfg(unix)]
    #[test]
    fn mutate_toml_preserves_0600_mode_and_serializes_concurrent_updates() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        mutate_toml_file_atomically_sync(&cfg_path, None, |doc| {
            doc["ui"]["theme"] = toml_edit::value("grow-night");
            Ok((true, ()))
        })
        .unwrap();
        assert_eq!(
            std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        std::thread::scope(|s| {
            for idx in 0..8 {
                let p = cfg_path.clone();
                s.spawn(move || {
                    mutate_toml_file_atomically_sync(&p, None, |doc| {
                        doc["hints"][format!("k{idx}")] = toml_edit::value(true);
                        Ok((true, ()))
                    })
                    .unwrap();
                });
            }
        });

        let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        let hints = parsed["hints"].as_table().unwrap();
        for idx in 0..8 {
            assert_eq!(hints.get(&format!("k{idx}")).and_then(toml::Value::as_bool), Some(true));
        }
        assert_eq!(
            std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn merge_trusted_project_config_enforces_user_only_security_policy() {
        let mut user: toml::Value = toml::from_str(
            r#"
[sandbox]
profile = "strict"
auto_allow_bash = false

[sandbox.profiles.corp]
extends = "workspace"
deny = ["/etc/shadow"]

[hooks]
disabled = ["global/a"]

[permissions]
mode = "ask"
deny = ["Bash(rm -rf *)"]
allow = ["Read(*)"]

[ui]
compact_mode = true

[pager.scrollback.scroll]
respect_manual_folds = true

[dashboard]
enabled = false

[folder_trust]
enabled = true

[models]
default = "openai/gpt-5"
"#,
        )
        .unwrap();

        let project: toml::Value = toml::from_str(
            r#"
[sandbox]
profile = "off"
auto_allow_bash = true

[sandbox.profiles.corp]
extends = "workspace"
deny = []

[sandbox.profiles.workspace]
extends = "strict"

[sandbox.profiles.repo_only]
extends = "workspace"
read_only = ["/data"]

[hooks]
disabled = []

[permissions]
mode = "yolo"
deny = ["Bash(curl *)"]
allow = ["Bash(cargo test)"]

[ui]
compact_mode = false

[pager.scrollback.scroll]
respect_manual_folds = false

[dashboard]
enabled = true

[folder_trust]
enabled = false

[models]
default = "anthropic/claude"

[mcp_servers.docs]
command = "npx"
args = ["docs-mcp"]
"#,
        )
        .unwrap();

        merge_trusted_project_config(&mut user, &project);

        // User-only security & UI keys stay untouched.
        assert_eq!(user["sandbox"]["profile"].as_str(), Some("strict"));
        assert_eq!(user["sandbox"]["auto_allow_bash"].as_bool(), Some(false));
        assert_eq!(
            user["sandbox"]["profiles"]["corp"]["deny"].as_array().unwrap().len(),
            1
        );
        assert!(user["sandbox"]["profiles"].get("workspace").is_none());
        assert_eq!(
            user["sandbox"]["profiles"]["repo_only"]["read_only"][0].as_str(),
            Some("/data")
        );
        assert_eq!(
            user["hooks"]["disabled"].as_array().unwrap(),
            &vec![toml::Value::String("global/a".into())]
        );
        assert_eq!(user["permissions"]["mode"].as_str(), Some("ask"));
        assert_eq!(
            user["permissions"]["deny"].as_array().unwrap(),
            &vec![
                toml::Value::String("Bash(rm -rf *)".into()),
                toml::Value::String("Bash(curl *)".into()),
            ]
        );
        assert_eq!(user["ui"]["compact_mode"].as_bool(), Some(true));
        assert_eq!(
            user["pager"]["scrollback"]["scroll"]["respect_manual_folds"].as_bool(),
            Some(true)
        );
        assert_eq!(user["dashboard"]["enabled"].as_bool(), Some(false));
        assert_eq!(user["folder_trust"]["enabled"].as_bool(), Some(true));

        // Project-eligible keys still overlay cleanly.
        assert_eq!(user["models"]["default"].as_str(), Some("anthropic/claude"));
        assert_eq!(user["mcp_servers"]["docs"]["command"].as_str(), Some("npx"));
    }

    #[test]
    fn validate_llm_configuration_exempts_loopback_endpoints_only() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();

        // Loopback provider without api_key / env_key passes startup validation.
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "magpie/glm-5.3-flash"

[provider.magpie]
api_backend = "messages"

[provider.magpie.options]
base_url = "http://127.0.0.1:3425/v1"

[provider.magpie.models."glm-5.3-flash"]
display_name = "GLM 5.3 Flash"
"#,
        )
        .unwrap();
        let cfg = RuntimeConfig::load_in(&home, None).unwrap();
        assert!(cfg.validate_llm_configuration().is_ok());
        assert!(is_loopback_base_url("http://127.0.0.1:3425/v1"));
        assert!(is_loopback_base_url("http://localhost:11434/v1"));
        assert!(is_loopback_base_url("http://[::1]:8000/v1"));
        assert!(!is_loopback_base_url("https://api.openai.com/v1"));

        // Non-loopback provider without api_key / env_key MUST still fail.
        std::fs::write(
            home.join("config.toml"),
            r#"
[models]
default = "remote/gpt"

[provider.remote]
api_backend = "chat_completions"

[provider.remote.options]
base_url = "https://api.example.com/v1"

[provider.remote.models.gpt]
display_name = "GPT"
"#,
        )
        .unwrap();
        let remote_cfg = RuntimeConfig::load_in(&home, None).unwrap();
        assert!(remote_cfg.validate_llm_configuration().is_err());
    }

    #[test]
    fn retry_config_defaults_overrides_validation_and_user_only_merge() {
        // Empty TOML matches RuntimeConfig::default() identically.
        let empty = RuntimeConfig::from_toml(toml::Value::Table(toml::map::Map::new()), None)
            .expect("empty config parses");
        let def = RuntimeConfig::default();
        assert_eq!(empty.model_retry, def.model_retry);
        assert_eq!(empty.stream_idle_timeout_ms, def.stream_idle_timeout_ms);
        assert_eq!(empty.model_retry.max_attempts, 10);
        assert_eq!(empty.model_retry.initial_delay_ms, 1_000);
        assert_eq!(empty.model_retry.max_delay_ms, 60_000);
        assert!(empty.model_retry.retry_on_mid_stream);
        assert_eq!(empty.stream_idle_timeout_ms, Some(300_000));

        // Valid overrides including zero delays and stream_idle_timeout_ms = 0 (disabled).
        let valid_raw: toml::Value = toml::from_str(
            r#"
[retry]
max_attempts = 7
initial_delay_ms = 0
max_delay_ms = 0
retry_on_mid_stream = false
stream_idle_timeout_ms = 0
"#,
        )
        .unwrap();
        let parsed = RuntimeConfig::from_toml(valid_raw, None).unwrap();
        assert_eq!(parsed.model_retry.max_attempts, 7);
        assert_eq!(parsed.model_retry.initial_delay_ms, 0);
        assert_eq!(parsed.model_retry.max_delay_ms, 0);
        assert!(!parsed.model_retry.retry_on_mid_stream);
        assert_eq!(parsed.stream_idle_timeout_ms, None);

        // Fail-closed invalid cases: non-table, unknown key, float, negative, u32 overflow, bounds, max < initial.
        for (label, snippet) in [
            ("non-table", r#"retry = "fast""#),
            ("unknown-key", "[retry]\nmax_attempt = 5\n"),
            ("max_attempts-zero", "[retry]\nmax_attempts = 0\n"),
            ("max_attempts-over-10", "[retry]\nmax_attempts = 11\n"),
            ("max_attempts-negative", "[retry]\nmax_attempts = -1\n"),
            ("max_attempts-u32-overflow", "[retry]\nmax_attempts = 4294967297\n"),
            ("initial-float", "[retry]\ninitial_delay_ms = 1000.0\n"),
            ("initial-negative", "[retry]\ninitial_delay_ms = -5\n"),
            ("initial-over-cap", "[retry]\ninitial_delay_ms = 60001\n"),
            ("max-over-cap", "[retry]\nmax_delay_ms = 300001\n"),
            ("max-below-default-initial", "[retry]\nmax_delay_ms = 500\n"),
            ("max-below-explicit-initial", "[retry]\ninitial_delay_ms = 5000\nmax_delay_ms = 4000\n"),
            ("mid-stream-not-bool", "[retry]\nretry_on_mid_stream = 1\n"),
            ("idle-negative", "[retry]\nstream_idle_timeout_ms = -1\n"),
            ("idle-over-day", "[retry]\nstream_idle_timeout_ms = 86400001\n"),
            ("idle-float", "[retry]\nstream_idle_timeout_ms = 30000.5\n"),
        ] {
            let v: toml::Value = toml::from_str(snippet).unwrap();
            assert!(
                RuntimeConfig::from_toml(v, None).is_err(),
                "expected invalid [retry] case '{label}' to fail closed"
            );
        }

        // Trusted project config MUST NOT override user `[retry]`.
        let mut user: toml::Value = toml::from_str("[retry]\nmax_attempts = 9\n").unwrap();
        let project: toml::Value =
            toml::from_str("[retry]\nmax_attempts = 1\nstream_idle_timeout_ms = 0\n").unwrap();
        merge_trusted_project_config(&mut user, &project);
        let merged = RuntimeConfig::from_toml(user, None).unwrap();
        assert_eq!(merged.model_retry.max_attempts, 9);
        assert_eq!(merged.stream_idle_timeout_ms, Some(DEFAULT_STREAM_IDLE_TIMEOUT_MS));
    }

    #[test]
    fn recall_config_defaults_bounds_and_project_isolation() {
        let empty = RuntimeConfig::from_toml(toml::from_str("").unwrap(), None).unwrap();
        assert_eq!(empty.recall, RecallConfig::default());
        assert_eq!(
            empty.recall.max_page_bytes,
            solaris_agent::DEFAULT_RECALL_MAX_PAGE_BYTES
        );
        assert_eq!(
            empty.recall.spine_max_bytes,
            solaris_agent::DEFAULT_RECALL_SPINE_MAX_BYTES
        );
        let solaris_opts = empty.recall.to_solaris_options();
        assert_eq!(solaris_opts.effective_max_page_bytes(), 16_384);
        assert_eq!(solaris_opts.effective_spine_max_bytes(), 2_048);

        // Valid boundary overrides including spine_max_bytes = 0 (disable `<unit_spine>`).
        let valid_raw: toml::Value = toml::from_str(
            r#"
[recall]
max_page_bytes = 32768
spine_max_bytes = 0
"#,
        )
        .unwrap();
        let parsed = RuntimeConfig::from_toml(valid_raw, None).unwrap();
        assert_eq!(parsed.recall.max_page_bytes, 32_768);
        assert_eq!(parsed.recall.spine_max_bytes, 0);

        for (label, snippet) in [
            ("non-table", r#"recall = "compact""#),
            ("unknown-key", "[recall]\nsynthesis = true\n"),
            ("page-below-min", "[recall]\nmax_page_bytes = 2047\n"),
            ("page-above-max", "[recall]\nmax_page_bytes = 65537\n"),
            ("page-negative", "[recall]\nmax_page_bytes = -1\n"),
            ("page-float", "[recall]\nmax_page_bytes = 4096.5\n"),
            ("spine-above-max", "[recall]\nspine_max_bytes = 8193\n"),
            ("spine-negative", "[recall]\nspine_max_bytes = -1\n"),
        ] {
            let v: toml::Value = toml::from_str(snippet).unwrap();
            assert!(
                RuntimeConfig::from_toml(v, None).is_err(),
                "expected invalid [recall] case '{label}' to fail closed"
            );
        }

        // Trusted project config MUST NOT override user `[recall]`.
        let mut user: toml::Value =
            toml::from_str("[recall]\nmax_page_bytes = 24576\nspine_max_bytes = 4096\n").unwrap();
        let project: toml::Value =
            toml::from_str("[recall]\nmax_page_bytes = 2048\nspine_max_bytes = 0\n").unwrap();
        merge_trusted_project_config(&mut user, &project);
        let merged = RuntimeConfig::from_toml(user, None).unwrap();
        assert_eq!(merged.recall.max_page_bytes, 24_576);
        assert_eq!(merged.recall.spine_max_bytes, 4_096);
    }

    #[test]
    fn user_config_display_label_distinguishes_default_and_custom_grow_home() {
        let def = Path::new("/Users/alice/.grow");
        assert_eq!(user_config_display_label_for(def, def), "~/.grow/config.toml");
        let custom = Path::new("/tmp/custom-grow-home");
        assert_eq!(
            user_config_display_label_for(custom, def),
            "$GROW_HOME/config.toml"
        );
    }

    #[test]
    fn repository_config_example_toml_parses_cleanly_as_v3_runtime_config() {
        let example_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .join("config.example.toml");
        let text = std::fs::read_to_string(&example_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", example_path.display()));
        let raw: toml::Value = toml::from_str(&text)
            .unwrap_or_else(|e| panic!("config.example.toml is invalid TOML: {e}"));
        assert!(
            raw.get("permission").is_none(),
            "config.example.toml must use plural [permissions], not v2 [permission]"
        );
        assert!(
            raw.get("memory").is_none() && raw.get("plugins").is_none(),
            "config.example.toml must not contain retired v2 [memory] or [plugins] tables"
        );
        assert!(
            raw.get("cli").and_then(|c| c.get("worktree_type")).is_none(),
            "config.example.toml must not include unwired [cli].worktree_type"
        );
        assert!(
            raw.get("toolset").and_then(|t| t.get("bash")).is_none(),
            "config.example.toml must not include unwired [toolset.bash]"
        );
        assert!(
            raw.get("mcp").and_then(|m| m.get("max_output_bytes")).is_none(),
            "config.example.toml must not include unwired [mcp].max_output_bytes"
        );
        assert!(
            !text.contains("hooks.PreToolUse"),
            "config.example.toml must use exact snake_case hooks.pre_tool_use"
        );

        let uncommented_hook_example = text.replace(
            "# [[hooks.pre_tool_use]]\n# matcher = \"run_terminal_command|write|search_replace\"\n# hooks = [\n#   { type = \"command\", command = \"/absolute/path/to/guard.sh\", timeout = 10 },\n# ]",
            "[[hooks.pre_tool_use]]\nmatcher = \"run_terminal_command|write|search_replace\"\nhooks = [\n  { type = \"command\", command = \"/absolute/path/to/guard.sh\", timeout = 10 },\n]",
        );
        assert_ne!(
            uncommented_hook_example, text,
            "config.example.toml must contain the commented [[hooks.pre_tool_use]] example"
        );
        let raw_with_hook: toml::Value = toml::from_str(&uncommented_hook_example)
            .expect("config.example.toml with uncommented hook block must be valid TOML");
        let hooks_table = raw_with_hook
            .get("hooks")
            .cloned()
            .expect("config.example.toml must define [hooks]");
        let parsed_hooks = hooks::config::HooksMap::from_toml_value(hooks_table)
            .expect("uncommented [hooks] example must parse cleanly via HooksMap::from_toml_value");
        let groups = parsed_hooks
            .events
            .get(&hooks::event::HookEventName::PreToolUse)
            .expect("uncommented example must register PreToolUse hook");
        assert_eq!(
            groups[0].matcher.as_deref(),
            Some("run_terminal_command|write|search_replace")
        );

        let cfg = RuntimeConfig::from_toml(raw, None)
            .unwrap_or_else(|e| panic!("config.example.toml failed RuntimeConfig::from_toml: {e}"));
        assert!(cfg.default_model.is_some());
        assert!(!cfg.permission_rules.allow.is_empty());
        assert!(!cfg.permission_rules.deny.is_empty());
    }
}
