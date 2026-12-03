//! `/help` -- open the command palette or keyboard shortcuts cheatsheet.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};

/// Open the command palette or keyboard shortcuts reference.
pub struct HelpCommand;

impl SlashCommand for HelpCommand {
    fn name(&self) -> &str {
        "help"
    }

    fn description(&self) -> &str {
        "Browse commands and keyboard shortcuts"
    }

    fn usage(&self) -> &str {
        "/help [shortcuts]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[shortcuts]")
    }

    fn suggest_args(&self, _ctx: &AppCtx, args_query: &str) -> Option<Vec<ArgItem>> {
        let q = args_query.trim_start();
        if q.contains(char::is_whitespace) {
            return None;
        }
        Some(vec![ArgItem {
            display: "shortcuts".into(),
            match_text: "shortcuts keys keybindings".into(),
            insert_text: "shortcuts".into(),
            description: "Show keyboard shortcuts cheatsheet".into(),
        }])
    }

    fn run(&self, _ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let trimmed = args.trim().to_ascii_lowercase();
        match trimmed.as_str() {
            "" => CommandResult::Action(Action::OpenCommandPalette),
            "shortcuts" | "keys" => CommandResult::Action(Action::OpenShortcutsHelp),
            other => CommandResult::Error(format!(
                "Unknown help topic: {other}. Use /help or /help shortcuts"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::model_state::ModelState;
    use crate::app::bundle::BundleState;
    use crate::settings::PagerLocalSnapshot;

    static DEFAULT_BUNDLE_STATE: BundleState = BundleState {
        has_cache: false,
        version: String::new(),
        agents: Vec::new(),
        skills: Vec::new(),
    };

    #[test]
    fn dispatches_open_command_palette_and_shortcuts() {
        let models = ModelState::default();
        let mut ctx = CommandExecCtx {
            models: &models,
            session_id: None,
            bundle_state: &DEFAULT_BUNDLE_STATE,
            screen_mode: crate::app::ScreenMode::Minimal,
            pager_state: PagerLocalSnapshot::default(),
        };
        assert!(matches!(
            HelpCommand.run(&mut ctx, ""),
            CommandResult::Action(Action::OpenCommandPalette)
        ));
        assert!(matches!(
            HelpCommand.run(&mut ctx, "shortcuts"),
            CommandResult::Action(Action::OpenShortcutsHelp)
        ));
    }
}
