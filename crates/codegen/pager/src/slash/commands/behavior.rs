//! `/behavior` — choose how the primary Agent advances the task.

use crate::app::actions::Action;
use crate::slash::command::{AppCtx, ArgItem, CommandExecCtx, CommandResult, SlashCommand};
use tools::types::BehaviorId;

pub(crate) fn available_modes(ctx: &AppCtx<'_>) -> Vec<(BehaviorId, &'static str, &'static str)> {
    let mut modes = vec![
        (
            BehaviorId::Normal,
            "Normal",
            "Direct execution without a specialized collaboration protocol",
        ),
        (
            BehaviorId::Orchestrator,
            "Orchestrator",
            "Built-in coordinator that delegates work to subagents and lands isolated worktrees",
        ),
        (
            BehaviorId::Plan,
            "Plan",
            "Draft a complete plan, wait for approval, then execute it",
        ),
    ];
    if ctx.goal_available {
        modes.push((
            BehaviorId::Goal,
            "Goal",
            "Keep pursuing one long-term objective across idle continuations",
        ));
    }
    modes
}

pub(crate) fn behavior_items(
    ctx: &AppCtx<'_>,
    prefix: Option<&str>,
    include_keep_current: bool,
) -> Vec<ArgItem> {
    let mut items = Vec::new();
    if include_keep_current {
        let insert_text = prefix.unwrap_or_default().trim().to_string();
        items.push(ArgItem {
            display: "Keep current Behavior".to_string(),
            match_text: "keep current behavior unchanged".to_string(),
            insert_text,
            description: "Switch Agent without changing Behavior".to_string(),
        });
    }
    items.extend(
        available_modes(ctx)
            .into_iter()
            .map(|(mode, label, description)| {
                let mode_id = mode.as_id();
                ArgItem {
                    display: if mode == ctx.behavior_mode {
                        format!("{label} (current)")
                    } else {
                        label.to_string()
                    },
                    match_text: format!("{label} {mode_id} {description}"),
                    insert_text: prefix
                        .map(|prefix| format!("{} {mode_id}", prefix.trim()))
                        .unwrap_or_else(|| mode_id.to_string()),
                    description: description.to_string(),
                }
            }),
    );
    items
}

pub struct BehaviorCommand;

impl SlashCommand for BehaviorCommand {
    fn name(&self) -> &str {
        "behavior"
    }
    fn description(&self) -> &str {
        "Choose how the primary Agent advances the task"
    }
    fn usage(&self) -> &str {
        "/behavior [normal|orchestrator|plan|goal]"
    }
    fn takes_args(&self) -> bool {
        true
    }
    fn session_scoped(&self) -> bool {
        true
    }
    fn offered_when_session_less(&self) -> bool {
        true
    }
    fn arg_placeholder(&self) -> Option<&str> {
        Some("[behavior]")
    }

    fn suggest_args(&self, ctx: &AppCtx, _args_query: &str) -> Option<Vec<ArgItem>> {
        Some(behavior_items(ctx, None, false))
    }

    fn run(&self, ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        let id = args.trim();
        if id.is_empty() {
            return CommandResult::Action(Action::OpenCommandPicker {
                command: "behavior".to_string(),
                args_query: String::new(),
            });
        }
        let normalized = id.to_ascii_lowercase();
        let mode = match normalized.as_str() {
            "normal" => BehaviorId::Normal,
            "orchestrator" => BehaviorId::Orchestrator,
            "plan" => BehaviorId::Plan,
            "goal" => BehaviorId::Goal,
            _ => return CommandResult::Error(format!("Unknown or unavailable Behavior: {id}")),
        };
        let unavailable = match mode {
            BehaviorId::Goal => !ctx.pager_state.goal_available,
            _ => false,
        };
        if unavailable {
            return CommandResult::Error(format!("Unknown or unavailable Behavior: {id}"));
        }
        CommandResult::Action(Action::SetBehaviorMode(mode))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::model_state::ModelState;

    fn ctx_with_all_behaviors(models: &ModelState) -> AppCtx<'_> {
        AppCtx {
            models,
            agents: &[],
            current_agent: None,
            behavior_mode: tools::types::BehaviorId::Normal,
            goal_available: true,
            current_goal_objective: None,
            auto_permission_available: false,
            current_permission: "ask",
            cwd: std::path::Path::new("."),
            screen_mode: crate::app::ScreenMode::Inline,
        }
    }

    #[test]
    fn behavior_items_lists_all_v3_behaviors() {
        let state = ModelState::default();
        let ctx = ctx_with_all_behaviors(&state);
        let items = behavior_items(&ctx, None, false);

        let by_wire_id = |id: &str| {
            items
                .iter()
                .find(|i| i.insert_text == id)
                .unwrap_or_else(|| panic!("missing behavior item with wire id {id}"))
        };

        assert_eq!(by_wire_id("normal").display, "Normal (current)");
        assert_eq!(by_wire_id("orchestrator").display, "Orchestrator");
        assert_eq!(by_wire_id("plan").display, "Plan");
        assert_eq!(by_wire_id("goal").display, "Goal");
        assert_eq!(items.len(), 4);
    }

    fn exec_ctx<'a>(
        models: &'a ModelState,
        bundle: &'a crate::app::bundle::BundleState,
        goal_available: bool,
    ) -> CommandExecCtx<'a> {
        CommandExecCtx {
            models,
            session_id: None,
            bundle_state: bundle,
            screen_mode: crate::app::ScreenMode::Inline,
            pager_state: crate::settings::PagerLocalSnapshot {
                goal_available,
                ..crate::settings::PagerLocalSnapshot::default()
            },
        }
    }

    fn run_in_ctx(
        models: &ModelState,
        bundle: &crate::app::bundle::BundleState,
        args: &str,
    ) -> CommandResult {
        let mut ctx = exec_ctx(models, bundle, true);
        BehaviorCommand.run(&mut ctx, args)
    }

    #[test]
    fn behavior_run_parses_canonical_wire_ids() {
        let state = ModelState::default();
        let bundle = crate::app::bundle::BundleState::default();
        assert!(matches!(
            run_in_ctx(&state, &bundle, "normal"),
            CommandResult::Action(Action::SetBehaviorMode(BehaviorId::Normal))
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "orchestrator"),
            CommandResult::Action(Action::SetBehaviorMode(BehaviorId::Orchestrator))
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "ORCHESTRATOR"),
            CommandResult::Action(Action::SetBehaviorMode(BehaviorId::Orchestrator))
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "clarify"),
            CommandResult::Error(_)
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "ask"),
            CommandResult::Error(_)
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "workflow"),
            CommandResult::Error(_)
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "PLAN"), // case-insensitive, as before
            CommandResult::Action(Action::SetBehaviorMode(BehaviorId::Plan))
        ));
        assert!(matches!(
            run_in_ctx(&state, &bundle, "goal"),
            CommandResult::Action(Action::SetBehaviorMode(BehaviorId::Goal))
        ));
    }

    #[test]
    fn behavior_run_rejects_legacy_default_id() {
        let state = ModelState::default();
        let bundle = crate::app::bundle::BundleState::default();
        assert!(matches!(
            run_in_ctx(&state, &bundle, "default"),
            CommandResult::Error(msg) if msg.contains("Unknown or unavailable Behavior: default")
        ));
    }

    #[test]
    fn behavior_run_rejects_unavailable_modes() {
        let state = ModelState::default();
        let bundle = crate::app::bundle::BundleState::default();
        let mut ctx = exec_ctx(&state, &bundle, false);
        assert!(matches!(
            BehaviorCommand.run(&mut ctx, "goal"),
            CommandResult::Error(msg) if msg.contains("Unknown or unavailable Behavior")
        ));
    }
}
