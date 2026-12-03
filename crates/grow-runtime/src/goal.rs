//! `Goal` v10 cross-turn idle continuation controller.
//!
//! Persisted inside `GrowSessionMeta.goal_state` (`grow-session.json`).
//! Whenever the root conversation settles into `Idle` with an empty host draft queue,
//! zero pending interactions, and cumulative token usage within `token_budget`,
//! `GoalController::evaluate_idle_continuation` emits the next verification/advancement
//! prompt until the model marks the goal `Completed` or `Blocked` (via `update_goal`)
//! or the user cancels/pauses.

use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solaris_agent::{SettleProbeOptions, SidebandToolsMode, TurnSettleContext};

use crate::types::PromptUsageModel;

pub const DEFAULT_MAX_CONTINUATION_TURNS: u32 = 32;
pub const DEFAULT_MAX_CONSECUTIVE_STALLS: u32 = 3;
/// Hard wall-clock ceiling for the optional fail-open Goal completion critic probe.
pub const GOAL_CRITIC_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    #[default]
    Active,
    Paused,
    Completed,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GoalUsageTotals {
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub input_cache_hit_tokens: u64,
    #[serde(default)]
    pub input_cache_miss_tokens: u64,
    #[serde(default)]
    pub input_unclassified_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

impl GoalUsageTotals {
    pub fn from_prompt_usage_model(model: &PromptUsageModel) -> Self {
        let input = model.input_tokens;
        let output = model.output_tokens;
        let cache_hit = model.cached_read_tokens.min(input);
        let (input_cache_hit_tokens, input_cache_miss_tokens, input_unclassified_tokens) =
            if model.cache_read_known_input_tokens > 0 || cache_hit > 0 {
                (cache_hit, input.saturating_sub(cache_hit), 0)
            } else {
                (0, 0, input)
            };
        let total_tokens = model
            .total_tokens
            .max(input.saturating_add(output));
        Self {
            total_tokens,
            input_cache_hit_tokens,
            input_cache_miss_tokens,
            input_unclassified_tokens,
            output_tokens: output,
        }
    }

    pub fn delta_since(&self, baseline: &Self) -> Self {
        let input_cache_hit_tokens = self
            .input_cache_hit_tokens
            .saturating_sub(baseline.input_cache_hit_tokens);
        let input_cache_miss_tokens = self
            .input_cache_miss_tokens
            .saturating_sub(baseline.input_cache_miss_tokens);
        let input_unclassified_tokens = self
            .input_unclassified_tokens
            .saturating_sub(baseline.input_unclassified_tokens);
        let output_tokens = self.output_tokens.saturating_sub(baseline.output_tokens);
        let total_tokens = self
            .total_tokens
            .saturating_sub(baseline.total_tokens)
            .max(
                input_cache_hit_tokens
                    .saturating_add(input_cache_miss_tokens)
                    .saturating_add(input_unclassified_tokens)
                    .saturating_add(output_tokens),
            );
        Self {
            total_tokens,
            input_cache_hit_tokens,
            input_cache_miss_tokens,
            input_unclassified_tokens,
            output_tokens,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalState {
    pub objective: String,
    pub status: GoalStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// Cumulative session token usage recorded when this Goal was created, so `token_budget`
    /// measures Goal-window spend rather than prior unrelated turns in the same session.
    #[serde(default)]
    pub baseline_tokens: u64,
    #[serde(default)]
    pub baseline_usage: GoalUsageTotals,
    #[serde(default)]
    pub usage: GoalUsageTotals,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default = "default_max_turns")]
    pub max_turns: u32,
    #[serde(default)]
    pub continuation_turns_used: u32,
    #[serde(default)]
    pub consecutive_stalls: u32,
}

fn default_max_turns() -> u32 {
    DEFAULT_MAX_CONTINUATION_TURNS
}

impl GoalState {
    pub fn new(objective: impl Into<String>, token_budget: Option<u64>) -> Self {
        Self::new_with_baseline(objective, token_budget, 0)
    }

    pub fn new_with_baseline(
        objective: impl Into<String>,
        token_budget: Option<u64>,
        baseline_tokens: u64,
    ) -> Self {
        let baseline_usage = GoalUsageTotals {
            total_tokens: baseline_tokens,
            ..Default::default()
        };
        Self::new_with_baseline_usage(objective, token_budget, baseline_usage)
    }

    pub fn new_with_baseline_usage(
        objective: impl Into<String>,
        token_budget: Option<u64>,
        baseline_usage: GoalUsageTotals,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            objective: objective.into(),
            status: GoalStatus::Active,
            criteria: Vec::new(),
            summary: None,
            blocker: None,
            token_budget,
            baseline_tokens: baseline_usage.total_tokens,
            baseline_usage,
            usage: GoalUsageTotals::default(),
            created_at: now.clone(),
            updated_at: now,
            max_turns: DEFAULT_MAX_CONTINUATION_TURNS,
            continuation_turns_used: 0,
            consecutive_stalls: 0,
        }
    }

    /// Recompute Goal-window token usage from the current session cumulative totals.
    /// Returns `true` when the usage snapshot changed.
    pub fn record_session_usage(&mut self, current_session_usage: &GoalUsageTotals) -> bool {
        let mut baseline = self.baseline_usage;
        if baseline.total_tokens == 0 && self.baseline_tokens > 0 {
            baseline.total_tokens = self.baseline_tokens;
        }
        let next = current_session_usage.delta_since(&baseline);
        if next != self.usage {
            self.usage = next;
            self.updated_at = Utc::now().to_rfc3339();
            return true;
        }
        false
    }

    pub fn touch(&mut self) {
        self.updated_at = Utc::now().to_rfc3339();
    }

    pub fn pause(&mut self, reason: impl Into<String>) {
        self.status = GoalStatus::Paused;
        self.summary = Some(reason.into());
        self.touch();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuationDecision {
    /// Emit a continuation prompt to keep driving toward the objective.
    Continue { prompt: String },
    /// Goal paused because token budget or turn cap was reached.
    AutoPaused { reason: String },
    /// Nothing to do (inactive, completed, blocked, or host busy).
    NoOp,
}

/// Evaluate whether an idle root conversation should automatically launch the next Goal turn.
pub fn evaluate_idle_continuation(
    state: &mut GoalState,
    draft_queue_non_empty: bool,
    has_pending_interaction: bool,
    session_total_tokens: u64,
    last_turn_made_progress: bool,
) -> ContinuationDecision {
    if state.status != GoalStatus::Active || draft_queue_non_empty || has_pending_interaction {
        return ContinuationDecision::NoOp;
    }

    let goal_tokens = session_total_tokens.saturating_sub(state.baseline_tokens);
    if let Some(budget) = state.token_budget
        && goal_tokens >= budget
    {
        state.status = GoalStatus::Paused;
        let reason = format!(
            "Goal paused: token usage ({goal_tokens}) reached budget ({budget})"
        );
        state.summary = Some(reason.clone());
        return ContinuationDecision::AutoPaused { reason };
    }

    if state.continuation_turns_used >= state.max_turns {
        state.status = GoalStatus::Paused;
        let reason = format!(
            "Goal paused: reached maximum continuation turns ({})",
            state.max_turns
        );
        state.summary = Some(reason.clone());
        return ContinuationDecision::AutoPaused { reason };
    }

    if last_turn_made_progress {
        state.consecutive_stalls = 0;
    } else {
        state.consecutive_stalls += 1;
        if state.consecutive_stalls >= DEFAULT_MAX_CONSECUTIVE_STALLS {
            state.status = GoalStatus::Blocked;
            let reason = format!(
                "Goal blocked after {} consecutive turns without concrete verification progress",
                state.consecutive_stalls
            );
            state.blocker = Some(reason.clone());
            return ContinuationDecision::AutoPaused { reason };
        }
    }

    state.continuation_turns_used += 1;
    let criteria_block = if state.criteria.is_empty() {
        String::new()
    } else {
        let items = state
            .criteria
            .iter()
            .map(|c| format!("- {c}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("\nAcceptance criteria:\n{items}\n")
    };

    let prompt = format!(
        "[Goal Continuation #{}/{}]\nObjective: {}{}\n\
         Audit current workspace evidence against every requirement of the objective:\n\
         1. If concrete work or verification remains, execute the next highest-leverage step now.\n\
         2. Only call `update_goal` with `status = \"completed\"` after running fresh verification commands proving the objective is 100% satisfied.\n\
         3. If a hard external blocker requires user input, call `update_goal` with `status = \"blocked\"` and state the exact blocker.",
        state.continuation_turns_used, state.max_turns, state.objective, criteria_block
    );
    ContinuationDecision::Continue { prompt }
}

/// Verdict returned by the optional fail-open Goal completion critic (`ctx.probe()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCriticVerdict {
    /// Completion evidence is verified (or critic failed open on timeout/error/malformed output).
    Accept,
    /// Critic explicitly identified missing verification evidence; bounce once with this feedback.
    NeedsEvidence(String),
}

/// Build zero-mutation, same-model (`model = None` for 100% prefix KV cache parity)
/// [`SettleProbeOptions`] auditing whether fresh evidence supports a `Completed` Goal.
pub fn build_goal_critic_probe_options(goal: &GoalState) -> SettleProbeOptions {
    let criteria_text = if goal.criteria.is_empty() {
        String::new()
    } else {
        let items = goal
            .criteria
            .iter()
            .map(|c| format!("- {c}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("\nAcceptance criteria:\n{items}")
    };
    let prompt = format!(
        "You are a strict read-only Goal completion auditor. Review ONLY the preceding conversation \
         and tool execution evidence against the Goal objective below.\n\
         Objective: {}{}\n\n\
         Return a JSON object `{{\"verified\": boolean, \"missing_evidence\": string}}`:\n\
         - Set `verified: true` if fresh tool/command/test outputs in this conversation reasonably confirm the objective is satisfied.\n\
         - Set `verified: false` ONLY if a required verification step or acceptance criterion is clearly missing or unverified, \
           and state the exact missing evidence concisely in `missing_evidence`.",
        goal.objective, criteria_text
    );
    let mut opts = SettleProbeOptions::new(prompt);
    opts.model = None; // Reuse exact active model to preserve 100% prefix KV cache.
    opts.tools_mode = SidebandToolsMode::Inherit;
    opts.max_output_tokens = Some(512);
    opts.output_schema = Some(json!({
        "type": "object",
        "properties": {
            "verified": { "type": "boolean" },
            "missing_evidence": { "type": "string" }
        },
        "required": ["verified", "missing_evidence"],
        "additionalProperties": false
    }));
    opts
}

/// Parse critic JSON output strictly fail-open: only a well-formed JSON object with
/// `"verified": false` AND non-empty `"missing_evidence"` triggers a single bounce.
pub fn parse_goal_critic_verdict(output: &Value, raw_text: &str) -> GoalCriticVerdict {
    let candidate = if output.is_object() {
        Some(output.clone())
    } else {
        let trimmed = raw_text.trim();
        let stripped = trimmed
            .strip_prefix("```json")
            .or_else(|| trimmed.strip_prefix("```"))
            .and_then(|s| s.strip_suffix("```"))
            .map(str::trim)
            .unwrap_or(trimmed);
        serde_json::from_str::<Value>(stripped)
            .ok()
            .filter(Value::is_object)
            .or_else(|| {
                let start = stripped.find('{')?;
                let end = stripped.rfind('}')?;
                (end > start)
                    .then(|| serde_json::from_str::<Value>(&stripped[start..=end]).ok())
                    .flatten()
                    .filter(Value::is_object)
            })
    };

    let Some(obj) = candidate.as_ref().and_then(Value::as_object) else {
        return GoalCriticVerdict::Accept;
    };
    if obj.get("verified").and_then(Value::as_bool) != Some(false) {
        return GoalCriticVerdict::Accept;
    }
    let missing = obj
        .get("missing_evidence")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match missing {
        Some(reason) => GoalCriticVerdict::NeedsEvidence(reason.to_owned()),
        None => GoalCriticVerdict::Accept,
    }
}

/// Run the optional Goal completion critic inside a strict wall-clock timeout, always failing open
/// to [`GoalCriticVerdict::Accept`] on timeout, cancellation, provider error, or unparseable output.
pub async fn evaluate_goal_completion_critic(
    ctx: &TurnSettleContext,
    goal: &GoalState,
    timeout: Duration,
) -> GoalCriticVerdict {
    if *ctx.cancel.borrow() {
        return GoalCriticVerdict::Accept;
    }
    let opts = build_goal_critic_probe_options(goal);
    match tokio::time::timeout(timeout, ctx.probe(opts)).await {
        Ok(Ok(res)) => parse_goal_critic_verdict(&res.output, &res.raw_text),
        Ok(Err(err)) => {
            tracing::warn!(
                session_id = %ctx.session_id,
                code = %err.code,
                error = %err,
                "goal completion critic probe failed; failing open to Settle"
            );
            GoalCriticVerdict::Accept
        }
        Err(_) => {
            tracing::warn!(
                session_id = %ctx.session_id,
                timeout_ms = timeout.as_millis() as u64,
                "goal completion critic probe timed out; failing open to Settle"
            );
            GoalCriticVerdict::Accept
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_continues_when_active_and_pauses_on_budget_or_stall() {
        let mut goal = GoalState::new("Ship feature X with passing tests", Some(50_000));
        match evaluate_idle_continuation(&mut goal, false, false, 10_000, true) {
            ContinuationDecision::Continue { prompt } => {
                assert!(prompt.contains("Goal Continuation #1/32"));
            }
            other => panic!("expected Continue, got {other:?}"),
        }

        // Draft queue non-empty suppresses Goal continuation so user input wins!
        assert_eq!(
            evaluate_idle_continuation(&mut goal, true, false, 12_000, true),
            ContinuationDecision::NoOp
        );

        // Exceeding token budget auto-pauses cleanly.
        match evaluate_idle_continuation(&mut goal, false, false, 50_000, true) {
            ContinuationDecision::AutoPaused { reason } => {
                assert!(reason.contains("50000"));
                assert_eq!(goal.status, GoalStatus::Paused);
            }
            other => panic!("expected AutoPaused, got {other:?}"),
        }
    }

    #[test]
    fn goal_token_budget_tracks_delta_from_baseline_tokens() {
        let mut goal = GoalState::new_with_baseline("Refactor module", Some(2_000), 10_000);
        // 11,500 cumulative session tokens = 1,500 tokens spent since Goal creation (< 2,000 budget).
        match evaluate_idle_continuation(&mut goal, false, false, 11_500, true) {
            ContinuationDecision::Continue { .. } => {
                assert_eq!(goal.status, GoalStatus::Active);
                assert_eq!(goal.continuation_turns_used, 1);
            }
            other => panic!("expected Continue within Goal window budget, got {other:?}"),
        }
        // 12,000 cumulative session tokens = 2,000 tokens spent in Goal window -> auto-pause.
        match evaluate_idle_continuation(&mut goal, false, false, 12_000, true) {
            ContinuationDecision::AutoPaused { reason } => {
                assert!(reason.contains("2000"));
                assert_eq!(goal.status, GoalStatus::Paused);
            }
            other => panic!("expected AutoPaused at Goal window budget, got {other:?}"),
        }
    }

    #[test]
    fn goal_critic_verdict_parses_strictly_and_fails_open() {
        let goal = GoalState::new("Implement X and pass unit tests", None);
        let opts = build_goal_critic_probe_options(&goal);
        assert!(opts.model.is_none(), "critic must reuse active model for KV cache parity");
        assert_eq!(opts.tools_mode, SidebandToolsMode::Inherit);
        assert!(opts.output_schema.is_some());

        assert_eq!(
            parse_goal_critic_verdict(
                &json!({"verified": true, "missing_evidence": ""}),
                ""
            ),
            GoalCriticVerdict::Accept
        );
        assert_eq!(
            parse_goal_critic_verdict(
                &json!({"verified": false, "missing_evidence": "cargo test was not executed"}),
                ""
            ),
            GoalCriticVerdict::NeedsEvidence("cargo test was not executed".to_owned())
        );
        // Empty missing_evidence fails open to Accept.
        assert_eq!(
            parse_goal_critic_verdict(
                &json!({"verified": false, "missing_evidence": "   "}),
                ""
            ),
            GoalCriticVerdict::Accept
        );
        // Malformed text fails open to Accept.
        assert_eq!(
            parse_goal_critic_verdict(&Value::Null, "not json at all"),
            GoalCriticVerdict::Accept
        );
        // Markdown-fenced raw_text fallback still parses cleanly.
        assert_eq!(
            parse_goal_critic_verdict(
                &Value::Null,
                "```json\n{\"verified\": false, \"missing_evidence\": \"missing integration check\"}\n```"
            ),
            GoalCriticVerdict::NeedsEvidence("missing integration check".to_owned())
        );
    }
}
