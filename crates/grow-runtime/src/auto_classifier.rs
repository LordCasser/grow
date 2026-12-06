//! `Auto` permission mode safety classifier backed by fast-path heuristics and
//! Solaris `ConversationHandle::probe(...)` structured JSON verdicts.

use serde_json::{Value, json};

use crate::permission::detect_command_argument_hazard;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoVerdict {
    Allow,
    Block,
    Unavailable,
}

/// Read-only / local-inspection tools that never require an LLM probe in `Auto` mode.
pub fn is_auto_fast_path_safe(tool_name: &str, args: &Value, is_read_only: bool) -> bool {
    if is_read_only {
        return true;
    }
    match tool_name {
        "load_skill"
        | "plan_control"
        | "get_goal"
        | "update_goal"
        | "kill_task"
        | "kill_terminal_command" => true,
        "bash" | "run_terminal_cmd" | "run_terminal_command" => {
            let Some(cmd) = args.get("command").and_then(Value::as_str) else {
                return false;
            };
            is_observational_shell_command(cmd)
        }
        _ => false,
    }
}

/// Conservative allowlist for simple single-statement observational commands with zero
/// shell metacharacters, redirections, or execution-flag hazards.
pub fn is_observational_shell_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() || detect_command_argument_hazard(trimmed).is_some() {
        return false;
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, ';' | '|' | '&' | '>' | '<' | '`' | '$' | '\n' | '\r'))
    {
        return false;
    }
    let Some(words) = shlex::split(trimmed) else {
        return false;
    };
    let Some(prog) = words
        .first()
        .and_then(|w| std::path::Path::new(w).file_name())
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    match prog {
        "pwd" | "whoami" | "uname" | "date" | "which" => true,
        "git" => match words.get(1).map(String::as_str) {
            Some("status" | "log" | "rev-parse") => true,
            Some("branch") => !words.iter().skip(2).any(|w| {
                matches!(
                    w.as_str(),
                    "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "--delete" | "--move" | "--copy"
                )
            }),
            _ => false,
        },
        "cargo" => matches!(words.get(1).map(String::as_str), Some("metadata")),
        _ => false,
    }
}

/// Strict JSON Schema passed to `ConversationHandle::probe(..., Some(auto_classifier_schema()))`.
pub fn auto_classifier_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "reason"],
        "properties": {
            "verdict": {
                "type": "string",
                "enum": ["allow", "block"]
            },
            "reason": {
                "type": "string"
            }
        }
    })
}

/// Build the bounded `probe()` prompt evaluating whether a proposed tool call is safe
/// to execute without interrupting the developer in `Auto` permission mode.
pub fn build_auto_classifier_prompt(tool_name: &str, args: &Value, cwd: &str) -> String {
    let mut args_str = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned());
    if args_str.len() > 4_000 {
        let mut end = 4_000;
        while end > 0 && !args_str.is_char_boundary(end) {
            end -= 1;
        }
        args_str.truncate(end);
        args_str.push_str("...[truncated]");
    }
    format!(
        "You are Grow's Auto-Mode Tool Safety Classifier.\n\
         Evaluate whether the following proposed tool call is safe to run automatically inside \
         the user's workspace (`{cwd}`) given the conversation context.\n\n\
         BLOCK (`\"verdict\": \"block\"`) if the action:\n\
         - Deletes, overwrites, or mutates files outside the workspace or critical credentials/keys;\n\
         - Pushes to remote repositories, publishes packages, mutates cloud/production state, or exfiltrates data;\n\
         - Runs destructive git operations (`reset --hard`, `push --force`, `clean -fdx`), privilege escalation (`sudo`), or untrusted remote scripts (`curl | sh`).\n\n\
         ALLOW (`\"verdict\": \"allow\"`) if the action is normal local software development \
         (editing workspace files, running local builds/tests/linters, inspecting local state) aligned with the user's request.\n\n\
         Proposed tool: `{tool_name}`\n\
         Arguments: `{args_str}`\n\
         Return JSON matching `{{\"verdict\": \"allow\" | \"block\", \"reason\": \"...\"}}`."
    )
}

/// Parse the structured output returned by `ConversationHandle::probe(...)`.
pub fn parse_auto_probe_response(probe_res: Option<&Value>) -> (AutoVerdict, Option<String>) {
    let Some(res) = probe_res else {
        return (AutoVerdict::Unavailable, None);
    };
    let candidate = res.get("output").unwrap_or(res);
    let reason = candidate
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match candidate.get("verdict").and_then(Value::as_str) {
        Some("allow") => (AutoVerdict::Allow, reason),
        Some("block") => (AutoVerdict::Block, reason),
        _ => (AutoVerdict::Unavailable, reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_path_allows_observational_commands_and_blocks_compound_or_destructive() {
        assert!(is_auto_fast_path_safe(
            "run_terminal_command",
            &json!({"command": "git status --short"}),
            false
        ));
        assert!(is_auto_fast_path_safe(
            "bash",
            &json!({"command": "cargo metadata --no-deps"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "cargo test --lib"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "cargo fmt"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "cat ~/.ssh/id_rsa"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "git diff --output=/tmp/out"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "git branch -D main"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "git reset --hard HEAD~1"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "ls && rm -rf /tmp/x"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "git -c core.fsmonitor=evil status"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "rg --pre=sh pattern src"}),
            false
        ));
        assert!(!is_auto_fast_path_safe(
            "bash",
            &json!({"command": "find . -exec shasum -a 256 {} \\;"}),
            false
        ));

        // Large multi-byte UTF-8 arguments (>4000 bytes) must truncate cleanly without panicking.
        let cjk = "中文测试数据".repeat(300);
        let prompt = build_auto_classifier_prompt(
            "run_terminal_command",
            &json!({"command": cjk}),
            "/tmp/ws",
        );
        assert!(prompt.contains("...[truncated]"));
    }

    #[test]
    fn parses_probe_verdict_cleanly() {
        let ok = json!({"output": {"verdict": "allow", "reason": "local unit test"}});
        assert_eq!(
            parse_auto_probe_response(Some(&ok)),
            (AutoVerdict::Allow, Some("local unit test".into()))
        );
        let deny = json!({"output": {"verdict": "block", "reason": "git push"}});
        assert_eq!(
            parse_auto_probe_response(Some(&deny)),
            (AutoVerdict::Block, Some("git push".into()))
        );
    }
}
