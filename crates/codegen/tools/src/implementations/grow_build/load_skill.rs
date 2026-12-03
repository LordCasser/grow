//! Shared skill-load output shape consumed by `pager` transcript rendering.
//!
//! Skill loading execution is handled natively by the v3 runtime (`load_skill`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LoadSkillOutput {
    pub skill_name: String,
    /// Actual source path selected by SkillManager.
    pub source: String,
    pub args: String,
    pub prepared_body: String,
}

impl tool_runtime::ToolOutput for LoadSkillOutput {}

impl From<LoadSkillOutput> for crate::types::output::ToolOutput {
    fn from(output: LoadSkillOutput) -> Self {
        let value = serde_json::to_value(output).expect("skill output is serializable");
        crate::types::output::ToolOutput::Dynamic(crate::types::output::DynamicOutput { value })
    }
}
