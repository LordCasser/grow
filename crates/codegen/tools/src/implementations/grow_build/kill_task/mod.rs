//! Terminal-only `kill_task` tool (`KillTerminalCommandTool`).
//!
//! Terminates an owned background terminal command or monitor through the
//! session-bound [`Terminal`] backend.

pub mod terminal_command;
pub use terminal_command::KillTerminalCommandTool;

use crate::computer::types::KillOutcome;
use crate::types::resources::Terminal;
use tool_types::{KillTaskOutput, KillTaskResult, KillTaskToolInput};

type TerminalHandle = std::sync::Arc<dyn crate::computer::types::TerminalBackend>;

/// Format a "not found" response using terminal task IDs when available.
async fn not_found_response(task_id: &str, terminal: &TerminalHandle) -> KillTaskOutput {
    let known = terminal.list_tasks().await;
    let msg = if known.is_empty() {
        format!("Cancellation target {task_id} not found.")
    } else {
        let ids: Vec<&str> = known.iter().map(|t| t.task_id.as_str()).collect();
        format!(
            "Cancellation target {task_id} not found. Known bash task IDs: [{}]",
            ids.join(", ")
        )
    };
    KillTaskOutput::TaskNotFound(msg)
}

pub(super) async fn run_terminal_kill_task(
    ctx: tool_runtime::ToolCallContext,
    input: KillTaskToolInput,
) -> Result<KillTaskOutput, tool_runtime::ToolError> {
    use crate::types::tool_metadata::shared_resources;

    let resources = shared_resources(&ctx)?;
    let terminal = {
        let resources = resources.lock().await;
        resources.require::<Terminal>()?.0.clone()
    };

    Ok(match terminal.kill_task(&input.task_id).await {
        KillOutcome::Killed => KillTaskOutput::Result(KillTaskResult {
            task_id: input.task_id,
            outcome: "killed".to_string(),
            message: "Task was terminated successfully".to_string(),
        }),
        KillOutcome::AlreadyExited => KillTaskOutput::Result(KillTaskResult {
            task_id: input.task_id,
            outcome: "already_exited".to_string(),
            message: "Task had already completed".to_string(),
        }),
        KillOutcome::NotFound => not_found_response(&input.task_id, &terminal).await,
    })
}
