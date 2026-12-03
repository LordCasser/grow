//! Long-lived Goal detail overlay.

use crossterm::event::{KeyCode, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};

use crate::app::session::{GoalDisplayState, GoalDisplayStatus};
use crate::scrollback::blocks::markdown_content::MarkdownContent;
use crate::theme::Theme;
use crate::util::group_thousands;

fn usage_lines(goal: &GoalDisplayState) -> Vec<String> {
    let historical = goal
        .tokens_used
        .saturating_sub(goal.usage_breakdown.total());
    let partial = goal.usage_incomplete || historical > 0;
    let marker = if partial { "≥" } else { "" };
    let mut lines = vec![format!(
        "Total tokens  {marker}{}",
        group_thousands(goal.tokens_used as u64)
    )];
    let usage = goal.usage_breakdown;
    let (cache_rate, measured) = crate::app::status_blocks::goal_cache_hit_rate(usage, partial);
    lines.extend([
        format!(
            "Input (cache hit)   {marker}{}",
            group_thousands(usage.cached_input_tokens)
        ),
        format!(
            "Input (cache miss)  {marker}{}",
            group_thousands(usage.uncached_input_tokens)
        ),
        format!(
            "Input (unclassified) {marker}{}",
            group_thousands(usage.unclassified_input_tokens)
        ),
        format!(
            "Cache hit rate       {}{cache_rate}",
            if measured && cache_rate != "N/A" {
                "measured "
            } else {
                ""
            }
        ),
        format!(
            "Output              {marker}{}",
            group_thousands(usage.output_tokens)
        ),
    ]);
    if historical > 0 {
        lines.push(format!(
            "Unclassified history  ≥{} (categories unavailable)",
            group_thousands(historical as u64)
        ));
    }
    if let Some(budget) = goal.token_budget {
        lines.push(format!(
            "Budget  {marker}{}/{} tokens",
            group_thousands(goal.tokens_used as u64),
            group_thousands(budget as u64)
        ));
    }
    lines.push("Budget basis: all input + output, including cache hits".into());
    lines
}

#[derive(Default)]
pub(crate) struct GoalDetailRenderer {
    scroll: u16,
    report: Option<(String, MarkdownContent)>,
}

impl GoalDetailRenderer {
    pub(crate) fn reset_navigation(&mut self) {
        self.scroll = 0;
        self.report = None;
    }

    fn completion_lines(&mut self, report: &str, width: usize) -> Vec<Line<'static>> {
        if self
            .report
            .as_ref()
            .is_none_or(|(source, _)| source != report)
        {
            self.report = Some((
                report.to_owned(),
                MarkdownContent::new(strip_control_chars(report, true)),
            ));
        }
        self.report
            .as_ref()
            .unwrap()
            .1
            .with_wrapped_lines(width.max(1), |wrapped| wrapped.lines.to_vec())
    }

    pub(crate) fn apply_scroll_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.apply_scroll_delta(-1),
            KeyCode::Down | KeyCode::Char('j') => self.apply_scroll_delta(1),
            KeyCode::PageUp => self.apply_scroll_delta(-8),
            KeyCode::PageDown => self.apply_scroll_delta(8),
            KeyCode::Home => self.scroll = 0,
            _ => return false,
        }
        true
    }

    pub(crate) fn apply_mouse_scroll(&mut self, kind: MouseEventKind) -> bool {
        match kind {
            MouseEventKind::ScrollUp => self.apply_scroll_delta(-3),
            MouseEventKind::ScrollDown => self.apply_scroll_delta(3),
            _ => return false,
        }
        true
    }

    pub(crate) fn apply_scroll_delta(&mut self, lines: i32) {
        self.scroll = if lines < 0 {
            self.scroll.saturating_sub(lines.unsigned_abs() as u16)
        } else {
            self.scroll.saturating_add(lines as u16)
        };
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GoalDetailHover {
    pub(crate) close: bool,
    pub(crate) copy_objective: bool,
    pub(crate) copy_report: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GoalDetailRenderOutput {
    pub(crate) area: Rect,
    pub(crate) close: Option<Rect>,
    pub(crate) copy_objective: Option<Rect>,
    pub(crate) copy_report: Option<Rect>,
}

fn status_label(status: GoalDisplayStatus) -> &'static str {
    match status {
        GoalDisplayStatus::Active => "Active",
        GoalDisplayStatus::Paused => "Paused",
        GoalDisplayStatus::Blocked => "Blocked",
        GoalDisplayStatus::BudgetLimited => "Budget limited",
        GoalDisplayStatus::Complete => "Complete",
    }
}

fn goal_actions_hint(status: GoalDisplayStatus) -> &'static str {
    match status {
        GoalDisplayStatus::Active => "/goal edit · pause · budget · clear",
        GoalDisplayStatus::Paused | GoalDisplayStatus::Blocked => {
            "/goal edit · restart · budget · clear"
        }
        GoalDisplayStatus::BudgetLimited => "/goal budget · edit · clear",
        GoalDisplayStatus::Complete => "/goal edit · clear",
    }
}

fn centered_area(screen: Rect, complete: bool) -> Rect {
    let width = screen
        .width
        .saturating_sub(4)
        .min(if complete { 120 } else { 100 });
    let height = screen
        .height
        .saturating_sub(4)
        .min(if complete { u16::MAX } else { 22 });
    Rect::new(
        screen.x + screen.width.saturating_sub(width) / 2,
        screen.y + screen.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn wrapped_lines(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    let clean = strip_control_chars(text, true);
    let mut lines = Vec::new();
    for raw in clean.lines() {
        if raw.is_empty() {
            lines.push(Line::default());
            continue;
        }
        lines.extend(
            textwrap::wrap(raw, width.max(1))
                .into_iter()
                .map(|line| Line::from(Span::styled(line.into_owned(), style))),
        );
    }
    lines
}

fn border_button_style(theme: &Theme, hovered: bool) -> Style {
    Style::default()
        .fg(if hovered {
            theme.text_primary
        } else {
            theme.gray
        })
        .bg(theme.bg_base)
        .add_modifier(if hovered {
            Modifier::BOLD
        } else {
            Default::default()
        })
}

pub(crate) fn render_goal_detail(
    buf: &mut Buffer,
    screen: Rect,
    goal: &GoalDisplayState,
    renderer: &mut GoalDetailRenderer,
    frame_stamp: crate::motion::FrameStamp,
    hover: GoalDetailHover,
) -> Option<GoalDetailRenderOutput> {
    if screen.width < 20 || screen.height < 8 {
        return None;
    }
    let area = centered_area(screen, goal.status == GoalDisplayStatus::Complete);
    let theme = Theme::current();
    Clear.render(area, buf);
    let block = Block::default()
        .title(" Long-term Goal ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent_plan).bg(theme.bg_base))
        .style(Style::default().bg(theme.bg_base));
    let inner = block.inner(area);
    block.render(area, buf);

    let close_text = "[×]";
    let close = Rect::new(area.right().saturating_sub(5), area.y, 3, 1);
    Span::styled(close_text, border_button_style(&theme, hover.close)).render(close, buf);

    // Reserve `" Long-term Goal "` (17 cols from `area.x + 1`) on the left and
    // `[×]` (5 cols from `area.right()`) on the right so top-border controls
    // never collide with the title even on narrow terminals.
    let min_x = area.x.saturating_add(18);
    let mut right_cursor = close.x;
    let mut copy_report = None;
    let mut copy_objective = None;

    let has_complete_report =
        goal.status == GoalDisplayStatus::Complete && goal.completion_report.is_some();
    let report_label = "[Copy report]";
    let goal_label = "[Copy goal]";
    let compact_goal_label = "[Copy]";

    if has_complete_report {
        let needed_both = (goal_label.len() + 1 + report_label.len() + 1) as u16;
        if right_cursor.saturating_sub(min_x) >= needed_both {
            let report_w = report_label.len() as u16;
            let report_rect = Rect::new(right_cursor.saturating_sub(report_w + 1), area.y, report_w, 1);
            Span::styled(
                report_label,
                border_button_style(&theme, hover.copy_report),
            )
            .render(report_rect, buf);
            copy_report = Some(report_rect);
            right_cursor = report_rect.x;

            let goal_w = goal_label.len() as u16;
            let goal_rect = Rect::new(right_cursor.saturating_sub(goal_w + 1), area.y, goal_w, 1);
            Span::styled(
                goal_label,
                border_button_style(&theme, hover.copy_objective),
            )
            .render(goal_rect, buf);
            copy_objective = Some(goal_rect);
        } else if right_cursor.saturating_sub(min_x) >= (compact_goal_label.len() + 1) as u16 {
            let w = compact_goal_label.len() as u16;
            let rect = Rect::new(right_cursor.saturating_sub(w + 1), area.y, w, 1);
            Span::styled(
                compact_goal_label,
                border_button_style(&theme, hover.copy_objective),
            )
            .render(rect, buf);
            copy_objective = Some(rect);
        }
    } else if right_cursor.saturating_sub(min_x) >= (goal_label.len() + 1) as u16 {
        let w = goal_label.len() as u16;
        let rect = Rect::new(right_cursor.saturating_sub(w + 1), area.y, w, 1);
        Span::styled(
            goal_label,
            border_button_style(&theme, hover.copy_objective),
        )
        .render(rect, buf);
        copy_objective = Some(rect);
    } else if right_cursor.saturating_sub(min_x) >= (compact_goal_label.len() + 1) as u16 {
        let w = compact_goal_label.len() as u16;
        let rect = Rect::new(right_cursor.saturating_sub(w + 1), area.y, w, 1);
        Span::styled(
            compact_goal_label,
            border_button_style(&theme, hover.copy_objective),
        )
        .render(rect, buf);
        copy_objective = Some(rect);
    }

    let content_width = inner.width.saturating_sub(2) as usize;
    let mut lines = vec![
        Line::from(Span::styled(
            status_label(goal.status),
            Style::default().fg(if goal.status == GoalDisplayStatus::Active {
                theme.accent_plan
            } else if goal.status == GoalDisplayStatus::Complete {
                theme.accent_success
            } else {
                theme.warning
            }),
        )),
        Line::default(),
        Line::from(Span::styled(
            "Objective",
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    lines.extend(wrapped_lines(
        &goal.objective,
        content_width,
        Style::default().fg(theme.text_primary),
    ));
    if goal.status == GoalDisplayStatus::Complete {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "Completion report",
            Style::default()
                .fg(theme.accent_success)
                .add_modifier(Modifier::BOLD),
        )));
        if let Some(report) = goal.completion_report.as_deref() {
            lines.extend(renderer.completion_lines(report, content_width));
        } else {
            lines.extend(wrapped_lines(
                "No completion report was archived for this Goal.",
                content_width,
                Style::default().fg(theme.gray),
            ));
        }
    }
    lines.push(Line::default());
    for usage in usage_lines(goal) {
        lines.push(Line::from(Span::styled(
            usage,
            Style::default().fg(theme.gray),
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            "Elapsed  {}",
            format_elapsed(goal.live_elapsed_ms_at(frame_stamp.now()))
        ),
        Style::default().fg(theme.gray),
    )));
    lines.push(Line::from(Span::styled(
        format!("Updated  {}", strip_control_chars(&goal.updated_at, false)),
        Style::default().fg(theme.gray_dim),
    )));
    if let Some(message) = goal.status_message.as_deref() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "Status message",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )));
        lines.extend(wrapped_lines(
            message,
            content_width,
            Style::default().fg(theme.text_primary),
        ));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        goal_actions_hint(goal.status),
        Style::default().fg(theme.gray_dim),
    )));

    let max_scroll = lines.len().saturating_sub(inner.height as usize) as u16;
    renderer.scroll = renderer.scroll.min(max_scroll);
    Paragraph::new(lines).scroll((renderer.scroll, 0)).render(
        Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(2),
            inner.height,
        ),
        buf,
    );

    Some(GoalDetailRenderOutput {
        area,
        close: Some(close),
        copy_objective,
        copy_report,
    })
}

pub(crate) fn format_elapsed(ms: u64) -> String {
    let total_seconds = ms / 1_000;
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

pub(crate) fn strip_control_chars(input: &str, keep_newlines: bool) -> String {
    input
        .chars()
        .filter(|character| {
            (!character.is_control()) || (keep_newlines && matches!(character, '\n' | '\t'))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_text(goal: &GoalDisplayState, renderer: &mut GoalDetailRenderer) -> String {
        let screen = Rect::new(0, 0, 100, 32);
        let mut buf = Buffer::empty(screen);
        render_goal_detail(
            &mut buf,
            screen,
            goal,
            renderer,
            crate::motion::FrameStamp::default(),
            GoalDetailHover::default(),
        )
        .unwrap();
        buf.content.iter().map(|cell| cell.symbol()).collect()
    }

    #[test]
    fn detail_renders_copy_goal_and_complete_copy_report_controls() {
        let screen = Rect::new(0, 0, 100, 32);
        let mut renderer = GoalDetailRenderer::default();

        // Active Goal exposes `[Copy goal]` only.
        let active = GoalDisplayState::test_stub();
        let mut buf = Buffer::empty(screen);
        let out = render_goal_detail(
            &mut buf,
            screen,
            &active,
            &mut renderer,
            crate::motion::FrameStamp::default(),
            GoalDetailHover::default(),
        )
        .unwrap();
        let text: String = buf.content.iter().map(|cell| cell.symbol()).collect();
        assert!(out.copy_objective.is_some());
        assert!(out.copy_report.is_none());
        assert!(text.contains("[Copy goal]"));
        assert!(!text.contains("[Copy report]"));

        // Completed Goal with report exposes both `[Copy goal]` and `[Copy report]`.
        let mut complete = GoalDisplayState::test_stub();
        complete.status = GoalDisplayStatus::Complete;
        complete.completion_report = Some("All checks passed.".into());
        let mut buf2 = Buffer::empty(screen);
        let out2 = render_goal_detail(
            &mut buf2,
            screen,
            &complete,
            &mut renderer,
            crate::motion::FrameStamp::default(),
            GoalDetailHover::default(),
        )
        .unwrap();
        let text2: String = buf2.content.iter().map(|cell| cell.symbol()).collect();
        assert!(out2.copy_objective.is_some());
        assert!(out2.copy_report.is_some());
        assert!(text2.contains("[Copy goal]"));
        assert!(text2.contains("[Copy report]"));
        assert!(
            out2.copy_objective.unwrap().right() < out2.copy_report.unwrap().x
                && out2.copy_report.unwrap().right() < out2.close.unwrap().x
        );

        // Narrow terminal falls back cleanly to `[Copy]` without overlapping the title.
        let narrow = Rect::new(0, 0, 36, 16);
        let mut buf3 = Buffer::empty(narrow);
        let out3 = render_goal_detail(
            &mut buf3,
            narrow,
            &complete,
            &mut renderer,
            crate::motion::FrameStamp::default(),
            GoalDetailHover::default(),
        )
        .unwrap();
        let text3: String = buf3.content.iter().map(|cell| cell.symbol()).collect();
        assert!(out3.copy_objective.is_some());
        assert!(out3.copy_report.is_none());
        assert!(text3.contains("[Copy]"));
    }

    #[test]
    fn completed_detail_shows_report_before_usage_and_marks_missing_history() {
        let mut goal = GoalDisplayState::test_stub();
        goal.status = GoalDisplayStatus::Complete;
        goal.completion_report = Some("**Evidence:** checks passed.\n\nLimitations: none.".into());
        let mut renderer = GoalDetailRenderer::default();
        let text = render_text(&goal, &mut renderer);
        assert!(text.contains("Completion report"));
        assert!(text.contains("Evidence:"));
        assert!(text.contains("checks passed."));
        assert!(!text.contains("**Evidence:**"));
        assert!(text.find("Completion report").unwrap() < text.find("Total tokens").unwrap());
        goal.completion_report = None;
        assert!(
            render_text(&goal, &mut renderer)
                .contains("No completion report was archived for this Goal.")
        );
    }

    #[test]
    fn long_completion_report_can_be_scrolled_to_its_final_evidence() {
        let mut goal = GoalDisplayState::test_stub();
        goal.status = GoalDisplayStatus::Complete;
        goal.completion_report = Some(
            (0..80)
                .map(|i| format!("Evidence {i}: passed.\n\n"))
                .collect(),
        );
        let mut renderer = GoalDetailRenderer::default();
        assert!(!render_text(&goal, &mut renderer).contains("Evidence 79: passed."));
        assert!(renderer.apply_scroll_key(KeyCode::PageDown));
        assert!(renderer.scroll > 0);
        renderer.apply_scroll_delta(10_000);
        assert!(render_text(&goal, &mut renderer).contains("Evidence 79: passed."));
        assert!(renderer.apply_mouse_scroll(MouseEventKind::ScrollUp));
        renderer.reset_navigation();
        assert_eq!(renderer.scroll, 0);
    }

    #[test]
    fn detail_shows_cache_inclusive_total_components_and_budget() {
        let mut goal = GoalDisplayState::test_stub();
        goal.tokens_used = 580;
        goal.token_budget = Some(1_000);
        goal.usage_breakdown.cached_input_tokens = 200;
        goal.usage_breakdown.uncached_input_tokens = 300;
        goal.usage_breakdown.unclassified_input_tokens = 0;
        goal.usage_breakdown.output_tokens = 80;
        let lines = usage_lines(&goal);
        assert!(lines.contains(&"Total tokens  580".into()));
        assert!(lines.contains(&"Input (cache hit)   200".into()));
        assert!(lines.contains(&"Input (cache miss)  300".into()));
        assert!(lines.contains(&"Cache hit rate       40.00%".into()));
        assert!(lines.contains(&"Output              80".into()));
        assert!(lines.contains(&"Budget  580/1,000 tokens".into()));
        assert!(!lines.iter().any(|line| line.contains('≥')));
    }

    #[test]
    fn detail_groups_large_token_counts() {
        let mut goal = GoalDisplayState::test_stub();
        goal.tokens_used = 300_000_000;
        goal.token_budget = Some(900_000_000);
        goal.usage_incomplete = true;
        goal.usage_breakdown.cached_input_tokens = 12_345_678;
        goal.usage_breakdown.uncached_input_tokens = 123_456_789 - 12_345_678;
        goal.usage_breakdown.unclassified_input_tokens = 0;
        goal.usage_breakdown.output_tokens = 34_567_890;
        let lines = usage_lines(&goal);
        assert!(lines.contains(&"Total tokens  ≥300,000,000".into()));
        assert!(lines.contains(&"Input (cache hit)   ≥12,345,678".into()));
        assert!(lines.contains(&"Input (cache miss)  ≥111,111,111".into()));
        assert!(lines.contains(&"Cache hit rate       measured 10.00%".into()));
        assert!(lines.contains(&"Output              ≥34,567,890".into()));
        assert!(
            lines.contains(&"Unclassified history  ≥141,975,321 (categories unavailable)".into())
        );
        assert!(lines.contains(&"Budget  ≥300,000,000/900,000,000 tokens".into()));
    }

    #[test]
    fn aggregate_history_and_unknown_calls_are_not_presented_as_exact() {
        let mut goal = GoalDisplayState::test_stub();
        goal.tokens_used = 380;
        let lines = usage_lines(&goal);
        assert!(lines.contains(&"Total tokens  ≥380".into()));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("categories unavailable"))
        );
        assert!(lines.contains(&"Input (cache hit)   ≥0".into()));
        assert!(lines.contains(&"Cache hit rate       N/A".into()));
        goal.tokens_used = 0;
        goal.usage_incomplete = true;
        assert!(usage_lines(&goal).contains(&"Total tokens  ≥0".into()));
    }

    #[test]
    fn unclassified_goal_input_does_not_lower_measured_cache_rate() {
        let mut goal = GoalDisplayState::test_stub();
        goal.tokens_used = 1_080;
        goal.usage_breakdown.cached_input_tokens = 200;
        goal.usage_breakdown.uncached_input_tokens = 300;
        goal.usage_breakdown.unclassified_input_tokens = 500;
        goal.usage_breakdown.output_tokens = 80;
        let lines = usage_lines(&goal);
        assert!(lines.contains(&"Total tokens  1,080".into()));
        assert!(lines.contains(&"Cache hit rate       measured 40.00%".into()));
    }

    #[test]
    fn goal_action_hint_only_offers_valid_lifecycle_controls() {
        assert!(goal_actions_hint(GoalDisplayStatus::Active).contains("pause"));
        assert!(!goal_actions_hint(GoalDisplayStatus::Active).contains("restart"));
        assert!(goal_actions_hint(GoalDisplayStatus::Paused).contains("restart"));
        assert!(!goal_actions_hint(GoalDisplayStatus::Paused).contains("pause"));
        assert!(!goal_actions_hint(GoalDisplayStatus::BudgetLimited).contains("restart"));
        assert_eq!(
            goal_actions_hint(GoalDisplayStatus::Complete),
            "/goal edit · clear"
        );
    }
}
