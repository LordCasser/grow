//! Combined tasks pane — unified overlay panel showing both background tasks
//! and subagents in a single interleaved list.
//!
//! Replaces the separate `BgTaskPane` and `SubagentPane`. Items are sorted
//! running-first, then by start time (newest first). Each entry dispatches
//! to the correct action type (kill task vs kill agent, view output vs view
//! session) based on its variant.

use crossterm::event::{KeyEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::StatefulWidget;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Instant, SystemTime};
use unicode_width::UnicodeWidthStr;

use crate::app::session::{BgTaskState, BgTaskStatus, ScheduledTaskInfo};
use crate::app::subagent::{SubagentInfo, format_context_badge, format_subagent_label};
use crate::appearance::LayoutConfig;
use crate::scrollback::layout::HorizontalLayout;
use crate::syntax::get_syntect;
use crate::theme::{Theme, ThemeKind};
use crate::util::format_duration;
use chrono::{DateTime, Utc};

use super::list_pane::{
    ListItem, ListPane, ListPaneConfig, ListPaneState, ListPaneStyle, WrapMode,
};
use super::overlay::OverlayState;

// ---------------------------------------------------------------------------
// Spinner
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Shell command syntax highlighting (used by other modules too)
// ---------------------------------------------------------------------------

/// Highlight a shell command string into styled spans.
///
/// Uses syntect with the best available grammar for the platform: tries
/// "powershell" first on Windows, falls back to "bash". Returns plain
/// `theme.command` color if no grammar matches. Results should be cached.
pub fn highlight_bash_command(command: &str) -> Vec<Span<'static>> {
    let syntect = get_syntect();
    let grammar = if cfg!(windows) { "powershell" } else { "bash" };
    let Some(mut hl) = syntect
        .highlight_lines_for_token(grammar)
        .or_else(|| syntect.highlight_lines_for_token("bash"))
    else {
        let theme = Theme::current();
        return vec![Span::styled(
            command.to_string(),
            Style::default().fg(theme.command),
        )];
    };

    let line = format!("{command}\n");
    match hl.highlight_line(&line, &syntect.syntax_set) {
        Ok(ranges) => {
            let mut spans = Vec::new();
            for (style, segment) in ranges {
                let mut text = segment.to_owned();
                while text.ends_with('\n') || text.ends_with('\r') {
                    text.pop();
                }
                if text.is_empty() {
                    continue;
                }
                // Raw syntect RGB here used to bypass quantization and leak
                // polarity-tuned tmTheme colors into minimal.
                spans.push(Span::styled(
                    text,
                    crate::syntax::syntect_to_ratatui_fg(style),
                ));
            }
            if spans.is_empty() {
                let theme = Theme::current();
                vec![Span::styled(
                    command.to_string(),
                    Style::default().fg(theme.command),
                )]
            } else {
                spans
            }
        }
        Err(_) => {
            let theme = Theme::current();
            vec![Span::styled(
                command.to_string(),
                Style::default().fg(theme.command),
            )]
        }
    }
}

/// Dim highlighted spans by blending each color toward background.
fn dim_spans(spans: &[Span<'static>], blend_factor: f32) -> Vec<Span<'static>> {
    let theme = Theme::current();
    spans
        .iter()
        .map(|span| {
            let fg = span
                .style
                .fg
                .and_then(|fg| crate::render::color::blend_color(theme.bg_base, fg, blend_factor))
                .or(span.style.fg);
            let style = Style::default().fg(fg.unwrap_or(theme.gray));
            Span::styled(span.content.clone(), style)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Line count badge formatting
// ---------------------------------------------------------------------------

/// Format an stdout line count as a compact `(N)` badge with SI scaling.
///
/// Returns an empty string for `0` so callers can treat that as "no badge".
/// Truncation (not rounding) is used throughout so the badge never
/// overstates the count — e.g. `1999` renders as `(1.9k)` (not `(2.0k)`),
/// `999_999` renders as `(999k)` (not `(1.0M)`), and `9_999_999` renders as
/// `(9.9M)` (not `(10M)`). Each branch boundary is exact: `1_000_000` is the
/// first count to render with an `M` suffix.
///
/// When `truncated` is `true`, a `+` is inserted before the closing paren
/// (`(2.0k+)`) to signal "at least this many" — the rolling buffer has
/// dropped data so the real total is larger than `count`.
///
/// - `<1000`:   `(42)`, `(999)`
/// - `<10_000`: `(1.0k)`, `(9.9k)`     — one decimal
/// - `<1M`:     `(10k)`, `(999k)`      — whole thousands
/// - `<10M`:    `(1.0M)`, `(9.9M)`     — one decimal
/// - `≥10M`:    `(10M)`, `(999M)`      — whole millions
fn format_line_count_badge(count: usize, truncated: bool) -> String {
    if count == 0 {
        return String::new();
    }
    let suffix = if truncated { "+" } else { "" };
    if count < 1_000 {
        return format!("({count}{suffix})");
    }
    if count < 10_000 {
        let tenths = count / 100;
        return format!("({}.{}k{suffix})", tenths / 10, tenths % 10);
    }
    if count < 1_000_000 {
        return format!("({}k{suffix})", count / 1_000);
    }
    if count < 10_000_000 {
        let tenths = count / 100_000;
        return format!("({}.{}M{suffix})", tenths / 10, tenths % 10);
    }
    format!("({}M{suffix})", count / 1_000_000)
}

// ---------------------------------------------------------------------------
// TaskEntryId — identifies which entry a button belongs to
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEntryId {
    BgTask(String),
    Agent(String),
    Scheduled(String),
}

/// Logical group a [`TaskEntry`] belongs to. Drives both the sort order (so
/// each kind is contiguous) and the collapsible group headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKind {
    Subagents,
    Tasks,
    /// Recurring background processes: `monitor` tasks and `/loop` scheduled
    /// tasks share one section. They stay contiguous (monitors first, then
    /// loops) via [`TaskEntry::type_order`].
    Watchers,
}

const GROUP_KIND_COUNT: usize = 3;

impl GroupKind {
    /// Display label shown in the group header.
    fn label(self) -> &'static str {
        match self {
            GroupKind::Subagents => "Conversations",
            GroupKind::Tasks => "Tasks",
            GroupKind::Watchers => "Watchers",
        }
    }

    fn order(self) -> u8 {
        match self {
            GroupKind::Subagents => 0,
            GroupKind::Tasks => 1,
            GroupKind::Watchers => 2,
        }
    }
}

// ---------------------------------------------------------------------------
// TaskEntry — unified entry for the combined list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum TaskEntry {
    BgTask {
        id: u64,
        task_id: String,
        label: String,
        styled: Line<'static>,
        running: bool,
        start_time: SystemTime,
        /// True for `monitor` tool tasks. Used to sort monitors into their
        /// own contiguous group (separate from one-shot bg commands).
        is_monitor: bool,
    },
    Agent {
        id: u64,
        subagent_id: String,
        child_session_id: String,
        label: String,
        styled: Line<'static>,
        /// Visual tree connector prefix (`"├ "`, `"└ "`, `"│ └ "`, or `""` for depth-0).
        /// Rendered via `ListItem::prefix` only — never included in `label` / `search_text`.
        tree_prefix: String,
        /// Display width in cells of `tree_prefix` (0, 2, 4, 6, or 8).
        indent_width: u16,
        running: bool,
        started_at: Instant,
        /// Capitalized agent-type label (e.g. `Explore`, `Plan`,
        /// `General`). Used to order subagents by type within their group.
        type_label: String,
    },
    Scheduled {
        id: u64,
        task_id: String,
        label: String,
        styled: Line<'static>,
        started_at: Instant,
        linked_subagent: Option<String>,
    },
    /// Collapsible group header row (e.g. `▾ Subagents 2`). Not a task —
    /// selecting it and pressing Enter (or clicking it) toggles the group's
    /// collapse state.
    Header {
        group: GroupKind,
        styled: Line<'static>,
    },
}

impl TaskEntry {
    fn from_bg_task(
        task: &BgTaskState,
        highlight_cache: &mut HashMap<String, Vec<Span<'static>>>,
    ) -> Self {
        // Prefer the tool call's description over the raw command for the
        // pane label. The full command is always available via the block
        // viewer (preamble of the BgTaskBlock).
        let description = task
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let running = task.status == BgTaskStatus::Running;
        let (label, styled) = if task.is_monitor {
            // Monitor: blue "Monitor" tag + neutral description, mirroring
            // scheduled `/loop` rows. Falls back to the command if the
            // description is somehow empty. The description (not the raw
            // command) is what we show, so it never gets bash-highlighted.
            let theme = Theme::current();
            let text = description
                .map(|d| d.replace('\n', " "))
                .unwrap_or_else(|| task.command.trim().replace('\n', " "));
            const TAG: &str = "Monitor";
            let desc_style = if running {
                Style::default().fg(theme.text_secondary)
            } else {
                Style::default().fg(theme.gray_bright)
            };
            let label = format!("{TAG} {text}");
            let styled = Line::from(vec![
                Span::styled(format!("{TAG} "), Style::default().fg(theme.accent_system)),
                Span::styled(text, desc_style),
            ]);
            (label, styled)
        } else if let Some(desc) = description {
            // Collapse newlines so multi-line descriptions render on one row.
            let one_line = desc.replace('\n', " ");
            let theme = Theme::current();
            // Prefix the description with a constant `Task` tag in the
            // theme's secondary text color so the entry type is identifiable
            // at a glance, the same way subagent rows lead with their
            // agent-type label. The prefix is included in `label` so it
            // is searchable (the tasks-pane filter matches against `label`).
            const PREFIX: &str = "Task ";
            let desc_style = if running {
                Style::default().fg(theme.text_primary)
            } else {
                Style::default().fg(theme.gray_bright)
            };
            let label = format!("{PREFIX}{one_line}");
            let styled = Line::from(vec![
                Span::styled(PREFIX, Style::default().fg(theme.text_secondary)),
                Span::styled(one_line, desc_style),
            ]);
            (label, styled)
        } else {
            let trimmed = task.command.trim();
            let label = if let Some(nl) = trimmed.find('\n') {
                let first_line = trimmed[..nl].trim_end();
                format!("{first_line}\u{2026}")
            } else {
                trimmed.to_string()
            };

            let base_spans = highlight_cache
                .entry(label.clone())
                .or_insert_with(|| highlight_bash_command(&label))
                .clone();

            let spans = if running {
                base_spans
            } else {
                dim_spans(&base_spans, 0.45)
            };
            (label, Line::from(spans))
        };

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        task.task_id.hash(&mut hasher);
        let id = hasher.finish();

        TaskEntry::BgTask {
            id,
            task_id: task.task_id.clone(),
            label,
            styled,
            running,
            start_time: task.start_time,
            is_monitor: task.is_monitor,
        }
    }

    #[cfg(test)]
    fn from_subagent(info: &SubagentInfo) -> Self {
        Self::from_subagent_with_tree(info, String::new(), 0)
    }

    fn agent_stable_id(child_session_id: &str) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "agent:".hash(&mut hasher);
        child_session_id.hash(&mut hasher);
        hasher.finish()
    }

    fn from_subagent_with_tree(
        info: &SubagentInfo,
        tree_prefix: String,
        indent_width: u16,
    ) -> Self {
        let theme = Theme::current();

        // Single consolidated label (subagent_type > tag > "general") plus
        // description with any `[tag]` prefix stripped.
        let (type_label, description) = format_subagent_label(info);
        let model_suffix = crate::app::subagent::format_subagent_model(
            info.model.as_deref(),
            info.reasoning_effort,
        );

        // Label color is state-driven: pending_kill / running stay vivid;
        // completed / failed keep their hue (green / red) but blend toward
        // the background so finished entries recede without losing their
        // success-vs-failure signal.
        let raw_type_color = if info.pending_kill {
            theme.accent_error
        } else if info.is_running() {
            theme.accent_running
        } else if info.status.as_deref() == Some("completed") {
            theme.accent_success
        } else {
            theme.accent_error
        };
        let type_color = if info.is_running() || info.pending_kill {
            raw_type_color
        } else {
            crate::render::color::blend_color(theme.bg_base, raw_type_color, 0.45)
                .unwrap_or(raw_type_color)
        };
        let type_style = Style::default().fg(type_color);
        let desc_style = if info.is_running() {
            Style::default().fg(theme.text_primary)
        } else {
            Style::default().fg(theme.gray_bright)
        };

        // Live activity suffix, running rows only. Prefer the conversation's
        // Solaris `TaskBoard` activeHeadline over generic phase/streaming
        // labels so `Thinking`/`Responding` never clobbers the active task,
        // and suppress the suffix when it duplicates the row description.
        const ACTIVITY_DESC_MAX_WIDTH: usize = 40;
        let desc_trimmed = description.trim();
        let activity = info
            .is_running()
            .then(|| {
                info.active_headline
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        info.activity_label
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
            })
            .flatten()
            .filter(|act| desc_trimmed.is_empty() || !act.eq_ignore_ascii_case(desc_trimmed));
        let shown_desc = match activity {
            Some(_) => {
                crate::render::line_utils::truncate_str(&description, ACTIVITY_DESC_MAX_WIDTH)
            }
            None => description.clone(),
        };

        // Skip the trailing-space separator when the cleaned description is
        // empty (reachable when `info.description == "[tag]"`); otherwise we
        // render `"Tag "` with a stray trailing space.
        //
        // The model is NOT rendered inline here — it's drawn right-aligned in
        // the overlay (just to the left of the elapsed/duration). The label
        // string below still includes the model so it remains searchable.
        let type_sep = if description.is_empty() { "" } else { " " };
        let mut spans = vec![
            Span::styled(format!("{type_label}{type_sep}"), type_style),
            Span::styled(shown_desc, desc_style),
        ];
        if let Some(activity) = activity {
            spans.push(Span::styled(
                format!(" \u{2014} {activity}"),
                Style::default().fg(theme.gray),
            ));
        }

        let label = match (description.is_empty(), model_suffix.is_empty()) {
            (true, true) => type_label.clone(),
            (true, false) => format!("{type_label} {model_suffix}"),
            (false, true) => format!("{type_label} {description}"),
            (false, false) => format!("{type_label} {description} {model_suffix}"),
        };
        let styled = Line::from(spans);

        // Use a different hash namespace to avoid collisions with bg tasks
        let id = Self::agent_stable_id(&info.child_session_id);

        TaskEntry::Agent {
            id,
            subagent_id: info.subagent_id.to_string(),
            child_session_id: info.child_session_id.to_string(),
            label,
            styled,
            tree_prefix,
            indent_width,
            running: info.is_running(),
            started_at: info.started_at,
            type_label,
        }
    }

    fn from_scheduled(
        info: &ScheduledTaskInfo,
        linked: Option<(String, bool)>,
        frame: crate::motion::FrameStamp,
    ) -> Self {
        let linked_running = linked.as_ref().is_some_and(|(_, running)| *running);
        let theme = Theme::current();
        let prompt_preview = if info.prompt.chars().count() > 60 {
            info.prompt.chars().take(57).collect::<String>() + "..."
        } else {
            info.prompt.clone()
        };
        let countdown = |schedule: &str, created: std::time::Instant| -> String {
            if let Some(secs) = crate::util::parse_schedule_interval_secs(schedule) {
                let approx = created + std::time::Duration::from_secs(secs);
                let now = frame.now();
                if approx > now {
                    format!(" (next in {})", format_duration(approx.duration_since(now)))
                } else {
                    " (due now)".to_string()
                }
            } else {
                String::new()
            }
        };
        let is_provisional = info.task_id.starts_with("provisional-");
        let suffix = if linked_running {
            " (running)".to_string()
        } else if is_provisional {
            " (starting)".to_string()
        } else if let Some(n) = &info.next_fire_at {
            if let Ok(dt) = DateTime::<chrono::FixedOffset>::parse_from_rfc3339(n) {
                let dt = dt.with_timezone(&Utc);
                let now = DateTime::<Utc>::from(frame.wall_now());
                if dt > now {
                    let dur = (dt - now).to_std().unwrap_or_default();
                    format!(" (next in {})", format_duration(dur))
                } else {
                    " (due now)".to_string()
                }
            } else {
                countdown(&info.human_schedule, info.created_at)
            }
        } else {
            countdown(&info.human_schedule, info.created_at)
        };
        // Capitalize the tag for display (`loop` → `Loop`) so it reads as a
        // proper label, matching the monitor row's `Monitor` tag.
        let tag_display = {
            let mut chars = info.tag.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        };
        let label = format!(
            "{} {} \u{b7} {}{}",
            tag_display, info.human_schedule, &prompt_preview, &suffix
        );

        // Only the tag (e.g. `Loop`) carries color — the blue system accent.
        // The schedule, prompt preview, and status suffix all render in the
        // neutral secondary text color so the row reads calmly with a single
        // point of color. No surrounding `[ ]` brackets: the color alone
        // sets the tag apart from the schedule that follows it.
        let schedule_style = format!("{} \u{b7} ", info.human_schedule);
        let neutral = Style::default().fg(theme.text_secondary);
        let styled = Line::from(vec![
            Span::styled(
                format!("{} ", tag_display),
                Style::default().fg(theme.accent_system),
            ),
            Span::styled(schedule_style, neutral),
            Span::styled(prompt_preview, neutral),
            if !suffix.is_empty() {
                Span::styled(suffix, neutral)
            } else {
                Span::raw("")
            },
        ]);

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "sched:".hash(&mut hasher);
        info.task_id.hash(&mut hasher);
        let id = hasher.finish();

        TaskEntry::Scheduled {
            id,
            task_id: info.task_id.clone(),
            label,
            styled,
            started_at: info.created_at,
            linked_subagent: linked.map(|(sid, _)| sid),
        }
    }

    /// Build a collapsible group header row, e.g. `▾ Subagents 2` (expanded)
    /// or `▸ Subagents 2` (collapsed). The chevron + count are baked into the
    /// styled line; the label aligns with item labels (the `chevron + space`
    /// prefix is the same width as an item's 2-space indent).
    fn header(group: GroupKind, count: usize, collapsed: bool) -> Self {
        let theme = Theme::current();
        let chevron = if collapsed { "\u{25B8} " } else { "\u{25BE} " };
        let styled = Line::from(vec![
            Span::styled(chevron, Style::default().fg(theme.gray)),
            Span::styled(
                group.label(),
                Style::default()
                    .fg(theme.gray_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {count}"), Style::default().fg(theme.gray)),
        ]);
        TaskEntry::Header { group, styled }
    }

    /// Which collapsible group this entry belongs to.
    fn group_kind(&self) -> GroupKind {
        match self {
            TaskEntry::Agent { .. } => GroupKind::Subagents,
            TaskEntry::BgTask {
                is_monitor: false, ..
            } => GroupKind::Tasks,
            TaskEntry::BgTask {
                is_monitor: true, ..
            } => GroupKind::Watchers,
            TaskEntry::Scheduled { .. } => GroupKind::Watchers,
            TaskEntry::Header { group, .. } => *group,
        }
    }

    fn is_running(&self) -> bool {
        match self {
            TaskEntry::BgTask { running, .. } | TaskEntry::Agent { running, .. } => *running,
            TaskEntry::Scheduled { .. } => true,
            TaskEntry::Header { .. } => false,
        }
    }

    /// Fine-grained sort rank, distinct per task kind so each renders as a
    /// contiguous block: subagents (0) → one-shot bg tasks (1) → monitors
    /// (2) → scheduled/loops (3). Monitors and loops share the `Watchers`
    /// group/header but keep distinct ranks so monitors always sort before
    /// loops within that section.
    fn type_order(&self) -> u8 {
        match self {
            TaskEntry::Agent { .. } => 0,
            TaskEntry::BgTask {
                is_monitor: false, ..
            } => 1,
            TaskEntry::BgTask {
                is_monitor: true, ..
            } => 2,
            TaskEntry::Scheduled { .. } => 3,
            // Headers never appear in the sorted `items` list; fall back to
            // the group's coarse order for completeness.
            TaskEntry::Header { group, .. } => group.order(),
        }
    }
}

impl ListItem for TaskEntry {
    fn content(&self) -> &Line<'_> {
        match self {
            TaskEntry::BgTask { styled, .. }
            | TaskEntry::Agent { styled, .. }
            | TaskEntry::Scheduled { styled, .. }
            | TaskEntry::Header { styled, .. } => styled,
        }
    }

    fn prefix(&self) -> Option<Line<'_>> {
        match self {
            // Headers sit flush-left; their chevron occupies the same two
            // columns as an item's indent, so labels still line up.
            TaskEntry::Header { .. } => None,
            TaskEntry::Agent { tree_prefix, .. } if !tree_prefix.is_empty() => {
                let theme = Theme::current();
                Some(Line::from(vec![
                    Span::styled(tree_prefix.as_str(), Style::default().fg(theme.gray_dim)),
                    Span::raw("  "),
                ]))
            }
            _ => Some(Line::from(Span::raw("  "))),
        }
    }

    fn stable_id(&self) -> u64 {
        match self {
            TaskEntry::BgTask { id, .. }
            | TaskEntry::Agent { id, .. }
            | TaskEntry::Scheduled { id, .. } => *id,
            TaskEntry::Header { group, .. } => {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                "header:".hash(&mut hasher);
                group.order().hash(&mut hasher);
                hasher.finish()
            }
        }
    }

    fn is_selectable(&self) -> bool {
        true
    }

    fn search_text(&self) -> &str {
        match self {
            TaskEntry::BgTask { label, .. }
            | TaskEntry::Agent { label, .. }
            | TaskEntry::Scheduled { label, .. } => label,
            TaskEntry::Header { group, .. } => group.label(),
        }
    }
}

// ---------------------------------------------------------------------------
// TasksPane
// ---------------------------------------------------------------------------

/// Temporary data for the overlay pass (avoids borrowing entries during mutation).
enum OverlayEntryData {
    BgTask(String),
    Agent(String, String, u16),
    Scheduled(String, Option<String>),
}

/// Visual depth cap for nested subagent tree connectors (Solaris `max_depth = 3` + 1 headroom).
const MAX_SUBAGENT_TREE_DEPTH: usize = 4;

fn sort_subagent_siblings(bucket: &mut [&SubagentInfo]) {
    bucket.sort_by(|a, b| {
        b.is_running()
            .cmp(&a.is_running())
            .then_with(|| format_subagent_label(a).0.cmp(&format_subagent_label(b).0))
            .then_with(|| b.started_at.cmp(&a.started_at))
            .then_with(|| {
                TaskEntry::agent_stable_id(&a.child_session_id)
                    .cmp(&TaskEntry::agent_stable_id(&b.child_session_id))
            })
    });
}

fn build_subagent_tree_entries(
    subagents: &HashMap<String, SubagentInfo>,
    show_done: bool,
) -> Vec<TaskEntry> {
    use std::collections::HashSet;

    // Select visible subagents. When `show_done == false`, keep finished
    // ancestors of any running descendant (cycle-guarded) so a running
    // grandchild under an idle persistent parent remains nested in context.
    let mut visible_ids: HashSet<&str> = HashSet::new();
    if show_done {
        for cid in subagents.keys() {
            visible_ids.insert(cid.as_str());
        }
    } else {
        for (cid, info) in subagents {
            if info.is_running() {
                visible_ids.insert(cid.as_str());
                let mut cur = info.parent_id.as_deref();
                let mut guard = HashSet::new();
                guard.insert(cid.as_str());
                while let Some(pid) = cur.map(str::trim).filter(|p| !p.is_empty() && *p != "main") {
                    if !guard.insert(pid) {
                        break;
                    }
                    let Some(parent_info) = subagents.get(pid) else {
                        break;
                    };
                    visible_ids.insert(pid);
                    cur = parent_info.parent_id.as_deref();
                }
            }
        }
    }

    let mut roots: Vec<&SubagentInfo> = Vec::new();
    let mut children_map: HashMap<&str, Vec<&SubagentInfo>> = HashMap::new();
    for &cid in &visible_ids {
        let Some(info) = subagents.get(cid) else {
            continue;
        };
        let parent_key = info
            .parent_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "main" && *p != cid && visible_ids.contains(*p));
        if let Some(pid) = parent_key {
            children_map.entry(pid).or_default().push(info);
        } else {
            roots.push(info);
        }
    }
    sort_subagent_siblings(&mut roots);
    for kids in children_map.values_mut() {
        sort_subagent_siblings(kids);
    }

    fn visit<'a>(
        info: &'a SubagentInfo,
        depth: usize,
        ancestors_have_more: &mut Vec<bool>,
        is_last: bool,
        children_map: &HashMap<&str, Vec<&'a SubagentInfo>>,
        visited: &mut HashSet<&'a str>,
        out: &mut Vec<TaskEntry>,
    ) {
        if !visited.insert(info.child_session_id.as_ref()) {
            return;
        }
        let (tree_prefix, indent_width) = if depth == 0 {
            (String::new(), 0u16)
        } else {
            let visual_depth = depth.min(MAX_SUBAGENT_TREE_DEPTH);
            let mut prefix = String::with_capacity(visual_depth * 4);
            for &has_more in ancestors_have_more.iter().take(visual_depth - 1) {
                if has_more {
                    prefix.push_str("\u{2502} ");
                } else {
                    prefix.push_str("  ");
                }
            }
            if is_last {
                prefix.push_str("\u{2514} ");
            } else {
                prefix.push_str("\u{251C} ");
            }
            (prefix, (visual_depth as u16) * 2)
        };
        out.push(TaskEntry::from_subagent_with_tree(
            info,
            tree_prefix,
            indent_width,
        ));

        if let Some(kids) = children_map.get(info.child_session_id.as_ref()) {
            let unvisited_kids: Vec<&SubagentInfo> = kids
                .iter()
                .copied()
                .filter(|k| !visited.contains(k.child_session_id.as_ref()))
                .collect();
            let pushed_guide = depth > 0 && depth < MAX_SUBAGENT_TREE_DEPTH;
            if pushed_guide {
                ancestors_have_more.push(!is_last);
            }
            for (idx, kid) in unvisited_kids.iter().enumerate() {
                let kid_is_last = idx + 1 == unvisited_kids.len();
                visit(
                    kid,
                    depth + 1,
                    ancestors_have_more,
                    kid_is_last,
                    children_map,
                    visited,
                    out,
                );
            }
            if pushed_guide {
                ancestors_have_more.pop();
            }
        }
    }

    let mut visited: HashSet<&str> = HashSet::new();
    let mut out = Vec::with_capacity(visible_ids.len());
    let mut ancestors = Vec::new();
    for root in roots {
        visit(
            root,
            0,
            &mut ancestors,
            true,
            &children_map,
            &mut visited,
            &mut out,
        );
    }

    // Second pass: surface any remaining unvisited visible nodes (e.g. pure
    // `parent_id` cycles like `A <-> B`) as depth-0 roots so no subagent ever
    // vanishes silently.
    if visited.len() < visible_ids.len() {
        let mut fallback_roots: Vec<&SubagentInfo> = visible_ids
            .iter()
            .filter(|cid| !visited.contains(**cid))
            .filter_map(|cid| subagents.get(*cid))
            .collect();
        sort_subagent_siblings(&mut fallback_roots);
        for root in fallback_roots {
            if !visited.contains(root.child_session_id.as_ref()) {
                visit(
                    root,
                    0,
                    &mut ancestors,
                    true,
                    &children_map,
                    &mut visited,
                    &mut out,
                );
            }
        }
    }

    out
}

fn format_subagent_task_badge(
    counts: &crate::views::todo_pane::TodoCounts,
    theme: &Theme,
) -> Option<(String, Color)> {
    let total = counts.total_excluding_cancelled();
    if total == 0 {
        return None;
    }
    if counts.blocked > 0 {
        Some((
            format!("{}/{} !{}", counts.completed, total, counts.blocked),
            theme.accent_error,
        ))
    } else if counts.completed == total {
        Some((format!("{}/{}", counts.completed, total), theme.accent_success))
    } else {
        Some((format!("{}/{}", counts.completed, total), theme.text_secondary))
    }
}

const MAX_TASKS_HEIGHT: u16 = 8;
const MAX_TASKS_FRACTION: f32 = 0.15;

pub struct TasksPane {
    /// Display list: sorted `items` with group headers inserted and
    /// collapsed groups' items removed. This is what the `ListPane` renders.
    entries: Vec<TaskEntry>,
    /// Sorted task items only (no headers). `entries` is derived from this by
    /// [`Self::rebuild_entries`]; kept so collapse toggles can rebuild the
    /// display list without re-reading the live task data.
    items: Vec<TaskEntry>,
    /// Groups the user has collapsed (header shown, items hidden).
    collapsed_groups: std::collections::HashSet<GroupKind>,
    pub list_state: ListPaneState,
    list_style: ListPaneStyle,
    show_done: bool,
    pub overlay: OverlayState,
    pub kill_button_rects: Vec<(TaskEntryId, Rect)>,
    pub view_button_rects: Vec<(TaskEntryId, Rect)>,
    pub hovered_kill: Option<TaskEntryId>,
    pub hovered_view: Option<TaskEntryId>,
    read_only: bool,
    prev_running_count: usize,
    opened_by_auto: bool,
    highlight_cache: HashMap<String, Vec<Span<'static>>>,
    last_theme: ThemeKind,
}

impl Default for TasksPane {
    fn default() -> Self {
        Self::new()
    }
}

/// Fill overlay cells with spaces so label text doesn't bleed through.
///
/// When the label extends into the area we're about to clear, place an
/// ellipsis `…` at the cell immediately to the left of the clear boundary so
/// the user sees that the row was truncated rather than just clipped silently.
/// The ellipsis inherits the style of the cell it lands on so it blends with
/// the surrounding label text.
fn clear_overlay_area(buf: &mut Buffer, area: Rect, y: u16, overlay_w: u16) {
    clear_overlay_area_protected(buf, area, y, overlay_w, area.x);
}

fn clear_overlay_area_protected(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    overlay_w: u16,
    left_protected: u16,
) {
    let area_right = area.x.saturating_add(area.width);
    let min_x = left_protected.clamp(area.x, area_right);
    let max_clear = area_right.saturating_sub(min_x);
    let clamped = overlay_w.min(max_clear);
    if clamped == 0 {
        return;
    }
    let clear_x = area_right - clamped;

    // Detect truncation BEFORE clearing: either `clear_x` holds visible label
    // text OR `clear_x` lands on the continuation cell of a 2-cell wide glyph
    // (e.g. CJK) anchored at `clear_x - 1`.
    let splits_wide_at_clear = clear_x > min_x
        && buf
            .cell((clear_x - 1, y))
            .is_some_and(|c| c.symbol().width() > 1);
    let has_content_at_clear = buf
        .cell((clear_x, y))
        .is_some_and(|c| !c.symbol().trim().is_empty());
    let needs_ellipsis = clear_x > min_x && (has_content_at_clear || splits_wide_at_clear);

    // Choose ellipsis host cell without leaving an orphaned 2-cell glyph:
    // - If `clear_x` split a wide glyph at `clear_x - 1`, overwrite `clear_x - 1`
    //   directly (clearing its continuation at `clear_x`).
    // - Otherwise, if `clear_x - 1` is the continuation cell of a wide glyph at
    //   `clear_x - 2` (within `min_x..`), place `…` at `clear_x - 2` and blank
    //   `clear_x - 1`.
    let (ell_x, blank_after_ell, ellipsis_style) = if needs_ellipsis {
        let host = clear_x - 1;
        if splits_wide_at_clear {
            let st = buf.cell((host, y)).map(|c| c.style()).unwrap_or_default();
            (Some(host), false, st)
        } else if host > min_x
            && buf
                .cell((host - 1, y))
                .is_some_and(|c| c.symbol().width() > 1)
        {
            let st = buf
                .cell((host - 1, y))
                .map(|c| c.style())
                .unwrap_or_default();
            (Some(host - 1), true, st)
        } else {
            let st = buf.cell((host, y)).map(|c| c.style()).unwrap_or_default();
            (Some(host), false, st)
        }
    } else {
        (None, false, Style::default())
    };

    let blanks = " ".repeat(clamped as usize);
    buf.set_span(clear_x, y, &Span::raw(blanks), clamped);

    if let Some(ex) = ell_x {
        buf.set_span(ex, y, &Span::styled("\u{2026}", ellipsis_style), 1);
        if blank_after_ell {
            buf.set_span(ex + 1, y, &Span::raw(" "), 1);
        }
    }
}

/// Draw a single scroll indicator glyph centered on row `y`, blanking the rest
/// of the row so it reads as a dedicated, easy-to-see indicator row — the same
/// ▲/▼ as the corner indicators, just centered for visibility.
fn draw_centered_arrow(buf: &mut Buffer, area: Rect, y: u16, arrow: &str, color: Color) {
    if area.width == 0 {
        return;
    }
    let blanks = " ".repeat(area.width as usize);
    buf.set_span(area.x, y, &Span::raw(blanks), area.width);
    let cx = area.x + area.width / 2;
    buf.set_span(
        cx,
        y,
        &Span::styled(arrow.to_string(), Style::default().fg(color)),
        1,
    );
}
impl TasksPane {
    pub fn new() -> Self {
        Self::with_read_only(false)
    }

    /// Create a task pane for historical browsing. It keeps the shared list
    /// renderer and view affordances, but omits actions that can change live
    /// work. The ordinary `h` toggle also exposes completed history.
    pub fn new_readonly() -> Self {
        Self::with_read_only(true)
    }

    fn with_read_only(read_only: bool) -> Self {
        let config = ListPaneConfig {
            follow_enabled: false,
            wrap_toggle_enabled: false,
            search_enabled: true,
            copy_enabled: true,
            show_selection_when_unfocused: false,
            visual_select_enabled: false,
            filter_enabled: true,
            goto_line_enabled: false,
        };
        let mut list_state = ListPaneState::new_with_config(WrapMode::NoWrap, false, config);
        list_state.set_clipboard_provider(Box::new(crate::clipboard::SystemClipboard));
        // This pane draws the scroll indicators (▲/▼) centered on dedicated
        // rows, so the generic right-corner indicators are suppressed.
        let list_style = ListPaneStyle {
            show_corner_indicators: false,
            ..ListPaneStyle::default()
        };
        Self {
            entries: Vec::new(),
            items: Vec::new(),
            collapsed_groups: std::collections::HashSet::new(),
            list_state,
            list_style,
            show_done: false,
            overlay: OverlayState::hidden(),
            kill_button_rects: Vec::new(),
            view_button_rects: Vec::new(),
            hovered_kill: None,
            hovered_view: None,
            read_only,
            prev_running_count: 0,
            opened_by_auto: false,
            highlight_cache: HashMap::new(),
            last_theme: Theme::current_kind(),
        }
    }

    // -- Data sync -----------------------------------------------------------

    #[cfg(test)]
    pub fn sync(
        &mut self,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        subagents: &HashMap<String, SubagentInfo>,
        scheduled: &HashMap<String, ScheduledTaskInfo>,
    ) {
        self.sync_at(
            bg_tasks,
            subagents,
            scheduled,
            crate::motion::FrameStamp::default(),
        );
    }

    pub fn sync_at(
        &mut self,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        subagents: &HashMap<String, SubagentInfo>,
        scheduled: &HashMap<String, ScheduledTaskInfo>,
        frame: crate::motion::FrameStamp,
    ) {
        // Detect theme switch and refresh caches.
        let current_theme = Theme::current_kind();
        if current_theme != self.last_theme {
            self.last_theme = current_theme;
            self.list_style = ListPaneStyle {
                show_corner_indicators: false,
                ..ListPaneStyle::default()
            };
            self.highlight_cache.clear();
        }

        self.items.clear();

        // Build subagents separately in cycle-safe `parent_id` DFS tree order
        // so nested conversations stay grouped beneath their parent instead of
        // being flattened by a global sort.
        let agent_items = build_subagent_tree_entries(subagents, self.show_done);

        // Add non-agent items (bg tasks + scheduled loops) and sort only them.
        let mut other_items: Vec<TaskEntry> = Vec::new();
        for task in bg_tasks.values() {
            if self.show_done || task.status == BgTaskStatus::Running {
                other_items.push(TaskEntry::from_bg_task(task, &mut self.highlight_cache));
            }
        }

        // Add scheduled task items (always "running")
        for info in scheduled.values() {
            let linked = info.last_subagent_id.as_deref().and_then(|sid| {
                subagents
                    .values()
                    .find(|s| s.subagent_id.as_ref() == sid)
                    .map(|s| (sid.to_string(), s.is_running()))
            });
            other_items.push(TaskEntry::from_scheduled(info, linked, frame));
        }

        // Sort non-agent items: tasks → monitors → scheduled, running before
        // done within each group, then newest-first, then stable id tiebreak.
        other_items.sort_by(|a, b| {
            a.type_order()
                .cmp(&b.type_order())
                .then_with(|| b.is_running().cmp(&a.is_running()))
                .then_with(|| match (a, b) {
                    (
                        TaskEntry::Scheduled { started_at: a, .. },
                        TaskEntry::Scheduled { started_at: b, .. },
                    ) => b.cmp(a),
                    (
                        TaskEntry::BgTask { start_time: a, .. },
                        TaskEntry::BgTask { start_time: b, .. },
                    ) => b.cmp(a),
                    _ => std::cmp::Ordering::Equal,
                })
                .then_with(|| a.stable_id().cmp(&b.stable_id()))
        });

        self.items = agent_items;
        self.items.extend(other_items);

        // Auto-expand: forget the collapse state of any group that no longer
        // has items, so when items later return (e.g. a new subagent spawns
        // after the group emptied) the group reappears expanded instead of
        // hidden under a stale collapsed header.
        if !self.collapsed_groups.is_empty() {
            let mut present = [false; GROUP_KIND_COUNT];
            for it in &self.items {
                present[it.group_kind().order() as usize] = true;
            }
            self.collapsed_groups
                .retain(|g| present[g.order() as usize]);
        }

        // Build the display list: group headers + (non-collapsed) items.
        self.rebuild_entries();

        // Count running for edge detection. Replay-restored bg tasks are
        // excluded: on resume they are historical context (cold loads
        // reconcile them away within the same `session/load`; on warm
        // reconnects they are ambient, not new activity), so they must not
        // flash the overlay open on every resume.
        let running_count = bg_tasks
            .values()
            .filter(|t| t.status == BgTaskStatus::Running && !t.restored_from_replay)
            .count()
            + subagents
                .values()
                .filter(|s| s.is_running())
                .count()
            + scheduled.len();

        // Auto-show: running went from 0 to N
        if running_count > 0 && self.prev_running_count == 0 {
            self.overlay.show();
            self.opened_by_auto = true;
        }

        // Auto-close: running went from N to 0, auto-shown, not focused
        if running_count == 0
            && self.prev_running_count > 0
            && self.overlay.visible
            && !self.overlay.focused
            && self.opened_by_auto
            && !self.show_done
        {
            self.overlay.visible = false;
            self.opened_by_auto = false;
        }

        self.prev_running_count = running_count;
    }

    /// Rebuild the display `entries` from the sorted `items`: insert a header
    /// at each group boundary (with the group's item count), and include a
    /// group's items only when the group is not collapsed. Relies on `items`
    /// already being sorted so each group is contiguous.
    fn rebuild_entries(&mut self) {
        self.entries.clear();
        // Per-group item counts (indexed by `GroupKind::order`).
        let mut counts: [usize; GROUP_KIND_COUNT] = [0; GROUP_KIND_COUNT];
        for it in &self.items {
            counts[it.group_kind().order() as usize] += 1;
        }
        let mut last: Option<GroupKind> = None;
        for it in &self.items {
            let group = it.group_kind();
            if last != Some(group) {
                let collapsed = self.collapsed_groups.contains(&group);
                self.entries.push(TaskEntry::header(
                    group,
                    counts[group.order() as usize],
                    collapsed,
                ));
                last = Some(group);
            }
            if !self.collapsed_groups.contains(&group) {
                self.entries.push(it.clone());
            }
        }
    }

    /// Toggle a group's collapse state (used by Enter / Ctrl-F / click).
    pub fn toggle_group(&mut self, group: GroupKind) {
        let collapsed = self.collapsed_groups.contains(&group);
        self.set_group_collapsed(group, !collapsed);
    }

    /// Explicitly set a group's collapse state (used by ← / →, which collapse
    /// and expand respectively rather than toggle). When the state changes,
    /// rebuild the display list and keep the group's header selected so the
    /// cursor doesn't jump. Returns `true` if the state actually changed.
    pub fn set_group_collapsed(&mut self, group: GroupKind, collapsed: bool) -> bool {
        let changed = if collapsed {
            self.collapsed_groups.insert(group)
        } else {
            self.collapsed_groups.remove(&group)
        };
        if changed {
            self.rebuild_entries();
            if let Some(header) = self
                .entries
                .iter()
                .find(|e| matches!(e, TaskEntry::Header { group: g, .. } if *g == group))
            {
                let id = header.stable_id();
                self.list_state.select_by_id(id);
            }
        }
        changed
    }

    /// If the selected entry is a group header, return its group.
    pub fn selected_header_group(&self) -> Option<GroupKind> {
        match self.selected_entry()? {
            TaskEntry::Header { group, .. } => Some(*group),
            _ => None,
        }
    }

    pub fn running_count(
        &self,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        subagents: &HashMap<String, SubagentInfo>,
        scheduled: &HashMap<String, ScheduledTaskInfo>,
    ) -> usize {
        bg_tasks
            .values()
            .filter(|t| t.status == BgTaskStatus::Running)
            .count()
            + subagents
                .values()
                .filter(|s| s.is_running())
                .count()
            + scheduled.len()
    }

    // -- Visibility ----------------------------------------------------------

    pub fn show_done(&self) -> bool {
        self.show_done
    }

    pub fn is_visible(&self) -> bool {
        self.overlay.visible
    }

    pub fn on_state_change(&mut self) {
        if !self.overlay.visible {
            self.list_state.close_input_bar();
        }
        self.opened_by_auto = false;
    }

    pub fn desired_height(&self, view_height: u16) -> u16 {
        if !self.overlay.visible {
            return 0;
        }
        if view_height < 12 {
            return 0;
        }
        let count = self.entries.len();
        if count == 0 {
            return 1;
        }
        let fraction_cap = (view_height as f32 * MAX_TASKS_FRACTION).floor() as u16;
        let max = MAX_TASKS_HEIGHT.min(fraction_cap).max(1);
        // Reserve one extra row for the search/filter input bar (or an
        // accepted matcher's status line) so it gets its own line instead of
        // displacing the last task/agent entry. `ListPane` carves the bar out
        // of the bottom of the area it's given, so without this the pane would
        // show one fewer entry the moment `/` (or `f`) is pressed.
        let bar = u16::from(
            self.list_state.input_mode().is_some() || self.list_state.matcher().is_some(),
        );
        (count as u16).min(max).max(1) + bar
    }

    pub fn has_live_motion(&self) -> bool {
        self.entries.iter().any(|e| e.is_running())
    }

    // -- Input handling ------------------------------------------------------

    pub fn handle_key(&mut self, key: &KeyEvent) -> bool {
        if crate::key!('h').matches(key) && self.list_state.input_mode().is_none() {
            self.show_done = !self.show_done;
            return true;
        }
        if self.entries.is_empty() {
            return false;
        }
        self.list_state.handle_key_event(key, &self.entries)
    }

    pub fn handle_paste(&mut self, text: &str) -> bool {
        self.list_state.handle_paste(text, &self.entries)
    }

    pub fn handle_scroll(&mut self, lines: i32, col: u16, row: u16) {
        let max = match self.list_state.viewport_height() {
            0..=5 => 1,
            6..=10 => 2,
            _ => lines.unsigned_abs() as i32,
        };
        let capped = lines.signum() * lines.abs().min(max);
        self.list_state
            .handle_scroll_event(capped, col, row, &self.entries);
    }

    pub fn handle_mouse(&mut self, kind: MouseEventKind, col: u16, row: u16, area: Rect) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        self.list_state
            .handle_mouse_event(kind, col, row, area, &self.entries)
    }

    /// Get the selected entry (if any), mapping visual filter indices to physical indices.
    pub fn selected_entry(&self) -> Option<&TaskEntry> {
        let vi = self.list_state.selected_index()?;
        let pi = self.list_state.try_to_physical(vi)?;
        self.entries.get(pi)
    }

    /// Get the task_id if the selected entry is a BgTask.
    pub fn selected_task_id(&self) -> Option<&str> {
        match self.selected_entry()? {
            TaskEntry::BgTask { task_id, .. } => Some(task_id),
            _ => None,
        }
    }

    /// Get the subagent_id if the selected entry is an Agent.
    pub fn selected_subagent_id(&self) -> Option<&str> {
        match self.selected_entry()? {
            TaskEntry::Agent { subagent_id, .. } => Some(subagent_id),
            _ => None,
        }
    }

    /// Get the child_session_id if the selected entry is an Agent.
    pub fn selected_child_session_id(&self) -> Option<&str> {
        match self.selected_entry()? {
            TaskEntry::Agent {
                child_session_id, ..
            } => Some(child_session_id),
            _ => None,
        }
    }

    // -- Rendering -----------------------------------------------------------

    fn content_area(area: Rect, layout_cfg: &LayoutConfig) -> Rect {
        let pad_left = HorizontalLayout::ACCENT + layout_cfg.block_pad_left;
        let pad_right = layout_cfg.block_pad_right;
        Rect {
            x: area.x + pad_left,
            y: area.y,
            width: area.width.saturating_sub(pad_left + pad_right),
            height: area.height,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        focused: bool,
        layout_cfg: &LayoutConfig,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        subagents: &HashMap<String, SubagentInfo>,
        scheduled: &HashMap<String, ScheduledTaskInfo>,
        frame: crate::motion::FrameStamp,
    ) {
        let inner = Self::content_area(area, layout_cfg);
        if inner.width == 0 || inner.height == 0 {
            self.kill_button_rects.clear();
            self.view_button_rects.clear();
            return;
        }
        if self.entries.is_empty() {
            if inner.height > 0 && inner.width > 0 {
                let theme = Theme::current();
                if self.show_done {
                    let span = Span::styled(
                        "No tasks or agents.",
                        Style::default().fg(theme.gray_bright),
                    );
                    buf.set_span(inner.x, inner.y, &span, inner.width);
                } else {
                    let muted = Style::default().fg(theme.gray_bright);
                    let key_style = Style::default()
                        .fg(theme.text_primary)
                        .add_modifier(Modifier::BOLD);
                    let line = Line::from(vec![
                        Span::styled("No running tasks. Press ", muted),
                        Span::styled("h", key_style),
                        Span::styled(" to show all.", muted),
                    ]);
                    buf.set_line(inner.x, inner.y, &line, inner.width);
                }
            }
            return;
        }

        // Decide the reserved indicator rows from the EFFECTIVE filtered count
        // (NoWrap ⇒ one row per visible entry) and available content rows
        // (excluding any open search/filter bottom bar), then prepare layout
        // once with the final viewport.
        let total = self.list_state.effective_visible_count(&self.entries);
        let inner_bar_h = self.list_state.bottom_bar_height(inner.height);
        let content_rows = inner.height.saturating_sub(inner_bar_h);
        let scrollable = total > content_rows as usize && content_rows >= 3;
        let scroll = self.list_state.scroll_offset();

        // Reserve a row for a centered ▲ / ▼ indicator ONLY when that indicator
        // is actually shown — no blank reserved rows. The top row appears when
        // scrolled down; the bottom row appears when, after the top
        // reservation, content still extends past the viewport.
        let reserve_top = scrollable && scroll > 0;
        let top = u16::from(reserve_top);
        let rows_without_bottom = content_rows.saturating_sub(top) as usize;
        let reserve_bottom = scrollable && scroll + rows_without_bottom < total;
        let bottom = u16::from(reserve_bottom);

        let list_area = Rect {
            x: inner.x,
            y: inner.y + top,
            width: inner.width,
            height: inner.height - top - bottom,
        };
        self.list_state
            .prepare_layout(&self.entries, list_area.width, list_area.height);

        // ListPane draws its scrollbar in the last column of the area it's
        // given. The overlay (right-aligned kill/view buttons) paints over
        // that same column, covering the scrollbar. Hand the list an area
        // extended one column into the right padding so the scrollbar lands
        // just past the overlay's right edge.
        //
        // Derive `needs_scrollbar` from the laid-out height vs the actual list
        // viewport (excluding the bottom bar) to stay 100% in lockstep with
        // `ListPane::render` under both filtered and unfiltered views.
        let bar_height = self.list_state.bottom_bar_height(list_area.height);
        let list_vp = list_area.height.saturating_sub(bar_height) as usize;
        let needs_scrollbar = self.list_state.total_height() > list_vp;
        let lp_area = if needs_scrollbar && list_area.right() < area.right() {
            Rect {
                width: list_area.width + 1,
                ..list_area
            }
        } else {
            list_area
        };
        ListPane::new(&self.entries)
            .focused(focused)
            .style(self.list_style)
            .render(lp_area, buf, &mut self.list_state);

        // The right-corner indicators (▲/▼) are suppressed for this pane;
        // instead we draw the same glyphs, in the same color, centered on the
        // reserved row(s) so they're easier to see.
        let arrow_color = self.list_style.indicator_fg;
        if reserve_top {
            draw_centered_arrow(buf, inner, inner.y, "\u{25B2}", arrow_color);
        }
        if reserve_bottom {
            draw_centered_arrow(
                buf,
                inner,
                inner.y + inner.height - 1,
                "\u{25BC}",
                arrow_color,
            );
        }

        // Overlay pass — positioned over the list area so the kill/view button
        // rows line up with the rows the list actually rendered. When the
        // search/filter input bar is open (or an accepted matcher's status is
        // shown), `ListPane` reserves the bottom row(s) of `list_area` for it,
        // so shrink the overlay area to match — otherwise the spinner icons
        // and kill/view buttons paint over the input bar (e.g. the `⸬` spinner
        // corrupting `search:` into `⸬earch:`).
        let overlay_area = Rect {
            height: list_area.height.saturating_sub(bar_height),
            ..list_area
        };
        self.render_overlay(overlay_area, buf, bg_tasks, subagents, scheduled, frame);
    }

    fn render_overlay(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        subagents: &HashMap<String, SubagentInfo>,
        _scheduled: &HashMap<String, ScheduledTaskInfo>,
        frame: crate::motion::FrameStamp,
    ) {
        let theme = Theme::current();
        self.kill_button_rects.clear();
        self.view_button_rects.clear();
        if area.width == 0 || area.height == 0 {
            return;
        }

        // Collect entry data via `ListPaneState::visible_range()` + `try_to_physical()`
        // so filtered (`f`) views align overlays with the actual rendered rows.
        let visible: Vec<(u16, OverlayEntryData)> = self
            .list_state
            .visible_range()
            .enumerate()
            .take_while(|(vis_row, _)| area.y + (*vis_row as u16) < area.y + area.height)
            .filter_map(|(vis_row, vi)| {
                let pi = self.list_state.try_to_physical(vi)?;
                let entry = self.entries.get(pi)?;
                let y = area.y + vis_row as u16;
                let data = match entry {
                    TaskEntry::BgTask { task_id, .. } => OverlayEntryData::BgTask(task_id.clone()),
                    TaskEntry::Agent {
                        subagent_id,
                        child_session_id,
                        indent_width,
                        ..
                    } => OverlayEntryData::Agent(
                        subagent_id.clone(),
                        child_session_id.clone(),
                        *indent_width,
                    ),
                    TaskEntry::Scheduled {
                        task_id,
                        linked_subagent,
                        ..
                    } => OverlayEntryData::Scheduled(task_id.clone(), linked_subagent.clone()),
                    // Group headers have no kill/view buttons; they still
                    // occupy a row (vis_row is enumerated before this filter),
                    // so the y offsets for following items stay correct.
                    TaskEntry::Header { .. } => return None,
                };
                Some((y, data))
            })
            .collect();

        for (y, data) in visible {
            match data {
                OverlayEntryData::BgTask(ref task_id) => {
                    let Some(task) = bg_tasks.get(task_id) else {
                        continue;
                    };
                    self.render_bg_task_overlay(area, buf, y, task_id, task, &theme, frame);
                }
                OverlayEntryData::Agent(ref subagent_id, ref child_session_id, indent_width) => {
                    let Some(info) = subagents.get(child_session_id) else {
                        continue;
                    };
                    self.render_agent_overlay(
                        area,
                        buf,
                        y,
                        subagent_id,
                        info,
                        indent_width,
                        &theme,
                        frame,
                    );
                }
                OverlayEntryData::Scheduled(ref task_id, ref linked_subagent) => {
                    self.render_scheduled_overlay(
                        area,
                        buf,
                        y,
                        task_id,
                        linked_subagent.as_deref(),
                        &theme,
                        frame,
                    );
                }
            }
        }
    }

    fn render_bg_task_overlay(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        y: u16,
        task_id: &str,
        task: &BgTaskState,
        theme: &Theme,
        frame: crate::motion::FrameStamp,
    ) {
        let (icon, icon_style, right_text, right_style) = if task.pending_kill && !self.read_only {
            let frames = crate::glyphs::dot_spinner_frames();
            (
                crate::motion::spinner_glyph(frame, frames),
                Style::default().fg(theme.accent_error),
                "killing\u{2026} ".to_string(),
                Style::default().fg(theme.accent_error),
            )
        } else {
            match task.status {
                BgTaskStatus::Running => {
                    let frames = crate::glyphs::dot_spinner_frames();
                    let elapsed = format_duration(task.elapsed_at(frame.wall_now()));
                    (
                        crate::motion::spinner_glyph(frame, frames),
                        Style::default().fg(theme.accent_running),
                        format!("{elapsed} "),
                        Style::default().fg(theme.gray),
                    )
                }
                BgTaskStatus::Done => {
                    let elapsed = format_duration(task.elapsed_at(frame.wall_now()));
                    (
                        crate::glyphs::check_mark(),
                        Style::default().fg(theme.accent_success),
                        format!("{elapsed} "),
                        Style::default().fg(theme.gray),
                    )
                }
                BgTaskStatus::Failed => {
                    let elapsed = format_duration(task.elapsed_at(frame.wall_now()));
                    (
                        crate::glyphs::ballot_x(),
                        Style::default().fg(theme.accent_error),
                        format!("{elapsed} "),
                        Style::default().fg(theme.gray),
                    )
                }
            }
        };

        buf.set_span(area.x, y, &Span::styled(icon, icon_style), 2);

        // Stdout line count, shown just to the left of the duration as
        // a compact `(N)` badge with SI scaling (`(1.2k)`, `(5.4M)`) so
        // huge outputs don't push the label off-screen. Hidden when
        // there's no captured output. Styled dim like the time text.
        // Reads the cached `stdout_line_count` (maintained by
        // `BgTaskState::set_stdout` / `append_stdout`) so the overlay
        // doesn't memchr-scan the full buffer per render frame.
        let badge = format_line_count_badge(task.stdout_line_count, task.truncated);
        let lines_text = if badge.is_empty() {
            String::new()
        } else {
            format!("{badge} ")
        };
        let lines_w = lines_text.width() as u16;

        // Clear overlay area to prevent label text bleeding through.
        let right_text_w = right_text.width() as u16;
        let bg_kill_w: u16 = if task.status == BgTaskStatus::Running && !self.read_only {
            3
        } else {
            0
        };
        let bg_overlay_w = bg_kill_w + 3 + right_text_w + lines_w + 1;
        clear_overlay_area(buf, area, y, bg_overlay_w);

        let mut rx = area.x + area.width;

        // Kill button (visible even during pending_kill so the user can retry)
        if task.status == BgTaskStatus::Running && !self.read_only {
            rx = rx.saturating_sub(3);
            let is_hovered = matches!(
                &self.hovered_kill,
                Some(TaskEntryId::BgTask(tid)) if tid == task_id
            );
            let kill_style = if is_hovered {
                Style::default().fg(theme.accent_error)
            } else {
                Style::default().fg(theme.gray)
            };
            buf.set_span(
                rx,
                y,
                &Span::styled(crate::glyphs::ballot_x_button(), kill_style),
                3,
            );
            self.kill_button_rects.push((
                TaskEntryId::BgTask(task_id.to_string()),
                Rect::new(rx, y, 3, 1),
            ));
        }

        // View button
        rx = rx.saturating_sub(3);
        let is_view_hovered = matches!(
            &self.hovered_view,
            Some(TaskEntryId::BgTask(tid)) if tid == task_id
        );
        let view_style = if is_view_hovered {
            Style::default().fg(theme.text_primary)
        } else {
            Style::default().fg(theme.gray)
        };
        buf.set_span(
            rx,
            y,
            &Span::styled(crate::glyphs::enlarge_button(), view_style),
            3,
        );
        self.view_button_rects.push((
            TaskEntryId::BgTask(task_id.to_string()),
            Rect::new(rx, y, 3, 1),
        ));

        // Time/status text
        let right_width = right_text.width() as u16;
        rx = rx.saturating_sub(right_width);
        buf.set_span(rx, y, &Span::styled(right_text, right_style), right_width);

        // Line count (just to the left of the duration).
        if lines_w > 0 {
            rx = rx.saturating_sub(lines_w);
            buf.set_span(
                rx,
                y,
                &Span::styled(lines_text, Style::default().fg(theme.gray)),
                lines_w,
            );
        }

        if rx > area.x {
            buf.set_span(rx - 1, y, &Span::raw(" "), 1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_agent_overlay(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        y: u16,
        subagent_id: &str,
        info: &SubagentInfo,
        indent_width: u16,
        theme: &Theme,
        frame: crate::motion::FrameStamp,
    ) {
        let (icon, icon_style, right_text, right_style) = if info.pending_kill && !self.read_only {
            let frames = crate::glyphs::dot_spinner_frames();
            (
                crate::motion::spinner_glyph(frame, frames),
                Style::default().fg(theme.accent_error),
                "killing\u{2026} ".to_string(),
                Style::default().fg(theme.accent_error),
            )
        } else if info.is_running() {
            let frames = crate::glyphs::dot_spinner_frames();
            let elapsed = format_duration(info.display_elapsed_at(frame.now()));
            (
                crate::motion::spinner_glyph(frame, frames),
                Style::default().fg(theme.accent_running),
                format!("{elapsed} "),
                Style::default().fg(theme.gray),
            )
        } else if info.status.as_deref() == Some("completed") {
            let elapsed = format_duration(info.display_elapsed_at(frame.now()));
            (
                crate::glyphs::check_mark(),
                Style::default().fg(theme.accent_success),
                format!("{elapsed} "),
                Style::default().fg(theme.gray),
            )
        } else {
            let elapsed = format_duration(info.display_elapsed_at(frame.now()));
            (
                crate::glyphs::ballot_x(),
                Style::default().fg(theme.accent_error),
                format!("{elapsed} "),
                Style::default().fg(theme.gray),
            )
        };

        // Paint status icon right after the tree connector so nested children
        // keep their spinner/check visually attached to the child node.
        let area_right = area.x.saturating_add(area.width);
        let icon_x = area.x.saturating_add(indent_width);
        if icon_x < area_right {
            let icon_w = area_right.saturating_sub(icon_x).min(2);
            buf.set_span(icon_x, y, &Span::styled(icon, icon_style), icon_w);
        }
        let left_protected = icon_x.saturating_add(2).min(area_right);
        let max_overlay_w = area_right.saturating_sub(left_protected);
        // Preserve readable room for tree connector + status icon + type/title.
        const MIN_LABEL_WIDTH: u16 = 12;
        let soft_budget = max_overlay_w.saturating_sub(MIN_LABEL_WIDTH);

        let badge = format_context_badge(info);
        let model_text = crate::app::subagent::format_subagent_model(
            info.model.as_deref(),
            info.reasoning_effort,
        );
        let task_badge = format_subagent_task_badge(&info.task_board_counts, theme);
        let right_text_w = right_text.width() as u16;
        let kill_w: u16 = if info.is_running() && !self.read_only {
            3
        } else {
            0
        };
        let view_w: u16 = if info.history_unavailable { 0 } else { 3 };
        let badge_w: u16 = if badge.is_empty() {
            0
        } else {
            badge.width() as u16 + 1
        };
        let model_w: u16 = if model_text.is_empty() {
            0
        } else {
            model_text.width() as u16 + 1
        };
        let task_w: u16 = task_badge
            .as_ref()
            .map(|(text, _)| text.width() as u16 + 1)
            .unwrap_or(0);

        // Progressively elide lower-priority right badges when horizontal space
        // is tight: drop `context_badge` first, then `model_text`, then
        // `task_badge`, preserving elapsed time and `[↗][✗]` controls.
        let mut show_context = badge_w > 0;
        let mut show_model = model_w > 0;
        let mut show_task = task_w > 0;
        let calc_w = |sc: bool, sm: bool, st: bool| -> u16 {
            kill_w
                + view_w
                + right_text_w
                + if st { task_w } else { 0 }
                + if sm { model_w } else { 0 }
                + if sc { badge_w } else { 0 }
                + 1
        };
        if calc_w(show_context, show_model, show_task) > soft_budget {
            show_context = false;
        }
        if calc_w(show_context, show_model, show_task) > soft_budget {
            show_model = false;
        }
        if calc_w(show_context, show_model, show_task) > soft_budget {
            show_task = false;
        }

        // Compute exact non-underflowing fit flags before clearing so skipped
        // items never erase label cells and narrow widths can never underflow.
        let mut rem = max_overlay_w;
        let draw_kill = kill_w > 0 && rem >= kill_w;
        if draw_kill {
            rem -= kill_w;
        }
        let draw_view = view_w > 0 && rem >= view_w;
        if draw_view {
            rem -= view_w;
        }
        let draw_elapsed = right_text_w > 0 && rem >= right_text_w;
        if draw_elapsed {
            rem -= right_text_w;
        }
        let draw_task = show_task && task_w > 0 && rem >= task_w;
        if draw_task {
            rem -= task_w;
        }
        let draw_model = show_model && model_w > 0 && rem >= model_w;
        if draw_model {
            rem -= model_w;
        }
        let draw_context = show_context && badge_w > 0 && rem >= badge_w;
        if draw_context {
            rem -= badge_w;
        }

        let painted_w = max_overlay_w - rem;
        let spacer_w = u16::from(painted_w > 0 && rem >= 1);
        let clear_w = painted_w + spacer_w;
        clear_overlay_area_protected(buf, area, y, clear_w, left_protected);

        let mut rx = area_right;

        // Kill button (visible even during pending_kill so the user can retry)
        if draw_kill {
            rx -= kill_w;
            let is_hovered = matches!(
                &self.hovered_kill,
                Some(TaskEntryId::Agent(sid)) if sid == subagent_id
            );
            let kill_style = if is_hovered {
                Style::default().fg(theme.accent_error)
            } else {
                Style::default().fg(theme.gray)
            };
            buf.set_span(
                rx,
                y,
                &Span::styled(crate::glyphs::ballot_x_button(), kill_style),
                kill_w,
            );
            self.kill_button_rects.push((
                TaskEntryId::Agent(subagent_id.to_string()),
                Rect::new(rx, y, kill_w, 1),
            ));
        }

        if draw_view {
            rx -= view_w;
            let is_view_hovered = matches!(
                &self.hovered_view,
                Some(TaskEntryId::Agent(sid)) if sid == subagent_id
            );
            let view_style = if is_view_hovered {
                Style::default().fg(theme.text_primary)
            } else {
                Style::default().fg(theme.gray)
            };
            buf.set_span(
                rx,
                y,
                &Span::styled(crate::glyphs::enlarge_button(), view_style),
                view_w,
            );
            self.view_button_rects.push((
                TaskEntryId::Agent(subagent_id.to_string()),
                Rect::new(rx, y, view_w, 1),
            ));
        }

        // Time/status text
        if draw_elapsed {
            rx -= right_text_w;
            buf.set_span(rx, y, &Span::styled(right_text, right_style), right_text_w);
        }

        // Per-child TaskBoard progress badge (`done/total` or `done/total !blocked`)
        if draw_task && let Some((ref task_text, task_color)) = task_badge {
            rx -= task_w;
            buf.set_span(
                rx,
                y,
                &Span::styled(format!("{task_text} "), Style::default().fg(task_color)),
                task_w,
            );
        }

        // Model (right-aligned, to the left of progress/elapsed)
        if draw_model {
            rx -= model_w;
            let mstyle = Style::default().fg(theme.gray);
            buf.set_span(
                rx,
                y,
                &Span::styled(format!("{model_text} "), mstyle),
                model_w,
            );
        }

        // Context badge (lowest priority — dropped first on narrow panes)
        if draw_context {
            rx -= badge_w;
            let bstyle = Style::default().fg(theme.gray).add_modifier(Modifier::DIM);
            buf.set_span(rx, y, &Span::styled(format!("{badge} "), bstyle), badge_w);
        }

        if spacer_w > 0 && rx > left_protected {
            buf.set_span(rx - 1, y, &Span::raw(" "), 1);
        }
    }

    fn render_scheduled_overlay(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        y: u16,
        task_id: &str,
        linked_subagent: Option<&str>,
        theme: &Theme,
        frame: crate::motion::FrameStamp,
    ) {
        let frames = crate::glyphs::dot_spinner_frames();
        let spinner = crate::motion::spinner_glyph(frame, frames);
        buf.set_span(
            area.x,
            y,
            &Span::styled(spinner, Style::default().fg(theme.accent_running)),
            2,
        );

        let kill_cols = if self.read_only { 0 } else { 4 };
        let view_cols = if linked_subagent.is_some() { 3 } else { 0 };
        let overlay_cols = kill_cols + view_cols;
        clear_overlay_area(buf, area, y, overlay_cols);

        let mut rx = area.x + area.width;

        if !self.read_only {
            // Kill button [✗]
            rx = rx.saturating_sub(3);
            let is_hovered = matches!(
                &self.hovered_kill,
                Some(TaskEntryId::Scheduled(tid)) if tid == task_id
            );
            let kill_style = if is_hovered {
                Style::default().fg(theme.accent_error)
            } else {
                Style::default().fg(theme.gray)
            };
            buf.set_span(
                rx,
                y,
                &Span::styled(crate::glyphs::ballot_x_button(), kill_style),
                3,
            );
            self.kill_button_rects.push((
                TaskEntryId::Scheduled(task_id.to_string()),
                Rect::new(rx, y, 3, 1),
            ));
        }

        if linked_subagent.is_some() {
            rx = rx.saturating_sub(3);
            let is_view_hovered = matches!(
                &self.hovered_view,
                Some(TaskEntryId::Scheduled(tid)) if tid == task_id
            );
            let view_style = if is_view_hovered {
                Style::default().fg(theme.text_primary)
            } else {
                Style::default().fg(theme.gray)
            };
            buf.set_span(
                rx,
                y,
                &Span::styled(crate::glyphs::enlarge_button(), view_style),
                3,
            );
            self.view_button_rects.push((
                TaskEntryId::Scheduled(task_id.to_string()),
                Rect::new(rx, y, 3, 1),
            ));
        }

        if rx > area.x {
            buf.set_span(rx - 1, y, &Span::raw(" "), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;
    use std::time::Instant;

    fn make_info() -> SubagentInfo {
        SubagentInfo {
            subagent_id: Arc::from("sa-1"),
            child_session_id: Arc::from("cs-1"),
            parent_id: None,
            description: Arc::from("Find API endpoints"),
            subagent_type: Arc::from("explore"),
            model: None,
            reasoning_effort: None,
            context_source: None,
            resumed_from: None,
            capability_mode: None,
            permission_mode: None,
            effective_permission_mode: None,
            context_normalized: false,
            parent_prompt_id: None,
            started_at: Instant::now(),
            last_progress_at: Instant::now(),
            finished: false,
            status: None,
            error: None,
            duration_ms: None,
            tool_calls: None,
            turns: None,
            turn_count: None,
            tool_call_count: None,
            tokens_used: None,
            context_window_tokens: None,
            context_usage_pct: None,
            tools_used: Vec::new(),
            error_count: None,
            activity_label: None,
            active_headline: None,
            task_board_counts: crate::views::todo_pane::TodoCounts::default(),
            task_board_rev: None,
            is_background: false,
            pending_kill: false,
            kill_requested_at: None,
            scrollback_entry_id: None,
            prompt: None,
            child_cwd: None,
            worktree_path: None,
            child_updates_replayed: false,
            history_unavailable: false,
            last_finalized_turn_id: None,
        }
    }

    fn make_bg_task(task_id: &str, command: &str, status: BgTaskStatus) -> BgTaskState {
        BgTaskState {
            task_id: task_id.into(),
            tool_call_id: String::new(),
            command: command.into(),
            description: None,
            cwd: String::new(),
            output_file: String::new(),
            status,
            start_time: SystemTime::now(),
            end_time: None,
            exit_code: None,
            signal: None,
            stdout: String::new(),
            stdout_line_count: 0,
            truncated: false,
            pending_kill: false,
            kill_requested_at: None,
            scrollback_entry_id: None,
            is_monitor: false,
            restored_from_replay: false,
        }
    }

    #[test]
    fn line_badge_empty_for_zero() {
        assert_eq!(format_line_count_badge(0, false), "");
        // `truncated` doesn't conjure a badge out of an empty buffer.
        assert_eq!(format_line_count_badge(0, true), "");
    }

    #[test]
    fn line_badge_raw_under_thousand() {
        assert_eq!(format_line_count_badge(1, false), "(1)");
        assert_eq!(format_line_count_badge(42, false), "(42)");
        assert_eq!(format_line_count_badge(999, false), "(999)");
    }

    #[test]
    fn line_badge_decimal_thousands() {
        assert_eq!(format_line_count_badge(1_000, false), "(1.0k)");
        assert_eq!(format_line_count_badge(1_234, false), "(1.2k)");
        // Truncation, not rounding: 1999 stays at "1.9k".
        assert_eq!(format_line_count_badge(1_999, false), "(1.9k)");
        assert_eq!(format_line_count_badge(9_999, false), "(9.9k)");
    }

    #[test]
    fn line_badge_whole_thousands() {
        assert_eq!(format_line_count_badge(10_000, false), "(10k)");
        assert_eq!(format_line_count_badge(99_999, false), "(99k)");
        assert_eq!(format_line_count_badge(123_456, false), "(123k)");
        assert_eq!(format_line_count_badge(999_999, false), "(999k)");
    }

    #[test]
    fn line_badge_decimal_millions() {
        assert_eq!(format_line_count_badge(1_000_000, false), "(1.0M)");
        assert_eq!(format_line_count_badge(1_234_567, false), "(1.2M)");
        assert_eq!(format_line_count_badge(9_999_999, false), "(9.9M)");
    }

    #[test]
    fn line_badge_whole_millions() {
        assert_eq!(format_line_count_badge(10_000_000, false), "(10M)");
        assert_eq!(format_line_count_badge(123_456_789, false), "(123M)");
        assert_eq!(format_line_count_badge(999_999_999, false), "(999M)");
    }

    #[test]
    fn line_badge_truncated_appends_plus_suffix() {
        assert_eq!(format_line_count_badge(42, true), "(42+)");
        assert_eq!(format_line_count_badge(1_234, true), "(1.2k+)");
        assert_eq!(format_line_count_badge(123_456, true), "(123k+)");
        assert_eq!(format_line_count_badge(1_234_567, true), "(1.2M+)");
        assert_eq!(format_line_count_badge(123_456_789, true), "(123M+)");
    }

    #[test]
    fn bg_task_label_single_line() {
        let task = make_bg_task("t1", "cargo test --release", BgTaskStatus::Running);
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let label = match &entry {
            TaskEntry::BgTask { label, .. } => label.as_str(),
            _ => panic!("expected BgTask variant"),
        };
        assert_eq!(label, "cargo test --release");
    }

    #[test]
    fn bg_task_label_multiline_truncated() {
        let task = make_bg_task("t2", "echo hello\necho world", BgTaskStatus::Done);
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let label = match &entry {
            TaskEntry::BgTask { label, .. } => label.as_str(),
            _ => panic!("expected BgTask variant"),
        };
        assert!(
            label.ends_with('\u{2026}'),
            "multiline command should be truncated with ellipsis: {label}",
        );
        assert!(
            !label.contains('\n'),
            "label should be single line: {label}",
        );
    }

    #[test]
    fn bg_task_label_prefers_description_over_command() {
        let mut task = make_bg_task("t3", "cargo test --release", BgTaskStatus::Running);
        task.description = Some("Run release tests".into());
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let label = match &entry {
            TaskEntry::BgTask { label, .. } => label.as_str(),
            _ => panic!("expected BgTask variant"),
        };
        // `Task ` prefix is included in the searchable label.
        assert_eq!(label, "Task Run release tests");
    }

    #[test]
    fn bg_task_styled_prefix_uses_secondary_color() {
        let mut task = make_bg_task("t3a", "cargo test --release", BgTaskStatus::Running);
        task.description = Some("Run release tests".into());
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let styled = match &entry {
            TaskEntry::BgTask { styled, .. } => styled,
            _ => panic!("expected BgTask variant"),
        };
        let theme = Theme::current();
        assert_eq!(styled.spans.len(), 2);
        assert_eq!(styled.spans[0].content.as_ref(), "Task ");
        assert_eq!(styled.spans[0].style.fg, Some(theme.text_secondary));
        assert_eq!(styled.spans[1].content.as_ref(), "Run release tests");
        assert_eq!(styled.spans[1].style.fg, Some(theme.text_primary));
    }

    #[test]
    fn monitor_task_styled_with_monitor_tag() {
        // Monitors render a blue "Monitor" tag + neutral description,
        // mirroring scheduled /loop rows — NOT the bash-highlighted command.
        let mut task = make_bg_task("mon1", "python -u counter.py", BgTaskStatus::Running);
        task.is_monitor = true;
        task.description = Some("incrementing event counter every 3s".into());
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let (label, styled) = match &entry {
            TaskEntry::BgTask { label, styled, .. } => (label.as_str(), styled),
            _ => panic!("expected BgTask variant"),
        };
        let theme = Theme::current();
        assert_eq!(label, "Monitor incrementing event counter every 3s");
        assert_eq!(styled.spans.len(), 2);
        assert_eq!(styled.spans[0].content.as_ref(), "Monitor ");
        assert_eq!(styled.spans[0].style.fg, Some(theme.accent_system));
        assert_eq!(
            styled.spans[1].content.as_ref(),
            "incrementing event counter every 3s"
        );
        assert_eq!(styled.spans[1].style.fg, Some(theme.text_secondary));
    }

    #[test]
    fn bg_task_no_prefix_when_no_description() {
        // Bare-command branch (no description) stays prefix-free — the
        // bash-highlighted command stands alone.
        let task = make_bg_task("t3b", "ls -la", BgTaskStatus::Running);
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let (label, styled) = match &entry {
            TaskEntry::BgTask { label, styled, .. } => (label.as_str(), styled),
            _ => panic!("expected BgTask variant"),
        };
        assert_eq!(label, "ls -la");
        let joined: String = styled.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !joined.starts_with("Task "),
            "no description ⇒ no prefix, got: {joined:?}"
        );
    }

    #[test]
    fn bg_task_label_falls_back_to_command_for_blank_description() {
        let mut task = make_bg_task("t4", "ls -la", BgTaskStatus::Running);
        task.description = Some("   ".into());
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let label = match &entry {
            TaskEntry::BgTask { label, .. } => label.as_str(),
            _ => panic!("expected BgTask variant"),
        };
        assert_eq!(label, "ls -la");
    }

    #[test]
    fn bg_task_label_collapses_description_newlines() {
        let mut task = make_bg_task("t5", "ls", BgTaskStatus::Running);
        task.description = Some("First line\nSecond line".into());
        let mut cache = HashMap::new();
        let entry = TaskEntry::from_bg_task(&task, &mut cache);
        let label = match &entry {
            TaskEntry::BgTask { label, .. } => label.as_str(),
            _ => panic!("expected BgTask variant"),
        };
        assert_eq!(label, "Task First line Second line");
        assert!(!label.contains('\n'));
    }

    #[test]
    fn bg_task_stable_id_deterministic() {
        let task = make_bg_task("t1", "ls", BgTaskStatus::Running);
        let mut cache = HashMap::new();
        let e1 = TaskEntry::from_bg_task(&task, &mut cache);
        let e2 = TaskEntry::from_bg_task(&task, &mut cache);
        assert_eq!(e1.stable_id(), e2.stable_id());
    }

    #[test]
    fn bg_task_and_agent_ids_differ() {
        let task = make_bg_task("shared-id", "ls", BgTaskStatus::Running);
        let mut cache = HashMap::new();
        let bg = TaskEntry::from_bg_task(&task, &mut cache);

        let mut info = make_info();
        info.child_session_id = "shared-id".into();
        let agent = TaskEntry::from_subagent(&info);

        assert_ne!(
            bg.stable_id(),
            agent.stable_id(),
            "bg task and agent with same string id should have different stable_ids",
        );
    }

    /// Render `pane` to a fresh buffer of the given size and return the
    /// concatenated character content for every row. Lets tests do a
    /// `joined.contains("(N)")`-style assertion without depending on cell
    /// styling details.
    fn render_pane_to_strings(
        pane: &mut TasksPane,
        bg_tasks: &std::collections::BTreeMap<String, BgTaskState>,
        width: u16,
        height: u16,
    ) -> Vec<String> {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        let layout = crate::appearance::LayoutConfig::default();
        pane.render(
            area,
            &mut buf,
            false,
            &layout,
            bg_tasks,
            &HashMap::new(),
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );
        (0..height)
            .map(|y| {
                (0..width)
                    .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn readonly_render_keeps_view_buttons_and_hides_management_controls() {
        let mut bg_tasks = BTreeMap::new();
        let mut running_task = make_bg_task("bg-running", "cargo test", BgTaskStatus::Running);
        running_task.pending_kill = true;
        bg_tasks.insert("bg-running".into(), running_task);
        bg_tasks.insert(
            "bg-complete".into(),
            make_bg_task("bg-complete", "cargo build", BgTaskStatus::Done),
        );

        let mut agent = make_info();
        agent.pending_kill = true;
        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), agent);

        let mut scheduled = HashMap::new();
        let mut loop_task = make_scheduled_info("loop-1", "every 1m", "check status", None);
        loop_task.last_subagent_id = Some("sa-1".into());
        scheduled.insert("loop-1".into(), loop_task);

        let render = |pane: &mut TasksPane| {
            let area = Rect::new(0, 0, 100, 20);
            let mut buf = Buffer::empty(area);
            pane.render(
                area,
                &mut buf,
                false,
                &crate::appearance::LayoutConfig::default(),
                &bg_tasks,
                &subagents,
                &scheduled,
                crate::motion::FrameStamp::default(),
            );
            let text = (0..area.height)
                .map(|y| {
                    (0..area.width)
                        .filter_map(|x| buf.cell((x, y)).map(|cell| cell.symbol().to_string()))
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                text,
                pane.kill_button_rects.len(),
                pane.view_button_rects.len(),
            )
        };

        let mut readonly = TasksPane::new_readonly();
        readonly.show_done = true;
        readonly.overlay.show();
        readonly.sync(&bg_tasks, &subagents, &scheduled);
        assert!(readonly.show_done());
        let (readonly_text, kill_count, view_count) = render(&mut readonly);
        assert_eq!(
            kill_count, 0,
            "read-only pane must expose no kill hit areas"
        );
        assert_eq!(
            view_count, 4,
            "both bg tasks, the subagent and linked loop remain viewable"
        );
        assert!(
            readonly_text.contains("cargo build"),
            "completed rows stay visible"
        );
        assert!(readonly_text.contains(crate::glyphs::enlarge_button()));
        assert!(!readonly_text.contains(crate::glyphs::ballot_x_button()));
        assert!(
            !readonly_text.contains("killing"),
            "live pending-kill UI is not historical state"
        );

        let mut live = TasksPane::new();
        live.overlay.show();
        live.sync(&bg_tasks, &subagents, &scheduled);
        assert!(!live.show_done());
        let (live_text, live_kill_count, live_view_count) = render(&mut live);
        assert_eq!(
            live_kill_count, 3,
            "live pane retains task/agent/loop actions"
        );
        assert_eq!(live_view_count, 3);
        assert!(live_text.contains(crate::glyphs::ballot_x_button()));
        assert!(live_text.contains("killing"));
    }

    #[test]
    fn render_shows_line_count_badge_for_bg_task_with_stdout() {
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut task = make_bg_task("t1", "ls", BgTaskStatus::Running);
        // 42 newline-terminated rows ⇒ `(42)`. Use `set_stdout` so the
        // cached `stdout_line_count` is populated.
        task.set_stdout((0..42).map(|i| format!("line {i}\n")).collect::<String>());
        assert_eq!(task.stdout.lines().count(), 42);
        assert_eq!(task.stdout_line_count, 42);

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), task);

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        // 12+ rows so `desired_height` is non-zero; wide enough that the
        // overlay isn't clipped.
        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 80, 16);
        let joined = lines.join("\n");
        assert!(
            joined.contains("(42)"),
            "expected `(42)` badge in rendered buffer, got:\n{joined}",
        );
    }

    /// Resume regression: bg tasks restored from a `session/load`
    /// replay are historical context — they must not auto-open the overlay
    /// (on cold resumes they die again within the same load; the open/close
    /// flash looked like tasks "loading then failing"). A genuinely new live
    /// task must still trigger the auto-show edge.
    #[test]
    fn restored_running_tasks_do_not_auto_show() {
        let mut pane = TasksPane::new();

        let mut restored = make_bg_task("t-restored", "tail -f deploy.log", BgTaskStatus::Running);
        restored.restored_from_replay = true;
        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t-restored".to_string(), restored);

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());
        assert!(
            !pane.is_visible(),
            "replay-restored running tasks must not auto-open the tasks pane"
        );

        // A live (non-restored) task still triggers the 0→N auto-show edge.
        bg_tasks.insert(
            "t-live".to_string(),
            make_bg_task("t-live", "cargo build", BgTaskStatus::Running),
        );
        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());
        assert!(
            pane.is_visible(),
            "a new live running task must still auto-open the tasks pane"
        );
    }

    #[test]
    fn render_shows_plus_suffix_when_truncated() {
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut task = make_bg_task("t1", "ls", BgTaskStatus::Running);
        task.set_stdout((0..42).map(|i| format!("line {i}\n")).collect::<String>());
        task.truncated = true;

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), task);

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 80, 16);
        let joined = lines.join("\n");
        assert!(
            joined.contains("(42+)"),
            "expected `(42+)` badge in rendered buffer, got:\n{joined}",
        );
    }

    #[test]
    fn render_hides_badge_when_stdout_empty() {
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let task = make_bg_task("t1", "ls", BgTaskStatus::Running);
        assert!(task.stdout.is_empty());

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), task);

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 80, 16);
        let joined = lines.join("\n");
        assert!(
            !joined.contains("()"),
            "should not render empty `()` badge, got:\n{joined}",
        );
    }

    #[test]
    fn search_bar_not_overwritten_by_task_overlay() {
        // Regression: while subagents/tasks are running, opening the search
        // bar (`/`) used to render broken UI — the overlay pass (spinner +
        // kill/view buttons) painted over the bottom input-bar row that
        // `ListPane` reserves, corrupting `search:` into `⸬earch:` (the `⸬`
        // spinner glyph clobbering the leading `s`). The overlay must stop one
        // row short of the input bar.
        let mut pane = TasksPane::new();
        pane.overlay.show();

        // Three running tasks ⇒ entries = [Tasks header, t0, t1, t2].
        let mut bg_tasks = std::collections::BTreeMap::new();
        for i in 0..3 {
            bg_tasks.insert(
                format!("t{i}"),
                make_bg_task(
                    &format!("t{i}"),
                    &format!("sleep {i}"),
                    BgTaskStatus::Running,
                ),
            );
        }
        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        // Press `/` to open the search bar.
        assert!(pane.handle_key(&crate::key!('/').to_key_event()));
        assert!(
            pane.list_state.input_mode().is_some(),
            "`/` should open the search input bar",
        );

        // Height 4: the header + 3 task rows exactly fill the area, so the
        // search bar steals the bottom row. Without the fix, the third task's
        // overlay lands on that same row and clobbers the `search:` prompt.
        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 60, 4);
        let joined = lines.join("\n");

        assert!(
            joined.contains("search:"),
            "search bar prompt must render intact (not clobbered by the task \
             overlay spinner), got:\n{joined}",
        );

        // The row carrying the prompt must start with `search:` (after the
        // pane's left padding) — not an overlay spinner/kill glyph.
        let bar_row = lines
            .iter()
            .find(|l| l.contains("search:"))
            .expect("a rendered row containing the search bar");
        assert!(
            bar_row.trim_start().starts_with("search:"),
            "search bar row should begin with the prompt, not an overlay \
             glyph: {bar_row:?}",
        );
    }

    #[test]
    fn search_bar_adds_a_line_keeping_last_entry_visible() {
        // Opening the search bar should grow the pane by exactly one row so the
        // bar gets its own line — the last task/agent must stay visible rather
        // than being displaced by the bar.
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut bg_tasks = std::collections::BTreeMap::new();
        for i in 0..3 {
            bg_tasks.insert(
                format!("t{i}"),
                make_bg_task(
                    &format!("t{i}"),
                    &format!("sleep {i}"),
                    BgTaskStatus::Running,
                ),
            );
        }
        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        // Tall enough that all entries fit without scrolling.
        let view_height = 40u16;
        let h_before = pane.desired_height(view_height);

        // Press `/` to open the search bar.
        assert!(pane.handle_key(&crate::key!('/').to_key_event()));
        let h_after = pane.desired_height(view_height);
        assert_eq!(
            h_after,
            h_before + 1,
            "opening search should add exactly one row for the bar",
        );

        // Render at the grown height: all three tasks AND the search bar must
        // be visible together.
        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 60, h_after);
        let joined = lines.join("\n");
        assert!(joined.contains("sleep 0"), "first task visible:\n{joined}");
        assert!(joined.contains("sleep 1"), "second task visible:\n{joined}");
        assert!(
            joined.contains("sleep 2"),
            "last task must remain visible after opening search:\n{joined}",
        );
        assert!(joined.contains("search:"), "search bar visible:\n{joined}");
    }

    #[test]
    fn render_loop_row_truncates_before_kill_button() {
        // A non-scrollable loop row with a long prompt must truncate before
        // the `[✗]` kill button — nothing may render to its right. Regression:
        // the scrollbar-padding column used to be filled with label text when
        // the list wasn't scrollable, bleeding one cell past `[✗]`.
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut scheduled = HashMap::new();
        scheduled.insert(
            "l1".into(),
            make_scheduled_info(
                "l1",
                "every 1m",
                "do a very long thing that definitely overflows the row width several times",
                None,
            ),
        );

        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);

        // One header + one loop row in a tall pane ⇒ not scrollable.
        let area = Rect::new(0, 0, 40, 10);
        let mut buf = Buffer::empty(area);
        let layout = crate::appearance::LayoutConfig::default();
        pane.render(
            area,
            &mut buf,
            false,
            &layout,
            &BTreeMap::new(),
            &HashMap::new(),
            &scheduled,
            crate::motion::FrameStamp::default(),
        );

        // Locate the `✗` kill glyph; every cell past the closing `]` must be
        // blank (no scrollbar when not scrollable, no leaked label text).
        let mut found = false;
        for y in 0..area.height {
            let row: Vec<String> = (0..area.width)
                .map(|x| {
                    buf.cell((x, y))
                        .map(|c| c.symbol().to_string())
                        .unwrap_or_default()
                })
                .collect();
            if let Some(x) = row.iter().position(|s| s == "\u{2717}") {
                found = true;
                for cell in &row[x + 2..] {
                    assert!(
                        cell.trim().is_empty(),
                        "non-blank cell after `[✗]` on loop row: {row:?}",
                    );
                }
            }
        }
        assert!(found, "expected a `✗` kill button on the loop row");
    }

    #[test]
    fn render_shows_centered_down_arrow_when_overflowing() {
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut bg_tasks = std::collections::BTreeMap::new();
        for i in 0..20 {
            bg_tasks.insert(
                format!("t{i}"),
                make_bg_task(&format!("t{i}"), &format!("cmd {i}"), BgTaskStatus::Running),
            );
        }

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        // A short panel forces the list to overflow; at the top of the list a
        // centered ▼ appears on the reserved bottom row.
        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 40, 6);
        let joined = lines.join("\n");
        assert!(
            joined.contains('\u{25BC}'),
            "expected centered ▼ when the list overflows, got:\n{joined}"
        );
    }

    #[test]
    fn render_hides_down_arrow_at_bottom() {
        let mut pane = TasksPane::new();
        pane.overlay.show();

        let mut bg_tasks = std::collections::BTreeMap::new();
        for i in 0..20 {
            bg_tasks.insert(
                format!("t{i}"),
                make_bg_task(&format!("t{i}"), &format!("cmd {i}"), BgTaskStatus::Running),
            );
        }

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        // Establish the viewport, then scroll to the very bottom.
        let _ = render_pane_to_strings(&mut pane, &bg_tasks, 40, 6);
        pane.list_state.set_scroll_offset(1000);
        let lines = render_pane_to_strings(&mut pane, &bg_tasks, 40, 6);
        let joined = lines.join("\n");

        // At the bottom: ▲ shows (content above), ▼ must NOT (nothing below).
        assert!(
            joined.contains('\u{25B2}'),
            "expected ▲ when scrolled down, got:\n{joined}"
        );
        assert!(
            !joined.contains('\u{25BC}'),
            "▼ must hide at the bottom of the list, got:\n{joined}"
        );
    }

    #[test]
    fn sync_sorts_running_before_done() {
        let mut pane = TasksPane::new();
        pane.show_done = true;

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert(
            "done".into(),
            make_bg_task("done", "echo done", BgTaskStatus::Done),
        );
        bg_tasks.insert(
            "running".into(),
            make_bg_task("running", "sleep 99", BgTaskStatus::Running),
        );

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        assert!(pane.items.len() >= 2);
        assert!(pane.items[0].is_running(), "first entry should be running",);
        assert!(!pane.items[1].is_running(), "second entry should be done",);
    }

    #[test]
    fn sync_groups_agents_before_bg_tasks() {
        let mut pane = TasksPane::new();
        pane.show_done = true;

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), make_bg_task("t1", "ls", BgTaskStatus::Done));

        let mut subagents = HashMap::new();
        let mut info = make_info();
        info.finished = true;
        info.status = Some("completed".into());
        subagents.insert("cs-1".into(), info);

        pane.sync(&bg_tasks, &subagents, &HashMap::new());

        assert_eq!(pane.items.len(), 2);
        assert!(
            matches!(&pane.items[0], TaskEntry::Agent { .. }),
            "agents should sort before bg tasks",
        );
        assert!(
            matches!(&pane.items[1], TaskEntry::BgTask { .. }),
            "bg tasks should sort after agents",
        );
    }

    #[test]
    fn sync_groups_monitors_as_their_own_block() {
        // Monitors are BgTask entries but get their own contiguous group:
        // subagents → one-shot tasks → monitors → scheduled.
        let mut pane = TasksPane::new();
        pane.show_done = true;

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), make_bg_task("t1", "ls", BgTaskStatus::Running));
        let mut mon = make_bg_task("m1", "tail -f log", BgTaskStatus::Running);
        mon.is_monitor = true;
        bg_tasks.insert("m1".into(), mon);

        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), make_info()); // running subagent

        pane.sync(&bg_tasks, &subagents, &HashMap::new());

        assert_eq!(pane.items.len(), 3);
        assert!(
            matches!(&pane.items[0], TaskEntry::Agent { .. }),
            "subagent first",
        );
        assert!(
            matches!(
                &pane.items[1],
                TaskEntry::BgTask {
                    is_monitor: false,
                    ..
                }
            ),
            "one-shot task second",
        );
        assert!(
            matches!(
                &pane.items[2],
                TaskEntry::BgTask {
                    is_monitor: true,
                    ..
                }
            ),
            "monitor in its own group, after one-shot tasks",
        );
    }

    #[test]
    fn monitors_and_loops_share_one_watchers_section() {
        // Monitor (BgTask) and loop (Scheduled) tasks render under a single
        // "Watchers" header, monitors sorted before loops.
        let mut pane = TasksPane::new();
        pane.show_done = true;

        let mut bg_tasks = std::collections::BTreeMap::new();
        let mut mon = make_bg_task("m1", "tail -f log", BgTaskStatus::Running);
        mon.is_monitor = true;
        bg_tasks.insert("m1".into(), mon);

        let mut scheduled = HashMap::new();
        scheduled.insert(
            "l1".into(),
            make_scheduled_info("l1", "every 1m", "do x", None),
        );

        pane.sync(&bg_tasks, &HashMap::new(), &scheduled);

        // items: monitor first, then loop.
        assert_eq!(pane.items.len(), 2);
        assert!(matches!(
            &pane.items[0],
            TaskEntry::BgTask {
                is_monitor: true,
                ..
            }
        ));
        assert!(matches!(&pane.items[1], TaskEntry::Scheduled { .. }));

        // entries: ONE Watchers header (count 2), then monitor, then loop.
        assert_eq!(pane.entries.len(), 3);
        let header_text: String = match &pane.entries[0] {
            TaskEntry::Header {
                group: GroupKind::Watchers,
                styled,
            } => styled.spans.iter().map(|s| s.content.as_ref()).collect(),
            _ => panic!("expected Watchers header first"),
        };
        assert!(header_text.contains("Watchers"), "got: {header_text}");
        assert!(header_text.contains('2'), "combined count: {header_text}");
        assert!(matches!(
            &pane.entries[1],
            TaskEntry::BgTask {
                is_monitor: true,
                ..
            }
        ));
        assert!(matches!(&pane.entries[2], TaskEntry::Scheduled { .. }));
    }

    #[test]
    fn sync_hides_done_by_default() {
        let mut pane = TasksPane::new();

        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert(
            "done".into(),
            make_bg_task("done", "echo done", BgTaskStatus::Done),
        );
        bg_tasks.insert(
            "running".into(),
            make_bg_task("running", "sleep 99", BgTaskStatus::Running),
        );

        pane.sync(&bg_tasks, &HashMap::new(), &HashMap::new());

        assert_eq!(pane.items.len(), 1, "only running tasks shown by default");
        assert!(pane.items[0].is_running());
    }

    #[test]
    fn sync_inserts_group_headers_with_counts() {
        let mut pane = TasksPane::new();
        let mut bg_tasks = std::collections::BTreeMap::new();
        bg_tasks.insert("t1".into(), make_bg_task("t1", "ls", BgTaskStatus::Running));
        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), make_info()); // running subagent

        pane.sync(&bg_tasks, &subagents, &HashMap::new());

        // Display list interleaves a header before each group's items:
        // [Header(Subagents), Agent, Header(Tasks), BgTask].
        assert_eq!(pane.entries.len(), 4);
        assert!(matches!(
            &pane.entries[0],
            TaskEntry::Header {
                group: GroupKind::Subagents,
                ..
            }
        ));
        assert!(matches!(&pane.entries[1], TaskEntry::Agent { .. }));
        assert!(matches!(
            &pane.entries[2],
            TaskEntry::Header {
                group: GroupKind::Tasks,
                ..
            }
        ));
        assert!(matches!(&pane.entries[3], TaskEntry::BgTask { .. }));

        // The header text carries the label and the count.
        let header_text: String = match &pane.entries[0] {
            TaskEntry::Header { styled, .. } => {
                styled.spans.iter().map(|s| s.content.as_ref()).collect()
            }
            _ => unreachable!(),
        };
        assert!(header_text.contains("Conversations"), "got: {header_text}");
        assert!(header_text.contains('1'), "count in header: {header_text}");
    }

    #[test]
    fn toggle_group_hides_and_shows_items() {
        let mut pane = TasksPane::new();
        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), make_info());
        pane.sync(
            &std::collections::BTreeMap::new(),
            &subagents,
            &HashMap::new(),
        );

        // Expanded: header + item.
        assert_eq!(pane.entries.len(), 2);
        assert!(matches!(&pane.entries[1], TaskEntry::Agent { .. }));

        // Collapse → only the header remains.
        pane.toggle_group(GroupKind::Subagents);
        assert_eq!(pane.entries.len(), 1);
        assert!(matches!(
            &pane.entries[0],
            TaskEntry::Header {
                group: GroupKind::Subagents,
                ..
            }
        ));

        // Expand → item returns.
        pane.toggle_group(GroupKind::Subagents);
        assert_eq!(pane.entries.len(), 2);
        assert!(matches!(&pane.entries[1], TaskEntry::Agent { .. }));
    }

    #[test]
    fn arrow_keys_expand_and_collapse_group() {
        // ← collapses, → expands (vs Enter / click which toggle). The arrow
        // handler calls `set_group_collapsed`; exercise it directly.
        let mut pane = TasksPane::new();
        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), make_info());
        pane.sync(
            &std::collections::BTreeMap::new(),
            &subagents,
            &HashMap::new(),
        );
        assert_eq!(pane.entries.len(), 2);

        // ← collapses the expanded group.
        assert!(pane.set_group_collapsed(GroupKind::Subagents, true));
        assert_eq!(pane.entries.len(), 1);
        // ← again: already collapsed, no change.
        assert!(!pane.set_group_collapsed(GroupKind::Subagents, true));
        assert_eq!(pane.entries.len(), 1);

        // → expands it again.
        assert!(pane.set_group_collapsed(GroupKind::Subagents, false));
        assert_eq!(pane.entries.len(), 2);
        assert!(matches!(&pane.entries[1], TaskEntry::Agent { .. }));
        // → again: already expanded, no change.
        assert!(!pane.set_group_collapsed(GroupKind::Subagents, false));
        assert_eq!(pane.entries.len(), 2);
    }

    #[test]
    fn emptied_group_forgets_collapse_state() {
        // Collapse a group, let it empty out, then repopulate it: the new
        // items must be visible (group auto-expands) rather than hidden under
        // a stale collapsed header.
        let mut pane = TasksPane::new();
        let mut subagents = HashMap::new();
        subagents.insert("cs-1".into(), make_info());
        pane.sync(
            &std::collections::BTreeMap::new(),
            &subagents,
            &HashMap::new(),
        );

        pane.toggle_group(GroupKind::Subagents);
        assert!(pane.collapsed_groups.contains(&GroupKind::Subagents));

        // Group empties (no subagents) → collapse state is forgotten.
        pane.sync(
            &std::collections::BTreeMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(!pane.collapsed_groups.contains(&GroupKind::Subagents));

        // A new subagent arrives → shown expanded (header + item), not hidden.
        let mut next = make_info();
        next.child_session_id = "cs-2".into();
        next.subagent_id = "sa-2".into();
        let mut subagents2 = HashMap::new();
        subagents2.insert("cs-2".into(), next);
        pane.sync(
            &std::collections::BTreeMap::new(),
            &subagents2,
            &HashMap::new(),
        );
        assert_eq!(pane.entries.len(), 2);
        assert!(matches!(&pane.entries[1], TaskEntry::Agent { .. }));
    }

    #[test]
    fn subagents_ordered_by_agent_type() {
        let mut pane = TasksPane::new();
        let mut subagents = HashMap::new();
        // Two running subagents of different types; both running so the
        // running-first key ties and the type order decides.
        let mut plan = make_info();
        plan.child_session_id = "cs-plan".into();
        plan.subagent_type = "plan".into();
        let mut explore = make_info();
        explore.child_session_id = "cs-explore".into();
        explore.subagent_type = "explore".into();
        subagents.insert("cs-plan".into(), plan);
        subagents.insert("cs-explore".into(), explore);

        pane.sync(
            &std::collections::BTreeMap::new(),
            &subagents,
            &HashMap::new(),
        );

        // Ordered by agent type alphabetically: Explore before Plan.
        let types: Vec<&str> = pane
            .items
            .iter()
            .map(|e| match e {
                TaskEntry::Agent { type_label, .. } => type_label.as_str(),
                _ => panic!("expected Agent"),
            })
            .collect();
        assert_eq!(types, vec!["Explore", "Plan"]);
    }

    #[test]
    fn entry_label_includes_type_badge() {
        let info = make_info();
        let entry = TaskEntry::from_subagent(&info);
        let label = match &entry {
            TaskEntry::Agent { label, .. } => label.as_str(),
            _ => panic!("expected Agent variant"),
        };
        assert!(
            label.starts_with("Explore "),
            "label should start with capitalized type badge: {label}",
        );
    }

    #[test]
    fn entry_label_includes_model_meta() {
        let mut info = make_info();
        info.subagent_type = "researcher".into();
        info.model = Some("grow-3".into());
        info.reasoning_effort = Some(grow_runtime::ReasoningEffort::Max);
        let entry = TaskEntry::from_subagent(&info);
        let label = match &entry {
            TaskEntry::Agent { label, .. } => label.as_str(),
            _ => panic!("expected Agent variant"),
        };
        assert!(
            label.contains("Researcher"),
            "label should contain capitalized agent type: {label}",
        );
        assert!(
            label.contains("grow-3 (max)"),
            "label should contain model and effort: {label}",
        );
    }

    #[test]
    fn tasks_row_renders_model_and_effort_together() {
        let mut pane = TasksPane::new();
        pane.overlay.show();
        let mut info = make_info();
        info.model = Some("bigmodel/glm-5.3".into());
        info.reasoning_effort = Some(grow_runtime::ReasoningEffort::Max);
        let subagents = HashMap::from([("cs-1".to_owned(), info)]);
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());
        let area = Rect::new(0, 0, 100, 8);
        let mut buf = Buffer::empty(area);
        pane.render(
            area,
            &mut buf,
            false,
            &crate::appearance::LayoutConfig::default(),
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );
        let mut text = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                if let Some(cell) = buf.cell((x, y)) {
                    text.push_str(cell.symbol());
                }
            }
        }
        assert!(text.contains("bigmodel/glm-5.3 (max)"), "{text}");
    }

    #[test]
    fn entry_label_no_meta_when_empty() {
        let info = make_info();
        let entry = TaskEntry::from_subagent(&info);
        let label = match &entry {
            TaskEntry::Agent { label, .. } => label.as_str(),
            _ => panic!("expected Agent variant"),
        };
        assert_eq!(label, "Explore Find API endpoints");
    }

    #[test]
    fn subagent_activity_suffix_renders_while_running_only() {
        let mut info = make_info();
        info.activity_label = Some("Running: cargo build".into());
        let entry = TaskEntry::from_subagent(&info);
        let (label, styled) = match &entry {
            TaskEntry::Agent { label, styled, .. } => (label, styled),
            _ => panic!("expected Agent variant"),
        };
        let suffix = styled.spans.last().unwrap();
        assert_eq!(suffix.content.as_ref(), " \u{2014} Running: cargo build");
        assert_eq!(suffix.style.fg, Some(Theme::current().gray));
        assert!(
            !label.contains("cargo build"),
            "activity must stay out of the searchable label: {label}"
        );

        // Finished rows drop the suffix even if a stale label lingers.
        info.finished = true;
        let entry = TaskEntry::from_subagent(&info);
        let styled = match &entry {
            TaskEntry::Agent { styled, .. } => styled,
            _ => panic!("expected Agent variant"),
        };
        assert!(
            styled
                .spans
                .iter()
                .all(|s| !s.content.contains("cargo build")),
            "no activity suffix on finished rows: {styled:?}"
        );
    }

    #[test]
    fn subagent_activity_suffix_caps_description() {
        let long_desc = "d".repeat(60);
        let mut info = make_info();
        info.description = Arc::from(long_desc.as_str());
        info.activity_label = Some("Thinking".into());
        let entry = TaskEntry::from_subagent(&info);
        let (label, styled) = match &entry {
            TaskEntry::Agent { label, styled, .. } => (label, styled),
            _ => panic!("expected Agent variant"),
        };
        let desc = styled.spans[1].content.as_ref();
        assert!(
            desc.ends_with('\u{2026}') && desc.chars().count() <= 40,
            "description must be capped when an activity suffix renders: {desc}"
        );
        assert!(
            label.contains(&long_desc),
            "the searchable label keeps the full description: {label}"
        );

        // Without an activity suffix the description renders uncapped.
        info.activity_label = None;
        let entry = TaskEntry::from_subagent(&info);
        let styled = match &entry {
            TaskEntry::Agent { styled, .. } => styled,
            _ => panic!("expected Agent variant"),
        };
        assert_eq!(styled.spans[1].content.as_ref(), long_desc);
    }

    fn make_scheduled_info(
        id: &str,
        schedule: &str,
        prompt: &str,
        next: Option<&str>,
    ) -> ScheduledTaskInfo {
        ScheduledTaskInfo {
            task_id: id.to_string(),
            prompt: prompt.to_string(),
            human_schedule: schedule.to_string(),
            created_at: std::time::Instant::now(),
            next_fire_at: next.map(|s| s.to_string()),
            tag: "loop".into(),
            last_subagent_id: None,
        }
    }

    #[test]
    fn scheduled_label_shows_next_in_countdown() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        // future next
        let next = (chrono::Utc::now() + chrono::Duration::seconds(125)).to_rfc3339();
        scheduled.insert(
            "t1".into(),
            make_scheduled_info("t1", "every 1m", "do x", Some(&next)),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let label = match &pane.items[0] {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(
            label.contains("next in 2m"),
            "expected countdown in label: {label}"
        );
    }

    #[test]
    fn scheduled_provisional_shows_starting() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        scheduled.insert(
            "provisional-abc".into(),
            make_scheduled_info("provisional-abc", "every 10s", "soon", None),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let label = match &pane.items[0] {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(
            label.contains("(starting)"),
            "expected (starting) for provisional: {label}"
        );
    }

    #[test]
    fn scheduled_past_shows_due_now() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        let past = (chrono::Utc::now() - chrono::Duration::seconds(10)).to_rfc3339();
        scheduled.insert(
            "due".into(),
            make_scheduled_info("due", "every 1h", "past", Some(&past)),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let label = match &pane.items[0] {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(
            label.contains("due now"),
            "expected due now for past: {label}"
        );
    }

    #[test]
    fn scheduled_unicode_prompt_safe_no_panic() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        let unicode_prompt = "测试emoji🚀".repeat(20); // multi-byte >60 bytes
        scheduled.insert(
            "uni".into(),
            make_scheduled_info("uni", "every 1s", &unicode_prompt, None),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let entry = &pane.items[0];
        let label = match entry {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(label.contains("Loop"), "tag rendered in label");
        assert!(
            label.contains("...") || label.len() > 10,
            "preview truncated or full"
        );
    }

    #[test]
    fn scheduled_bad_next_fire_at_falls_back_to_approx() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        scheduled.insert(
            "bad".into(),
            make_scheduled_info("bad", "every 30s", "fallback", Some("not-a-date")),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let label = match &pane.items[0] {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(
            label.contains("next in") || label.contains("due now"),
            "bad rfc should fallback to approx countdown: {label}"
        );
        assert!(
            !label.contains("~soon"),
            "should not ~soon on rfc parse fail fallback: {label}"
        );
    }

    #[test]
    fn scheduled_unknown_schedule_no_suffix() {
        let mut pane = TasksPane::new();
        let mut scheduled = HashMap::new();
        scheduled.insert(
            "unk".into(),
            make_scheduled_info("unk", "unknown schedule", "x", None),
        );
        pane.sync(&BTreeMap::new(), &HashMap::new(), &scheduled);
        let label = match &pane.items[0] {
            TaskEntry::Scheduled { label, .. } => label,
            _ => panic!("expected Scheduled"),
        };
        assert!(
            !label.contains("(next") && !label.contains("(running") && !label.contains("(queued"),
            "unknown schedule should have no status suffix: {label}"
        );
    }

    #[test]
    fn subagents_render_in_parent_id_tree_order_and_keep_idle_parent_of_running_grandchild() {
        let mut parent = make_info();
        parent.subagent_id = Arc::from("parent");
        parent.child_session_id = Arc::from("parent");
        parent.parent_id = Some(Arc::from("main"));
        parent.subagent_type = Arc::from("coder");
        parent.description = Arc::from("Parent coder");
        parent.finished = true;
        parent.status = Some(Arc::from("completed"));

        let mut grand = make_info();
        grand.subagent_id = Arc::from("grand");
        grand.child_session_id = Arc::from("grand");
        grand.parent_id = Some(Arc::from("parent"));
        grand.subagent_type = Arc::from("explore");
        grand.description = Arc::from("Running grandchild");
        grand.finished = false;

        let mut sibling = make_info();
        sibling.subagent_id = Arc::from("sib");
        sibling.child_session_id = Arc::from("sib");
        sibling.parent_id = Some(Arc::from("main"));
        sibling.subagent_type = Arc::from("explore");
        sibling.description = Arc::from("Root sibling");
        sibling.finished = false;

        let subagents = HashMap::from([
            ("parent".to_owned(), parent),
            ("grand".to_owned(), grand),
            ("sib".to_owned(), sibling),
        ]);

        let mut pane = TasksPane::new();
        assert!(!pane.show_done(), "default show_done is false");
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());

        // `running_count` stays strictly `info.is_running()` (2: sib + grand).
        assert_eq!(pane.running_count(&BTreeMap::new(), &subagents, &HashMap::new()), 2);

        // `parent` (idle) is retained above `grand` (running), nested with connector in prefix only!
        let ordered: Vec<(&str, &str, u16, &str)> = pane
            .items
            .iter()
            .filter_map(|e| match e {
                TaskEntry::Agent {
                    child_session_id,
                    tree_prefix,
                    indent_width,
                    label,
                    ..
                } => Some((
                    child_session_id.as_str(),
                    tree_prefix.as_str(),
                    *indent_width,
                    label.as_str(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(ordered.len(), 3);
        // Running root `sib` comes before finished root `parent`, and `grand` stays immediately beneath `parent`.
        assert_eq!(ordered[0].0, "sib");
        assert_eq!(ordered[0].1, "");
        assert_eq!(ordered[1].0, "parent");
        assert_eq!(ordered[1].1, "");
        assert_eq!(ordered[2].0, "grand");
        assert_eq!(ordered[2].1, "\u{2514} ");
        assert_eq!(ordered[2].2, 2);
        assert!(
            !ordered[2].3.contains('\u{2514}'),
            "tree connector must not pollute searchable label: {}",
            ordered[2].3
        );
    }

    #[test]
    fn cyclic_parent_ids_never_drop_subagents_and_depth_is_capped() {
        let mut a = make_info();
        a.subagent_id = Arc::from("a");
        a.child_session_id = Arc::from("a");
        a.parent_id = Some(Arc::from("b"));
        a.description = Arc::from("Cycle A");

        let mut b = make_info();
        b.subagent_id = Arc::from("b");
        b.child_session_id = Arc::from("b");
        b.parent_id = Some(Arc::from("a"));
        b.description = Arc::from("Cycle B");

        let subagents = HashMap::from([("a".to_owned(), a), ("b".to_owned(), b)]);
        let mut pane = TasksPane::new();
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());
        assert_eq!(
            pane.items.len(),
            2,
            "pure parent_id cycle must still emit both nodes"
        );

        // Deep chain (6 levels) caps visual indent at MAX_SUBAGENT_TREE_DEPTH (4 -> 8 cells).
        let mut chain = HashMap::new();
        for depth in 0..6 {
            let mut node = make_info();
            let cid = format!("n{depth}");
            node.subagent_id = Arc::from(cid.as_str());
            node.child_session_id = Arc::from(cid.as_str());
            node.parent_id = if depth == 0 {
                Some(Arc::from("main"))
            } else {
                Some(Arc::from(format!("n{}", depth - 1)))
            };
            node.description = Arc::from(format!("Node {depth}"));
            chain.insert(cid, node);
        }
        pane.sync(&BTreeMap::new(), &chain, &HashMap::new());
        assert_eq!(pane.items.len(), 6);
        let max_indent = pane
            .items
            .iter()
            .filter_map(|e| match e {
                TaskEntry::Agent { indent_width, .. } => Some(*indent_width),
                _ => None,
            })
            .max()
            .unwrap();
        assert_eq!(max_indent, (MAX_SUBAGENT_TREE_DEPTH as u16) * 2);
    }

    #[test]
    fn active_headline_beats_activity_label_and_suppresses_duplicate_description() {
        let mut info = make_info();
        info.description = Arc::from("Audit auth");
        info.activity_label = Some("Thinking".into());
        info.active_headline = Some("Verify JWT signature".into());
        let entry = TaskEntry::from_subagent(&info);
        let rendered: String = entry
            .content()
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            rendered.contains("Audit auth \u{2014} Verify JWT signature"),
            "active_headline must win over generic Thinking label, got {rendered:?}"
        );

        // Duplicate headline == description is suppressed.
        info.active_headline = Some("Audit auth".into());
        let dup_entry = TaskEntry::from_subagent(&info);
        let dup_rendered: String = dup_entry
            .content()
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            !dup_rendered.contains('\u{2014}'),
            "duplicate headline must not render 'Audit auth — Audit auth', got {dup_rendered:?}"
        );
    }

    #[test]
    fn task_progress_badge_renders_and_elides_cleanly_on_narrow_width() {
        let mut info = make_info();
        info.model = Some(Arc::from("provider/super-long-model-name"));
        info.context_source = Some(Arc::from("resumed"));
        info.task_board_counts = crate::views::todo_pane::TodoCounts {
            in_progress: 1,
            pending: 1,
            blocked: 1,
            completed: 2,
            cancelled: 0,
        };
        let subagents = HashMap::from([("cs-1".to_owned(), info)]);
        let mut pane = TasksPane::new();
        pane.overlay.show();
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());

        // Wide render shows task badge `2/5 !1`, model, and context badge.
        let wide_area = Rect::new(0, 0, 120, 6);
        let mut wide_buf = Buffer::empty(wide_area);
        pane.render(
            wide_area,
            &mut wide_buf,
            false,
            &crate::appearance::LayoutConfig::default(),
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );
        let wide_text: String = (0..wide_area.height)
            .flat_map(|y| (0..wide_area.width).map(move |x| (x, y)))
            .filter_map(|p| wide_buf.cell(p).map(|c| c.symbol().to_owned()))
            .collect();
        assert!(wide_text.contains("2/5 !1"), "wide: {wide_text}");
        assert!(wide_text.contains("provider/super-long-model-name"), "wide: {wide_text}");
        assert!(wide_text.contains("resumed"), "wide: {wide_text}");

        // Narrow render drops context badge & model while keeping task badge and never corrupting left icon.
        let narrow_area = Rect::new(0, 0, 44, 6);
        let mut narrow_buf = Buffer::empty(narrow_area);
        pane.render(
            narrow_area,
            &mut narrow_buf,
            false,
            &crate::appearance::LayoutConfig::default(),
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );
        let narrow_text: String = (0..narrow_area.height)
            .flat_map(|y| (0..narrow_area.width).map(move |x| (x, y)))
            .filter_map(|p| narrow_buf.cell(p).map(|c| c.symbol().to_owned()))
            .collect();
        assert!(!narrow_text.contains("resumed"), "narrow should elide context badge: {narrow_text}");
        assert!(
            !narrow_text.contains("provider/super-long-model-name"),
            "narrow should elide long model name: {narrow_text}"
        );
        assert!(narrow_text.contains("2/5 !1"), "narrow keeps higher-priority task badge: {narrow_text}");
    }

    #[test]
    fn filtered_tasks_pane_maps_selected_entry_and_overlays_to_physical_indices() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut a = make_info();
        a.subagent_id = Arc::from("sa-alpha");
        a.child_session_id = Arc::from("cs-alpha");
        a.description = Arc::from("Alpha parser task");
        a.task_board_counts.completed = 1;
        a.task_board_counts.pending = 1;

        let mut b = make_info();
        b.subagent_id = Arc::from("sa-zeta");
        b.child_session_id = Arc::from("cs-zeta");
        b.description = Arc::from("Zeta unique target");
        b.task_board_counts.completed = 4;
        b.task_board_counts.blocked = 2;

        let subagents = HashMap::from([
            ("cs-alpha".to_owned(), a),
            ("cs-zeta".to_owned(), b),
        ]);
        let mut pane = TasksPane::new();
        pane.overlay.show();
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());

        let area = Rect::new(0, 0, 100, 8);
        let mut buf = Buffer::empty(area);
        let layout = crate::appearance::LayoutConfig::default();
        pane.render(
            area,
            &mut buf,
            true,
            &layout,
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );

        // Enter filter mode (`f`), type "Zeta", press Enter.
        pane.handle_key(&KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        for ch in "Zeta".chars() {
            pane.handle_key(&KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        pane.handle_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        let mut filtered_buf = Buffer::empty(area);
        pane.render(
            area,
            &mut filtered_buf,
            true,
            &layout,
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );

        assert_eq!(
            pane.selected_child_session_id(),
            Some("cs-zeta"),
            "selected_entry must map filtered visual index to physical index"
        );
        let rendered: String = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .filter_map(|p| filtered_buf.cell(p).map(|c| c.symbol().to_owned()))
            .collect();
        assert!(
            rendered.contains("4/6 !2"),
            "render_overlay must paint Zeta's own 4/6 !2 badge on the filtered row, got {rendered}"
        );
    }

    #[test]
    fn zero_and_ultra_narrow_widths_never_panic_and_elide_task_badge() {
        let mut chain = HashMap::new();
        for depth in 0..5 {
            let mut node = make_info();
            let cid = format!("d{depth}");
            node.subagent_id = Arc::from(cid.as_str());
            node.child_session_id = Arc::from(cid.as_str());
            node.parent_id = if depth == 0 {
                Some(Arc::from("main"))
            } else {
                Some(Arc::from(format!("d{}", depth - 1)))
            };
            node.description = Arc::from("Deep nested worker task");
            node.model = Some(Arc::from("provider/model-x"));
            node.context_source = Some(Arc::from("resumed"));
            node.task_board_counts.completed = 2;
            node.task_board_counts.blocked = 1;
            chain.insert(cid, node);
        }
        let mut bg = BTreeMap::new();
        bg.insert(
            "bg-1".to_owned(),
            make_bg_task("bg-1", "cargo test", BgTaskStatus::Running),
        );

        let mut pane = TasksPane::new();
        pane.overlay.show();
        pane.sync(&bg, &chain, &HashMap::new());
        let layout = crate::appearance::LayoutConfig::default();

        for width in [0u16, 1, 2, 4, 8, 14, 24, 30] {
            let area = Rect::new(0, 0, width, 8);
            let mut buf = Buffer::empty(area);
            pane.render(
                area,
                &mut buf,
                false,
                &layout,
                &bg,
                &chain,
                &HashMap::new(),
                crate::motion::FrameStamp::default(),
            );
            if width == 24 {
                // At width=24 with depth-4 indent=8 + icon=2, task_badge (`2/3 !1`) must elide cleanly
                // without overwriting the left connector / status icon.
                let row5: String = (0..width)
                    .filter_map(|x| buf.cell((x, 5)).map(|c| c.symbol().to_owned()))
                    .collect();
                assert!(
                    !row5.contains("2/3 !1"),
                    "ultra-narrow depth-4 row should elide task badge cleanly: {row5:?}"
                );
            }
        }
    }

    #[test]
    fn filtered_long_list_omits_spurious_down_arrow_and_right_bleed() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut subagents = HashMap::new();
        for i in 0..10 {
            let mut info = make_info();
            let cid = format!("c{i}");
            info.subagent_id = Arc::from(cid.as_str());
            info.child_session_id = Arc::from(cid.as_str());
            info.description = if i == 7 {
                Arc::from("UniqueNeedle match with very long trailing description text to test bleed")
            } else {
                Arc::from(format!("Other worker {i}"))
            };
            subagents.insert(cid, info);
        }

        let mut pane = TasksPane::new();
        pane.overlay.show();
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());

        let area = Rect::new(0, 0, 60, 6);
        let layout = crate::appearance::LayoutConfig::default();
        let mut buf = Buffer::empty(area);
        pane.render(
            area,
            &mut buf,
            true,
            &layout,
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );

        // Filter down from 10 rows to 1 matching row.
        pane.handle_key(&KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        for ch in "UniqueNeedle".chars() {
            pane.handle_key(&KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        pane.handle_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        let mut filtered_buf = Buffer::empty(area);
        pane.render(
            area,
            &mut filtered_buf,
            true,
            &layout,
            &BTreeMap::new(),
            &subagents,
            &HashMap::new(),
            crate::motion::FrameStamp::default(),
        );
        let full_text: String = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .filter_map(|p| filtered_buf.cell(p).map(|c| c.symbol().to_owned()))
            .collect();
        assert!(
            !full_text.contains('\u{25BC}'),
            "1-row filtered result must not paint a spurious ▼ scroll arrow: {full_text:?}"
        );
        // Right padding column (just past `inner.right()`) must remain blank (no 1-col text bleed).
        let inner = TasksPane::content_area(area, &layout);
        if inner.right() < area.right() {
            let pad_cell = filtered_buf.cell((inner.right(), inner.y)).unwrap().symbol();
            assert_eq!(
                pad_cell, " ",
                "unscrolled filtered row must not bleed into right padding: {pad_cell:?}"
            );
        }
    }

    #[test]
    fn cjk_overlay_truncation_never_leaves_orphaned_double_width_cells() {
        let mut info = make_info();
        info.description = Arc::from("核对 OpenSpec 规格和实现状态以及边界条件校验");
        info.model = Some(Arc::from("deepseek/deepseek-flash"));
        info.task_board_counts.completed = 2;
        info.task_board_counts.blocked = 1;
        let subagents = HashMap::from([("cs-1".to_owned(), info)]);

        let mut pane = TasksPane::new();
        pane.overlay.show();
        pane.sync(&BTreeMap::new(), &subagents, &HashMap::new());
        let layout = crate::appearance::LayoutConfig::default();

        for width in 20u16..=80 {
            let area = Rect::new(0, 0, width, 4);
            let mut buf = Buffer::empty(area);
            pane.render(
                area,
                &mut buf,
                false,
                &layout,
                &BTreeMap::new(),
                &subagents,
                &HashMap::new(),
                crate::motion::FrameStamp::default(),
            );
            for y in 0..area.height {
                for x in 0..area.width.saturating_sub(1) {
                    let sym = buf.cell((x, y)).unwrap().symbol();
                    if sym.width() > 1 {
                        let next = buf.cell((x + 1, y)).unwrap().symbol();
                        assert_eq!(
                            next, " ",
                            "orphaned wide glyph {sym:?} at ({x},{y}) followed by {next:?} at width={width}"
                        );
                    }
                }
            }
        }
    }
}
