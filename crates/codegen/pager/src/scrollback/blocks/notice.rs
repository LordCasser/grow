//! Immutable UI-only notices.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::fmt;

use crate::appearance::AppearanceConfig;
use crate::render::wrapping::word_wrap_lines;
use crate::scrollback::block::BlockContent;
use crate::scrollback::blocks::communication::CommunicationBody;
use crate::scrollback::types::{
    AccentStyle, BlockContext, BlockLine, BlockOutput, DisplayMode, Selectable,
};
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Progress,
    Info,
    Success,
    Warning,
    Error,
}

impl NoticeTone {
    pub(crate) fn color(self, theme: &Theme) -> ratatui::style::Color {
        match self {
            Self::Progress => theme.accent_running,
            Self::Info => theme.text_secondary,
            Self::Success => theme.accent_success,
            Self::Warning => theme.warning,
            Self::Error => theme.accent_error,
        }
    }

    /// Subtle inline prefix rendered ahead of semantic toasts (`Success`/`Warning`/`Error`).
    /// `Info` and `Progress` stay clean without prefix clutter.
    pub(crate) fn toast_prefix(self) -> Option<&'static str> {
        match self {
            Self::Success => Some(crate::glyphs::check_mark()),
            Self::Warning => Some("!"),
            Self::Error => Some(crate::glyphs::ballot_x()),
            Self::Info | Self::Progress => None,
        }
    }

    /// Format a toast message with its semantic prefix at render time without
    /// mutating the stored raw message text.
    pub(crate) fn format_toast_text(self, msg: &str) -> String {
        let Some(prefix) = self.toast_prefix() else {
            return msg.to_string();
        };
        let trimmed = msg.trim_start();
        if trimmed.starts_with(prefix)
            || trimmed.starts_with('✓')
            || trimmed.starts_with('✗')
            || trimmed.starts_with("! ")
            || trimmed.starts_with('⚠')
        {
            msg.to_string()
        } else {
            format!("{prefix} {msg}")
        }
    }

    /// Infer an accurate semantic tone for untyped transient toast strings so
    /// failures, blocks, and confirmations never render in a generic info color.
    /// Callers that pass an explicit [`NoticeTone`] bypass this heuristic.
    pub(crate) fn infer_from_message(msg: &str) -> Self {
        let trimmed = msg.trim_start();
        if trimmed.starts_with('✗') || trimmed.starts_with(crate::glyphs::ballot_x()) {
            return Self::Error;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("could not ")
            || lower.starts_with("couldn't ")
            || lower.starts_with("failed ")
            || lower.starts_with("failed:")
            || lower.starts_with("error:")
            || lower.starts_with("unable to ")
            || lower.starts_with("cannot ")
            || lower.starts_with("invalid ")
            || lower.contains(" failed")
            || lower.contains("could not ")
            || lower.contains("couldn't ")
            || lower.contains("cannot be restored")
            || lower.contains("rejected")
        {
            return Self::Error;
        }
        if trimmed.starts_with("! ")
            || trimmed.starts_with('⚠')
            || lower.starts_with("can't ")
            || lower.starts_with("images can't ")
            || lower.starts_with("no ")
            || lower.starts_with("not ")
            || lower.starts_with("nothing ")
            || lower.starts_with("only ")
            || lower.starts_with("waiting ")
            || lower.starts_with("awaiting ")
            || lower.starts_with("open a session")
            || lower.starts_with("behavior is owned")
            || lower.starts_with("diagram not ready")
            || lower.starts_with("inline images disabled")
            || lower.starts_with("image rendering not supported")
            || lower.starts_with("saved comments belong")
            || lower.starts_with("queued prompt edit is no longer")
            || lower.starts_with("queued prompt is still")
            || lower.starts_with("session status ")
            || lower.starts_with("child session status ")
            || lower.starts_with("prompt status ")
            || lower.contains("unavailable")
            || lower.contains("awaiting confirmation")
            || lower.contains("not confirmed")
            || lower.contains("remains open")
            || lower.contains("not supported")
            || lower.contains("limit reached")
            || lower.contains("cap reached")
            || lower.contains("too large")
        {
            return Self::Warning;
        }
        if trimmed.starts_with('✓')
            || trimmed.starts_with(crate::glyphs::check_mark())
            || lower.starts_with("copied")
            || lower.starts_with("saved")
            || lower.starts_with("session deleted")
            || lower.starts_with("deleted")
            || lower.starts_with("renamed")
            || lower.starts_with("exported")
            || lower.starts_with("interjection sent")
            || lower.starts_with("plan decision confirmed")
            || lower.starts_with("plan feedback sent")
            || lower.starts_with("cleared")
            || lower.starts_with("restored")
            || lower.starts_with("updated")
            || lower.starts_with("switched to")
            || lower.ends_with(" confirmed.")
            || lower.ends_with(" confirmed")
        {
            return Self::Success;
        }
        Self::Info
    }
}

/// Shared transient presentation payload for retained UI surfaces. Persistence
/// and model-context projection are deliberately owned elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiFeedback {
    pub tone: NoticeTone,
    pub message: String,
}

impl UiFeedback {
    pub fn new(tone: NoticeTone, message: impl Into<String>) -> Self {
        Self {
            tone,
            message: message.into(),
        }
    }

    pub fn as_str(&self) -> &str {
        self.message.as_str()
    }
}

impl std::ops::Deref for UiFeedback {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl fmt::Display for UiFeedback {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeCategory {
    Command,
    Coordination,
    Lifecycle,
    Control,
    Subagent,
    Ui,
}

/// An immutable presentation event. Notice blocks never participate in model
/// context projection; transient progress belongs in the live status layer.
#[derive(Debug, Clone)]
pub struct NoticeBlock {
    /// Stable identity for a durable domain event. Ad-hoc local notices have
    /// no identity because identical text may legitimately occur twice.
    pub event_id: Option<String>,
    /// Causal command identity, not a dedup key: separate durable facts may
    /// share it. Used only to suppress stale progress/RPC fallback feedback.
    pub command_invocation_id: Option<String>,
    pub tone: NoticeTone,
    pub category: NoticeCategory,
    pub text: String,
    pub details: Option<String>,
    /// Optional bounded body shown below the title while collapsed. The full
    /// body belongs in `details` so expansion and copying retain the source.
    communication_preview: Option<String>,
    communication_body: Option<CommunicationBody>,
    communication_data: Option<String>,
}

impl NoticeBlock {
    pub fn has_details(&self) -> bool {
        matches!(
            self.category,
            NoticeCategory::Coordination | NoticeCategory::Command
        ) && (self.communication_body.is_some()
            || self
                .details
                .as_ref()
                .is_some_and(|details| !details.is_empty()))
    }

    pub fn detail_text(&self) -> String {
        if let Some(body) = &self.communication_body {
            return body.rendered_text();
        }
        format!(
            "{}\n\n{}",
            self.text,
            self.details.as_deref().unwrap_or_default()
        )
    }
    /// Create a compact terminal UI notice for existing command/lifecycle
    /// call sites. Domain events should prefer [`Self::terminal`].
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            event_id: None,
            command_invocation_id: None,
            tone: NoticeTone::Info,
            category: NoticeCategory::Ui,
            text,
            details: None,
            communication_preview: None,
            communication_body: None,
            communication_data: None,
        }
    }

    /// Create a typed local UI event. Local command results do not have a
    /// durable domain-event identity, but still need the same tone/category
    /// semantics as replayable terminal notices.
    pub fn typed(
        tone: NoticeTone,
        category: NoticeCategory,
        text: impl Into<String>,
        details: Option<String>,
    ) -> Self {
        Self {
            event_id: None,
            command_invocation_id: None,
            tone,
            category,
            text: text.into(),
            details,
            communication_preview: None,
            communication_body: None,
            communication_data: None,
        }
    }

    pub fn terminal(
        event_id: impl Into<String>,
        tone: NoticeTone,
        category: NoticeCategory,
        text: impl Into<String>,
        details: Option<String>,
    ) -> Self {
        Self {
            event_id: Some(event_id.into()),
            command_invocation_id: None,
            tone,
            category,
            text: text.into(),
            details,
            communication_preview: None,
            communication_body: None,
            communication_data: None,
        }
    }

    /// Attach a bounded communication body preview without changing the
    /// title or the full detail text used by expanded/copy views.
    pub fn with_communication_preview(mut self, preview: impl Into<String>) -> Self {
        let preview = preview.into();
        self.communication_preview = (!preview.is_empty()).then_some(preview);
        self
    }

    pub fn set_communication_preview(&mut self, preview: Option<String>) {
        self.communication_preview = preview.filter(|preview| !preview.is_empty());
    }

    pub(crate) fn communication_body(&self) -> Option<&CommunicationBody> {
        self.communication_body.as_ref()
    }

    pub(crate) fn communication_data(&self) -> Option<&str> {
        self.communication_data.as_deref()
    }

    pub(crate) fn set_raw_mode(&mut self, raw: bool) {
        if let Some(body) = &mut self.communication_body {
            body.set_raw_mode(raw);
        }
    }
}

impl BlockContent for NoticeBlock {
    fn output(&self, ctx: &BlockContext) -> BlockOutput {
        let theme = Theme::current();
        let has_comm = self.communication_preview.is_some() || self.communication_body.is_some();
        let body_style = if matches!(self.tone, NoticeTone::Error | NoticeTone::Warning)
            || has_comm
            || self.is_foldable()
        {
            theme.primary()
        } else {
            theme.muted()
        };
        let detail_style = if has_comm {
            theme.primary()
        } else {
            theme.muted()
        };
        let mut source_lines = self.text.lines();
        let first = source_lines.next().unwrap_or_default();
        let trimmed = first.trim_start();
        let prefix_span: Option<Span<'static>> = match self.tone {
            NoticeTone::Error => {
                let icon = crate::glyphs::ballot_x();
                (!trimmed.starts_with(icon) && !trimmed.starts_with('✗')).then(|| {
                    Span::styled(
                        format!("{icon} "),
                        Style::default()
                            .fg(theme.accent_error)
                            .add_modifier(Modifier::BOLD),
                    )
                })
            }
            NoticeTone::Warning => (!trimmed.starts_with("! ") && !trimmed.starts_with('⚠'))
                .then(|| {
                    Span::styled(
                        "! ".to_string(),
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::BOLD),
                    )
                }),
            NoticeTone::Success => {
                let icon = crate::glyphs::check_mark();
                (!trimmed.starts_with(icon) && !trimmed.starts_with('✓')).then(|| {
                    Span::styled(format!("{icon} "), Style::default().fg(theme.accent_success))
                })
            }
            NoticeTone::Info | NoticeTone::Progress => {
                if self.category == NoticeCategory::Subagent {
                    (!trimmed.starts_with("Subagent")).then(|| {
                        Span::styled(
                            "Subagent ".to_string(),
                            Style::default()
                                .fg(theme.text_primary)
                                .add_modifier(Modifier::BOLD),
                        )
                    })
                } else if self.is_foldable()
                    || trimmed.is_empty()
                    || trimmed.starts_with('·')
                    || trimmed.starts_with('✓')
                    || trimmed.starts_with('✗')
                    || trimmed.starts_with('◆')
                    || trimmed.starts_with('▸')
                    || trimmed.starts_with('•')
                {
                    None
                } else {
                    let dot_color = if self.tone == NoticeTone::Progress {
                        theme.accent_running
                    } else {
                        theme.gray_dim
                    };
                    Some(Span::styled("· ".to_string(), Style::default().fg(dot_color)))
                }
            }
        };
        let mut first_spans = Vec::with_capacity(2);
        if let Some(prefix) = prefix_span {
            first_spans.push(prefix);
        }
        first_spans.push(Span::styled(first.to_string(), body_style));
        let mut styled_lines = vec![Line::from(first_spans)];
        styled_lines.extend(
            source_lines.map(|line| Line::from(Span::styled(line.to_string(), body_style))),
        );
        if let Some(body) = &self.communication_body
            && ctx.mode != DisplayMode::Collapsed
        {
            styled_lines.extend(
                body.expanded(ctx.width.saturating_sub(2) as usize)
                    .lines
                    .into_iter()
                    .map(|line| line.content),
            );
        }
        if let Some(details) = self.details.as_deref()
            && !(self.has_details() && ctx.mode == DisplayMode::Collapsed)
        {
            styled_lines.extend(
                details
                    .lines()
                    .map(|line| Line::from(Span::styled(format!("  {line}"), detail_style))),
            );
        }
        let wrap_width = if self.has_bullet(ctx) {
            ctx.content_width()
        } else {
            ctx.width as usize
        };
        let wrapped = word_wrap_lines(styled_lines, wrap_width);
        let mut all_lines: Vec<BlockLine> = wrapped
            .into_iter()
            .map(|line| BlockLine::styled(line).with_selection_range(Some(0)))
            .collect();
        if ctx.mode == DisplayMode::Collapsed
            && let Some(preview) = self.communication_preview.as_deref()
            && self.communication_body.is_none()
        {
            all_lines.extend(
                crate::scrollback::blocks::tool::OtherToolCallBlock::communication_preview_lines(
                    preview,
                    ctx.content_width(),
                    body_style,
                    body_style,
                ),
            );
        }
        if ctx.mode == DisplayMode::Collapsed
            && let Some(body) = &self.communication_body
        {
            all_lines.extend(body.preview(ctx.content_width()).lines);
        }

        // Apply max_lines budget if set
        let lines = if let Some(max) = ctx.max_lines {
            let max = max as usize;
            if all_lines.len() > max && max > 0 {
                let take_count = if max > 1 { max - 1 } else { 1 };
                let mut truncated: Vec<BlockLine> =
                    all_lines.into_iter().take(take_count).collect();
                if let Some(last) = truncated.last_mut() {
                    let content_end = last.content.spans.len();
                    last.content
                        .spans
                        .push(Span::styled(" \u{2026}".to_string(), body_style));
                    last.selectable = Selectable::Spans(0..content_end);
                }
                truncated
            } else {
                all_lines
            }
        } else {
            all_lines
        };

        if lines.is_empty() {
            BlockOutput {
                lines: vec![BlockLine::styled(Line::from("")).with_selection_range(Some(0))],
            }
        } else {
            BlockOutput { lines }
        }
    }

    fn accent(&self, _ctx: &BlockContext) -> Option<AccentStyle> {
        let theme = Theme::current();
        match self.tone {
            NoticeTone::Error => Some(AccentStyle::static_color(theme.accent_error)),
            NoticeTone::Warning => Some(AccentStyle::static_color(theme.warning)),
            _ => None,
        }
    }

    fn has_bullet(&self, _ctx: &BlockContext) -> bool {
        self.is_foldable()
    }

    fn has_vpad_for(&self, _appearance: &AppearanceConfig) -> bool {
        false
    }

    fn has_raw_mode(&self) -> bool {
        self.communication_body.is_some()
    }

    fn is_foldable(&self) -> bool {
        self.has_details() || self.communication_body.is_some()
    }

    fn is_selectable(&self) -> bool {
        self.has_details()
    }

    fn default_display_mode(&self) -> DisplayMode {
        // Cause and recovery belong in the visible body, not in metadata.
        if self.has_details() {
            DisplayMode::Collapsed
        } else {
            DisplayMode::Expanded
        }
    }

    fn is_groupable(&self) -> bool {
        self.event_id.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_metadata_is_foldable_without_hiding_actionable_errors() {
        for (tone, mode) in [
            (NoticeTone::Info, DisplayMode::Collapsed),
            (NoticeTone::Success, DisplayMode::Collapsed),
            (NoticeTone::Warning, DisplayMode::Collapsed),
            (NoticeTone::Error, DisplayMode::Collapsed),
        ] {
            let notice = NoticeBlock::terminal(
                "event",
                tone,
                NoticeCategory::Command,
                "Command result",
                Some("Command: /goal clear\nReason and recovery details".into()),
            );
            assert!(notice.is_foldable());
            assert!(notice.is_selectable());
            assert_eq!(notice.default_display_mode(), mode);
            assert!(notice.detail_text().contains("Reason and recovery details"));
        }
    }

    #[test]
    fn coordination_details_are_selectable_and_compact_by_default() {
        let notice = NoticeBlock::terminal(
            "event",
            NoticeTone::Error,
            NoticeCategory::Coordination,
            "Inquiry failed",
            Some("Inquiry ID: id\npermission_denied".into()),
        );
        assert!(notice.is_foldable());
        assert!(notice.is_selectable());
        assert_eq!(notice.default_display_mode(), DisplayMode::Collapsed);
        assert!(notice.detail_text().contains("permission_denied"));
        let mut context = BlockContext {
            width: 100,
            mode: DisplayMode::Collapsed,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        };
        let collapsed = notice.output(&context);
        context.mode = DisplayMode::Expanded;
        assert!(notice.output(&context).lines.len() > collapsed.lines.len());
        assert!(!NoticeBlock::new("ordinary lifecycle message").is_foldable());
    }

    #[test]
    fn collapsed_command_error_keeps_cause_and_recovery_visible() {
        let notice = NoticeBlock::terminal(
            "error",
            NoticeTone::Error,
            NoticeCategory::Command,
            "Goal edit rejected: no Goal exists.\nUse /goal set to create one.",
            Some("Command: /goal edit revised\nCatalog metadata and diagnostic detail".into()),
        );
        let output = notice.output(&BlockContext {
            width: 100,
            mode: notice.default_display_mode(),
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        });
        let text = output
            .lines
            .iter()
            .map(|line| line.content.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("no Goal exists"));
        assert!(text.contains("Use /goal set"));
        assert!(!text.contains("Catalog metadata"));
        assert!(notice.detail_text().contains("Catalog metadata"));
    }

    #[test]
    fn communication_receipt_is_readable_in_light_and_dark_themes() {
        let _guard = crate::theme::cache::pin_theme();
        for kind in [
            crate::theme::ThemeKind::GrowNight,
            crate::theme::ThemeKind::GrowDay,
        ] {
            crate::theme::cache::set(kind);
            let notice = NoticeBlock::terminal(
                "parent-message:theme",
                NoticeTone::Info,
                NoticeCategory::Coordination,
                "Received message from parent agent",
                Some("Message:\n继续检查接收路径 /tmp/image.png".into()),
            )
            .with_communication_preview("继续检查接收路径 /tmp/image.png");
            for width in [24, 40, 80] {
                let output = notice.output(&BlockContext {
                    width,
                    mode: DisplayMode::Collapsed,
                    is_running: false,
                    raw: false,
                    max_lines: None,
                    appearance: AppearanceConfig::default(),
                    is_selected: false,
                    cwd: None,
                });
                assert!(
                    output
                        .lines
                        .iter()
                        .all(|line| line.content.width() <= width as usize)
                );
                let text = output
                    .lines
                    .iter()
                    .map(|line| line.content.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(text.contains("Received"));
                assert!(text.contains("继续检查"));
            }
        }
        crate::theme::cache::set(crate::theme::ThemeKind::GrowNight);
    }

    #[test]
    fn communication_preview_is_bounded_and_full_body_only_appears_expanded() {
        let notice = NoticeBlock::terminal(
            "parent-message:receipt-1",
            NoticeTone::Info,
            NoticeCategory::Coordination,
            "Parent guidance received",
            Some("Source: parent agent\n\nMessage:\nfirst\nsecond\nthird".into()),
        )
        .with_communication_preview("first\nsecond\nthird");
        let mut context = BlockContext {
            width: 40,
            mode: DisplayMode::Collapsed,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        };
        let collapsed = notice.output(&context);
        let collapsed_text = collapsed
            .lines
            .iter()
            .map(|line| line.content.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(collapsed_text.contains("first"));
        assert!(collapsed_text.contains("second"));
        assert!(!collapsed_text.contains("third"));

        context.mode = DisplayMode::Expanded;
        let expanded = notice.output(&context);
        let expanded_text = expanded
            .lines
            .iter()
            .map(|line| line.content.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded_text.contains("Message:"));
        assert!(expanded_text.contains("third"));
        assert_eq!(expanded_text.matches("first").count(), 1);
    }

    #[test]
    fn notices_omit_all_caps_category_prefixes_and_use_restrained_info_color() {
        let theme = Theme::current();
        assert_eq!(
            NoticeTone::Info.color(&theme),
            theme.text_secondary,
            "Info notices and toasts must use neutral secondary text instead of saturated blue"
        );
        let ctx = BlockContext {
            width: 80,
            mode: DisplayMode::Collapsed,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        };
        for category in [
            NoticeCategory::Command,
            NoticeCategory::Coordination,
            NoticeCategory::Lifecycle,
            NoticeCategory::Control,
            NoticeCategory::Subagent,
            NoticeCategory::Ui,
        ] {
            let notice = NoticeBlock::typed(NoticeTone::Info, category, "Model switched", None);
            let rendered = notice
                .output(&ctx)
                .lines
                .iter()
                .map(|l| l.content.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            for banned in [
                "CONTROL",
                "LIFECYCLE",
                "NOTICE",
                "COMMAND",
                "COORDINATION",
                "SUBAGENT",
            ] {
                assert!(
                    !rendered.contains(banned),
                    "NoticeCategory::{category:?} must not emit ALL-CAPS prefix {banned:?}: {rendered:?}"
                );
            }
        }
    }

    #[test]
    fn error_and_warning_notices_emit_semantic_accent_rail_and_prefix_glyph() {
        let theme = Theme::current();
        let ctx = BlockContext {
            width: 80,
            mode: DisplayMode::Expanded,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        };
        let err = NoticeBlock::typed(
            NoticeTone::Error,
            NoticeCategory::Control,
            "Model switch failed",
            None,
        );
        assert_eq!(err.accent(&ctx).map(|a| a.color), Some(theme.accent_error));
        let err_line = err.output(&ctx).lines[0].content.to_string();
        assert!(err_line.starts_with(&format!("{} ", crate::glyphs::ballot_x())));

        let warn = NoticeBlock::typed(
            NoticeTone::Warning,
            NoticeCategory::Control,
            "Turn rate-limited",
            None,
        );
        assert_eq!(warn.accent(&ctx).map(|a| a.color), Some(theme.warning));
        let warn_line = warn.output(&ctx).lines[0].content.to_string();
        assert!(warn_line.starts_with("! "));

        let info = NoticeBlock::typed(
            NoticeTone::Info,
            NoticeCategory::Control,
            "Switched to Plan mode",
            None,
        );
        assert_eq!(info.accent(&ctx), None);
        let info_line = info.output(&ctx).lines[0].content.to_string();
        assert!(info_line.starts_with("· "));
    }

    #[test]
    fn toast_tone_inference_and_prefix_formatting_cover_semantic_cases() {
        assert_eq!(NoticeTone::infer_from_message("Copied!"), NoticeTone::Success);
        assert_eq!(
            NoticeTone::infer_from_message("Plan decision confirmed."),
            NoticeTone::Success
        );
        assert_eq!(
            NoticeTone::infer_from_message("Could not render diagram"),
            NoticeTone::Error
        );
        assert_eq!(
            NoticeTone::infer_from_message("Couldn't save pasted image"),
            NoticeTone::Error
        );
        assert_eq!(
            NoticeTone::infer_from_message("Rewind failed: timeout"),
            NoticeTone::Error
        );
        assert_eq!(
            NoticeTone::infer_from_message("Browser unavailable - URL shown above"),
            NoticeTone::Warning
        );
        assert_eq!(
            NoticeTone::infer_from_message("Plan decision is awaiting confirmation."),
            NoticeTone::Warning
        );
        assert_eq!(
            NoticeTone::infer_from_message("Saved comments belong to an earlier plan revision."),
            NoticeTone::Warning
        );
        assert_eq!(
            NoticeTone::infer_from_message("Tip: Ctrl+G toggles the tasks pane"),
            NoticeTone::Info
        );
        assert_eq!(
            NoticeTone::infer_from_message("Rendering diagram…"),
            NoticeTone::Info
        );

        assert_eq!(
            NoticeTone::Success.format_toast_text("Copied!"),
            format!("{} Copied!", crate::glyphs::check_mark())
        );
        assert_eq!(
            NoticeTone::Warning.format_toast_text("No plan written yet."),
            "! No plan written yet."
        );
        assert_eq!(
            NoticeTone::Error.format_toast_text("Could not save"),
            format!("{} Could not save", crate::glyphs::ballot_x())
        );
        assert_eq!(
            NoticeTone::Error.format_toast_text("\u{2717} Could not save"),
            "\u{2717} Could not save"
        );
        assert_eq!(NoticeTone::Info.format_toast_text("Reconnecting"), "Reconnecting");
    }
}
