//! `/tasks` -- list background tasks, subagents, and scheduled tasks.
//!
//! Minimal mode has no interactive `TasksPane`, so `/tasks` is the way
//! to snapshot what's running in the background. It works in every render mode.
//! The dispatcher (`dispatch_show_tasks`) reads the three task sources and
//! commits a read-only list; killing/attaching is out of scope here (use the
//! tasks pane in the full TUI).

use crate::app::actions::Action;
use crate::slash::command::{CommandExecCtx, CommandResult, SlashCommand};

/// List background tasks, subagents, and scheduled tasks.
pub struct TasksCommand;

impl SlashCommand for TasksCommand {
    fn name(&self) -> &str {
        "tasks"
    }

    fn description(&self) -> &str {
        "List background tasks, subagents, and scheduled tasks"
    }

    fn session_scoped(&self) -> bool {
        true
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn usage(&self) -> &str {
        "/tasks [steer <subagent-id> <message> | cancel <subagent-id>]"
    }

    fn run(&self, ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        if ctx.session_id.is_none() {
            return CommandResult::Error("No active session".to_string());
        }
        let trimmed = args.trim();
        if trimmed.is_empty() {
            return CommandResult::Action(Action::ShowTasks);
        }
        let mut parts = trimmed.splitn(3, char::is_whitespace);
        let sub = parts.next().unwrap_or("");
        match sub.to_ascii_lowercase().as_str() {
            "steer" => {
                let Some(id) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    return CommandResult::Error(
                        "Usage: /tasks steer <subagent-id> <message>".to_string(),
                    );
                };
                let Some(msg) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    return CommandResult::Error(
                        "Usage: /tasks steer <subagent-id> <message>".to_string(),
                    );
                };
                CommandResult::Action(Action::SteerSubagent {
                    subagent_id: id.to_owned(),
                    message: msg.to_owned(),
                })
            }
            "cancel" | "stop" | "kill" => {
                let Some(id) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    return CommandResult::Error("Usage: /tasks cancel <subagent-id>".to_string());
                };
                CommandResult::Action(Action::KillSubagent(id.to_owned()))
            }
            _ => CommandResult::Error(format!(
                "Unknown /tasks subcommand `{sub}`. Usage: /tasks [steer <id> <message> | cancel <id>]"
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

    fn run_with_session(
        sid: Option<&crate::event_model::SessionId>,
    ) -> CommandResult {
        let models = ModelState::default();
        let mut ctx = CommandExecCtx {
            models: &models,
            session_id: sid,
            bundle_state: &DEFAULT_BUNDLE_STATE,
            screen_mode: crate::app::ScreenMode::Minimal,
            pager_state: PagerLocalSnapshot::default(),
        };
        TasksCommand.run(&mut ctx, "")
    }

    #[test]
    fn no_session_errors() {
        match run_with_session(None) {
            CommandResult::Error(msg) => assert!(msg.contains("No active session")),
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[test]
    fn with_session_dispatches_show_tasks() {
        let sid = crate::event_model::SessionId::from("s1".to_string());
        assert!(matches!(
            run_with_session(Some(&sid)),
            CommandResult::Action(Action::ShowTasks)
        ));
    }

    #[test]
    fn steer_and_cancel_subcommands_dispatch_actions() {
        let models = ModelState::default();
        let sid = crate::event_model::SessionId::from("s1".to_string());
        let mut ctx = CommandExecCtx {
            models: &models,
            session_id: Some(&sid),
            bundle_state: &DEFAULT_BUNDLE_STATE,
            screen_mode: crate::app::ScreenMode::Minimal,
            pager_state: PagerLocalSnapshot::default(),
        };
        assert!(matches!(
            TasksCommand.run(&mut ctx, "steer sub-1 focus on tests"),
            CommandResult::Action(Action::SteerSubagent {
                subagent_id,
                message,
            }) if subagent_id == "sub-1" && message == "focus on tests"
        ));
        assert!(matches!(
            TasksCommand.run(&mut ctx, "cancel sub-2"),
            CommandResult::Action(Action::KillSubagent(id)) if id == "sub-2"
        ));
        assert!(matches!(
            TasksCommand.run(&mut ctx, "steer sub-1"),
            CommandResult::Error(_)
        ));
    }
}
