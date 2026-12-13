//! `/extensions` and the direct commands for each tab of the same modal.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};
use crate::views::extensions_modal::ExtensionsTab;

impl SlashCommand for ExtensionsTab {
    fn name(&self) -> &str {
        match self {
            Self::McpServers => "mcps",
            Self::Skills => "skills",
            Self::Hooks => "hooks",
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::McpServers => "Manage MCP servers and tools",
            Self::Skills => "Browse and toggle available skills",
            Self::Hooks => "Manage lifecycle hooks",
        }
    }

    fn usage(&self) -> &str {
        match self {
            Self::McpServers => "/mcps",
            Self::Skills => "/skills",
            Self::Hooks => "/hooks",
        }
    }

    fn run(&self, _ctx: &mut CommandExecCtx, _args: &str) -> CommandResult {
        CommandResult::Action(Action::OpenExtensionsModal {
            tab: *self,
            trigger: diagnostics::events::ExtensionsModalTrigger::SlashCommand,
        })
    }
}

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
        Some(
            [
                (ExtensionsTab::McpServers, "mcps mcp servers"),
                (ExtensionsTab::Skills, "skills"),
                (ExtensionsTab::Hooks, "hooks lifecycle"),
            ]
            .into_iter()
            .map(|(tab, keywords)| ArgItem {
                display: tab.name().into(),
                match_text: keywords.into(),
                insert_text: tab.name().into(),
                description: tab.description().into(),
            })
            .collect(),
        )
    }

    fn run(&self, ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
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
        tab.run(ctx, "")
    }
}
