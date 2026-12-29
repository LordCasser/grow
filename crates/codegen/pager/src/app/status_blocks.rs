//! Read-only system-block text for `/queue`, `/tasks`, and `/usage`.
//!
//! Plain text committed into scrollback — the primary inspection surface in
//! minimal mode (no interactive panes). Kept out of `dispatch` for easy
//! unit tests.

use crate::app::agent_view::AgentView;
use crate::app::session::BgTaskStatus;
use crate::app::subagent::format_subagent_label;
use crate::util::{format_duration, group_thousands};

/// `/queue` body — a read-only list of the queued prompts.
///
/// Server-authoritative shared-queue rows (the in-flight prompt excluded) come
/// first in broadcast order, then the local drip-feed queue — matching
/// [`crate::views::queue_pane::QueuePane::sync_from_merged`]'s ordering.
pub(crate) fn queue_block_text(agent: &AgentView) -> String {
    let running_id = agent.session.current_prompt_id.as_deref();

    let mut rows: Vec<String> = Vec::new();
    let mut pos = 1usize;
    for wire in agent.session.server_queue.items() {
        if running_id == Some(wire.id.as_str()) {
            continue;
        }
        rows.push(format_queue_row(pos, &wire.text));
        pos += 1;
    }
    for prompt in &agent.session.pending_prompts {
        rows.push(format_queue_row(pos, &prompt.text));
        pos += 1;
    }

    if rows.is_empty() {
        "Queue is empty.".to_string()
    } else {
        let header = format!(
            "Queued prompt{} ({}):",
            if rows.len() == 1 { "" } else { "s" },
            rows.len()
        );
        join_header_rows(header, rows)
    }
}

///
/// [`crate::views::tasks_pane::TasksPane`] without its styled rows.
pub(crate) fn tasks_block_text(agent: &AgentView) -> String {
    let mut rows: Vec<String> = Vec::new();

    // ── Subagents ──
    let mut subs: Vec<_> = agent.session.subagent_sessions.values().collect();
    subs.sort_by(|a, b| {
        b.is_running()
            .cmp(&a.is_running())
            .then(b.started_at.cmp(&a.started_at))
            .then(a.child_session_id.cmp(&b.child_session_id))
    });
    for info in subs {
        let (type_label, desc) = format_subagent_label(info);
        let status = if info.pending_kill {
            "stopping"
        } else if info.is_running() {
            "running"
        } else {
            info.status.as_deref().unwrap_or("done")
        };
        let label = if desc.is_empty() {
            type_label
        } else {
            format!("{type_label} · {desc}")
        };
        rows.push(format!(
            "  {status:<9}{label} [{}]  ({})",
            info.child_session_id,
            format_duration(info.display_elapsed())
        ));
        if let Some(child) = agent.subagent_views.get(info.child_session_id.as_ref()) {
            let child_todos = child.todo.todos();
            let last_idx = child_todos.len().saturating_sub(1);
            for (idx, item) in child_todos.iter().enumerate() {
                let branch = if idx == last_idx { "└─" } else { "├─" };
                let icon = match item.status {
                    tools::implementations::grow_build::todo::TodoStatus::Completed => {
                        crate::glyphs::check_mark()
                    }
                    tools::implementations::grow_build::todo::TodoStatus::InProgress => "→",
                    tools::implementations::grow_build::todo::TodoStatus::Blocked => {
                        crate::glyphs::blocked_mark()
                    }
                    tools::implementations::grow_build::todo::TodoStatus::Pending => "○",
                    tools::implementations::grow_build::todo::TodoStatus::Cancelled => {
                        crate::glyphs::ballot_x()
                    }
                };
                rows.push(format!("           {branch} [{icon}] {}", item.content));
            }
        }
    }

    // ── Background tasks / monitors ──
    let mut tasks: Vec<_> = agent.session.bg_tasks.values().collect();
    tasks.sort_by(|a, b| {
        let (ar, br) = (
            a.status == BgTaskStatus::Running,
            b.status == BgTaskStatus::Running,
        );
        br.cmp(&ar)
            .then(b.start_time.cmp(&a.start_time))
            .then(a.task_id.cmp(&b.task_id))
    });
    for task in tasks {
        let kind = if task.is_monitor { "Monitor" } else { "Task" };
        let one_line = task
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| first_nonempty_line(&task.command));
        let status = if task.pending_kill {
            "stopping"
        } else {
            match task.status {
                BgTaskStatus::Running => "running",
                BgTaskStatus::Done => "done",
                BgTaskStatus::Failed => "failed",
            }
        };
        rows.push(format!(
            "  {status:<9}{kind} · {one_line}  ({})",
            format_duration(task.elapsed())
        ));
    }

    // ── Scheduled (/loop) tasks ──
    let mut sched: Vec<_> = agent.session.scheduled_tasks.values().collect();
    sched.sort_by(|a, b| {
        a.tag
            .cmp(&b.tag)
            .then(a.human_schedule.cmp(&b.human_schedule))
            .then(a.task_id.cmp(&b.task_id))
    });
    for info in sched {
        rows.push(format!(
            "  {:<9}{} · {} · {}",
            "scheduled",
            info.tag,
            info.human_schedule,
            first_nonempty_line(&info.prompt)
        ));
    }

    if rows.is_empty() {
        "No background tasks or conversations.".to_string()
    } else {
        let header = format!(
            "Task{} ({}):",
            if rows.len() == 1 { "" } else { "s" },
            rows.len()
        );
        join_header_rows(header, rows)
    }
}

/// Lifetime aggregate used by both `/usage` and its ordinary status preview.
pub(crate) fn session_usage_block_text(usage: &grow_runtime::types::PromptUsage) -> String {
    let t = &usage.totals;
    if t.model_calls == 0 && usage.model_usage.is_empty() {
        return if usage.usage_is_incomplete {
            "Session usage: none recorded, but tracking is incomplete and may under-count."
                .to_string()
        } else {
            "Session usage: no model calls yet in this session.".to_string()
        };
    }

    let mut rows = Vec::new();
    rows.push(format!(
        "  Input tokens:   {} ({} cached{})",
        group_thousands(t.input_tokens),
        group_thousands(t.cached_read_tokens),
        if t.cache_read_unknown_calls > 0 {
            " known portion"
        } else {
            ""
        },
    ));
    rows.push(format!(
        "  Cache hit rate: {} ({} of recorded input measured)",
        cache_hit_rate(t.cache_read_known_input_tokens, t.cached_read_tokens),
        cache_hit_rate(t.input_tokens, t.cache_read_known_input_tokens),
    ));
    if t.cache_write_unknown_calls > 0 {
        rows.push(format!(
            "  Cache writes:   {} known; {} calls unreported",
            group_thousands(t.cache_creation_tokens),
            group_thousands(t.cache_write_unknown_calls)
        ));
    }
    rows.push(format!(
        "  Output tokens:  {} ({} reasoning)",
        group_thousands(t.output_tokens),
        group_thousands(t.reasoning_tokens),
    ));
    rows.push(format!(
        "  Total tokens:   {}",
        group_thousands(t.input_tokens.saturating_add(t.output_tokens))
    ));
    rows.push(format!(
        "  Model calls:    {} · API time: {}",
        group_thousands(t.model_calls),
        format_duration(std::time::Duration::from_millis(t.api_duration_ms)),
    ));
    rows.push(format!("  Cost:           {}", format_cost(t)));
    rows.push("  Note: recorded consumption; work still running may add usage.".to_string());

    if !usage.model_usage.is_empty() {
        rows.push("  By provider/model:".to_string());
        for (model, m) in &usage.model_usage {
            rows.push(format!(
                "    {model}
      {} total · {} in / {} out
      {} cached{} · {} cache hit · {} input coverage · {}",
                group_thousands(m.input_tokens.saturating_add(m.output_tokens)),
                group_thousands(m.input_tokens),
                group_thousands(m.output_tokens),
                group_thousands(m.cached_read_tokens),
                if m.cache_read_unknown_calls > 0 {
                    " known"
                } else {
                    ""
                },
                cache_hit_rate(m.cache_read_known_input_tokens, m.cached_read_tokens),
                cache_hit_rate(m.input_tokens, m.cache_read_known_input_tokens),
                format_cost(m),
            ));
        }
    }

    if usage.usage_is_incomplete {
        rows.push("  Note: total usage is incomplete and may under-count; cache coverage refers to recorded input only.".to_string());
    }

    join_header_rows("Session usage (lifetime):".to_string(), rows)
}

/// Detailed `/usage` projection: lifetime aggregate first, followed by per-conversation,
/// per-purpose (`turn`/`probe`/`sideband`/`compaction`), and cold-resume run breakdowns.
pub(crate) fn session_usage_report_block_text(
    response: &grow_runtime::types::SessionUsageResponse,
) -> String {
    let mut text = session_usage_block_text(&response.usage);

    if !response.by_conversation.is_empty() {
        text.push_str("\n\nBy conversation:");
        for entry in &response.by_conversation {
            let m = &entry.usage;
            let cache_pct = cache_hit_rate(m.input_tokens, m.cached_read_tokens);
            text.push_str(&format!(
                "\n  {}: {} total · {} in / {} out · {} calls · cache {}",
                entry.label,
                group_thousands(m.total_tokens),
                group_thousands(m.input_tokens),
                group_thousands(m.output_tokens),
                group_thousands(m.model_calls),
                cache_pct,
            ));
        }
    }

    if !response.by_purpose.is_empty() {
        text.push_str("\n\nBy purpose:");
        for entry in &response.by_purpose {
            let m = &entry.usage;
            text.push_str(&format!(
                "\n  {}: {} total · {} in / {} out · {} calls",
                entry.label,
                group_thousands(m.total_tokens),
                group_thousands(m.input_tokens),
                group_thousands(m.output_tokens),
                group_thousands(m.model_calls),
            ));
        }
    }

    if response.segments.len() <= 1 {
        return text;
    }

    text.push_str("\n\nBy run:");
    for segment in &response.segments {
        let label = if segment.index == 0 {
            "Initial run".to_string()
        } else {
            format!("Resume #{}", segment.index)
        };
        let totals = &segment.usage.totals;
        let qualifier = if segment.usage.usage_is_incomplete {
            "≥"
        } else {
            ""
        };
        text.push_str(&format!(
            "\n  {label}: {qualifier}{} total · {} in / {} out · {} calls · {}",
            group_thousands(totals.input_tokens.saturating_add(totals.output_tokens)),
            group_thousands(totals.input_tokens),
            group_thousands(totals.output_tokens),
            group_thousands(totals.model_calls),
            format_cost(totals),
        ));
    }
    text
}

/// Cache reads are part of full input; output never belongs in this ratio.
pub(crate) fn cache_hit_rate(input: u64, cached: u64) -> String {
    if input == 0 || cached > input {
        "N/A".into()
    } else {
        format!("{:.2}%", cached as f64 / input as f64 * 100.0)
    }
}

/// Goal cache classification is independent of its cache-inclusive token budget.
/// Unknown input does not enter the measured denominator.
pub(crate) fn goal_cache_hit_rate(
    usage: crate::app::session::GoalTokenUsage,
    incomplete_or_historical: bool,
) -> (String, bool) {
    let rate = usage
        .cached_input_tokens
        .checked_add(usage.uncached_input_tokens)
        .map(|measured_input| cache_hit_rate(measured_input, usage.cached_input_tokens))
        .unwrap_or_else(|| "N/A".into());
    (
        rate,
        incomplete_or_historical || usage.unclassified_input_tokens > 0,
    )
}

/// Cost cell. Ticks are 1e10 per USD; partial sums are scrubbed to absent.
fn format_cost(m: &grow_runtime::types::PromptUsageModel) -> String {
    match m.cost_usd_ticks {
        Some(ticks) => format!("${:.4}", ticks as f64 / 10_000_000_000.0),
        None if m.cost_is_partial => "not available (not reported for some calls)".to_string(),
        None => "not available (not reported)".to_string(),
    }
}

/// First non-empty, trimmed line of `text` (empty string if none). Collapses a
/// multi-line prompt/command to a single display line.
fn first_nonempty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// Format one `/queue` row as `  #N  <first non-empty line>` with a
/// `(+K more lines)` suffix for multi-line prompts.
fn format_queue_row(pos: usize, text: &str) -> String {
    let first_line = first_nonempty_line(text);
    let extra = text.lines().count().saturating_sub(1);
    if extra > 0 {
        format!(
            "  #{pos}  {first_line}  (+{extra} more line{})",
            if extra == 1 { "" } else { "s" }
        )
    } else {
        format!("  #{pos}  {first_line}")
    }
}

/// Join a header line above its rows into a single block string.
fn join_header_rows(header: String, rows: Vec<String>) -> String {
    std::iter::once(header)
        .chain(rows)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::session::GoalTokenUsage;
    use grow_runtime::types::{
        PromptUsage, PromptUsageModel, SessionUsageResponse, SessionUsageSegment,
    };

    fn model_row(input: u64, output: u64, ticks: Option<i64>) -> PromptUsageModel {
        PromptUsageModel {
            input_tokens: input,
            output_tokens: output,
            total_tokens: input + output,
            cached_read_tokens: 0,
            cache_creation_tokens: 0,
            cache_read_known_input_tokens: input,
            cache_read_unknown_calls: 0,
            cache_write_unknown_calls: 0,
            reasoning_tokens: 0,
            model_calls: 1,
            api_duration_ms: 1_000,
            cost_usd_ticks: ticks,
            cost_is_partial: false,
            cost_missing_calls: 0,
        }
    }

    #[test]
    fn session_usage_block_empty_ledger() {
        let usage = PromptUsage::default();
        assert_eq!(
            session_usage_block_text(&usage),
            "Session usage: no model calls yet in this session."
        );

        // Empty but incomplete must not read as a clean zero.
        let incomplete = PromptUsage {
            usage_is_incomplete: true,
            ..Default::default()
        };
        assert!(session_usage_block_text(&incomplete).contains("incomplete"));
    }

    #[test]
    fn session_usage_block_formats_tokens_and_cost() {
        let mut totals = model_row(1_234_567, 45_678, Some(12_345_000_000));
        totals.cached_read_tokens = 1_000_000;
        totals.reasoning_tokens = 12_000;
        totals.model_calls = 42;
        totals.api_duration_ms = 192_000;
        let usage = PromptUsage {
            totals,
            ..Default::default()
        };
        let text = session_usage_block_text(&usage);
        // Snapshot pins overall content and column alignment.
        insta::assert_snapshot!("session_usage_block_full", text);
    }

    #[test]
    fn session_usage_report_lists_resume_segments_after_lifetime_total() {
        let response = SessionUsageResponse {
            usage: PromptUsage {
                totals: model_row(150, 15, Some(30)),
                ..Default::default()
            },
            segments: vec![
                SessionUsageSegment {
                    index: 0,
                    started_at_ms: Some(1),
                    usage: PromptUsage {
                        totals: model_row(100, 10, Some(20)),
                        ..Default::default()
                    },
                },
                SessionUsageSegment {
                    index: 1,
                    started_at_ms: Some(2),
                    usage: PromptUsage {
                        totals: model_row(50, 5, Some(10)),
                        usage_is_incomplete: true,
                        ..Default::default()
                    },
                },
            ],
            ..Default::default()
        };

        let text = session_usage_report_block_text(&response);
        assert!(text.starts_with("Session usage (lifetime):"), "{text}");
        assert!(text.contains("By run:"), "{text}");
        assert!(text.contains("Initial run: 110 total"), "{text}");
        assert!(text.contains("Resume #1: ≥55 total"), "{text}");
    }

    #[test]
    fn session_usage_block_lists_models_when_multiple() {
        let mut usage = PromptUsage {
            totals: model_row(150, 15, None),
            ..Default::default()
        };
        usage
            .model_usage
            .insert("provider-a/shared-model".into(), model_row(100, 10, None));
        usage
            .model_usage
            .insert("provider-b/shared-model".into(), model_row(50, 5, None));
        let text = session_usage_block_text(&usage);
        assert!(text.contains("By provider/model:"), "{text}");
        assert!(
            text.contains("provider-a/shared-model\n      110 total · 100 in / 10 out"),
            "{text}"
        );
        assert!(
            text.contains("provider-b/shared-model\n      55 total · 50 in / 5 out"),
            "{text}"
        );
    }

    #[test]
    fn cache_rates_use_input_weighting_and_keep_model_identity() {
        let mut a = model_row(100, 900, None);
        a.cached_read_tokens = 100;
        let b = model_row(900, 100, None);
        let mut totals = model_row(1_000, 1_000, None);
        totals.cached_read_tokens = 100;
        // Ignore a conflicting derived wire total; spending uses input+output.
        totals.total_tokens = 99_999;
        let mut usage = PromptUsage {
            totals,
            ..Default::default()
        };
        usage.model_usage.insert("provider-a/shared".into(), a);
        let single = session_usage_block_text(&usage);
        assert!(single.contains("provider-a/shared"));
        assert!(single.contains("100 cached · 100.00% cache hit"));
        usage.model_usage.insert("provider-b/shared".into(), b);
        let text = session_usage_block_text(&usage);
        assert!(text.contains("Cache hit rate: 10.00%"), "{text}");
        assert!(text.contains("Total tokens:   2,000"), "{text}");
        assert!(text.contains("0 cached · 0.00% cache hit"), "{text}");
        usage.usage_is_incomplete = true;
        assert!(session_usage_block_text(&usage).contains("recorded input only"));
    }

    #[test]
    fn partial_cache_coverage_uses_only_known_input() {
        let mut totals = model_row(1_000, 0, None);
        totals.cached_read_tokens = 80;
        totals.cache_read_known_input_tokens = 100;
        totals.cache_read_unknown_calls = 1;
        totals.cache_write_unknown_calls = 1;
        let usage = PromptUsage {
            totals,
            ..Default::default()
        };
        let text = session_usage_block_text(&usage);
        assert!(
            text.contains("80.00% (10.00% of recorded input measured)"),
            "{text}"
        );
        assert!(text.contains("80 cached known portion"), "{text}");
        assert!(text.contains("1 calls unreported"), "{text}");

        let mut complete = usage;
        complete.totals.cache_read_known_input_tokens = 1_000;
        complete.totals.cache_read_unknown_calls = 0;
        let text = session_usage_block_text(&complete);
        assert!(
            text.contains("8.00% (100.00% of recorded input measured)"),
            "{text}"
        );
    }

    #[test]
    fn cache_rates_handle_zero_invalid_and_large_counts() {
        assert_eq!(cache_hit_rate(0, 0), "N/A");
        assert_eq!(cache_hit_rate(0, 10), "N/A");
        assert_eq!(cache_hit_rate(10, 11), "N/A");
        assert_eq!(cache_hit_rate(10, 0), "0.00%");
        assert_eq!(cache_hit_rate(u64::MAX, u64::MAX), "100.00%");
        assert_eq!(cache_hit_rate(3, 1), "33.33%");
        let mut usage = PromptUsage {
            totals: model_row(0, 5, None),
            ..Default::default()
        };
        usage
            .model_usage
            .insert("provider/output-only".into(), usage.totals.clone());
        let text = session_usage_block_text(&usage);
        assert!(text.contains("Cache hit rate: N/A"));
        assert!(text.contains("0 cached · N/A cache hit"));
    }

    #[test]
    fn goal_cache_rate_uses_only_classified_input() {
        let classified = GoalTokenUsage::new(500, 200, 80);
        assert_eq!(
            goal_cache_hit_rate(classified, false),
            ("40.00%".into(), false)
        );
        assert_eq!(
            goal_cache_hit_rate(classified, true),
            ("40.00%".into(), true)
        );

        let partial = GoalTokenUsage {
            unclassified_input_tokens: 500,
            ..classified
        };
        assert_eq!(goal_cache_hit_rate(partial, false), ("40.00%".into(), true));
        assert_eq!(
            goal_cache_hit_rate(GoalTokenUsage::with_cache_read(500, None, 0), false),
            ("N/A".into(), true)
        );
        let overflow = GoalTokenUsage {
            cached_input_tokens: u64::MAX,
            uncached_input_tokens: 1,
            ..Default::default()
        };
        assert_eq!(goal_cache_hit_rate(overflow, false), ("N/A".into(), false));
    }

    #[test]
    fn session_usage_block_absent_cost_is_unknown_not_free() {
        let usage = PromptUsage {
            totals: model_row(100, 10, None),
            ..Default::default()
        };
        let text = session_usage_block_text(&usage);
        insta::assert_snapshot!("session_usage_block_absent_cost", text);
        // Unknown cost must never read as free.
        assert!(!text.contains("$0"), "{text}");
    }

    #[test]
    fn session_usage_block_flags_partial_and_incomplete() {
        let mut totals = model_row(100, 10, None);
        totals.cost_is_partial = true;
        let usage = PromptUsage {
            totals,
            usage_is_incomplete: true,
            ..Default::default()
        };
        let text = session_usage_block_text(&usage);
        assert!(text.contains("not reported for some calls"), "{text}");
        assert!(text.contains("usage is incomplete"), "{text}");
    }

    #[test]
    fn group_thousands_groups_digits() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1_000), "1,000");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn first_nonempty_line_skips_blank_leading_lines() {
        assert_eq!(first_nonempty_line("\n  \n  hello \nworld"), "hello");
        assert_eq!(first_nonempty_line("   "), "");
        assert_eq!(first_nonempty_line(""), "");
        assert_eq!(first_nonempty_line("only"), "only");
    }

    #[test]
    fn format_queue_row_single_line() {
        assert_eq!(format_queue_row(1, "fix the bug"), "  #1  fix the bug");
    }

    #[test]
    fn format_queue_row_multiline_reports_extra_lines() {
        assert_eq!(
            format_queue_row(2, "first\nsecond"),
            "  #2  first  (+1 more line)"
        );
        assert_eq!(
            format_queue_row(3, "first\nsecond\nthird"),
            "  #3  first  (+2 more lines)"
        );
    }

    #[test]
    fn session_usage_report_renders_by_conversation_and_by_purpose() {
        let mut main_row = model_row(900, 100, None);
        main_row.total_tokens = 1000;
        main_row.cached_read_tokens = 450;
        main_row.model_calls = 3;
        let mut child_row = model_row(300, 50, None);
        child_row.total_tokens = 350;
        child_row.model_calls = 1;
        let response = SessionUsageResponse {
            usage: PromptUsage {
                totals: model_row(1200, 150, None),
                ..Default::default()
            },
            by_conversation: vec![
                grow_runtime::types::UsageBreakdownEntry {
                    label: "main".into(),
                    usage: main_row.clone(),
                },
                grow_runtime::types::UsageBreakdownEntry {
                    label: "sub-coder".into(),
                    usage: child_row.clone(),
                },
            ],
            by_purpose: vec![
                grow_runtime::types::UsageBreakdownEntry {
                    label: "turn".into(),
                    usage: main_row,
                },
                grow_runtime::types::UsageBreakdownEntry {
                    label: "probe".into(),
                    usage: child_row,
                },
            ],
            ..Default::default()
        };

        let text = session_usage_report_block_text(&response);
        assert!(text.contains("By conversation:"), "{text}");
        assert!(text.contains("main: 1,000 total"), "{text}");
        assert!(text.contains("sub-coder: 350 total"), "{text}");
        assert!(text.contains("By purpose:"), "{text}");
        assert!(text.contains("probe: 350 total"), "{text}");
    }

    #[test]
    fn tasks_block_text_renders_blocked_child_todo_with_blocked_mark() {
        use tools::implementations::grow_build::todo::{TodoItem, TodoPriority, TodoStatus};

        let mut root = crate::app::agent_view::test_agent_view(Some("s1"), std::path::PathBuf::from("/tmp"));
        let entry = grow_runtime::events::SubagentEntry {
            conversation_id: "conv_worker".into(),
            parent_id: Some("main".into()),
            profile_id: "coder".into(),
            lifecycle: "active".into(),
            phase: Some("Sampling".into()),
            worktree_path: None,
            active_headline: Some("Check schema".into()),
            description: Some("Worker".into()),
            initial_prompt: None,
            model: None,
            effort: None,
            task_board_rev: Some(1),
            todos: Vec::new(),
        };
        root.session.subagent_sessions.insert(
            "conv_worker".into(),
            crate::app::subagent::SubagentInfo::from_runtime_entry(&entry),
        );
        let mut child =
            crate::app::agent_view::test_agent_view(Some("conv_worker"), std::path::PathBuf::from("/tmp"));
        child.todo.update_todos(vec![
            TodoItem {
                content: "Done step".into(),
                priority: TodoPriority::Medium,
                status: TodoStatus::Completed,
                meta: None,
            },
            TodoItem {
                content: "Blocked on API".into(),
                priority: TodoPriority::Medium,
                status: TodoStatus::Blocked,
                meta: None,
            },
        ]);
        root.insert_subagent_view("conv_worker".into(), Box::new(child));

        let text = tasks_block_text(&root);
        assert!(
            text.contains(&format!("[{}] Blocked on API", crate::glyphs::blocked_mark())),
            "expected blocked_mark() in /tasks output:\n{text}"
        );
    }
}
