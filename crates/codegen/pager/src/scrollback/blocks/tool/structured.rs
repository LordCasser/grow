//! Shared structured formatting helpers for MCP (`UseToolCallBlock`) and
//! built-in / system-control (`OtherToolCallBlock`) tool presentations.

use std::path::Path;

use grow_runtime::permission::MCP_TOOL_NAME_DELIMITER;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::render::line_utils::truncate_str;
use crate::render::wrapping::word_wrap_lines;
use crate::scrollback::types::BlockLine;
use crate::theme::Theme;

/// High-signal parameter keys prioritized when building a 1-line collapsed
/// argument summary.
const PRIMARY_SUMMARY_KEYS: &[&str] = &[
    "action",
    "operation",
    "op",
    "mode",
    "query",
    "symbol",
    "name",
    "path",
    "file_path",
    "file",
    "target",
    "url",
    "id",
    "command",
    "description",
    "kind",
];

const MAX_SUMMARY_PAIRS: usize = 3;
const MAX_SUMMARY_VAL_COLS: usize = 32;
const MAX_SHALLOW_OBJECT_KEYS: usize = 12;
const MAX_SHALLOW_ARRAY_ITEMS: usize = 4;

/// Titleize an MCP server identifier segment (splitting on `_` and `-`).
///
/// Examples:
/// - `"atlas"` -> `"Atlas"`
/// - `"context7"` -> `"Context7"`
/// - `"chrome-devtools"` -> `"Chrome Devtools"`
pub(crate) fn format_mcp_server_label(server: &str) -> String {
    server
        .split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a qualified MCP tool name (`mcp__<server>__<tool>` or legacy
/// `<server>__<tool>`) into `(ServerLabel, tool_name)`.
///
/// Preserves the tool identifier verbatim (e.g. `project`, `query-docs`,
/// `save_issue`) so developers see the exact callable MCP tool name.
pub(crate) fn split_mcp_display_name(tool_name: &str) -> Option<(String, String)> {
    if let Some((server, tool)) = mcp::split_qualified_mcp_tool_name(tool_name) {
        let server_label = format_mcp_server_label(server);
        if !server_label.is_empty() && !tool.is_empty() {
            return Some((server_label, tool.to_owned()));
        }
    }
    if let Some((server, tool)) = tool_name.split_once(MCP_TOOL_NAME_DELIMITER)
        && !server.is_empty()
        && !tool.is_empty()
        && server != "mcp"
    {
        let server_label = format_mcp_server_label(server);
        if !server_label.is_empty() {
            return Some((server_label, tool.to_owned()));
        }
    }
    None
}

/// Format a qualified MCP tool name as `"Server · tool"`, returning `None` for
/// non-MCP names.
pub(crate) fn format_mcp_display_label(tool_name: &str) -> Option<String> {
    let (server, tool) = split_mcp_display_name(tool_name)?;
    Some(format!("{server} · {tool}"))
}

/// Extract top-level JSON object arguments into displayable `(key, value)` pairs.
///
/// Skips internal `"variant"` tags, caller-specified `skip_keys`, JSON `null`,
/// and empty strings so collapsed previews and expanded parameter panels stay
/// concise and high-signal.
pub(crate) fn extract_structured_args(
    raw_input: Option<&Value>,
    skip_keys: &[&str],
) -> Vec<(String, String)> {
    let Some(obj) = raw_input.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        if k == "variant" || skip_keys.contains(&k.as_str()) {
            continue;
        }
        if v.is_null() {
            continue;
        }
        let display = match v {
            Value::String(s) => {
                if s.is_empty() {
                    continue;
                }
                s.clone()
            }
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Array(items) => {
                if items.is_empty() {
                    continue;
                }
                if let Some(joined) = format_short_scalar_array(items) {
                    joined
                } else {
                    serde_json::to_string(v).unwrap_or_default()
                }
            }
            Value::Object(_) => serde_json::to_string(v).unwrap_or_default(),
            Value::Null => continue,
        };
        out.push((k.clone(), display));
    }
    out
}

/// Shorten an absolute POSIX filesystem path relative to `cwd` or `$HOME`.
pub(crate) fn shorten_display_path(value: &str, cwd: Option<&Path>) -> String {
    if !value.starts_with('/') || value.contains('\n') || value.contains("://") {
        return value.to_owned();
    }
    if let Some(cwd) = cwd {
        let cwd_lossy = cwd.to_string_lossy();
        let cwd_trimmed = cwd_lossy.trim_end_matches('/');
        if !cwd_trimmed.is_empty() {
            if value == cwd_trimmed {
                return ".".to_owned();
            }
            if let Some(rest) = value.strip_prefix(cwd_trimmed).and_then(|s| s.strip_prefix('/')) {
                return if rest.is_empty() {
                    ".".to_owned()
                } else {
                    rest.to_owned()
                };
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let home_lossy = home.to_string_lossy();
        let home_trimmed = home_lossy.trim_end_matches('/');
        if !home_trimmed.is_empty() {
            if value == home_trimmed {
                return "~".to_owned();
            }
            if let Some(rest) = value
                .strip_prefix(home_trimmed)
                .and_then(|s| s.strip_prefix('/'))
            {
                return format!("~/{rest}");
            }
        }
    }
    value.to_owned()
}

/// Format a compact 1-line parameter preview for collapsed tool headers,
/// e.g. `action=open, path=~/workspace/testzone/linux`.
pub(crate) fn format_inline_arg_summary(
    args: &[(String, String)],
    cwd: Option<&Path>,
    max_width: usize,
) -> String {
    if args.is_empty() || max_width < 4 {
        return String::new();
    }

    let mut ordered_indices: Vec<usize> = Vec::with_capacity(args.len());
    for &preferred in PRIMARY_SUMMARY_KEYS {
        for (idx, (k, _)) in args.iter().enumerate() {
            if k == preferred && !ordered_indices.contains(&idx) {
                ordered_indices.push(idx);
            }
        }
    }
    for idx in 0..args.len() {
        if !ordered_indices.contains(&idx) {
            ordered_indices.push(idx);
        }
    }

    let mut parts: Vec<String> = Vec::new();
    let mut used_width: usize = 0;

    for idx in ordered_indices {
        if parts.len() >= MAX_SUMMARY_PAIRS {
            break;
        }
        let (k, raw_v) = &args[idx];
        let trimmed = raw_v.trim();
        if trimmed.is_empty() {
            continue;
        }
        let shortened = shorten_display_path(trimmed, cwd);
        let single_line = collapse_single_line(&shortened);
        if single_line.is_empty() {
            continue;
        }
        let value_budget = MAX_SUMMARY_VAL_COLS.min(max_width.saturating_sub(k.width() + 1).max(6));
        let compact_val = truncate_str(&single_line, value_budget);
        let pair = format!("{k}={compact_val}");
        let sep_w = if parts.is_empty() { 0 } else { 2 };
        if !parts.is_empty() && used_width + sep_w + pair.width() > max_width {
            break;
        }
        used_width += sep_w + pair.width();
        parts.push(pair);
    }

    let joined = parts.join(", ");
    truncate_str(&joined, max_width)
}

/// Render bounded structured input parameter rows for inline expanded views.
pub(crate) fn render_structured_input_lines(
    args: &[(String, String)],
    cwd: Option<&Path>,
    max_args: usize,
    max_width: usize,
    theme: &Theme,
) -> Vec<BlockLine> {
    if args.is_empty() || max_args == 0 {
        return Vec::new();
    }
    let width = max_width.max(20);
    let mut lines = Vec::new();

    for (k, raw_v) in args.iter().take(max_args) {
        let key_prefix = format!("  {k}: ");
        let key_w = key_prefix.width();
        let val_budget = width.saturating_sub(key_w).max(12);
        let display = format_inline_param_value(raw_v, cwd, val_budget);
        lines.push(BlockLine::styled(Line::from(vec![
            Span::styled(key_prefix, theme.muted()),
            Span::styled(display, theme.primary()),
        ])));
    }

    if args.len() > max_args {
        let remaining = args.len() - max_args;
        let noun = if remaining == 1 { "param" } else { "params" };
        lines.push(BlockLine::styled(Line::from(Span::styled(
            format!("  ... ({remaining} more {noun}, press Enter to view)"),
            theme.dim(),
        ))));
    }

    lines
}

/// Render tool output inside a `bg_dark` panel:
/// - Shallow JSON objects (1..=12 non-null scalar / short-array entries) are
///   rendered as clean `key: value` lines (skipping `null` noise and shortening
///   absolute paths).
/// - Nested JSON, arrays, and plain text are rendered line-by-line (pretty-printing
///   minified JSON first) capped at `max_lines` with a `press Enter to view` hint.
pub(crate) fn render_structured_output_lines(
    output: &str,
    cwd: Option<&Path>,
    max_lines: usize,
    max_width: usize,
    theme: &Theme,
) -> Vec<BlockLine> {
    let trimmed = output.trim();
    if trimmed.is_empty() || max_lines == 0 {
        return Vec::new();
    }

    if let Some(shallow_rows) = try_parse_shallow_json_object(trimmed) {
        return render_shallow_object_panel(&shallow_rows, cwd, max_lines, max_width, theme);
    }

    let formatted = maybe_pretty_minified_json(output);
    let content_lines: Vec<&str> = formatted.lines().collect();
    let indent = "  ";
    let mut lines = Vec::new();

    for (i, line) in content_lines.iter().enumerate() {
        if i >= max_lines {
            let remaining = content_lines.len() - max_lines;
            lines.push(
                BlockLine::from(Line::from(Span::styled(
                    format!("{indent}... ({remaining} more lines, press Enter to view)"),
                    theme.dim(),
                )))
                .with_panel_background(theme.bg_dark),
            );
            break;
        }
        lines.push(
            BlockLine::from(Line::from(Span::styled(
                format!("{indent}{line}"),
                theme.primary(),
            )))
            .with_panel_background(theme.bg_dark),
        );
    }

    lines
}

/// Render error lines cleanly wrapped to `max_width` and bounded by `max_lines`.
pub(crate) fn render_structured_error_lines(
    error: &str,
    max_lines: usize,
    max_width: usize,
    theme: &Theme,
) -> Vec<BlockLine> {
    let err_style = theme.fg(theme.accent_error);
    let wrap_width = max_width.saturating_sub(2).max(20);
    let wrapped = word_wrap_lines(
        error
            .lines()
            .map(|l| Line::from(Span::styled(l.to_owned(), err_style))),
        wrap_width,
    );
    let mut lines = Vec::new();
    for (i, line) in wrapped.iter().enumerate() {
        if i >= max_lines {
            let remaining = wrapped.len() - max_lines;
            lines.push(BlockLine::styled(Line::from(Span::styled(
                format!("  ... ({remaining} more lines, press Enter to view)"),
                theme.dim(),
            ))));
            break;
        }
        let mut spans = vec![Span::raw("  ")];
        spans.extend(line.spans.clone());
        lines.push(BlockLine::styled(Line::from(spans)));
    }
    lines
}

/// Build full untruncated `BlockViewerPane` lines for a structured tool call
/// (MCP `UseTool` or built-in/system `Other` / `Skill`).
pub(crate) fn build_structured_viewer_lines(
    input_args: &[(String, String)],
    error: Option<&str>,
    output: Option<&str>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let section_style = Style::default()
        .fg(theme.text_secondary)
        .add_modifier(Modifier::BOLD);
    let label_style = Style::default().fg(theme.text_secondary);
    let value_style = Style::default().fg(theme.text_primary);
    let error_style = Style::default().fg(theme.accent_error);

    let mut lines: Vec<Line<'static>> = Vec::new();

    if !input_args.is_empty() {
        lines.push(Line::from(Span::styled("Input", section_style)));
        for (k, v) in input_args {
            let mut val_lines = v.lines();
            let first = val_lines.next().unwrap_or_default();
            if let Some(second) = val_lines.next() {
                lines.push(Line::from(Span::styled(format!("  {k}:"), label_style)));
                lines.push(Line::from(Span::styled(format!("    {first}"), value_style)));
                lines.push(Line::from(Span::styled(
                    format!("    {second}"),
                    value_style,
                )));
                for rest in val_lines {
                    lines.push(Line::from(Span::styled(format!("    {rest}"), value_style)));
                }
            } else {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {k}: "), label_style),
                    Span::styled(first.to_owned(), value_style),
                ]));
            }
        }
    }

    if let Some(err) = error.filter(|e| !e.is_empty()) {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled("Error", error_style.add_modifier(Modifier::BOLD))));
        for line in err.lines() {
            lines.push(Line::from(Span::styled(format!("  {line}"), error_style)));
        }
    }

    if let Some(out) = output.filter(|o| !o.is_empty()) {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled("Output", section_style)));
        let formatted = maybe_pretty_minified_json(out);
        for line in formatted.lines() {
            lines.push(Line::from(Span::styled(format!("  {line}"), value_style)));
        }
    }

    lines
}

/// Format plain copy text including structured parameters, error, and output.
pub(crate) fn format_structured_copy_text(
    header: &str,
    input_args: &[(String, String)],
    error: Option<&str>,
    output: Option<&str>,
) -> String {
    let mut out = format!("{header}\n");
    for (k, v) in input_args {
        out.push_str(&format!("{k}: {v}\n"));
    }
    if let Some(err) = error.filter(|e| !e.is_empty()) {
        out.push_str(&format!("\nerror:\n{err}\n"));
    }
    if let Some(text) = output.filter(|o| !o.is_empty()) {
        out.push('\n');
        out.push_str(text);
    } else if error.is_none() {
        out.push_str("\n(no output)");
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShallowValue {
    Bool(bool),
    Text(String),
}

fn try_parse_shallow_json_object(trimmed: &str) -> Option<Vec<(String, ShallowValue)>> {
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let Value::Object(map) = serde_json::from_str::<Value>(trimmed).ok()? else {
        return None;
    };
    let mut rows = Vec::new();
    for (k, v) in map {
        match v {
            Value::Null => continue,
            Value::Bool(b) => rows.push((k, ShallowValue::Bool(b))),
            Value::Number(n) => rows.push((k, ShallowValue::Text(n.to_string()))),
            Value::String(s) => {
                if s.is_empty() {
                    continue;
                }
                if s.lines().count() > 2 {
                    return None;
                }
                rows.push((k, ShallowValue::Text(s)));
            }
            Value::Array(items) => {
                if items.is_empty() {
                    rows.push((k, ShallowValue::Text("[]".to_owned())));
                } else if let Some(joined) = format_short_scalar_array(&items) {
                    rows.push((k, ShallowValue::Text(joined)));
                } else {
                    return None;
                }
            }
            Value::Object(_) => return None,
        }
        if rows.len() > MAX_SHALLOW_OBJECT_KEYS {
            return None;
        }
    }
    if rows.is_empty() {
        None
    } else {
        Some(rows)
    }
}

fn render_shallow_object_panel(
    rows: &[(String, ShallowValue)],
    cwd: Option<&Path>,
    max_lines: usize,
    max_width: usize,
    theme: &Theme,
) -> Vec<BlockLine> {
    let width = max_width.max(24);
    let mut lines = Vec::new();
    for (i, (k, val)) in rows.iter().enumerate() {
        if i >= max_lines {
            let remaining = rows.len() - max_lines;
            lines.push(
                BlockLine::from(Line::from(Span::styled(
                    format!("  ... ({remaining} more lines, press Enter to view)"),
                    theme.dim(),
                )))
                .with_panel_background(theme.bg_dark),
            );
            break;
        }
        let key_prefix = format!("  {k}: ");
        let budget = width.saturating_sub(key_prefix.width()).max(12);
        let (display, style) = match val {
            ShallowValue::Bool(true) if k == "ok" || k == "success" => {
                ("true".to_owned(), theme.fg(theme.accent_success))
            }
            ShallowValue::Bool(false) if k == "ok" || k == "success" => {
                ("false".to_owned(), theme.fg(theme.accent_error))
            }
            ShallowValue::Bool(b) => (b.to_string(), theme.primary()),
            ShallowValue::Text(s) => {
                let shortened = shorten_display_path(s.trim(), cwd);
                let one_line = collapse_single_line(&shortened);
                (truncate_str(&one_line, budget), theme.primary())
            }
        };
        lines.push(
            BlockLine::from(Line::from(vec![
                Span::styled(key_prefix, theme.muted()),
                Span::styled(display, style),
            ]))
            .with_panel_background(theme.bg_dark),
        );
    }
    lines
}

fn format_short_scalar_array(items: &[Value]) -> Option<String> {
    if items.len() > MAX_SHALLOW_ARRAY_ITEMS {
        return None;
    }
    let mut rendered = Vec::with_capacity(items.len());
    let mut total_len = 0usize;
    for item in items {
        let part = match item {
            Value::String(s) if !s.contains('\n') && s.len() <= 40 => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        total_len += part.len();
        if total_len > 100 {
            return None;
        }
        rendered.push(part);
    }
    Some(rendered.join(", "))
}

fn format_inline_param_value(raw: &str, cwd: Option<&Path>, budget: usize) -> String {
    let line_count = raw.lines().count();
    if line_count > 1 {
        let first = raw.lines().next().unwrap_or_default().trim();
        let suffix = format!(" (+{} lines)", line_count - 1);
        let head_budget = budget.saturating_sub(suffix.width()).max(8);
        return format!("{}{suffix}", truncate_str(first, head_budget));
    }
    let shortened = shorten_display_path(raw.trim(), cwd);
    truncate_str(&shortened, budget)
}

fn collapse_single_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

fn maybe_pretty_minified_json(text: &str) -> String {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && !trimmed.contains('\n')
        && let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&v)
    {
        return pretty;
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_mcp_display_name_handles_v3_and_legacy_forms() {
        assert_eq!(
            split_mcp_display_name("mcp__atlas__project"),
            Some(("Atlas".to_owned(), "project".to_owned()))
        );
        assert_eq!(
            split_mcp_display_name("mcp__chrome-devtools__take_snapshot"),
            Some(("Chrome Devtools".to_owned(), "take_snapshot".to_owned()))
        );
        assert_eq!(
            split_mcp_display_name("mcp__context7__query-docs"),
            Some(("Context7".to_owned(), "query-docs".to_owned()))
        );
        assert_eq!(
            split_mcp_display_name("linear__save_issue"),
            Some(("Linear".to_owned(), "save_issue".to_owned()))
        );
        assert_eq!(split_mcp_display_name("read_file"), None);
    }

    #[test]
    fn extract_structured_args_skips_null_empty_and_variant() {
        let raw = serde_json::json!({
            "variant": "UseTool",
            "action": "open",
            "path": "/tmp/repo",
            "error": null,
            "empty": "",
            "limit": 10,
            "tags": ["a", "b"]
        });
        let args = extract_structured_args(Some(&raw), &[]);
        assert!(args.iter().any(|(k, v)| k == "action" && v == "open"));
        assert!(args.iter().any(|(k, v)| k == "path" && v == "/tmp/repo"));
        assert!(args.iter().any(|(k, v)| k == "limit" && v == "10"));
        assert!(args.iter().any(|(k, v)| k == "tags" && v == "a, b"));
        assert!(!args.iter().any(|(k, _)| k == "variant" || k == "error" || k == "empty"));
    }

    #[test]
    fn inline_arg_summary_prioritizes_high_signal_keys_and_shortens_cwd() {
        let args = vec![
            ("verbose".into(), "true".into()),
            ("path".into(), "/work/project/src/main.rs".into()),
            ("action".into(), "open".into()),
        ];
        let summary = format_inline_arg_summary(&args, Some(Path::new("/work/project")), 60);
        assert_eq!(summary, "action=open, path=src/main.rs, verbose=true");
    }

    #[test]
    fn shallow_json_object_omits_null_noise_and_formats_key_value_panel() {
        let json = r#"{
  "ok": true,
  "active_project": "/work/linux",
  "db_path": "/work/linux/.atlas/atlas.db",
  "error": null,
  "note": "Opened persistent project/.atlas/atlas.db"
}"#;
        let theme = Theme::current();
        let lines = render_structured_output_lines(json, Some(Path::new("/work/linux")), 10, 80, &theme);
        let rendered: String = lines
            .iter()
            .map(|l| l.content.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("ok: true"), "{rendered}");
        assert!(rendered.contains("active_project: ."), "{rendered}");
        assert!(rendered.contains("db_path: .atlas/atlas.db"), "{rendered}");
        assert!(rendered.contains("note: Opened persistent"), "{rendered}");
        assert!(!rendered.contains("error"), "{rendered}");
        assert!(!rendered.contains('{'), "{rendered}");
    }
}
