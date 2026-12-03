//! `/limits` — inspect or update durable Solaris session hard limits (`>= 1`).
//!
//! Decoupled from resettable soft Goal budgets: limits updated here persist on
//! the session via `Session::update_limits` (surviving `/fork` and `/rewind`)
//! and accept only positive integers (`>= 1`).

use crate::app::actions::Action;
use crate::slash::command::{CommandExecCtx, CommandResult, SlashCommand};

pub struct LimitsCommand;

impl SlashCommand for LimitsCommand {
    fn name(&self) -> &str {
        "limits"
    }

    fn description(&self) -> &str {
        "Inspect or update durable session hard limits (>= 1)"
    }

    fn usage(&self) -> &str {
        "/limits [key=value ...]"
    }

    fn takes_args(&self) -> bool {
        true
    }

    fn session_scoped(&self) -> bool {
        true
    }

    fn arg_placeholder(&self) -> Option<&str> {
        Some("[key=value ...]")
    }

    fn run(&self, ctx: &mut CommandExecCtx, args: &str) -> CommandResult {
        if ctx.session_id.is_none() {
            return CommandResult::Error("No active session".to_string());
        }
        let trimmed = args.trim();
        if trimmed.is_empty() {
            return CommandResult::Action(Action::SessionLimits(None));
        }
        match grow_runtime::SessionLimitsPatch::parse_kv_args(trimmed) {
            Ok(patch) => CommandResult::Action(Action::SessionLimits(Some(patch))),
            Err(err) => CommandResult::Error(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::model_state::ModelState;
    use crate::app::bundle::BundleState;
    use crate::settings::PagerLocalSnapshot;

    static DEFAULT_BUNDLE: BundleState = BundleState {
        has_cache: false,
        version: String::new(),
        agents: Vec::new(),
        skills: Vec::new(),
    };

    fn run(sid: Option<&crate::event_model::SessionId>, args: &str) -> CommandResult {
        let models = ModelState::default();
        let mut ctx = CommandExecCtx {
            models: &models,
            session_id: sid,
            bundle_state: &DEFAULT_BUNDLE,
            screen_mode: crate::app::ScreenMode::Minimal,
            pager_state: PagerLocalSnapshot::default(),
        };
        LimitsCommand.run(&mut ctx, args)
    }

    #[test]
    fn limits_requires_session_and_parses_or_rejects_args() {
        assert!(matches!(run(None, ""), CommandResult::Error(_)));
        let sid = crate::event_model::SessionId::from("s1".to_string());
        assert!(matches!(
            run(Some(&sid), ""),
            CommandResult::Action(Action::SessionLimits(None))
        ));
        assert!(matches!(
            run(Some(&sid), "max_turn_steps=45 max_session_tokens=200000"),
            CommandResult::Action(Action::SessionLimits(Some(patch)))
                if patch.max_turn_steps == Some(45) && patch.max_session_tokens == Some(200_000)
        ));
        assert!(matches!(
            run(Some(&sid), "max_turn_steps=0"),
            CommandResult::Error(_)
        ));
        assert!(matches!(
            run(Some(&sid), "unknown_limit=5"),
            CommandResult::Error(_)
        ));
    }
}
