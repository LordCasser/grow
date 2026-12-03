use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The user-facing protocol a primary Agent follows to advance a goal.
///
/// Behaviors are session state. Most Behaviors compose orthogonally with any
/// primary Agent; `Orchestrator` pins the foreground conversation to Grow's
/// built-in coordinator role and locks `/agent` switching while active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorId {
    #[default]
    Normal,
    Orchestrator,
    Plan,
    Goal,
}

/// Shell-authored availability of one Behavior transition target.
///
/// This is a control-plane projection, not a second state machine. Clients
/// may use it to render choices, but the Session actor remains authoritative
/// and revalidates every requested transition against a fresh snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BehaviorAvailabilityEntry {
    pub behavior: BehaviorId,
    /// Unsupported Behaviors are hidden rather than rendered as a permanently
    /// disabled choice. Runtime conflicts keep this `true` and explain why the
    /// otherwise-supported choice is temporarily unavailable.
    pub supported: bool,
    pub disposition: BehaviorAvailabilityDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorAvailabilityDisposition {
    Available,
    ConfirmationRequired,
    Unavailable,
}

/// Atomic Behavior control projection published by the Shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BehaviorAvailability {
    /// Shell-local ordering for availability projections. Clients retain the
    /// newest revision so a late asynchronous build cannot roll their view back.
    #[serde(default)]
    pub revision: u64,
    pub current: BehaviorId,
    pub choices: Vec<BehaviorAvailabilityEntry>,
}

impl BehaviorAvailability {
    pub fn choice(&self, behavior: BehaviorId) -> Option<&BehaviorAvailabilityEntry> {
        self.choices.iter().find(|entry| entry.behavior == behavior)
    }
}

impl BehaviorId {
    /// Whether this Behavior pins the foreground conversation to a built-in role
    /// and disables foreground `/agent` selection while active.
    pub const fn locks_primary_agent(self) -> bool {
        matches!(self, Self::Orchestrator)
    }

    pub fn try_from_id(id: &str) -> Option<Self> {
        Some(match id {
            "normal" => Self::Normal,
            "orchestrator" => Self::Orchestrator,
            "plan" => Self::Plan,
            "goal" => Self::Goal,
            _ => return None,
        })
    }

    pub fn as_id(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Orchestrator => "orchestrator",
            Self::Plan => "plan",
            Self::Goal => "goal",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Orchestrator => "Orchestrator",
            Self::Plan => "Plan",
            Self::Goal => "Goal",
        }
    }

    pub fn is_plan(self) -> bool {
        self == Self::Plan
    }

    pub fn is_orchestrator(self) -> bool {
        self == Self::Orchestrator
    }
}

impl std::fmt::Display for BehaviorId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_id())
    }
}
