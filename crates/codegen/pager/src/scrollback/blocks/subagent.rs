//! SubagentBlock — scrollback entries for subagent lifecycle.
//!
//! Similar to BgTaskBlock: always collapsed, animated bullet while running,
//! colored bullet when done. Enter / Ctrl-F opens the subagent view.
//!
//! Started and terminal facts are always separate immutable rows. This is
//! required by minimal mode, whose committed native scrollback cannot mutate
//! an earlier row, and also gives retained mode the same replay semantics.

use std::time::Duration;

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::app::subagent::format_subagent_meta;
use crate::appearance::AppearanceConfig;
use crate::render::color::blend_color;
use crate::render::line_utils::truncate_str;
use crate::scrollback::block::BlockContent;
use crate::scrollback::types::{AccentStyle, BlockContext, BlockOutput, DisplayMode};
use crate::theme::Theme;
use crate::util::format_duration;

/// What kind of subagent lifecycle event this block represents.
#[derive(Debug, Clone)]
pub enum SubagentBlockKind {
    /// Subagent is running (or was running — `finish_running` stops animation).
    Started,
    /// Subagent completed successfully.
    Completed { elapsed: Duration },
    /// Subagent failed.
    Failed {
        elapsed: Duration,
        error: Option<String>,
    },
    /// Subagent was cancelled.
    Cancelled { elapsed: Duration },
}

/// Child conversation scrollback lifecycle block.
///
/// Always collapsed, not foldable, groupable, selectable.
/// Enter / Ctrl-F opens the child conversation view.
#[derive(Debug, Clone)]
pub struct SubagentBlock {
    /// Stable durable lifecycle identity used across live delivery, replay,
    /// and Minimal's committed frontier.
    pub event_id: Option<String>,
    /// Human-readable description of the task.
    pub description: String,
    /// Child conversation ID (for opening the conversation view).
    pub child_session_id: String,
    /// Child agent profile (e.g. "general-purpose", "explore").
    pub subagent_type: String,
    /// Effective model ID used by the child conversation, if available.
    pub model: Option<String>,
    /// Lifecycle kind.
    pub kind: SubagentBlockKind,
}

impl SubagentBlock {
    /// Create a "Conversation started" block.
    pub fn started(
        description: impl Into<String>,
        child_session_id: impl Into<String>,
        subagent_type: impl Into<String>,
        model: Option<String>,
    ) -> Self {
        Self {
            event_id: None,
            description: description.into(),
            child_session_id: child_session_id.into(),
            subagent_type: subagent_type.into(),
            model,
            kind: SubagentBlockKind::Started,
        }
    }

    /// Create a "Conversation finished" block.
    pub fn completed(
        description: impl Into<String>,
        child_session_id: impl Into<String>,
        elapsed: Duration,
    ) -> Self {
        Self {
            event_id: None,
            description: description.into(),
            child_session_id: child_session_id.into(),
            subagent_type: String::new(),
            model: None,
            kind: SubagentBlockKind::Completed { elapsed },
        }
    }

    /// Create a "Conversation failed" block.
    pub fn failed(
        description: impl Into<String>,
        child_session_id: impl Into<String>,
        elapsed: Duration,
        error: Option<String>,
    ) -> Self {
        Self {
            event_id: None,
            description: description.into(),
            child_session_id: child_session_id.into(),
            subagent_type: String::new(),
            model: None,
            kind: SubagentBlockKind::Failed { elapsed, error },
        }
    }

    /// Create a "Conversation cancelled" block.
    pub fn cancelled(
        description: impl Into<String>,
        child_session_id: impl Into<String>,
        elapsed: Duration,
    ) -> Self {
        Self {
            event_id: None,
            description: description.into(),
            child_session_id: child_session_id.into(),
            subagent_type: String::new(),
            model: None,
            kind: SubagentBlockKind::Cancelled { elapsed },
        }
    }

    pub fn with_identity(
        mut self,
        subagent_type: impl Into<String>,
        model: Option<String>,
    ) -> Self {
        self.subagent_type = subagent_type.into();
        self.model = model;
        self
    }

    pub fn with_event_id(mut self, event_id: Option<String>) -> Self {
        self.event_id = event_id;
        self
    }

    pub fn is_running(&self) -> bool {
        matches!(self.kind, SubagentBlockKind::Started)
    }
}

/// Truncate description and wrap in quotes for display.
fn quoted_desc(desc: &str, max_width: usize) -> String {
    // Reserve 2 chars for quotes
    if max_width <= 2 {
        return "\u{201C}\u{2026}\u{201D}".to_string(); // "…"
    }
    let inner = truncate_str(desc, max_width - 2);
    format!("\u{201C}{inner}\u{201D}")
}

impl BlockContent for SubagentBlock {
    fn output(&self, ctx: &BlockContext) -> BlockOutput {
        let theme = Theme::current();
        // When selected, lift only the bold "Subagent" label to
        // `text_primary` so it reads as undimmed (mirrors `read.rs` /
        // `search.rs`, which bump only the label and leave the rest at
        // `muted`). The detail text (verb + description + meta) stays
        // muted in every state.
        let bold = if ctx.is_selected {
            theme.primary().add_modifier(Modifier::BOLD)
        } else {
            theme.muted().add_modifier(Modifier::BOLD)
        };
        let muted = theme.muted();
        let w = ctx.width as usize;

        let agent_prefix = |ty: &str| -> String {
            let trimmed = ty.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("subagent")
                || trimmed.eq_ignore_ascii_case("conversation")
            {
                String::new()
            } else {
                format!("{trimmed} ")
            }
        };
        // "Conversation " = 13 chars
        const LABEL: &str = "Conversation ";
        let label_w = LABEL.width();

        let line = match &self.kind {
            SubagentBlockKind::Started => {
                let verb = format!("{}started: ", agent_prefix(&self.subagent_type));
                let meta = format_subagent_meta(self.model.as_deref());
                let overhead = label_w + verb.width() + meta.width();
                let desc = quoted_desc(&self.description, w.saturating_sub(overhead));
                let mut spans = vec![
                    Span::styled(LABEL, bold),
                    Span::styled(verb, muted),
                    Span::styled(desc, muted),
                ];
                spans.push(Span::styled(meta, muted));
                Line::from(spans)
            }
            SubagentBlockKind::Completed { elapsed } => {
                let time_str = format_duration(*elapsed);
                let prefix = format!(
                    "{}finished · {time_str} · ",
                    agent_prefix(&self.subagent_type)
                );
                let overhead = label_w + prefix.width();
                let desc = quoted_desc(&self.description, w.saturating_sub(overhead));
                Line::from(vec![
                    Span::styled(LABEL, bold),
                    Span::styled(prefix, muted),
                    Span::styled(desc, muted),
                ])
            }
            SubagentBlockKind::Failed { elapsed, error: _ } => {
                let time_str = format_duration(*elapsed);
                let prefix = format!(
                    "{}failed · {time_str} · ",
                    agent_prefix(&self.subagent_type)
                );
                let overhead = label_w + prefix.width();
                let desc = quoted_desc(&self.description, w.saturating_sub(overhead));
                Line::from(vec![
                    Span::styled(LABEL, bold),
                    Span::styled(prefix, muted),
                    Span::styled(desc, muted),
                ])
            }
            SubagentBlockKind::Cancelled { elapsed } => {
                let time_str = format_duration(*elapsed);
                let prefix = format!(
                    "{}cancelled · {time_str} · ",
                    agent_prefix(&self.subagent_type)
                );
                let overhead = label_w + prefix.width();
                let desc = quoted_desc(&self.description, w.saturating_sub(overhead));
                Line::from(vec![
                    Span::styled(LABEL, bold),
                    Span::styled(prefix, muted),
                    Span::styled(desc, muted),
                ])
            }
        };

        BlockOutput {
            lines: vec![line.into()],
        }
    }

    fn accent(&self, ctx: &BlockContext) -> Option<AccentStyle> {
        let theme = Theme::current();
        match &self.kind {
            SubagentBlockKind::Started if ctx.is_running => {
                Some(AccentStyle::static_color(theme.accent_running))
            }
            _ => None,
        }
    }

    fn bullet(&self, ctx: &BlockContext) -> Option<AccentStyle> {
        let theme = Theme::current();
        match &self.kind {
            SubagentBlockKind::Started => {
                if ctx.is_running {
                    let dim = ctx.appearance.scrollback.display.dim_accent;
                    let dimmed = blend_color(theme.bg_base, theme.accent_running, dim)
                        .unwrap_or(theme.accent_running);
                    Some(AccentStyle::animated(dimmed))
                } else {
                    // Finished — gray bullet (same as bg task "started" after completion)
                    None
                }
            }
            SubagentBlockKind::Completed { .. } => {
                Some(AccentStyle::static_color(theme.accent_success))
            }
            SubagentBlockKind::Failed { .. } | SubagentBlockKind::Cancelled { .. } => {
                Some(AccentStyle::static_color(theme.accent_error))
            }
        }
    }

    fn has_vpad_for(&self, _appearance: &AppearanceConfig) -> bool {
        false
    }

    fn has_raw_mode(&self) -> bool {
        false
    }

    fn is_foldable(&self) -> bool {
        false
    }

    fn default_display_mode(&self) -> DisplayMode {
        DisplayMode::Collapsed
    }

    fn is_selectable(&self) -> bool {
        true
    }

    fn has_bullet(&self, _ctx: &BlockContext) -> bool {
        true
    }

    fn is_groupable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_line(block: &SubagentBlock) -> String {
        let out = block.output(&BlockContext {
            width: 120,
            mode: DisplayMode::Collapsed,
            is_running: block.is_running(),
            raw: false,
            max_lines: None,
            appearance: Default::default(),
            is_selected: false,
            cwd: None,
        });
        out.lines[0]
            .content
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect()
    }

    #[test]
    fn conversation_lifecycle_rows_use_solaris_terminology_without_v2_delivery_prose() {
        let started = SubagentBlock::started(
            "Inspect quota parser",
            "conv_1",
            "explore",
            Some("deepseek-chat".into()),
        );
        let started_txt = render_line(&started);
        assert!(started_txt.starts_with("Conversation explore started:"), "{started_txt}");
        assert!(started_txt.contains("Inspect quota parser"), "{started_txt}");
        assert!(started_txt.contains("(deepseek-chat)"), "{started_txt}");

        let completed = SubagentBlock::completed(
            "Inspect quota parser",
            "conv_1",
            Duration::from_secs(12),
        )
        .with_identity("explore", None);
        let completed_txt = render_line(&completed);
        assert!(completed_txt.starts_with("Conversation explore finished · 12s · "), "{completed_txt}");
        assert!(!completed_txt.contains("result delivered"), "{completed_txt}");
        assert!(!completed_txt.contains("Subagent"), "{completed_txt}");

        let failed = SubagentBlock::failed(
            "Inspect quota parser",
            "conv_1",
            Duration::from_secs(4),
            Some("boom".into()),
        )
        .with_identity("explore", None);
        let failed_txt = render_line(&failed);
        assert!(failed_txt.starts_with("Conversation explore failed · 4.0s · "), "{failed_txt}");
        assert!(!failed_txt.contains("error delivered"), "{failed_txt}");

        let cancelled = SubagentBlock::cancelled(
            "Inspect quota parser",
            "conv_1",
            Duration::from_secs(2),
        )
        .with_identity("explore", None);
        let cancelled_txt = render_line(&cancelled);
        assert!(cancelled_txt.starts_with("Conversation explore cancelled · 2.0s · "), "{cancelled_txt}");
        assert!(!cancelled_txt.contains("no result delivered"), "{cancelled_txt}");
    }
}
