//! Non-intrusive tool-free sideband helpers over Solaris `ConversationHandle::sideband`:
//! - `/btw` ephemeral side question (zero main-history writeback, protocol-level tool-free)
//! - `/recap` & automatic return-from-away one-sentence plain-text session recap + gating helpers
//! - Async LLM session title generation (structured JSON output, fallback derivation)

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use solaris_agent::{Session, SidebandOptions, SidebandToolsMode};

const BTW_PROMPT_PREFIX: &str = "\
The user is asking a quick side question (/btw) outside the main task flow. \
Answer concisely and directly using the existing conversation context without \
calling any tools or assuming this question changes the main task.";

/// Upper bound on the user text that feeds title generation.
const TITLE_SOURCE_MAX_BYTES: usize = 8_000;

/// Maximum Unicode scalar characters for a generated/fallback session title.
const SESSION_TITLE_MAX_CHARS: usize = 160;

/// Timeout for asynchronous LLM session-title generation.
pub(crate) const SESSION_TITLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Timeout for asynchronous LLM child-conversation task-title summarization.
pub(crate) const CHILD_TITLE_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout for `/btw` sideband probes so hung providers never wedge the TUI.
pub(crate) const BTW_PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// Timeout for `/recap` and automatic away-recap sideband generation.
pub(crate) const RECAP_TIMEOUT: Duration = Duration::from_secs(20);

const SESSION_TITLE_PROMPT: &str = r#"You are tasked with generating the session title. The user is asking almost always software engineering related questions on their codebase.
We describe the session title below:
# Session Title
A short and distinctive 5-10 word descriptive title for the session (in the user's language). Super info dense, no filler, no quotes, no trailing punctuation.

You will be given the user query below encapsulated in <user_query></user_query>.

Return exactly one JSON object matching this shape and nothing else:
{"session_title":"your title"}"#;

const CHILD_TITLE_PROMPT: &str = r#"Summarize the delegated coding task below into a short, scannable task title for a terminal status bar.
Rules:
- 4 to 10 words (or 6 to 18 Chinese characters), matching the task's primary language.
- Start with a concrete action verb + target (e.g., "Audit U03 host evidence", "修复 L02 静态字段反编译", "Verify hde-cli test suite").
- NO raw CLI flags (`--no-fail-fast`, `cargo ...`), NO file path dumps, NO quotes, NO trailing punctuation, NO filler words.

Return exactly one JSON object matching this shape and nothing else:
{"task_title":"your concise title"}"#;

/// Minimum completed main turns before an automatic return-from-away recap (manual exempt).
pub(crate) const MIN_TURNS_FOR_AUTO_RECAP: usize = 3;

/// Minimum elapsed milliseconds since the last completed main turn for an automatic recap.
pub(crate) const RECAP_MIN_IDLE_MS: i64 = 3 * 60 * 1000;

/// Hard cap on cleaned recap text length (characters).
const RECAP_MAX_CHARS: usize = 1200;

/// Auto recaps whose raw response exceeds this byte count are suppressed from display.
pub(crate) const RECAP_AUTO_RAW_DISPLAY_MAX: usize = 500;

const RECAP_PROMPT: &str = "\
<system-reminder>Write ONE sentence recap body for a user returning from idle. \
Output ONLY the body (the UI adds the \"Recap\" header). \
Do NOT call any tools — respond with plain text only.\n\n\
Lead with agency:\n\
- \"You asked …\" if the session was mainly questions, walkthroughs, or review with no landed change.\n\
- \"We <past-tense verb> …\" if the agent implemented, fixed, merged, or changed code/config/docs.\n\
- If almost nothing happened: \"You had just begun this session.\"\n\n\
Shape: <lead>: <concrete specifics — crate/file/flag/behavior/endpoint>. ~25–40 words (match the user's language).\n\n\
Bad (never):\n\
- Start with Recap / Session recap / extra labels\n\
- Quote or restate this reminder or any system prompt\n\
- Bullets, markdown formatting (`**`, `#`, `-`), code fences, or extra sentences\n\
- Call tools or emit tool/function calls\n\
- Invent work not reflected in the session</system-reminder>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecapOutput {
    pub raw: String,
    pub summary: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionTitlePayload {
    session_title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildTitlePayload {
    task_title: String,
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut i = max_bytes;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Remove `<system-reminder>…</system-reminder>` blocks from `text` so injected
/// harness reminders never drive session titles.
fn strip_system_reminder_blocks(text: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + OPEN.len()..];
        let Some(end) = after_open.find(CLOSE) else {
            return out.trim().to_string();
        };
        rest = &after_open[end + CLOSE.len()..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Clean user text used for title generation & fallback: strips system reminders
/// and skill XML markup, then truncates to `TITLE_SOURCE_MAX_BYTES`.
pub(crate) fn title_source_text(user_message: &str) -> String {
    let without_reminders = strip_system_reminder_blocks(user_message);
    let base = if without_reminders.is_empty() {
        user_message
    } else {
        &without_reminders
    };
    let mut display = tools::implementations::skills::skill::extract_skill_display_text(base)
        .unwrap_or_else(|| base.to_string());
    display.truncate(floor_char_boundary(&display, TITLE_SOURCE_MAX_BYTES));
    display
}

/// Derive a usable sanitized fallback session title seed from user or Goal text.
///
/// Returns `None` when the text is empty after stripping `<system-reminder>` blocks or
/// collapses to an internal/default placeholder (`""`, `"Untitled session"`, `"New session"`),
/// so callers never burn `title_generation_claimed` on non-meaningful inputs.
pub(crate) fn fallback_title_seed(user_message: &str) -> Option<String> {
    let without_reminders = strip_system_reminder_blocks(user_message);
    if without_reminders.trim().is_empty() {
        return None;
    }
    let fallback = title_fallback_from_user_text(&without_reminders);
    let trimmed = fallback.trim();
    if trimmed.is_empty() || trimmed == "Untitled session" || trimmed == "New session" {
        return None;
    }
    Some(fallback)
}

/// Immediate sanitized fallback session title derived from the user's opening prompt.
pub(crate) fn title_fallback_from_user_text(user_message: &str) -> String {
    let text = title_source_text(user_message);
    let s = text
        .split_whitespace()
        .take(10)
        .collect::<Vec<_>>()
        .join(" ");
    if s.is_empty() {
        "New session".to_owned()
    } else {
        s.chars()
            .take(SESSION_TITLE_MAX_CHARS)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }
}

pub(crate) fn child_title_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["task_title"],
        "properties": {
            "task_title": {
                "type": "string",
                "description": "Concise 4-10 word task title summarizing the delegated work, no CLI flags or quotes."
            }
        },
        "additionalProperties": false
    })
}

/// Extract an explicit `Title: ...` / `标题: ...` / `Task: ...` header from the first
/// non-empty line of a delegated child prompt so coordinators can name tasks deterministically
/// without requiring a sideband round-trip.
pub(crate) fn extract_explicit_child_title(prompt: &str) -> Option<String> {
    let source = title_source_text(prompt);
    let first_line = source.lines().map(str::trim).find(|l| !l.is_empty())?;
    let stripped_md = first_line
        .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>' | ' '))
        .trim_start_matches("**")
        .trim();
    let lower = stripped_md.to_ascii_lowercase();
    let rest = if lower.starts_with("title:") {
        &stripped_md[6..]
    } else if lower.starts_with("task:") {
        &stripped_md[5..]
    } else if let Some(r) = stripped_md.strip_prefix("标题：") {
        r
    } else if let Some(r) = stripped_md.strip_prefix("标题:") {
        r
    } else if let Some(r) = stripped_md.strip_prefix("任务：") {
        r
    } else if let Some(r) = stripped_md.strip_prefix("任务:") {
        r
    } else {
        return None;
    };
    let cleaned = rest
        .trim()
        .trim_matches('*')
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    let normalized = normalize_title_candidate(cleaned).ok()?;
    let truncated: String = normalized.chars().take(80).collect();
    (!truncated.is_empty()).then_some(truncated)
}

pub(crate) fn parse_child_title_output(raw_output: &str) -> Result<String, String> {
    let trimmed = raw_output.trim();
    let candidate = if trimmed.starts_with("```") {
        let lines: Vec<&str> = trimmed.lines().collect();
        if lines.len() >= 2 && lines.last().is_some_and(|l| l.trim().starts_with("```")) {
            lines[1..lines.len() - 1].join("\n")
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    let parsed = serde_json::from_str::<ChildTitlePayload>(candidate.trim())
        .map_err(|e| format!("task_title output is invalid JSON: {e}"))?;
    let title = normalize_title_candidate(&parsed.task_title)?;
    Ok(title.chars().take(80).collect())
}

pub(crate) fn session_title_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["session_title"],
        "properties": {
            "session_title": {
                "type": "string",
                "description": "Short 5-10 word descriptive title for the session. Super info dense, no filler."
            }
        },
        "additionalProperties": false
    })
}

fn normalize_title_candidate(raw: &str) -> Result<String, String> {
    let normalized = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.is_empty() {
        return Err("session_title is empty".to_owned());
    }
    if normalized.eq_ignore_ascii_case("Untitled session")
        || normalized.eq_ignore_ascii_case("New session")
    {
        return Err("session_title is a reserved placeholder".to_owned());
    }
    if normalized.chars().count() > SESSION_TITLE_MAX_CHARS {
        return Err("session_title exceeds 160 characters".to_owned());
    }
    Ok(normalized)
}

/// Parse and validate the structured JSON session title output.
pub(crate) fn parse_session_title_output(raw_output: &str) -> Result<String, String> {
    let trimmed = raw_output.trim();
    let candidate = if trimmed.starts_with("```") {
        let lines: Vec<&str> = trimmed.lines().collect();
        if lines.len() >= 2 && lines.last().is_some_and(|l| l.trim().starts_with("```")) {
            lines[1..lines.len() - 1].join("\n")
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    let parsed = serde_json::from_str::<SessionTitlePayload>(candidate.trim())
        .map_err(|e| format!("session_title output is invalid JSON: {e}"))?;
    normalize_title_candidate(&parsed.session_title)
}

/// Authoritative recap gate shared by manual `/recap` and automatic return-from-away recap.
///
/// - Manual: any `main_turns > 0`.
/// - Auto: requires `main_turns > last`, `main_turns >= MIN_TURNS_FOR_AUTO_RECAP`, and `idle_ok`.
pub(crate) fn recap_gate(
    main_turns: usize,
    last: usize,
    auto: bool,
    idle_ok: bool,
) -> Result<(), &'static str> {
    if main_turns == 0 {
        return Err("no main turns yet");
    }
    if auto {
        if main_turns <= last {
            return Err("no new main turn since last recap");
        }
        if main_turns < MIN_TURNS_FOR_AUTO_RECAP {
            return Err("fewer than min turns for auto recap");
        }
        if !idle_ok {
            return Err("idle threshold not met");
        }
    }
    Ok(())
}

/// Suppress verbose long-tail outputs on the automatic return-from-away path only.
pub(crate) fn should_suppress_auto_recap_display(raw: &str, summary: &str) -> bool {
    if raw.len() > RECAP_AUTO_RAW_DISPLAY_MAX {
        return true;
    }
    summary.ends_with('\u{2026}') && summary.len() >= RECAP_MAX_CHARS
}

/// Clean a raw model recap into a single plain-text line with stray prefixes/quotes removed.
pub(crate) fn clean_recap_text(raw: &str) -> String {
    let mut out: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");

    for label in [
        "Recap —",
        "Recap—",
        "Recap -",
        "Recap:",
        "recap:",
        "Session recap:",
        "Summary:",
    ] {
        if let Some(rest) = out.strip_prefix(label) {
            out = rest.trim_start().to_owned();
            break;
        }
    }

    if out.len() >= 2 {
        let bytes = out.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            out = out[1..out.len() - 1].trim().to_owned();
        }
    }

    if out.len() > RECAP_MAX_CHARS {
        let cut = floor_char_boundary(&out, RECAP_MAX_CHARS);
        out.truncate(cut);
        out = out.trim_end().to_owned();
        out.push('\u{2026}');
    }

    out
}

/// Run an ephemeral `/btw` side question via Solaris tool-free sideband (zero history writeback).
pub async fn run_btw_probe(
    session: &Arc<Session>,
    conversation_id: &str,
    question: &str,
    model: Option<String>,
    effort: Option<String>,
) -> Result<String, String> {
    let conv = session
        .conversation(conversation_id)
        .map_err(|e| e.to_string())?;
    let directive = format!("{BTW_PROMPT_PREFIX}\n\nQuestion: {}", question.trim());
    let mut opts = SidebandOptions::new(directive).with_tools_mode(SidebandToolsMode::Disabled);
    opts.purpose = "btw".to_owned();
    opts.model = model;
    opts.effort = effort;
    let res = tokio::time::timeout(BTW_PROBE_TIMEOUT, conv.sideband(opts))
        .await
        .map_err(|_| "btw probe timed out".to_owned())?
        .map_err(|e| e.to_string())?;
    Ok(res
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_owned))
        .unwrap_or_default())
}

/// Generate a concise one-sentence plain-text recap via Solaris tool-free sideband.
pub(crate) async fn run_session_recap(
    session: &Arc<Session>,
    conversation_id: &str,
    model: Option<String>,
) -> Result<RecapOutput, String> {
    let conv = session
        .conversation(conversation_id)
        .map_err(|e| e.to_string())?;
    let mut opts = SidebandOptions::new(RECAP_PROMPT).with_tools_mode(SidebandToolsMode::Disabled);
    opts.purpose = "recap".to_owned();
    opts.model = model;
    let res = tokio::time::timeout(RECAP_TIMEOUT, conv.sideband(opts))
        .await
        .map_err(|_| "session recap timed out".to_owned())?
        .map_err(|e| e.to_string())?;
    let raw = res
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_owned))
        .unwrap_or_default();
    let summary = clean_recap_text(&raw);
    Ok(RecapOutput { raw, summary })
}

/// Generate a concise 5–10 word descriptive session title via Solaris tool-free sideband.
pub(crate) async fn run_session_title(
    session: &Arc<Session>,
    conversation_id: &str,
    user_message: &str,
    model: Option<String>,
) -> Result<String, String> {
    let clean_message = title_source_text(user_message);
    if clean_message.trim().is_empty() {
        return Err("empty user query for title generation".to_owned());
    }
    let conv = session
        .conversation(conversation_id)
        .map_err(|e| e.to_string())?;
    let directive = format!(
        "{SESSION_TITLE_PROMPT}\n\n<user_query>\n{clean_message}\n</user_query>"
    );
    let mut opts = SidebandOptions::new(directive).with_tools_mode(SidebandToolsMode::Disabled);
    opts.purpose = "session_title".to_owned();
    opts.model = model;
    opts.output_schema = Some(session_title_output_schema());
    let res = tokio::time::timeout(SESSION_TITLE_TIMEOUT, conv.sideband(opts))
        .await
        .map_err(|_| "session title generation timed out".to_owned())?
        .map_err(|e| e.to_string())?;
    let Some(val) = res else {
        return Err("session title sideband returned empty response".to_owned());
    };
    if let Some(title) = val
        .pointer("/output/session_title")
        .and_then(Value::as_str)
    {
        return normalize_title_candidate(title);
    }
    let raw_text = val.get("text").and_then(Value::as_str).unwrap_or_default();
    parse_session_title_output(raw_text)
}

/// Summarize a delegated child conversation's initial prompt into a concise 4–10 word task title
/// using Solaris tool-free sideband (zero main-history writeback).
pub(crate) async fn run_child_conversation_title(
    session: &Arc<Session>,
    conversation_id: &str,
    delegated_prompt: &str,
    model: Option<String>,
) -> Result<String, String> {
    let clean_prompt = title_source_text(delegated_prompt);
    if clean_prompt.trim().is_empty() {
        return Err("empty delegated prompt for child title generation".to_owned());
    }
    // Prefer running sideband on the child conversation itself when available; fall back to "main".
    let conv = session
        .conversation(conversation_id)
        .or_else(|_| session.conversation("main"))
        .map_err(|e| e.to_string())?;
    let directive = format!(
        "{CHILD_TITLE_PROMPT}\n\n<delegated_task>\n{clean_prompt}\n</delegated_task>"
    );
    let mut opts = SidebandOptions::new(directive).with_tools_mode(SidebandToolsMode::Disabled);
    opts.purpose = "child_title".to_owned();
    opts.model = model;
    opts.output_schema = Some(child_title_output_schema());
    let res = tokio::time::timeout(CHILD_TITLE_TIMEOUT, conv.sideband(opts))
        .await
        .map_err(|_| "child title generation timed out".to_owned())?
        .map_err(|e| e.to_string())?;
    let Some(val) = res else {
        return Err("child title sideband returned empty response".to_owned());
    };
    if let Some(title) = val.pointer("/output/task_title").and_then(Value::as_str) {
        let cleaned = normalize_title_candidate(title)?;
        return Ok(cleaned.chars().take(80).collect());
    }
    let raw_text = val.get("text").and_then(Value::as_str).unwrap_or_default();
    parse_child_title_output(raw_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_fallback_strips_system_reminders_and_caps_words() {
        let input = "<system-reminder>internal setup</system-reminder>   Fix   dashboard   shortcut   and   recap   duplication   across   iTerm2   Apple   Terminal   extra   words";
        assert_eq!(
            title_fallback_from_user_text(input),
            "Fix dashboard shortcut and recap duplication across iTerm2 Apple Terminal"
        );
    }

    #[test]
    fn parse_session_title_accepts_json_and_fenced_json() {
        assert_eq!(
            parse_session_title_output(r#"{"session_title":"  Fix   dashboard Ctrl+\\ shortcut  "}"#)
                .unwrap(),
            "Fix dashboard Ctrl+\\ shortcut"
        );
        assert_eq!(
            parse_session_title_output("```json\n{\"session_title\":\"修复终端标题更新\"}\n```")
                .unwrap(),
            "修复终端标题更新"
        );
        assert!(parse_session_title_output(r#"{"session_title":"   "}"#).is_err());
        assert!(parse_session_title_output(r#"{"other":"x"}"#).is_err());
    }

    #[test]
    fn recap_gate_enforces_manual_and_auto_invariants() {
        // Empty session fails both manual and auto.
        assert!(recap_gate(0, 0, false, true).is_err());
        assert!(recap_gate(0, 0, true, true).is_err());

        // Manual recap allowed after 1 turn even if repeated or not idle.
        assert!(recap_gate(1, 0, false, false).is_ok());
        assert!(recap_gate(1, 1, false, false).is_ok());

        // Auto recap requires >= MIN_TURNS_FOR_AUTO_RECAP, new turn since last, and idle_ok.
        assert!(recap_gate(1, 0, true, true).is_err());
        assert!(recap_gate(2, 0, true, true).is_err());
        assert!(recap_gate(3, 0, true, false).is_err());
        assert!(recap_gate(3, 3, true, true).is_err());
        assert!(recap_gate(3, 0, true, true).is_ok());
        assert!(recap_gate(4, 3, true, true).is_ok());
    }

    #[test]
    fn clean_recap_strips_prefixes_quotes_and_collapses_whitespace() {
        assert_eq!(
            clean_recap_text("Recap — \"We fixed   the\n\nduplicate recap bug.\""),
            "We fixed the duplicate recap bug."
        );
        assert_eq!(
            clean_recap_text("Session recap: You asked about Ctrl+\\ routing."),
            "You asked about Ctrl+\\ routing."
        );
    }

    #[test]
    fn auto_long_tail_recap_is_suppressed() {
        let long_raw = "x".repeat(RECAP_AUTO_RAW_DISPLAY_MAX + 1);
        assert!(should_suppress_auto_recap_display(&long_raw, "short"));
        assert!(!should_suppress_auto_recap_display("short recap", "short recap"));
    }

    #[test]
    fn fallback_title_seed_rejects_blank_reminders_and_placeholders() {
        assert_eq!(fallback_title_seed(""), None);
        assert_eq!(fallback_title_seed("   \n\t  "), None);
        assert_eq!(
            fallback_title_seed("<system-reminder>internal context only</system-reminder>"),
            None
        );
        assert_eq!(fallback_title_seed("Untitled session"), None);
        assert_eq!(fallback_title_seed("New session"), None);
        assert_eq!(
            fallback_title_seed(
                "<system-reminder>ignore me</system-reminder>\nFix session naming\nacross resume"
            ),
            Some("Fix session naming across resume".to_owned())
        );
        // Sideband LLM candidate parser must also reject reserved placeholders so a model
        // response cannot poison a valid fallback title.
        assert!(parse_session_title_output(r#"{"session_title":"Untitled session"}"#).is_err());
        assert!(parse_session_title_output(r#"{"session_title":"New session"}"#).is_err());
        assert!(parse_session_title_output(r#"{"session_title":"  untitled session  "}"#).is_err());
    }
}
