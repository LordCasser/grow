//! `/usage` — session token/cost usage and context breakdown.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};

pub struct UsageCommand;

impl SlashCommand for UsageCommand {
    fn name(&self) -> &str {
        "usage"
    }

    fn description(&self) -> &str {
        "View usage or context breakdown"
    }

    fn usage(&self) -> &str {
        "/usage [context]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[context]")
    }

    fn suggest_args(&self, _ctx: &AppCtx, args_query: &str) -> Option<Vec<ArgItem>> {
        let q = args_query.trim_start();
        if q.contains(char::is_whitespace) {
            return None;
        }
        Some(vec![ArgItem {
            display: "context".into(),
            match_text: "context tokens".into(),
            insert_text: "context".into(),
            description: "View context window token breakdown".into(),
        }])
    }

    fn run(&self, ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let arg = args.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" => CommandResult::Action(Action::ShowUsage),
            "context" => {
                if ctx.session_id.is_none() {
                    return CommandResult::Error("No active session".to_string());
                }
                CommandResult::Action(Action::ShowContextInfo)
            }
            _ => CommandResult::Error(format!(
                "Unknown argument: {arg}. Use /usage or /usage context"
            )),
        }
    }
}
