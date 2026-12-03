//! `/resume` -- resume a previous session, search history, or recall prompts.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};

pub struct ResumeCommand;

impl SlashCommand for ResumeCommand {
    fn name(&self) -> &str {
        "resume"
    }

    fn description(&self) -> &str {
        "Resume a previous session or search history (--prompts for prompt recall)"
    }

    fn usage(&self) -> &str {
        "/resume [query | --prompts]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[query | --prompts]")
    }

    fn suggest_args(&self, _ctx: &AppCtx, args_query: &str) -> Option<Vec<ArgItem>> {
        let q = args_query.trim_start();
        if q.contains(char::is_whitespace) {
            return None;
        }
        Some(vec![ArgItem {
            display: "--prompts".into(),
            match_text: "--prompts prompts history".into(),
            insert_text: "--prompts".into(),
            description: "Search and recall previous input prompts".into(),
        }])
    }

    fn run(&self, _ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let query = args.trim();
        if query == "--prompts" {
            CommandResult::Action(Action::OpenHistorySearch)
        } else {
            CommandResult::Action(Action::ShowSessionPicker {
                query: query.to_owned(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::model_state::ModelState;
    use crate::app::bundle::BundleState;
    use crate::settings::PagerLocalSnapshot;

    fn make_ctx<'a>(models: &'a ModelState, bundle: &'a BundleState) -> CommandExecCtx<'a> {
        CommandExecCtx {
            models,
            session_id: None,
            bundle_state: bundle,
            screen_mode: crate::app::ScreenMode::Inline,
            pager_state: PagerLocalSnapshot::default(),
        }
    }

    #[test]
    fn prompts_flag_opens_prompt_recall() {
        let models = ModelState::default();
        let bundle = BundleState::default();
        let mut ctx = make_ctx(&models, &bundle);
        assert!(matches!(
            ResumeCommand.run(&mut ctx, "--prompts"),
            CommandResult::Action(Action::OpenHistorySearch)
        ));
    }

    #[test]
    fn empty_or_query_opens_session_picker() {
        let models = ModelState::default();
        let bundle = BundleState::default();
        let mut ctx = make_ctx(&models, &bundle);
        for (args, expected) in [
            ("", ""),
            ("  deployment error  ", "deployment error"),
            ("历史结果", "历史结果"),
        ] {
            assert!(matches!(
                ResumeCommand.run(&mut ctx, args),
                CommandResult::Action(Action::ShowSessionPicker { query }) if query == expected
            ));
        }
    }
}
