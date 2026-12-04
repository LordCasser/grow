//! Grow Coding Agent discovery, layered system prompt composition (`PromptContext` +
//! `PromptComposition::Extend|Full` + `AGENTS.md`/`.grow/rules/` + preloaded `skills`),
//! `AgentDefinition × BehaviorId` Solaris `instructionPresets` synthesis, and subagent profile
//! derivation.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use agent::AgentDefinition;
use agent::config::{AgentScope, BuiltinAgentName, IsolationMode};
use agent::prompt::agents_md::{format_agents_md_section, read_agents_config_with_paths};
use agent::prompt::context::{DEFAULT_SYSTEM_PROMPT_LABEL, PromptAudience, PromptContext};
use agent::prompt::skills::{
    SkillsConfig, format_skills_for_injection, list_skills, resolve_preloaded_skills,
};
use indexmap::IndexMap;
use tool_types::{
    BehaviorAvailability, BehaviorAvailabilityDisposition, BehaviorAvailabilityEntry, BehaviorId,
    SubagentCapabilityMode,
};
use tools::implementations::skills::types::SkillInfo;
use tools::types::template_renderer::TemplateRenderer;

use crate::config::{ResolvedModelEntry, RuntimeConfig};
use crate::permission::is_intrinsically_read_only_tool;

pub const WORKTREE_LAND_TOOL_NAME: &str = "worktree_land";

/// Mutating session-control tools owned strictly by the root conversation (`main`) and
/// forbidden to child subagent conversations.
pub const ROOT_ONLY_CONTROL_TOOLS: &[&str] = &[
    WORKTREE_LAND_TOOL_NAME,
    "create_goal",
    "update_goal",
    "plan_control",
    "scheduler_create",
    "scheduler_delete",
];

pub const ALL_BEHAVIORS: [BehaviorId; 4] = [
    BehaviorId::Normal,
    BehaviorId::Orchestrator,
    BehaviorId::Plan,
    BehaviorId::Goal,
];

/// Canonical Solaris `instructionPresets` key for `(agent_name, behavior)`.
pub fn preset_key(agent_name: &str, behavior: BehaviorId) -> String {
    format!("{agent_name}::{}", behavior.as_id())
}

/// Convert a Grow `AgentDefinition` name (which may contain `/` or `:`) into a valid Solaris
/// `ProfileOptions::id` (`[A-Za-z0-9][A-Za-z0-9_.-]{0,63}`).
pub fn subagent_profile_id(agent_name: &str) -> String {
    let mut out = String::with_capacity(agent_name.len());
    for ch in agent_name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
        } else if matches!(ch, '/' | ':') {
            out.push_str("__");
        } else {
            out.push('-');
        }
    }
    if out.is_empty() || !out.as_bytes()[0].is_ascii_alphanumeric() {
        out.insert_str(0, "agent_");
    }
    if out.len() > 64 {
        out.truncate(64);
    }
    out
}

/// Parse inline `--agents '<json>'` CLI subagent definitions (matching Grow CLI contract).
pub fn parse_cli_agents_json(raw_json: &str) -> anyhow::Result<Vec<AgentDefinition>> {
    let map: HashMap<String, serde_json::Value> = serde_json::from_str(raw_json)
        .map_err(|e| anyhow::anyhow!("--agents: invalid JSON: {e}"))?;
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort();
    let mut agents = Vec::with_capacity(keys.len());
    for name in keys {
        let mut value = map[&name].clone();
        if let serde_json::Value::Object(ref mut obj) = value {
            if !obj.contains_key("promptBody")
                && let Some(prompt) = obj.remove("prompt")
            {
                obj.insert("promptBody".to_owned(), prompt);
            }
            obj.entry("name".to_owned())
                .or_insert_with(|| serde_json::Value::String(name.clone()));
            obj.entry("description".to_owned())
                .or_insert_with(|| serde_json::Value::String(name.clone()));
        }
        let mut def = AgentDefinition::from_json(&value)
            .map_err(|e| anyhow::anyhow!("--agents: failed to parse '{name}': {e}"))?;
        def.name = name;
        agents.push(def);
    }
    Ok(agents)
}

/// Resolve an explicit agent selector (either an existing `.md` file path or a registered
/// built-in / project / user agent name).
pub fn resolve_agent_selector(selector: &str, cwd: &Path) -> anyhow::Result<AgentDefinition> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        anyhow::bail!("agent selector cannot be empty");
    }
    let path = Path::new(trimmed);
    if path.is_file() {
        let mut def = AgentDefinition::from_file(path)
            .map_err(|e| anyhow::anyhow!("failed to load agent '{}': {e}", path.display()))?;
        if def.name.trim().is_empty()
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            def.name = stem.to_owned();
        }
        return Ok(def);
    }
    if let Some(def) = agent::discovery::by_name_in_cwd(trimmed, cwd) {
        return Ok(def);
    }
    // Support underscore alias for built-in kebab names (`grow_build_concise`, `browser_use`).
    let normalized = trimmed.replace('_', "-");
    if normalized != trimmed
        && let Some(def) = agent::discovery::by_name_in_cwd(&normalized, cwd)
    {
        return Ok(def);
    }
    anyhow::bail!("unknown agent '{trimmed}'")
}

/// Resolve the active primary `AgentDefinition` for a session according to Grow precedence:
/// 1. Explicit `agent_override` (`--agent <name|path>`)
/// 2. Persisted `persisted_agent_name` (on `/resume` or `/fork`)
/// 3. `config.toml` `[agent].definition` (`.md` file path)
/// 4. `config.toml` `[agent].name` or `GROW_AGENT` env var (name or file path)
/// 5. Project-shadowed `"grow"` or built-in `"grow"` (`AgentDefinition::default_grow_build()`).
pub fn resolve_initial_primary_agent(
    cwd: &Path,
    cfg: &RuntimeConfig,
    agent_override: Option<&str>,
    persisted_agent_name: Option<&str>,
    extra_cli_agents: &[AgentDefinition],
) -> anyhow::Result<AgentDefinition> {
    if let Some(sel) = agent_override.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(cli_match) = extra_cli_agents.iter().find(|d| d.name == sel) {
            return Ok(cli_match.clone());
        }
        return resolve_agent_selector(sel, cwd);
    }

    if let Some(saved) = persisted_agent_name.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(def) = resolve_agent_selector(saved, cwd)
            && def.is_primary_agent_eligible()
        {
            return Ok(def);
        }
        tracing::warn!(
            agent_name = saved,
            "persisted session agent is unavailable; falling back to configured default"
        );
    }

    if let Some(ref def_path) = cfg.default_agent_definition {
        match AgentDefinition::from_file(def_path) {
            Ok(mut def) => {
                if def.name.trim().is_empty()
                    && let Some(stem) = def_path.file_stem().and_then(|s| s.to_str())
                {
                    def.name = stem.to_owned();
                }
                return Ok(def);
            }
            Err(e) => {
                tracing::warn!(
                    path = %def_path.display(),
                    error = %e,
                    "failed to load [agent].definition; falling through to [agent].name"
                );
            }
        }
    }

    if let Some(ref configured) = cfg.default_agent {
        match resolve_agent_selector(configured, cwd) {
            Ok(def) => return Ok(def),
            Err(e) => {
                tracing::warn!(
                    agent = %configured,
                    error = %e,
                    "configured default agent not found; falling back to 'grow'"
                );
            }
        }
    }

    Ok(agent::discovery::by_name_in_cwd("grow", cwd)
        .unwrap_or_else(AgentDefinition::default_grow_build))
}

/// Complete discovered agent catalog (built-ins + project `.grow/agents/` + user `~/.grow/agents/`
/// + CLI `--agents` + optional ad-hoc file agent), obeying Grow's shadowing precedence:
/// `Project > BuiltIn > User > Bundled` (matching `agent::discovery::by_name_in_cwd` and
/// `pager`'s `agents_modal::build_agent_list`).
pub fn discover_agent_catalog(
    cwd: &Path,
    cli_agents: &[AgentDefinition],
    extra_primary: Option<&AgentDefinition>,
) -> Vec<AgentDefinition> {
    fn scope_priority(scope: AgentScope) -> usize {
        match scope {
            AgentScope::Project => 3,
            AgentScope::BuiltIn => 2,
            AgentScope::User => 1,
            AgentScope::Bundled => 0,
        }
    }

    let mut defs: Vec<AgentDefinition> = vec![
        BuiltinAgentName::Grow.definition(),
        BuiltinAgentName::GrowConcise.definition(),
        BuiltinAgentName::GeneralPurpose.definition(),
        BuiltinAgentName::Explore.definition(),
        BuiltinAgentName::BrowserUse.definition(),
    ];

    for def in agent::discovery::discover(cwd) {
        if def.scope == AgentScope::BuiltIn {
            continue;
        }
        if let Some(pos) = defs.iter().position(|existing| existing.name == def.name) {
            if scope_priority(def.scope) > scope_priority(defs[pos].scope) {
                defs[pos] = def;
            }
        } else {
            defs.push(def);
        }
    }

    for cli_def in cli_agents {
        if !defs.iter().any(|existing| existing.name == cli_def.name) {
            defs.push(cli_def.clone());
        }
    }

    if let Some(primary) = extra_primary {
        if let Some(pos) = defs.iter().position(|existing| existing.name == primary.name) {
            defs[pos] = primary.clone();
        } else {
            defs.push(primary.clone());
        }
    }

    defs
}

/// Load Grow's full `AGENTS.md` + `.grow/rules/*.md` section (`~/.grow/` + repo root → `cwd`).
pub async fn load_agents_md_section(cwd: &Path) -> Option<String> {
    let cwd_str = cwd.to_string_lossy();
    let files = read_agents_config_with_paths(&cwd_str).await;
    format_agents_md_section(&files)
}

/// Build a `SkillsConfig` from the active `RuntimeConfig` (`[skills.paths]`, `[skills.ignore]`,
/// `[skills.disabled]`, and `[skills.toggle]`).
pub fn skills_config_from_runtime(cfg: &RuntimeConfig) -> SkillsConfig {
    let disabled: Vec<String> = cfg
        .skills_toggle
        .iter()
        .filter_map(|(name, enabled)| (!*enabled).then(|| name.clone()))
        .collect();
    SkillsConfig {
        paths: cfg
            .skills_custom_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        ignore: cfg.skills_ignore.clone(),
        disabled,
        ..SkillsConfig::default()
    }
}

/// Discover available skills for `cwd` respecting `RuntimeConfig` `[skills]` settings and
/// project trust boundaries (excluding `<cwd>/.grow/skills/` whenever `project_trusted == false`),
/// explicitly including skills under `grow_home` when it differs from the default `$GROW_HOME`.
pub async fn discover_available_skills_in_home_with_trust(
    grow_home: &Path,
    cwd: &Path,
    cfg: &RuntimeConfig,
    project_trusted: bool,
) -> Vec<SkillInfo> {
    let cwd_str = cwd.to_string_lossy();
    let mut skills_cfg = skills_config_from_runtime(cfg);
    let home_skills = grow_home.join("skills");
    if home_skills.is_dir() {
        let s = home_skills.to_string_lossy().into_owned();
        if !skills_cfg.paths.contains(&s) {
            skills_cfg.paths.push(s);
        }
    }
    let home_cmds = grow_home.join("commands");
    if home_cmds.is_dir() {
        let s = home_cmds.to_string_lossy().into_owned();
        if !skills_cfg.paths.contains(&s) {
            skills_cfg.paths.push(s);
        }
    }
    let cwd_opt = project_trusted.then_some(cwd_str.as_ref());
    let mut skills = list_skills(cwd_opt, &skills_cfg).await;
    for skill in &mut skills {
        if let Some(&enabled) = cfg
            .skills_toggle
            .get(&skill.dedup_key())
            .or_else(|| cfg.skills_toggle.get(&skill.name))
        {
            skill.enabled = enabled;
        }
    }
    skills
}

/// Discover available skills for `cwd`, automatically gating project skills on `is_folder_trusted(cwd)`.
pub async fn discover_available_skills_in_home(
    grow_home: &Path,
    cwd: &Path,
    cfg: &RuntimeConfig,
) -> Vec<SkillInfo> {
    let trusted = crate::trust::is_folder_trusted(cwd);
    discover_available_skills_in_home_with_trust(grow_home, cwd, cfg, trusted).await
}

/// Discover available skills for `cwd` respecting `RuntimeConfig` `[skills]` settings.
pub async fn discover_available_skills_for_config(
    cwd: &Path,
    cfg: &RuntimeConfig,
) -> Vec<SkillInfo> {
    let home = config::grow_home();
    discover_available_skills_in_home(&home, cwd, cfg).await
}

/// Discover available skills for `cwd` so agent frontmatter `skills: [...]` can be preloaded.
pub async fn discover_available_skills(cwd: &Path) -> Vec<SkillInfo> {
    let cwd_str = cwd.to_string_lossy();
    let cwd_opt = crate::trust::is_folder_trusted(cwd).then_some(cwd_str.as_ref());
    list_skills(cwd_opt, &SkillsConfig::default()).await
}

/// Sanitize a skill name into a single-segment Solaris v0.9.0 `SKILL_ID`
/// (`^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`).
pub fn canonical_skill_id(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let truncated: String = trimmed
        .chars()
        .take(solaris_agent::MAX_SKILL_SEGMENT_BYTES)
        .collect();
    if truncated.is_empty() || !solaris_agent::is_valid_skill_id(&truncated) {
        "skill".to_owned()
    } else {
        truncated
    }
}

/// Convert enabled Grow skills into pure-data Solaris v0.9.0 [`solaris_agent::SkillDefinition`]s
/// and profile [`solaris_agent::KnowledgeOptions`] (zero `_skills/` disk materialization).
pub fn build_skills_surface(
    skills: &[SkillInfo],
) -> (
    Vec<solaris_agent::SkillDefinition>,
    Option<solaris_agent::KnowledgeOptions>,
) {
    let enabled: Vec<&SkillInfo> = skills.iter().filter(|s| s.enabled).collect();
    if enabled.is_empty() {
        return (Vec::new(), None);
    }

    let mut defs = Vec::with_capacity(enabled.len());
    let mut seen_ids = std::collections::HashSet::new();
    for skill in enabled {
        let id = canonical_skill_id(&skill.name);
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let desc = if skill.description.trim().is_empty() {
            format!("Use when the task relates to {}", skill.name)
        } else {
            skill.description.trim().to_owned()
        };
        let raw_body = std::fs::read_to_string(&skill.path)
            .unwrap_or_else(|_| format!("# {}\n\n{}\n", skill.name, desc));
        let body = if raw_body.trim().is_empty() {
            format!("# {}\n\n{}\n", skill.name, desc)
        } else {
            raw_body
        };
        defs.push(
            solaris_agent::SkillDefinition::new(id, desc.clone(), body)
                .with_name(skill.name.clone())
                .with_when_to_use(desc),
        );
    }

    if defs.is_empty() {
        return (Vec::new(), None);
    }

    let knowledge = solaris_agent::KnowledgeOptions {
        static_text: None,
        default_skills: Vec::new(),
        allowed_skills: vec!["*".to_owned()],
        disclosure: solaris_agent::SkillDisclosureMode::Auto,
        catalog_budget_tokens: Some(4096),
    };
    (defs, Some(knowledge))
}

/// Render a Grow `AgentDefinition` into its complete layered system prompt using Grow's own
/// `PromptContext` + `TemplateRenderer`:
///
/// 1. Stable System Head (`MANDATORY_CORE_PROMPT` + `Primary`/`Subagent` audience)
/// 2. Mutable Agent Role Layer (`STANDARD_PROMPT` when `PromptComposition::Extend` +
///    preloaded `skills` + `prompt_body` + `SESSION_EXTENSIONS_PROMPT`)
/// 3. Active workspace & Behavior collaboration overlay (Primary audience only)
/// 4. Project & user `AGENTS.md` + `.grow/rules/*.md` (when `def.agents_md == true`)
/// 5. Explicit session CLI `--rules` text when provided
/// Render a compact, deterministic catalog of configured `provider/model` keys and
/// supported `reasoningEfforts` strictly from `cfg.models` so delegating agents can select
/// valid `(model, effort)` pairs for `conversation_spawn` and `conversation_configure`.
pub fn render_available_models_section(models: &IndexMap<String, ResolvedModelEntry>) -> String {
    if models.is_empty() {
        return String::new();
    }
    let mut keys: Vec<&String> = models.keys().collect();
    keys.sort();
    let mut out = String::from(
        "## Available Models & Reasoning Efforts\n\
         Omit `model` / `effort` on `conversation_spawn` to inherit the active parent binding (or configured `subagent_model` / authored profile effort). Pass `model` explicitly whenever setting an explicit `effort` on a non-default model; pass `effort: null` to clear effort.\n",
    );
    for key in keys {
        let entry = &models[key];
        if entry.reasoning_efforts.is_empty() {
            out.push_str(&format!("- `{key}` (no reasoning effort)\n"));
        } else {
            let efforts: Vec<&str> = entry.reasoning_efforts.iter().map(|e| e.as_str()).collect();
            out.push_str(&format!("- `{key}` (efforts: {})\n", efforts.join(", ")));
        }
    }
    out.trim_end().to_owned()
}

#[allow(clippy::too_many_arguments)]
pub async fn render_agent_system_prompt(
    def: &AgentDefinition,
    audience: PromptAudience,
    behavior: Option<BehaviorId>,
    cwd: &Path,
    renderer: &TemplateRenderer,
    is_non_interactive: bool,
    agents_md_section: Option<&str>,
    available_skills: &[SkillInfo],
) -> String {
    render_agent_system_prompt_with_rules(
        def,
        audience,
        behavior,
        cwd,
        renderer,
        is_non_interactive,
        agents_md_section,
        available_skills,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn render_agent_system_prompt_with_rules(
    def: &AgentDefinition,
    audience: PromptAudience,
    behavior: Option<BehaviorId>,
    cwd: &Path,
    renderer: &TemplateRenderer,
    is_non_interactive: bool,
    agents_md_section: Option<&str>,
    available_skills: &[SkillInfo],
    extra_rules: Option<&str>,
    available_models: Option<&IndexMap<String, ResolvedModelEntry>>,
) -> String {
    let mut prompt_body = def.prompt_body.clone();
    if !def.skills.is_empty()
        && let Ok(preloaded) = resolve_preloaded_skills(&def.skills, available_skills).await
    {
        let injection = format_skills_for_injection(&preloaded);
        if !injection.is_empty() {
            prompt_body = Some(format!("{injection}{}", prompt_body.unwrap_or_default()));
        }
    }

    let ctx = PromptContext {
        prompt_composition: def.prompt_composition.clone(),
        audience,
        prompt_body,
        agents_md_files: Vec::new(),
        is_non_interactive,
        system_prompt_label: DEFAULT_SYSTEM_PROMPT_LABEL.to_owned(),
    };

    let mut sections: Vec<String> = Vec::new();
    if let Some(head) = ctx.render_with_renderer(renderer)
        && !head.trim().is_empty()
    {
        sections.push(head);
    }
    if let Some(role) = ctx.render_role_with_renderer(renderer)
        && !role.trim().is_empty()
    {
        sections.push(role);
    }

    if audience == PromptAudience::Primary {
        let active_behavior = behavior.unwrap_or(BehaviorId::Normal);
        sections.push(format!(
            "# Active Agent: {} (`{}`)\nWorking directory: `{}`\n\n{}",
            def.name,
            active_behavior.display_label(),
            cwd.display(),
            behavior_overlay_prompt(active_behavior)
        ));
        if let Some(models) = available_models {
            let model_section = render_available_models_section(models);
            if !model_section.is_empty() {
                sections.push(model_section);
            }
        }
    } else {
        sections.push(format!(
            "# Child Conversation Profile: {}\nWorking directory: `{}`",
            def.name,
            cwd.display()
        ));
    }

    if def.agents_md
        && let Some(md) = agents_md_section
        && !md.trim().is_empty()
    {
        sections.push(md.to_owned());
    }

    if let Some(rules) = extra_rules
        && !rules.trim().is_empty()
    {
        sections.push(format!("# Additional Session Rules\n\n{}", rules.trim()));
    }

    sections.join("\n\n")
}

/// Pre-rendered prompt artifacts and metadata for one Grow session.
#[derive(Clone)]
pub struct SessionPromptCatalog {
    pub agent_defs: Vec<AgentDefinition>,
    pub primary_presets: BTreeMap<String, String>,
    pub subagent_entries: Vec<SubagentProfileSpec>,
    pub agents_md_section: Option<String>,
    pub available_skills: Vec<SkillInfo>,
    pub renderer: TemplateRenderer,
}

#[derive(Debug, Clone)]
pub struct SubagentProfileSpec {
    pub profile_id: String,
    pub agent_name: String,
    pub instructions: String,
    pub definition: AgentDefinition,
    pub read_only: bool,
    pub isolate_worktree: bool,
}

/// Synthesize the complete `AgentDefinition × BehaviorId` map of Solaris `instructionPresets`
/// for primary agents AND rendered `SubagentProfileSpec`s for delegatable subagents.
#[allow(clippy::too_many_arguments)]
pub async fn build_session_prompt_catalog(
    cwd: &Path,
    cfg: &RuntimeConfig,
    renderer: TemplateRenderer,
    is_non_interactive: bool,
    cli_agents: &[AgentDefinition],
    extra_primary: Option<&AgentDefinition>,
    extra_rules: Option<&str>,
) -> SessionPromptCatalog {
    let home = config::grow_home();
    build_session_prompt_catalog_in(
        &home,
        cwd,
        cfg,
        renderer,
        is_non_interactive,
        cli_agents,
        extra_primary,
        extra_rules,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn build_session_prompt_catalog_in(
    grow_home: &Path,
    cwd: &Path,
    cfg: &RuntimeConfig,
    renderer: TemplateRenderer,
    is_non_interactive: bool,
    cli_agents: &[AgentDefinition],
    extra_primary: Option<&AgentDefinition>,
    extra_rules: Option<&str>,
) -> SessionPromptCatalog {
    let agent_defs = discover_agent_catalog(cwd, cli_agents, extra_primary);
    let agents_md_section = load_agents_md_section(cwd).await;
    let available_skills = discover_available_skills_in_home(grow_home, cwd, cfg).await;

    // 1. Build delegatable Solaris subagent profiles first so Orchestrator prompts can
    // enumerate every available child agent profile accurately.
    let mut subagent_entries = Vec::new();
    let mut seen_profile_ids = std::collections::HashSet::new();

    for def in &agent_defs {
        // Primary-only built-in aliases (`grow`, `grow-build-concise`) are root profiles, not subagent targets.
        if def.scope == AgentScope::BuiltIn
            && matches!(def.name.as_str(), "grow" | "grow-build-concise")
        {
            continue;
        }
        if !cfg.subagent_toggle.get(&def.name).copied().unwrap_or(true) {
            continue;
        }
        let pid = subagent_profile_id(&def.name);
        if !seen_profile_ids.insert(pid.clone()) {
            continue;
        }
        let read_only = is_read_only_agent_def(def);
        let isolate_worktree = !read_only
            && (cfg.isolate_subagent_worktrees || def.isolation == Some(IsolationMode::Worktree));
        let mut instructions = render_agent_system_prompt(
            def,
            PromptAudience::Subagent,
            None,
            cwd,
            &renderer,
            is_non_interactive,
            agents_md_section.as_deref(),
            &available_skills,
        )
        .await;
        if isolate_worktree {
            instructions.push_str(
                "\n\n## Isolated Worktree Constraint\n\
                 You are running inside an isolated Git worktree assigned to this conversation. \
                 Always use relative file paths; writes targeting absolute paths outside your assigned worktree are rejected.",
            );
        }
        subagent_entries.push(SubagentProfileSpec {
            profile_id: pid,
            agent_name: def.name.clone(),
            instructions,
            definition: def.clone(),
            read_only,
            isolate_worktree,
        });
    }

    // Preserve `"coder"` as a built-in alias of `general-purpose` when no custom `"coder"` exists.
    if seen_profile_ids.insert("coder".to_owned()) {
        let gp = agent_defs
            .iter()
            .find(|d| d.name == "general-purpose")
            .cloned()
            .unwrap_or_else(AgentDefinition::general_purpose);
        let isolate_worktree = cfg.isolate_subagent_worktrees;
        let mut instructions = render_agent_system_prompt(
            &gp,
            PromptAudience::Subagent,
            None,
            cwd,
            &renderer,
            is_non_interactive,
            agents_md_section.as_deref(),
            &available_skills,
        )
        .await;
        if isolate_worktree {
            instructions.push_str(
                "\n\n## Isolated Worktree Constraint\n\
                 You are running inside an isolated Git worktree assigned to this conversation. \
                 Always use relative file paths; writes targeting absolute paths outside your assigned worktree are rejected.",
            );
        }
        subagent_entries.push(SubagentProfileSpec {
            profile_id: "coder".to_owned(),
            agent_name: "coder".to_owned(),
            instructions,
            definition: gp,
            read_only: false,
            isolate_worktree,
        });
    }

    subagent_entries.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));

    let orchestrator_prompt = render_orchestrator_system_prompt(
        cwd,
        &subagent_entries,
        agents_md_section.as_deref(),
        extra_rules,
        Some(&cfg.models),
    );

    // Pre-render only the deterministic default root agent (`grow`) across all behaviors
    // for Solaris `Profile("grow").instructionPresets` so `implementationHash` remains
    // invariant without eagerly rendering `N_agents × 5` templates on session open/create.
    // Non-default primary agents render on demand in `open_or_create_volume`,
    // `switch_agent`, and `apply_behavior_transition`.
    let default_root_agent = agent_defs
        .iter()
        .find(|d| d.name == "grow")
        .cloned()
        .unwrap_or_else(AgentDefinition::default_grow_build);
    let mut primary_presets = BTreeMap::new();
    for behavior in ALL_BEHAVIORS {
        let key = preset_key(&default_root_agent.name, behavior);
        let rendered = if behavior == BehaviorId::Orchestrator {
            orchestrator_prompt.clone()
        } else {
            render_agent_system_prompt_with_rules(
                &default_root_agent,
                PromptAudience::Primary,
                Some(behavior),
                cwd,
                &renderer,
                is_non_interactive,
                agents_md_section.as_deref(),
                &available_skills,
                extra_rules,
                Some(&cfg.models),
            )
            .await
        };
        primary_presets.insert(key, rendered);
    }

    SessionPromptCatalog {
        agent_defs,
        primary_presets,
        subagent_entries,
        agents_md_section,
        available_skills,
        renderer,
    }
}

pub fn is_read_only_agent_def(def: &AgentDefinition) -> bool {
    def.capability_mode == Some(SubagentCapabilityMode::ReadOnly)
        || def.tool_preset.eq_ignore_ascii_case("explore")
}

/// Render the dedicated built-in Coordinator system prompt used exclusively when
/// `BehaviorId::Orchestrator` is active (independent of the locked-out primary coding agent).
pub fn render_orchestrator_system_prompt(
    cwd: &Path,
    subagents: &[SubagentProfileSpec],
    agents_md_section: Option<&str>,
    extra_rules: Option<&str>,
    available_models: Option<&IndexMap<String, ResolvedModelEntry>>,
) -> String {
    let mut roster = String::new();
    for spec in subagents {
        let mode = if spec.read_only {
            "read-only, ephemeral by default"
        } else if spec.isolate_worktree {
            "isolated git worktree, persistent"
        } else {
            "read-write, persistent"
        };
        let desc = spec
            .definition
            .description
            .lines()
            .next()
            .unwrap_or(&spec.agent_name)
            .trim();
        roster.push_str(&format!("- `{}` ({mode}): {desc}\n", spec.profile_id));
    }
    if roster.is_empty() {
        roster.push_str("- `explore` (read-only, ephemeral by default): codebase inspection\n- `coder` (isolated git worktree, persistent): implementation & verification\n");
    }

    let mut prompt = format!(
        "You are Grow Orchestrator, the built-in foreground coordinator for workspace `{}`.\n\n\
         {}\n\n\
         ## Delegatable Agent Profiles (`conversation_spawn`)\n\
         {}\n\
         ## Coordination Rules\n\
         1. Never perform heavy coding or shell commands directly in the foreground; delegate work to specialized child conversations via `conversation_spawn` (accepts optional `prompt`, `model`, `effort` — omit `model`/`effort` to inherit parent's live binding, pass `model` explicitly whenever specifying `effort` on a non-default model, or pass `effort: null` to clear effort). Check `retention`: read-only profiles default to `ephemeral` and permanently auto-close when their turn finishes (pass `retention: \"persistent\"` upfront if multi-turn follow-up may be needed).\n\
         2. Batch independent research or isolated worktree coding tasks in parallel, then explicitly wait for convergence with `conversation_observe(conversationIds: [...], wait: true)` (never summarize child work before observing completion). Use `conversation_delegate(targetId, prompt, artifactRefs?)` to assign a formal tracked follow-up turn to an existing non-closed, non-paused child.\n\
         3. Use `conversation_configure(targetId, model?, effort?)` to update a strict descendant's model or effort safely (queued for the next safe boundary if `active`, applied immediately in-place if `idle`/`paused`; `effort: null` clears effort), `conversation_ask` for non-intrusive read-only questions (including on permanently `closed` children), `conversation_send` (`autoWake?: bool`, default `true`) only on non-closed (`acceptsSend: true`) children (never retry `conversation_send` on `target-closed`; use `conversation_ask` or `conversation_spawn`), `conversation_cancel` to stop obsolete turns, and `conversation_terminate` to permanently retire finished `persistent` children and reclaim `maxOpenChildren` slots.\n\
         4. After a worktree-isolated child completes, inspect its diff with `worktree_land(action=\"diff\", conversation_id=...)`, land clean changes serially with `worktree_land(action=\"apply\", conversation_id=...)` (or discard via `action=\"discard\"`), and then call `conversation_terminate(targetId=...)` to release its slot (`conversation_terminate` alone leaves the git worktree intact on disk).\n\
         5. Keep your own `task_board` clean before finishing a turn so you do not trigger unnecessary settle bounces.\n",
        cwd.display(),
        behavior_overlay_prompt(BehaviorId::Orchestrator),
        roster,
    );

    if let Some(models) = available_models {
        let model_section = render_available_models_section(models);
        if !model_section.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&model_section);
        }
    }
    if let Some(section) = agents_md_section.filter(|s| !s.trim().is_empty()) {
        prompt.push_str("\n\n");
        prompt.push_str(section);
    }
    if let Some(rules) = extra_rules.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\n## Additional Rules\n");
        prompt.push_str(rules);
    }
    prompt
}

pub fn behavior_overlay_prompt(behavior: BehaviorId) -> &'static str {
    match behavior {
        BehaviorId::Normal => {
            "## Collaboration Mode: Normal\n\
             Inspect repository evidence before editing, make surgical changes, and verify with real commands."
        }
        BehaviorId::Orchestrator => {
            "## Collaboration Mode: Orchestrator\n\
             You are the foreground coordinator. Your direct tools are limited to lightweight read-only inspection, cross-conversation orchestration (`conversation_spawn`, `conversation_configure`, `conversation_delegate`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_terminate`), `task_board`, `ask_user`, `get_goal`/`update_goal`, and `worktree_land`. Delegate implementation and heavy verification to specialized child conversations and land verified worktrees serially. When calling `conversation_spawn`, start the first line of `prompt` with `Title: <concise 4–10 word task title>` (in the user's language, no CLI flags) so the UI displays a clear task title."
        }
        BehaviorId::Plan => {
            "## Collaboration Mode: Plan\n\
             Explore the codebase using read-only tools first. Do NOT mutate files until your implementation plan is submitted via `plan_control` and approved by the user."
        }
        BehaviorId::Goal => {
            "## Collaboration Mode: Goal\n\
             The user's task prompt automatically activates the session Goal (inspect with `get_goal` only if fresh budget/status is needed). Drive autonomously across turns until every acceptance criterion of the active objective is verified by concrete evidence, updating goal progress via `update_goal`."
        }
    }
}

fn canonical_tool_alias(name: &str) -> &str {
    let short = name.rsplit_once(':').map_or(name, |(_, s)| s);
    match short {
        "bash" | "run_terminal_cmd" | "run_terminal_command" => "run_terminal_command",
        "write" | "write_file" => "write",
        "kill_task" | "kill_terminal_command" => "kill_task",
        other => other,
    }
}

fn agent_tool_entry_matches(entry: &str, registered_name: &str) -> bool {
    entry == registered_name
        || canonical_tool_alias(entry) == canonical_tool_alias(registered_name)
}

/// Apply an `AgentDefinition`'s declared `capability_mode`, `tool_preset`, `disallowed_tools`,
/// and `tools` allowlist against the session's registered host tools.
pub fn effective_tools_for_agent(
    all_tool_names: &[String],
    read_only_tool_names: &[String],
    def: &AgentDefinition,
) -> Vec<String> {
    let mut base: Vec<String> = if is_read_only_agent_def(def) {
        read_only_tool_names.to_vec()
    } else {
        all_tool_names.to_vec()
    };

    if !def.disallowed_tools.is_empty() {
        base.retain(|tool| {
            !def.disallowed_tools
                .iter()
                .any(|deny| agent_tool_entry_matches(deny, tool))
        });
    }

    if !def.tools.is_empty() {
        base.retain(|tool| {
            def.tools
                .iter()
                .any(|allow| agent_tool_entry_matches(allow, tool))
        });
    }

    base
}

/// Apply session-wide CLI `--tools` / `--disallowed-tools` clamps to an already-computed
/// tool allowlist.
pub fn apply_cli_tool_clamps(
    mut tools: Vec<String>,
    cli_tools: Option<&[String]>,
    cli_disallowed_tools: Option<&[String]>,
) -> Vec<String> {
    if let Some(allowed) = cli_tools {
        if allowed.is_empty() {
            tools.clear();
        } else {
            tools.retain(|tool| {
                allowed
                    .iter()
                    .any(|entry| agent_tool_entry_matches(entry, tool))
            });
        }
    }
    if let Some(denied) = cli_disallowed_tools
        && !denied.is_empty()
    {
        tools.retain(|tool| {
            !denied
                .iter()
                .any(|entry| agent_tool_entry_matches(entry, tool))
        });
    }
    tools
}

/// Parse a comma-separated `--tools` or `--disallowed-tools` CLI flag value.
/// Empty string after trimming returns `Some(vec![])` (disable all tools for `--tools ""`).
pub fn parse_cli_tool_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Compute the Solaris `Directive` `tools` allowlist for a `(AgentDefinition, BehaviorId, plan_approved)` state.
pub fn effective_tools_for_agent_and_behavior(
    all_tool_names: &[String],
    read_only_tool_names: &[String],
    def: &AgentDefinition,
    behavior: BehaviorId,
    plan_approved_for_execution: bool,
) -> Vec<String> {
    if behavior == BehaviorId::Orchestrator {
        return effective_tools_for_behavior(all_tool_names, BehaviorId::Orchestrator, false);
    }
    let agent_tools = effective_tools_for_agent(all_tool_names, read_only_tool_names, def);
    effective_tools_for_behavior(&agent_tools, behavior, plan_approved_for_execution)
}

/// Compute the Solaris `Directive` `tools` allowlist for a `(BehaviorId, plan_approved)` state.
pub fn effective_tools_for_behavior(
    all_tool_names: &[String],
    behavior: BehaviorId,
    plan_approved_for_execution: bool,
) -> Vec<String> {
    if behavior == BehaviorId::Orchestrator {
        return all_tool_names
            .iter()
            .filter(|name| {
                matches!(
                    name.as_str(),
                    "read_file"
                        | "hashline_read"
                        | "grep"
                        | "hashline_grep"
                        | "list_dir"
                        | "lsp"
                        | "get_goal"
                        | "update_goal"
                        | WORKTREE_LAND_TOOL_NAME
                )
            })
            .cloned()
            .collect();
    }
    if behavior == BehaviorId::Plan && !plan_approved_for_execution {
        return all_tool_names
            .iter()
            .filter(|name| {
                is_intrinsically_read_only_tool(name)
                    || matches!(name.as_str(), "plan_control" | "web_fetch")
            })
            .cloned()
            .collect();
    }
    all_tool_names.to_vec()
}

/// Build the Solaris `{"type": "tools", "tools": ...}` directive payload.
///
/// When `effective_tools` matches the full unnarrowed core toolset (`all_tool_names`), returns
/// `serde_json::Value::Null` so Solaris clears `activeBinding.tools` and keeps dynamic `mcp:*`
/// tool groups active instead of narrowing them out as `NarrowedByBinding`.
pub fn tools_directive_value(
    all_tool_names: &[String],
    effective_tools: &[String],
) -> serde_json::Value {
    if effective_tools == all_tool_names {
        serde_json::Value::Null
    } else {
        serde_json::json!(effective_tools)
    }
}

pub fn allow_ask_user_for_behavior(behavior: BehaviorId) -> bool {
    // Goal mode runs autonomously unless explicitly blocked; Normal/Orchestrator/Plan allow ask_user.
    behavior != BehaviorId::Goal
}

pub fn settle_preset_for_behavior(behavior: BehaviorId) -> &'static str {
    if behavior == BehaviorId::Goal {
        "goal"
    } else {
        "hooks"
    }
}

pub fn build_behavior_availability(
    revision: u64,
    current: BehaviorId,
    pending_plan_approval: bool,
) -> BehaviorAvailability {
    let choices = ALL_BEHAVIORS
        .into_iter()
        .map(|behavior| {
            let (disposition, reason) = if pending_plan_approval && behavior != BehaviorId::Plan {
                (
                    BehaviorAvailabilityDisposition::Unavailable,
                    Some(
                        "Resolve or cancel the pending Plan approval before switching behavior"
                            .into(),
                    ),
                )
            } else {
                (BehaviorAvailabilityDisposition::Available, None)
            };
            BehaviorAvailabilityEntry {
                behavior,
                supported: true,
                disposition,
                reason,
            }
        })
        .collect();

    BehaviorAvailability {
        revision,
        current,
        choices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::config::PromptComposition;
    use tools::types::tool::ToolKind;

    fn sample_renderer() -> TemplateRenderer {
        let tools: HashMap<ToolKind, String> = [
            (ToolKind::Read, "read_file".to_owned()),
            (ToolKind::Edit, "search_replace".to_owned()),
            (ToolKind::Execute, "run_terminal_command".to_owned()),
            (ToolKind::Search, "grep".to_owned()),
            (ToolKind::List, "list_dir".to_owned()),
        ]
        .into_iter()
        .collect();
        TemplateRenderer::new(tools, HashMap::new())
    }

    #[test]
    fn narrows_plan_mode_tools() {
        let all = vec![
            "read_file".to_string(),
            "grep".to_string(),
            "write_file".to_string(),
            "bash".to_string(),
            "plan_control".to_string(),
        ];
        let narrowed = effective_tools_for_behavior(&all, BehaviorId::Plan, false);
        assert!(narrowed.contains(&"read_file".to_string()));
        assert!(narrowed.contains(&"plan_control".to_string()));
        assert!(!narrowed.contains(&"write_file".to_string()));
        assert!(!narrowed.contains(&"bash".to_string()));

        let unlocked = effective_tools_for_behavior(&all, BehaviorId::Plan, true);
        assert_eq!(unlocked.len(), all.len());
    }

    #[tokio::test]
    async fn prompt_composition_extend_vs_full_and_agents_md_toggle_are_honored() {
        let tmp = tempfile::tempdir().unwrap();
        let renderer = sample_renderer();
        let agents_md = "<system-reminder>\nPROJECT_RULE_MARKER\n</system-reminder>";

        let mut extend_def = AgentDefinition::default_grow_build();
        extend_def.name = "custom-extend".to_owned();
        extend_def.prompt_composition = PromptComposition::Extend;
        extend_def.agents_md = true;
        extend_def.prompt_body = Some("CUSTOM_EXTEND_BODY ${{ tools.by_kind.read }}".to_owned());

        let extend_prompt = render_agent_system_prompt(
            &extend_def,
            PromptAudience::Primary,
            Some(BehaviorId::Normal),
            tmp.path(),
            &renderer,
            false,
            Some(agents_md),
            &[],
        )
        .await;
        assert!(extend_prompt.contains("<instruction_priority>"));
        assert!(extend_prompt.contains("Use `read_file` for file reading"));
        assert!(extend_prompt.contains("CUSTOM_EXTEND_BODY read_file"));
        assert!(extend_prompt.contains("PROJECT_RULE_MARKER"));

        let mut full_def = extend_def.clone();
        full_def.name = "custom-full".to_owned();
        full_def.prompt_composition = PromptComposition::Full;
        full_def.agents_md = false;
        full_def.prompt_body = Some("CUSTOM_FULL_ONLY_BODY".to_owned());

        let full_prompt = render_agent_system_prompt(
            &full_def,
            PromptAudience::Primary,
            Some(BehaviorId::Normal),
            tmp.path(),
            &renderer,
            false,
            Some(agents_md),
            &[],
        )
        .await;
        assert!(full_prompt.contains("<instruction_priority>"));
        assert!(
            !full_prompt.contains("Use `read_file` for file reading"),
            "PromptComposition::Full must omit STANDARD_PROMPT"
        );
        assert!(full_prompt.contains("CUSTOM_FULL_ONLY_BODY"));
        assert!(
            !full_prompt.contains("PROJECT_RULE_MARKER"),
            "agents_md: false must omit AGENTS.md section"
        );
    }

    #[test]
    fn agent_tools_allowlist_and_disallowed_tools_filter_registered_tools() {
        let all = vec![
            "read_file".to_owned(),
            "search_replace".to_owned(),
            "write".to_owned(),
            "run_terminal_command".to_owned(),
            "kill_task".to_owned(),
            "grep".to_owned(),
        ];
        let ro = vec!["read_file".to_owned(), "grep".to_owned()];

        let mut def = AgentDefinition::default_grow_build();
        def.disallowed_tools = vec![
            "bash".to_owned(),
            "write_file".to_owned(),
            "kill_task".to_owned(),
        ];
        let filtered = effective_tools_for_agent(&all, &ro, &def);
        assert!(filtered.contains(&"read_file".to_owned()));
        assert!(filtered.contains(&"search_replace".to_owned()));
        assert!(!filtered.contains(&"run_terminal_command".to_owned()));
        assert!(!filtered.contains(&"write".to_owned()));
        assert!(!filtered.contains(&"kill_task".to_owned()));

        def.disallowed_tools.clear();
        def.tools = vec!["read_file".to_owned(), "grep".to_owned()];
        let allowed = effective_tools_for_agent(&all, &ro, &def);
        assert_eq!(allowed, vec!["read_file".to_owned(), "grep".to_owned()]);
    }

    #[test]
    fn solaris_profile_id_normalizes_nested_agent_names() {
        assert_eq!(subagent_profile_id("explore"), "explore");
        assert_eq!(
            subagent_profile_id("review/security"),
            "review__security"
        );
    }

    #[test]
    fn tools_directive_emits_null_when_unnarrowed_and_list_when_narrowed() {
        let all = vec![
            "read_file".to_owned(),
            "grep".to_owned(),
            "write".to_owned(),
            "bash".to_owned(),
            WORKTREE_LAND_TOOL_NAME.to_owned(),
        ];
        assert_eq!(tools_directive_value(&all, &all), serde_json::Value::Null);
        let narrowed = vec!["read_file".to_owned()];
        assert_eq!(
            tools_directive_value(&all, &narrowed),
            serde_json::json!(["read_file"])
        );

        // Orchestrator narrows exclusively to read-only domain tools + `worktree_land`
        // (never mutating file/shell tools and never Solaris RESERVED_TOOL_NAMES).
        let orch = effective_tools_for_behavior(&all, BehaviorId::Orchestrator, false);
        assert_eq!(
            orch,
            vec![
                "read_file".to_owned(),
                "grep".to_owned(),
                WORKTREE_LAND_TOOL_NAME.to_owned()
            ]
        );
        assert!(BehaviorId::Orchestrator.locks_primary_agent());
        assert!(!BehaviorId::Normal.locks_primary_agent());

        let explore_def = AgentDefinition::builtin_defaults("explore", "Fast read-only explorer");
        let custom_def = AgentDefinition::builtin_defaults("custom/sec", "Security auditor");
        let specs = vec![
            SubagentProfileSpec {
                profile_id: "explore".to_owned(),
                agent_name: "explore".to_owned(),
                instructions: String::new(),
                definition: explore_def,
                read_only: true,
                isolate_worktree: false,
            },
            SubagentProfileSpec {
                profile_id: "custom__sec".to_owned(),
                agent_name: "custom/sec".to_owned(),
                instructions: String::new(),
                definition: custom_def,
                read_only: false,
                isolate_worktree: true,
            },
        ];
        let mut models = IndexMap::new();
        models.insert(
            "openai/gpt-5".to_owned(),
            ResolvedModelEntry {
                key: "openai/gpt-5".to_owned(),
                provider_id: "openai".to_owned(),
                wire_model: "gpt-5".to_owned(),
                display_name: "GPT-5".to_owned(),
                protocol: crate::config::ProviderProtocol::OpenaiResponses,
                base_url: "https://api.openai.com/v1".to_owned(),
                api_key: None,
                env_key: None,
                extra_headers: IndexMap::new(),
                context_window: 200_000,
                max_output_tokens: 16_384,
                supports_images: true,
                reasoning_efforts: vec![
                    tool_types::ReasoningEffort::Low,
                    tool_types::ReasoningEffort::High,
                ],
            },
        );
        let prompt = render_orchestrator_system_prompt(
            Path::new("/tmp/repo"),
            &specs,
            None,
            None,
            Some(&models),
        );
        assert!(prompt.contains("`explore` (read-only, ephemeral by default)"));
        assert!(prompt.contains("`custom__sec` (isolated git worktree, persistent)"));
        assert!(prompt.contains("conversation_observe"));
        assert!(prompt.contains("conversation_configure"));
        assert!(prompt.contains("conversation_delegate"));
        assert!(prompt.contains("conversation_terminate"));
        assert!(!prompt.contains("conversation_close"));
        assert!(prompt.contains("target-closed"));
        assert!(prompt.contains("worktree_land"));
        assert!(prompt.contains("## Available Models & Reasoning Efforts"));
        assert!(prompt.contains("`openai/gpt-5` (efforts: low, high)"));
    }

    #[tokio::test]
    async fn untrusted_workspace_excludes_project_skills_until_trusted() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("project");
        let user_skill = home.join("skills/user-skill");
        let proj_skill = ws.join(".grow/skills/proj-skill");
        std::fs::create_dir_all(&user_skill).unwrap();
        std::fs::create_dir_all(&proj_skill).unwrap();
        std::fs::write(
            user_skill.join("SKILL.md"),
            "---\nname: user-skill\ndescription: Global user skill\n---\nBody\n",
        )
        .unwrap();
        std::fs::write(
            proj_skill.join("SKILL.md"),
            "---\nname: proj-skill\ndescription: Untrusted project skill\n---\nBody\n",
        )
        .unwrap();

        let cfg = RuntimeConfig::default();
        let untrusted =
            discover_available_skills_in_home_with_trust(&home, &ws, &cfg, false).await;
        assert!(untrusted.iter().any(|s| s.name == "user-skill"));
        assert!(
            !untrusted.iter().any(|s| s.name == "proj-skill"),
            "untrusted workspace must NOT load .grow/skills/"
        );

        let trusted = discover_available_skills_in_home_with_trust(&home, &ws, &cfg, true).await;
        assert!(trusted.iter().any(|s| s.name == "user-skill"));
        assert!(trusted.iter().any(|s| s.name == "proj-skill"));
    }
}
