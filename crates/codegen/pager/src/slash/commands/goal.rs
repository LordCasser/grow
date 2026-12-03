//! `/goal` — set or manage the session Goal.

use crate::slash::command::{
    AppCtx, ArgItem, CommandExecCtx, CommandResult, HostCommandRequest, SlashCommand,
};

pub struct GoalCommand;

impl SlashCommand for GoalCommand {
    fn name(&self) -> &str {
        "goal"
    }

    fn description(&self) -> &str {
        "Set or manage the session Goal"
    }

    fn usage(&self) -> &str {
        "/goal [set <objective> | edit <objective> | budget <tokens|none> | pause | resume | status | clear]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn session_scoped(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[set|edit|budget|pause|resume|status|clear]")
    }

    fn visible(&self, ctx: &AppCtx) -> bool {
        ctx.goal_available || ctx.current_goal_objective.is_some()
    }

    fn suggest_args(&self, ctx: &AppCtx, args_query: &str) -> Option<Vec<ArgItem>> {
        let t = args_query.trim_start();
        if t == "edit" || t.starts_with("edit ") {
            let typed_objective = t.strip_prefix("edit").unwrap_or_default().trim_start();
            if typed_objective.is_empty()
                && let Some(objective) = ctx
                    .current_goal_objective
                    .filter(|objective| !objective.trim().is_empty())
            {
                return Some(vec![ArgItem {
                    display: objective.to_string(),
                    match_text: format!("edit {objective}"),
                    insert_text: format!("edit {objective}"),
                    description: "Edit the current goal objective".into(),
                }]);
            }
            return None;
        }
        if t == "set" || t.starts_with("set ") || t == "budget" || t.starts_with("budget ") {
            return None;
        }

        let has_unfinished_goal = ctx.current_goal_objective.is_some();
        let mut items = Vec::new();
        if !has_unfinished_goal {
            items.push(ArgItem {
                display: "set".into(),
                match_text: "set".into(),
                insert_text: "set ".into(),
                description: if ctx.behavior_mode == tools::types::BehaviorId::Goal {
                    "Set the Goal objective".into()
                } else {
                    "Switch to Goal and set its objective".into()
                },
            });
        }
        if has_unfinished_goal {
            items.push(ArgItem {
                display: "edit".into(),
                match_text: "edit".into(),
                insert_text: "edit ".into(),
                description: "Revise and reactivate the current objective".into(),
            });
            items.push(ArgItem {
                display: "budget".into(),
                match_text: "budget".into(),
                insert_text: "budget ".into(),
                description: "Adjust the goal token budget".into(),
            });
            items.push(ArgItem {
                display: "status".into(),
                match_text: "status".into(),
                insert_text: "status".into(),
                description: "Show goal status".into(),
            });
            items.push(ArgItem {
                display: "pause".into(),
                match_text: "pause".into(),
                insert_text: "pause".into(),
                description: "Pause the goal".into(),
            });
            items.push(ArgItem {
                display: "resume".into(),
                match_text: "resume restart".into(),
                insert_text: "resume".into(),
                description: "Resume automatic Goal continuation".into(),
            });
            items.push(ArgItem {
                display: "clear".into(),
                match_text: "clear".into(),
                insert_text: "clear".into(),
                description: "Clear the goal".into(),
            });
        } else {
            items.push(ArgItem {
                display: "status".into(),
                match_text: "status".into(),
                insert_text: "status".into(),
                description: "Show goal status".into(),
            });
        }
        Some(items)
    }

    fn run(&self, _ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let trimmed = args.trim();
        let command = if trimmed.is_empty() {
            "/goal status".to_owned()
        } else {
            format!("/goal {trimmed}")
        };
        CommandResult::HostCommand(HostCommandRequest::new(command, self.description()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::model_state::ModelState;
    use crate::app::bundle::BundleState;
    use crate::settings::PagerLocalSnapshot;

    fn exec_ctx<'a>(models: &'a ModelState, bundle: &'a BundleState) -> CommandExecCtx<'a> {
        CommandExecCtx {
            models,
            session_id: None,
            bundle_state: bundle,
            screen_mode: crate::app::ScreenMode::Fullscreen,
            pager_state: PagerLocalSnapshot::default(),
        }
    }

    #[test]
    fn goal_dispatches_host_command_with_default_status() {
        let models = ModelState::default();
        let bundle = BundleState::default();
        let mut ctx = exec_ctx(&models, &bundle);
        assert!(matches!(
            GoalCommand.run(&mut ctx, ""),
            CommandResult::HostCommand(req) if req.command == "/goal status"
        ));
        assert!(matches!(
            GoalCommand.run(&mut ctx, "set ship v3"),
            CommandResult::HostCommand(req) if req.command == "/goal set ship v3"
        ));
        assert!(matches!(
            GoalCommand.run(&mut ctx, "pause"),
            CommandResult::HostCommand(req) if req.command == "/goal pause"
        ));
    }

    #[test]
    fn goal_suggest_args_offers_set_or_active_controls() {
        let models = ModelState::default();
        let ctx_idle = AppCtx {
            models: &models,
            agents: &[],
            current_agent: None,
            behavior_mode: tools::types::BehaviorId::Normal,
            goal_available: true,
            current_goal_objective: None,
            auto_permission_available: false,
            current_permission: "ask",
            cwd: std::path::Path::new("."),
            screen_mode: crate::app::ScreenMode::Fullscreen,
        };
        let idle_items = GoalCommand.suggest_args(&ctx_idle, "").unwrap();
        assert!(idle_items.iter().any(|i| i.display == "set"));
        assert!(!idle_items.iter().any(|i| i.display == "pause"));

        let ctx_goal_empty = AppCtx {
            behavior_mode: tools::types::BehaviorId::Goal,
            current_goal_objective: None,
            ..ctx_idle
        };
        let goal_empty_items = GoalCommand.suggest_args(&ctx_goal_empty, "").unwrap();
        assert!(
            goal_empty_items.iter().any(|i| i.display == "set"),
            "/goal in Goal mode without active objective must still offer set: {goal_empty_items:?}"
        );
        assert!(goal_empty_items.iter().any(|i| i.display == "status"));

        let ctx_active = AppCtx {
            current_goal_objective: Some("Ship Grow v3"),
            behavior_mode: tools::types::BehaviorId::Goal,
            ..ctx_idle
        };
        let active_items = GoalCommand.suggest_args(&ctx_active, "").unwrap();
        assert!(active_items.iter().any(|i| i.display == "edit"));
        assert!(active_items.iter().any(|i| i.display == "pause"));
        assert!(active_items.iter().any(|i| i.display == "resume"));
        assert!(active_items.iter().any(|i| i.display == "clear"));

        let prefill = GoalCommand.suggest_args(&ctx_active, "edit ").unwrap();
        assert_eq!(prefill.len(), 1);
        assert_eq!(prefill[0].insert_text, "edit Ship Grow v3");
    }
}
