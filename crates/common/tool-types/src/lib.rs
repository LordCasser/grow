//! Canonical, extensible tool types.
mod usage;
pub use usage::{TurnId, UsagePromptOwner};
mod behavior;
mod definition;
mod ext;
mod model_image;
pub mod planning;
mod schema_utils;
pub mod serde_lenient;
mod subagent;
mod task;
pub use subagent::{
    GetSubagentStatusInput, GetSubagentStatusOutput, ListSubagentInput, ListSubagentOutput,
    SubagentDetails, SubagentListScope, SubagentStatistics, SubagentStatus, SubagentSummary,
    SubagentWaitReason, SubagentWaitResult, WaitSubagentInput, WaitSubagentOutput,
};
mod types;

pub use behavior::{
    BehaviorAvailability, BehaviorAvailabilityDisposition, BehaviorAvailabilityEntry, BehaviorId,
};
pub use definition::{FunctionTool, ToolDefinition, ToolType};
pub use ext::Extensions;
pub use model_image::ModelImageInputKey;
pub use planning::{
    DeliveryReview, DependencyKind, LocalPlan, PlanLink, PlanPriority, PlanStep, PlanStepStatus,
    PlanUpdate, PlanUpdateError, PlanUpdateMode, PlanWait, ReplanChange, ReplanError,
    ReplanOutcome, ReplanProgress, ReviewDecision, StepChange, StepField, SubagentPlanningReview,
    SubagentPlanningSummary, SubagentRequiredDelivery, WaitCondition, WaitDependency,
};
pub use schema_utils::parse_arguments_from_schema_lossy;
pub use serde_lenient::{
    deserialize_lenient_bool, deserialize_lenient_option_bool, lenient_bool_from_json,
};
pub use task::{
    BUILTIN_SUBAGENTS, BuiltinSubagent, EXPLORE_PROMPT, EXPLORE_SUBAGENT, GENERAL_PURPOSE_PROMPT,
    GENERAL_PURPOSE_SUBAGENT, KillTaskOutput, KillTaskResult, KillTaskToolInput,
    KillTaskToolNaming, MAX_MULTI_WAIT_IDS, MAX_WAIT_BLOCK_MS_DEFAULT, MAX_WAIT_MS_PLACEHOLDER,
    MultiTaskOutputResult, SubagentCapabilityMode, SubagentCompletedOutput, SubagentDescriptor,
    SubagentIsolationMode, SubagentToolNaming, TaskOutputOutput, TaskOutputResult,
    TaskOutputToolInput, TaskOutputToolNaming, TaskToolInput, TaskToolNaming,
    build_kill_task_description, build_task_description, build_task_output_description,
    builtin_subagent_by_name, default_subagent_type, format_resume_footer,
    format_subagent_completed, format_subagent_started_background, format_wait_cap_ms,
    is_not_sentinel, max_wait_block_ms, resolve_task_ids, sanitize_optional_arg, task_output_waits,
    task_output_waits_from_json,
};
pub use types::{
    ArgumentType, SchemaType, ToolArgument, ToolDescription, ValidationError, ValidationErrors,
};

/// Reasoning effort level shared across model control and subagent orchestration.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    #[default]
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

impl std::fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical reference to an inter-agent message inside a conversation tree.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct AgentMessageRef {
    pub source_session_id: String,
    pub message_id: String,
}
