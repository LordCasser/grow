//! `/extensions` — unified entry for MCP servers, Skills, and lifecycle Hooks.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};
use crate::views::extensions_modal::ExtensionsTab;

pub struct ExtensionsCommand;

impl SlashCommand for ExtensionsCommand {
    fn name(&self) -> &str {
        "extensions"
    }

    fn description(&self) -> &str {
        "Manage MCP servers, skills, and lifecycle hooks"
    }

    fn usage(&self) -> &str {
        "/extensions [mcps | skills | hooks]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[mcps|skills|hooks]")
    }

    fn suggest_args(&self, _ctx: &AppCtx, args_query: &str) -> Option<Vec<ArgItem>> {
        let q = args_query.trim_start();
        if q.contains(char::is_whitespace) {
            return None;
        }
        Some(vec![
            ArgItem {
                display: "mcps".into(),
                match_text: "mcps mcp servers".into(),
                insert_text: "mcps".into(),
                description: "Manage MCP servers and tools".into(),
            },
            ArgItem {
                display: "skills".into(),
                match_text: "skills".into(),
                insert_text: "skills".into(),
                description: "Browse and toggle available skills".into(),
            },
            ArgItem {
                display: "hooks".into(),
                match_text: "hooks lifecycle".into(),
                insert_text: "hooks".into(),
                description: "Manage lifecycle hooks".into(),
            },
        ])
    }

    fn run(&self, _ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let tab = match args.trim().to_ascii_lowercase().as_str() {
            "" | "mcps" | "mcp" => ExtensionsTab::McpServers,
            "skills" | "skill" => ExtensionsTab::Skills,
            "hooks" | "hook" => ExtensionsTab::Hooks,
            other => {
                return CommandResult::Error(format!(
                    "Unknown extensions tab: {other}. Use /extensions [mcps|skills|hooks]"
                ));
            }
        };
        CommandResult::Action(Action::OpenExtensionsModal {
            tab,
            trigger: diagnostics::events::ExtensionsModalTrigger::SlashCommand,
        })
    }
}
