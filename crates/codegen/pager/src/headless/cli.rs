//! Headless CLI parsing: output format, prompt sources, permission rules, and agent args.

use std::path::{Path, PathBuf};

use clap::ValueEnum;
use grow_runtime::{ContentPart, PermissionRules};

use crate::event_model;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Plain,
    Json,
    /// NDJSON of the agent native ACP session updates.
    #[value(name = "streaming-json")]
    StreamingJson,
    /// NDJSON in the Anthropic Messages API wire format.
    #[value(name = "streaming-messages-json")]
    StreamingMessagesJson,
}

pub fn parse_json_schema(input: &str) -> anyhow::Result<serde_json::Value> {
    let schema: serde_json::Value = serde_json::from_str(input)
        .map_err(|e| anyhow::anyhow!("--json-schema: invalid JSON: {e}"))?;
    if !schema.is_object() {
        anyhow::bail!("--json-schema: must be a JSON object describing a JSON Schema");
    }
    Ok(schema)
}

#[derive(Debug, Clone)]
pub enum HeadlessPrompt {
    Text(String),
    Blocks(Vec<event_model::ContentBlock>),
}

impl HeadlessPrompt {
    /// Build from mutually-exclusive CLI prompt args. `None` = interactive mode.
    pub fn from_args(
        single: Option<&str>,
        prompt_json: Option<&str>,
        prompt_file: Option<&Path>,
    ) -> anyhow::Result<Option<Self>> {
        if let Some(text) = single {
            Self::from_text(text)
                .map(Some)
                .map_err(|e| anyhow::anyhow!("--single: {e}"))
        } else if let Some(json_str) = prompt_json {
            Self::from_json(json_str)
                .map(Some)
                .map_err(|e| anyhow::anyhow!("--prompt-json: {e}"))
        } else if let Some(path) = prompt_file {
            Self::from_file(path).map(Some)
        } else {
            Ok(None)
        }
    }

    /// `.json` files are parsed as content blocks, everything else as text.
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("Failed to read '{}': {e}", path.display()))?;

        let context = |e| anyhow::anyhow!("'{}': {e}", path.display());
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            Self::from_json(&content).map_err(context)
        } else {
            Self::from_text(&content).map_err(context)
        }
    }

    fn from_text(text: &str) -> anyhow::Result<Self> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            anyhow::bail!("prompt is empty");
        }
        Ok(Self::Text(trimmed.to_string()))
    }

    fn from_json(json_str: &str) -> anyhow::Result<Self> {
        let blocks = parse_prompt_json(json_str)?;
        Ok(Self::Blocks(blocks))
    }

    pub fn into_content_blocks(self) -> Vec<event_model::ContentBlock> {
        match self {
            Self::Text(text) => vec![event_model::ContentBlock::Text(event_model::TextContent::new(text))],
            Self::Blocks(blocks) => blocks,
        }
    }

    pub fn into_content_parts(self) -> Vec<ContentPart> {
        match self {
            Self::Text(text) => vec![ContentPart::text(text)],
            Self::Blocks(blocks) => {
                let mut parts = Vec::with_capacity(blocks.len());
                for block in blocks {
                    match block {
                        event_model::ContentBlock::Text(t) => parts.push(ContentPart::text(t.text)),
                        event_model::ContentBlock::Image(img) => {
                            parts.push(ContentPart::image(img.mime_type, img.data));
                        }
                        event_model::ContentBlock::Resource(res) => {
                            if let Some(text) = res.text {
                                parts.push(ContentPart::text(text));
                            }
                        }
                        event_model::ContentBlock::ResourceLink(link) => {
                            parts.push(ContentPart::text(link.uri));
                        }
                        event_model::ContentBlock::Audio(_) => {}
                    }
                }
                if parts.is_empty() {
                    parts.push(ContentPart::text(""));
                }
                parts
            }
        }
    }
}

/// Parse ACP content blocks from an array (`[...]`) or typed wrapper (`{"type":"acp","content":[...]}`).
fn parse_prompt_json(json_str: &str) -> anyhow::Result<Vec<event_model::ContentBlock>> {
    let value: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| anyhow::anyhow!("Invalid JSON: {e}"))?;

    let blocks: Vec<event_model::ContentBlock> = match value {
        serde_json::Value::Array(_) => serde_json::from_value(value)
            .map_err(|e| anyhow::anyhow!("Invalid ACP content blocks: {e}"))?,

        serde_json::Value::Object(ref map) => {
            let format_type = map.get("type").and_then(|v| v.as_str()).ok_or_else(|| {
                anyhow::anyhow!(
                    "JSON object must have a \"type\" field \
                         (e.g., {{\"type\": \"acp\", \"content\": [...]}})"
                )
            })?;
            let content = map
                .get("content")
                .ok_or_else(|| anyhow::anyhow!("JSON object must have a \"content\" field"))?;

            match format_type {
                "acp" => serde_json::from_value(content.clone()).map_err(|e| {
                    anyhow::anyhow!("Invalid ACP content blocks in \"content\": {e}")
                })?,
                other => anyhow::bail!(
                    "Unsupported prompt format type: \"{other}\". Supported types: \"acp\""
                ),
            }
        }

        _ => {
            anyhow::bail!("Expected JSON array or {{\"type\": \"...\", \"content\": [...]}} object")
        }
    };

    if blocks.is_empty() {
        anyhow::bail!("content blocks array is empty");
    }
    Ok(blocks)
}

pub fn parse_permission_rules_strict(
    allow: &[String],
    deny: &[String],
) -> anyhow::Result<PermissionRules> {
    let (rules, errors) = parse_permission_rules_inner(allow, deny);
    if !errors.is_empty() {
        let msgs: Vec<String> = errors
            .into_iter()
            .map(|(flag, rule, err)| format!("{flag} \"{rule}\": {err}"))
            .collect();
        anyhow::bail!("{}", msgs.join("; "));
    }
    Ok(rules)
}

pub fn parse_permission_rules_lenient(allow: &[String], deny: &[String]) -> PermissionRules {
    let (rules, errors) = parse_permission_rules_inner(allow, deny);
    for (flag, rule, err) in errors {
        eprintln!("warning: {flag} \"{rule}\": {err}, skipping");
    }
    rules
}

pub(crate) fn parse_permission_rules_inner(
    allow: &[String],
    deny: &[String],
) -> (PermissionRules, Vec<(&'static str, String, String)>) {
    let mut rules = PermissionRules::default();
    let mut errors = Vec::new();
    for rule_str in deny {
        match normalize_permission_rule(rule_str) {
            Ok(rule) => rules.deny.push(rule),
            Err(err) => errors.push(("--deny", rule_str.clone(), err)),
        }
    }
    for rule_str in allow {
        match normalize_permission_rule(rule_str) {
            Ok(rule) => rules.allow.push(rule),
            Err(err) => errors.push(("--allow", rule_str.clone(), err)),
        }
    }
    (rules, errors)
}

fn normalize_permission_rule(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty permission rule".to_string());
    }
    if let Some((tool_raw, rest)) = trimmed.split_once('(') {
        let Some(arg_raw) = rest.strip_suffix(')') else {
            return Err("unclosed '(' in permission rule".to_string());
        };
        let tool_name = normalize_rule_tool_name(tool_raw.trim())?;
        let arg = arg_raw.trim();
        if arg.is_empty() {
            return Err("empty argument pattern inside '()'".to_string());
        }
        let normalized_arg = if let Some(prefix) = arg.strip_suffix(":*") {
            format!("{prefix}*")
        } else if let Some(domain) = arg.strip_prefix("domain:") {
            format!("*{domain}*")
        } else {
            arg.to_string()
        };
        return Ok(format!("{tool_name}({normalized_arg})"));
    }
    if trimmed.contains(')') {
        return Err("unexpected ')' in permission rule".to_string());
    }
    normalize_rule_tool_name(trimmed)
}

fn normalize_rule_tool_name(tool: &str) -> Result<String, String> {
    if tool.is_empty() {
        return Err("missing tool name".to_string());
    }
    match tool {
        "Bash" | "bash" => Ok("bash".to_string()),
        "Read" => Ok("read_file".to_string()),
        "Edit" => Ok("search_replace".to_string()),
        "Write" => Ok("write_file".to_string()),
        "Grep" => Ok("grep".to_string()),
        "Glob" | "ListDir" => Ok("list_dir".to_string()),
        "WebFetch" => Ok("web_fetch".to_string()),
        "WebSearch" => Ok("web_search".to_string()),
        "Lsp" => Ok("lsp".to_string()),
        "Skill" => Ok("load_skill".to_string()),
        "EnterWorktree" | "ExitWorktree" => {
            Err(format!("unsupported permission rule tool '{tool}'"))
        }
        other => {
            // Accept snake_case tool names, `Grow:*`, `mcp__*`, and wildcards (`*`);
            // reject unknown PascalCase tool identifiers so typos fail closed in strict mode.
            let first = other.chars().next().unwrap_or_default();
            if first.is_ascii_uppercase() && !other.starts_with("Grow:") && !other.contains('*') {
                return Err(format!("unknown tool '{other}'"));
            }
            Ok(other.to_string())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedAgent {
    FilePath(PathBuf),
    Name(String),
}

pub fn resolve_agent_arg(agent: &str) -> ResolvedAgent {
    let path = std::path::Path::new(agent);
    if path.exists() && path.is_file() {
        ResolvedAgent::FilePath(dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
    } else {
        ResolvedAgent::Name(agent.to_string())
    }
}
