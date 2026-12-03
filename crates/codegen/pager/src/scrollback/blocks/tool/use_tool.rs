//! UseToolCallBlock — MCP integration tool dispatch.

use std::path::Path;

use ratatui::style::Modifier;
use ratatui::text::{Line, Span, Text};
use unicode_width::UnicodeWidthStr;

use crate::appearance::AppearanceConfig;
use crate::render::line_utils::truncate_str;
use crate::scrollback::block::BlockContent;
use crate::scrollback::types::{
    AccentStyle, BlockBackground, BlockContext, BlockLine, BlockOutput, DisplayMode,
};
use crate::theme::Theme;

use super::structured::{
    format_inline_arg_summary, format_structured_copy_text, render_structured_error_lines,
    render_structured_input_lines, render_structured_output_lines, split_mcp_display_name,
};

const MAX_INLINE_LINES: usize = 10;
const TRUNCATED_INLINE_LINES: usize = 3;
const MAX_INLINE_ARGS_EXPANDED: usize = 6;
const MAX_INLINE_ARGS_TRUNCATED: usize = 2;

/// Use tool call — dispatching to an MCP integration tool.
#[derive(Debug, Clone)]
pub struct UseToolCallBlock {
    /// The qualified tool name (e.g. `"mcp__atlas__project"` or legacy `"linear__save_issue"`).
    pub tool_name: String,
    /// Input arguments as key-value pairs (extracted from `raw_input` / `tool_input` JSON).
    pub input_args: Vec<(String, String)>,
    /// Output text from the dispatched tool.
    pub output: Option<String>,
    /// Error message if the tool call failed.
    pub error: Option<String>,
    /// When the tool started running.
    pub started_at: Option<std::time::Instant>,
    /// Elapsed time in ms after completion.
    pub elapsed_ms: Option<i64>,
}

impl UseToolCallBlock {
    pub fn new(tool_name: impl Into<String>) -> Self {
        Self {
            tool_name: tool_name.into(),
            input_args: Vec::new(),
            output: None,
            error: None,
            started_at: None,
            elapsed_ms: None,
        }
    }

    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    pub fn is_success(&self) -> bool {
        self.error.is_none()
    }

    pub fn set_error(&mut self, error: Option<String>) {
        if self.elapsed_ms.is_none()
            && let Some(start) = self.started_at
        {
            self.elapsed_ms = Some(start.elapsed().as_millis() as i64);
        }
        self.error = error;
    }

    pub fn finish(&mut self) {
        if self.elapsed_ms.is_some() {
            return;
        }
        if let Some(start) = self.started_at {
            self.elapsed_ms = Some(start.elapsed().as_millis() as i64);
        }
    }

    pub fn elapsed_ms(&self) -> Option<i64> {
        self.elapsed_ms.or_else(|| {
            self.started_at
                .map(|start| start.elapsed().as_millis() as i64)
        })
    }

    pub fn copy_text(&self) -> String {
        let header = format!("tool: {}", self.tool_name);
        format_structured_copy_text(
            &header,
            &self.input_args,
            self.error.as_deref(),
            self.output.as_deref(),
        )
    }

    /// Compact server badge for Dashboard peek cards (e.g. `"MCP · Atlas"`).
    pub fn peek_label(&self) -> String {
        match self.split_name() {
            (server, _) if !server.is_empty() => format!("MCP · {server}"),
            _ => "MCP".to_owned(),
        }
    }

    /// Split `tool_name` into `(ServerLabel, tool_identifier)` for qualified
    /// MCP names (`mcp__<server>__<tool>` or legacy `<server>__<tool>`), or
    /// `("", tool_name)` when unqualified.
    pub(crate) fn split_name(&self) -> (String, String) {
        match split_mcp_display_name(&self.tool_name) {
            Some((server, action)) => (server, action),
            None => (String::new(), self.tool_name.clone()),
        }
    }

    /// Render the header line: `Server · tool` (plus optional inline arg summary
    /// when `include_summary` is true in collapsed view).
    fn header_line(
        &self,
        theme: &Theme,
        muted: bool,
        max_width: Option<usize>,
        cwd: Option<&Path>,
        include_summary: bool,
    ) -> Line<'static> {
        let text_style = if muted {
            theme.muted()
        } else {
            theme.primary()
        };
        let bold_style = text_style.add_modifier(Modifier::BOLD);
        let action_style = if muted {
            theme.muted()
        } else {
            theme.fg(theme.command)
        };
        let sep_style = theme.muted();

        let (server, action) = self.split_name();

        let mut spans: Vec<Span<'static>> = if server.is_empty() {
            let display = match max_width {
                Some(w) => truncate_str(&action, w),
                None => action,
            };
            vec![Span::styled(display, bold_style)]
        } else {
            let sep = " · ";
            let prefix_w = server.width() + sep.width();
            let display_action = match max_width {
                Some(w) => truncate_str(&action, w.saturating_sub(prefix_w).max(4)),
                None => action,
            };
            vec![
                Span::styled(server, bold_style),
                Span::styled(sep, sep_style),
                Span::styled(display_action, action_style),
            ]
        };

        if include_summary && !self.input_args.is_empty() {
            let used_w: usize = spans.iter().map(|s| s.content.width()).sum();
            let remaining = max_width.map_or(60, |w| w.saturating_sub(used_w + 2));
            if remaining >= 6 {
                let summary = format_inline_arg_summary(&self.input_args, cwd, remaining);
                if !summary.is_empty() {
                    spans.push(Span::styled(format!("  {summary}"), theme.muted()));
                }
            }
        }

        if include_summary
            && let Some(ref err) = self.error
            && let Some(first_err) = err.lines().find(|l| !l.trim().is_empty())
        {
            let used_w: usize = spans.iter().map(|s| s.content.width()).sum();
            let remaining = max_width.map_or(40, |w| w.saturating_sub(used_w + 3));
            if remaining >= 8 {
                let compact_err = truncate_str(first_err.trim(), remaining);
                spans.push(Span::styled(" · ", theme.muted()));
                spans.push(Span::styled(compact_err, theme.fg(theme.accent_error)));
            }
        }

        Line::from(spans)
    }
}

impl BlockContent for UseToolCallBlock {
    fn output(&self, ctx: &BlockContext) -> BlockOutput {
        let theme = Theme::current();
        let muted_collapsed =
            ctx.mute_when_collapsed(ctx.appearance.scrollback.blocks.tool.muted_collapsed);
        let cwd = ctx.cwd.as_deref();
        let content_width = ctx.content_width();

        match ctx.mode {
            DisplayMode::Collapsed => BlockOutput {
                lines: vec![
                    self.header_line(&theme, muted_collapsed, Some(content_width), cwd, true)
                        .into(),
                ],
            },
            DisplayMode::Truncated | DisplayMode::Expanded => {
                let header = self.header_line(&theme, false, None, cwd, false);
                let wrapped = crate::render::wrapping::wrap_header_flush(
                    header,
                    ctx.width as usize,
                    ctx.bullet_indent(),
                );
                let mut lines: Vec<BlockLine> = wrapped.into_iter().map(BlockLine::from).collect();

                let max_args = if ctx.mode == DisplayMode::Truncated {
                    MAX_INLINE_ARGS_TRUNCATED
                } else {
                    MAX_INLINE_ARGS_EXPANDED
                };
                lines.extend(render_structured_input_lines(
                    &self.input_args,
                    cwd,
                    max_args,
                    content_width,
                    &theme,
                ));

                let max_inline = if ctx.mode == DisplayMode::Truncated {
                    TRUNCATED_INLINE_LINES
                } else {
                    MAX_INLINE_LINES
                };
                if let Some(ref output) = self.output {
                    lines.extend(render_structured_output_lines(
                        output,
                        cwd,
                        max_inline,
                        content_width,
                        &theme,
                    ));
                }

                if let Some(ref err) = self.error {
                    lines.extend(render_structured_error_lines(
                        err,
                        max_inline,
                        content_width,
                        &theme,
                    ));
                }

                BlockOutput { lines }
            }
        }
    }

    fn accent(&self, ctx: &BlockContext) -> Option<AccentStyle> {
        if ctx.mode == DisplayMode::Collapsed {
            return None;
        }
        let theme = Theme::current();
        if self.error.is_some() {
            Some(AccentStyle::static_color(theme.accent_error))
        } else if ctx.is_running {
            Some(AccentStyle::animated(theme.accent_running))
        } else {
            Some(AccentStyle::static_color(theme.accent_tool))
        }
    }

    fn bullet(&self, ctx: &BlockContext) -> Option<AccentStyle> {
        if self.error.is_some() {
            let theme = Theme::current();
            Some(AccentStyle::static_color(theme.accent_error))
        } else if ctx.mode == DisplayMode::Collapsed {
            None
        } else {
            self.accent(ctx)
        }
    }

    fn has_vpad_for(&self, _appearance: &AppearanceConfig) -> bool {
        false
    }

    fn background(&self, _ctx: &BlockContext) -> BlockBackground {
        BlockBackground::None
    }

    fn has_raw_mode(&self) -> bool {
        false
    }

    fn is_foldable(&self) -> bool {
        !self.input_args.is_empty() || self.output.is_some() || self.error.is_some()
    }

    fn default_display_mode(&self) -> DisplayMode {
        DisplayMode::Collapsed
    }

    fn next_fold_mode(&self, current: DisplayMode, _is_running: bool) -> DisplayMode {
        match current {
            DisplayMode::Collapsed => DisplayMode::Expanded,
            _ => DisplayMode::Collapsed,
        }
    }

    fn preamble(&self, ctx: &BlockContext) -> Option<Text<'static>> {
        let theme = Theme::current();
        let mut line = self.header_line(&theme, false, None, ctx.cwd.as_deref(), false);
        if !self.tool_name.is_empty() {
            line.spans
                .push(Span::styled(format!("  ({})", self.tool_name), theme.muted()));
        }
        Some(Text::from(vec![line]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrollback::types::BlockContext;
    use std::path::PathBuf;

    fn ctx(mode: DisplayMode) -> BlockContext {
        BlockContext {
            width: 80,
            mode,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: Default::default(),
            is_selected: false,
            cwd: None,
        }
    }

    fn rendered_text(block: &UseToolCallBlock, mode: DisplayMode) -> String {
        rendered_text_with_cwd(block, mode, None)
    }

    fn rendered_text_with_cwd(
        block: &UseToolCallBlock,
        mode: DisplayMode,
        cwd: Option<PathBuf>,
    ) -> String {
        let mut c = ctx(mode);
        c.cwd = cwd;
        block
            .output(&c)
            .lines
            .iter()
            .map(|l| {
                l.content
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn truncated_caps_inline_output_tighter_than_expanded() {
        let mut block = UseToolCallBlock::new("linear__list_issues");
        let content: Vec<String> = (1..=12).map(|i| format!("l{i:02} row")).collect();
        block.output = Some(content.join("\n"));

        let truncated = rendered_text(&block, DisplayMode::Truncated);
        assert!(truncated.contains("l03"), "truncated:\n{truncated}");
        assert!(!truncated.contains("l04"), "truncated:\n{truncated}");
        assert!(
            truncated.contains("(9 more lines"),
            "truncated:\n{truncated}"
        );

        let expanded = rendered_text(&block, DisplayMode::Expanded);
        assert!(expanded.contains("l10"), "expanded:\n{expanded}");
        assert!(!expanded.contains("l11"), "expanded:\n{expanded}");
        assert!(expanded.contains("(2 more lines"), "expanded:\n{expanded}");
    }

    #[test]
    fn direct_v3_mcp_atlas_renders_clean_collapsed_and_shallow_json_expanded() {
        let mut block = UseToolCallBlock::new("mcp__atlas__project");
        block.input_args = vec![
            ("action".into(), "open".into()),
            ("path".into(), "/work/linux".into()),
        ];
        block.output = Some(
            r#"{
  "ok": true,
  "active_project": "/work/linux",
  "db_path": "/work/linux/.atlas/atlas.db",
  "error": null,
  "note": "Opened persistent project/.atlas/atlas.db"
}"#
            .into(),
        );

        let collapsed = rendered_text_with_cwd(
            &block,
            DisplayMode::Collapsed,
            Some(PathBuf::from("/work/linux")),
        );
        assert_eq!(collapsed, "Atlas · project  action=open, path=.");
        assert_eq!(block.peek_label(), "MCP · Atlas");

        let expanded = rendered_text_with_cwd(
            &block,
            DisplayMode::Expanded,
            Some(PathBuf::from("/work/linux")),
        );
        assert!(expanded.starts_with("Atlas · project\n  action: open\n  path: ."), "{expanded}");
        assert!(expanded.contains("  ok: true"), "{expanded}");
        assert!(expanded.contains("  db_path: .atlas/atlas.db"), "{expanded}");
        assert!(!expanded.contains("error:"), "{expanded}");
        assert!(!expanded.contains('{'), "{expanded}");
    }
}
