//! Skill prompt loading and expansion.
//!
//! Skills are user-defined prompts stored as Markdown files that can be invoked
//! through skill references and slash commands (e.g., /commit).

use crate::implementations::skills::types::SkillInfo;

/// Maximum expanded body size for an explicit skill preparation.
pub const MAX_PREPARED_SKILL_BODY_BYTES: usize = 1024 * 1024;
const SKILL_PREPARATION_CHECK_INTERVAL: usize = 16 * 1024;

/// Failure preparing a skill body for an explicit invocation.
#[derive(Debug)]
pub enum SkillPreparationError {
    /// Loading the source body failed.
    Load(String),
    /// The fully substituted body exceeds [`MAX_PREPARED_SKILL_BODY_BYTES`].
    OutputTooLarge,
    /// The preparation was cancelled before completion.
    Cancelled,
}

impl std::fmt::Display for SkillPreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(error) => f.write_str(error),
            Self::OutputTooLarge => write!(
                f,
                "Prepared skill body exceeds the maximum of {MAX_PREPARED_SKILL_BODY_BYTES} bytes (1 MiB)"
            ),
            Self::Cancelled => f.write_str("Skill body preparation was cancelled"),
        }
    }
}

impl std::error::Error for SkillPreparationError {}

/// Build the formatted skill message shown to the model.
///
/// Canonical formatter for skill content injection. Used by the skill tool
/// (invocation path), TUI slash commands, the pager, and agent definition
/// preloading — every path that surfaces a skill to the model routes
/// through this function so the presentation stays consistent.
///
/// Format: `<skill>` envelope with name, description, and path attributes
/// wraps the raw markdown body. The open/close tags give the model a clear
/// identity and boundary — everything inside is additional instructions
/// to follow, not a program being invoked.
///
/// ```text
/// <skill name="{name}" description="{description}" path="{path}">
/// {body}
/// </skill>
/// ```
///
/// Used on both the invocation path (skill tool, slash expansion) and
/// preloading paths (agent definitions) — no separate instruct prefix.
pub fn build_skill_message(skill: &SkillInfo, content: &str) -> String {
    format!(
        "<skill name=\"{}\" description=\"{}\" path=\"{}\">\n{}\n</skill>",
        escape_xml(&skill.name),
        escape_xml(&skill.description),
        escape_xml(&skill.path),
        content
    )
}

/// Build a `<skill>` block for user-invoked skill expansion.
///
/// Used in the `<skill_information>` envelope when skills are expanded
/// at prompt-assembly time (the new zero-round-trip path). Includes the
/// `args` attribute so the model knows what arguments were provided.
///
/// ```text
/// <skill name="commit" args="fix typo">
/// {body}
/// </skill>
/// ```
pub fn build_skill_block(name: &str, args: &str, content: &str) -> String {
    let name = escape_xml(name);
    let args = escape_xml(args);
    if args.is_empty() {
        format!("<skill name=\"{name}\">\n{content}\n</skill>")
    } else {
        format!("<skill name=\"{name}\" args=\"{args}\">\n{content}\n</skill>")
    }
}

/// A skill reference for the `<skills_referenced>` index inside
/// `<skill_information>`.
pub struct SkillRef<'a> {
    pub name: &'a str,
    pub path: &'a str,
}

/// Wrap one or more `<skill>` blocks in a `<skill_information>` envelope.
///
/// Includes a `<skills_referenced>` index listing each skill's name and
/// full path so the model can quickly see what skills are loaded and where
/// they live on disk.
///
/// Returns an empty string if no blocks are provided. The caller should
/// append the returned string directly after the `<user_query>` block
/// when assembling the user message.
pub fn build_skill_information(skill_blocks: &[String], refs: &[SkillRef<'_>]) -> String {
    if skill_blocks.is_empty() {
        return String::new();
    }
    let mut out = String::from("<skill_information>\n");

    // Index of referenced skills with their paths, deduplicated by (name, path)
    // while preserving the original insertion order.
    if !refs.is_empty() {
        let mut seen = Vec::new();
        let deduped: Vec<_> = refs
            .iter()
            .filter(|r| {
                let key = (r.name, r.path);
                if seen.contains(&key) {
                    false
                } else {
                    seen.push(key);
                    true
                }
            })
            .collect();
        out.push_str("<skills_referenced>\n");
        for r in deduped {
            out.push_str(&format!(
                "<skill name=\"{}\" path=\"{}\"/>\n",
                escape_xml(r.name),
                escape_xml(r.path)
            ));
        }
        out.push_str("</skills_referenced>\n");
    }

    out.push_str(&skill_blocks.join("\n"));
    out.push_str("\n</skill_information>");
    out
}

/// Instruction prefix prepended to skill messages on the invocation path.
///
/// Format a skill name with its scope prefix (e.g. `"user:commit"`).
pub fn format_skill_name(skill: &SkillInfo) -> String {
    // Plugin skills use "plugin-name:skill-name" so skills from different
    // plugins don't collide.  Other scopes use "scope:skill-name".
    if let Some(ref pn) = skill.plugin_name {
        return format!("{pn}:{}", skill.name);
    }
    format!("{}:{}", skill.scope.as_ref(), skill.name)
}

/// Extract a clean display string from skill XML markup.
///
/// Skill invocations are encoded on the wire as XML tags:
/// ```text
/// <command-name>NAME</command-name>
/// <command-message>/NAME</command-message>
/// <command-args>ARGS</command-args>           (optional)
/// ```
///
/// Returns `Some("/NAME ARGS")` if the text contains skill markup, `None` otherwise.
/// Falls back to `<command-name>` when `<command-message>` is absent (e.g. stored
/// session titles that were truncated to just the first XML tag).
pub fn extract_skill_display_text(text: &str) -> Option<String> {
    let name_open = "<command-name>";
    let name_close = "</command-name>";
    if !text.contains(name_open) {
        return None;
    }

    // Try <command-message> first (canonical wire format).
    let command = 'cmd: {
        let cmd_open = "<command-message>";
        let cmd_close = "</command-message>";
        let start = match text.find(cmd_open) {
            Some(s) => s + cmd_open.len(),
            None => break 'cmd None,
        };
        text[start..]
            .find(cmd_close)
            .map(|rel| &text[start..start + rel])
    };

    if let Some(cmd) = command.filter(|c| !c.is_empty()) {
        let args = extract_command_args(text);
        return Some(match args {
            Some(a) => format!("{cmd} {a}"),
            None => cmd.to_string(),
        });
    }

    // Fallback: derive "/NAME" from <command-name>NAME</command-name>.
    let inner = text.find(name_open)? + name_open.len();
    let end = inner + text[inner..].find(name_close)?;
    let name = &text[inner..end];
    if name.is_empty() {
        return None;
    }
    let args = extract_command_args(text);
    Some(match args {
        Some(a) => format!("/{name} {a}"),
        None => format!("/{name}"),
    })
}

/// Extract trimmed args from `<command-args>…</command-args>`, if present and non-empty.
/// Falls back to taking everything after `<command-args>` when the closing tag is
/// missing (a truncated generated display title can end mid-tag).
fn extract_command_args(text: &str) -> Option<&str> {
    let open = "<command-args>";
    let close = "</command-args>";
    let start = text.find(open)? + open.len();
    let end = text[start..]
        .find(close)
        .map_or(text.len(), |rel| start + rel);
    let args = text[start..end].trim();
    if args.is_empty() { None } else { Some(args) }
}

/// Escape XML attribute special characters. Keep skill bodies unchanged.
pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Non-argument substitution inputs for `apply_substitutions`.
///
/// Bundles the four same-typed `Option<&str>` context values so callers name
/// each field by hand and cannot transpose them positionally.
#[derive(Default)]
pub struct SubstitutionContext<'a> {
    pub skill_dir: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub plugin_root: Option<&'a str>,
    pub plugin_data: Option<&'a str>,
}

/// Apply variable substitutions to skill content.
///
/// Supported variables:
///
/// | Variable | Description |
/// |----------|-------------|
/// | `$ARGUMENTS` | Full arguments string (empty if none) |
/// | `$ARGUMENTS[N]` | Nth argument (0-indexed, whitespace-split) |
/// | `$N` | Positional shorthand within the argument count plus 20 slots |
/// | `${SKILL_DIR}` | Directory containing the SKILL.md |
/// | `${SESSION_ID}` | Current session ID |
/// | `${GROW_PLUGIN_ROOT}` | Plugin root dir (plugin-backed skills) |
/// | `${GROW_PLUGIN_DATA}` | Plugin data dir (plugin-backed skills) |
///
/// The body is treated as argument-aware only when it contains an *argument*
/// token (`$ARGUMENTS`, `$ARGUMENTS[N]`, or `$N`); in that case the args are
/// expanded inline and the `**ARGUMENTS:** ...` suffix is **not** appended.
/// Path/metadata tokens (`${SKILL_DIR}`, `${SESSION_ID}`,
/// `${GROW_PLUGIN_ROOT}`, and `${GROW_PLUGIN_DATA}`) are
/// expanded but do NOT suppress the suffix, so a body that references only a
/// path token still receives its arguments. If no argument token is present,
/// arguments are appended as a suffix in the traditional format for backward
/// compatibility.
///
/// Unknown `$` tokens are left unchanged.
pub fn apply_substitutions(content: &mut String, args: Option<&str>, ctx: &SubstitutionContext) {
    let args_str = args.unwrap_or("");
    let argv: Vec<&str> = if args_str.is_empty() {
        vec![]
    } else {
        args_str.split_whitespace().collect()
    };

    // Track whether an *argument* token consumed the args. Only that suppresses
    // the **ARGUMENTS:** fallback; path/metadata tokens (SKILL_DIR, SESSION_ID,
    // plugin root/data) expand without suppressing it, so a body that uses only
    // a path token still receives its arguments.
    let mut args_substituted = false;

    static TOKENS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\$ARGUMENTS\[[0-9]+\]|\$[0-9]+|\$ARGUMENTS|\$\{(?:SKILL_DIR|SESSION_ID|GROW_PLUGIN_ROOT|GROW_PLUGIN_DATA)\}",
        ).expect("valid skill substitution token pattern")
    });
    // Replacement values are literal output, never input to another pass.
    let expanded = TOKENS.replace_all(content, |captures: &regex::Captures<'_>| {
        let token = captures.get(0).unwrap().as_str();
        if let Some(index) = token
            .strip_prefix("$ARGUMENTS[")
            .and_then(|s| s.strip_suffix(']'))
        {
            args_substituted = true;
            return index
                .parse::<usize>()
                .ok()
                .and_then(|index| argv.get(index))
                .copied()
                .unwrap_or("")
                .to_owned();
        }
        if token == "$ARGUMENTS" {
            args_substituted = true;
            return args_str.to_owned();
        }
        if let Some(index) = token
            .strip_prefix('$')
            .and_then(|s| s.parse::<usize>().ok())
        {
            // Preserve the established shorthand range, so ordinary dollar
            // amounts such as $100 do not consume the argument suffix.
            if index < argv.len().max(1).saturating_add(20) {
                args_substituted = true;
                return argv.get(index).copied().unwrap_or("").to_owned();
            }
        }
        match token {
            "${SKILL_DIR}" => ctx.skill_dir,
            "${SESSION_ID}" => ctx.session_id,
            "${GROW_PLUGIN_ROOT}" => ctx.plugin_root,
            "${GROW_PLUGIN_DATA}" => ctx.plugin_data,
            _ => None,
        }
        .unwrap_or(token)
        .to_owned()
    });
    *content = expanded.into_owned();

    // Append the **ARGUMENTS:** suffix only when no argument token consumed the
    // args (the path/metadata tokens above do not count), preserving args for
    // bodies that reference only a path token.
    if !args_substituted
        && let Some(a) = args
        && !a.is_empty()
    {
        content.push_str("\n\n**ARGUMENTS:** ");
        content.push_str(a);
    }
}

/// Prepare an explicitly invoked skill body with a cancellable, byte-bounded
/// expansion. This is the shared entrypoint for invocation paths; preload
/// callers continue to use their existing snapshot behavior.
pub async fn prepare_skill_content<'a>(
    skill: &SkillInfo,
    args: Option<&'a str>,
    ctx: &'a SubstitutionContext<'a>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<String, SkillPreparationError> {
    let body = tokio::select! {
        _ = cancellation.cancelled() => return Err(SkillPreparationError::Cancelled),
        result = load_skill_content(skill) => result.map_err(SkillPreparationError::Load)?,
    };
    expand_skill_content_bounded(&body, args, ctx, cancellation)
}

/// Load a file-backed skill through the configured filesystem boundary, with
/// the same source size and UTF-8 rules as the local-file loader.
pub async fn load_skill_content_with_fs(
    skill: &SkillInfo,
    fs: &dyn crate::computer::types::AsyncFileSystem,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<String, SkillPreparationError> {
    if let Some(body) = skill.body.as_ref() {
        return Ok(body.clone());
    }
    if skill.path.contains("://") {
        return Err(SkillPreparationError::Load(format!(
            "Skill '{}' has no preloaded body (path '{}')",
            skill.name, skill.path
        )));
    }
    let bytes = tokio::select! {
        _ = cancellation.cancelled() => return Err(SkillPreparationError::Cancelled),
        result = fs.read_file_bounded(
            std::path::Path::new(&skill.path),
            MAX_SKILL_BODY_FILE_BYTES,
        ) => result.map_err(|error| SkillPreparationError::Load(format!(
            "Failed to read skill file '{}': {error}", skill.path
        )))?,
    };
    if bytes.len() > MAX_SKILL_BODY_FILE_BYTES {
        return Err(SkillPreparationError::Load(format!(
            "Skill file '{}' exceeds the maximum body file size of {MAX_SKILL_BODY_FILE_BYTES} bytes (1 MiB)",
            skill.path
        )));
    }
    let source = String::from_utf8(bytes).map_err(|error| {
        SkillPreparationError::Load(format!(
            "Skill file '{}' is not valid UTF-8: {error}",
            skill.path
        ))
    })?;
    if cancellation.is_cancelled() {
        return Err(SkillPreparationError::Cancelled);
    }
    let body = extract_skill_body(&source);
    Ok(match std::path::Path::new(&skill.path).parent() {
        Some(skill_dir) => resolve_skill_internal_links(&body, skill_dir),
        None => body,
    })
}

/// Prepare an explicit skill invocation using the runtime's configured
/// filesystem for cold file-backed sources.
pub async fn prepare_skill_content_with_fs<'a>(
    skill: &SkillInfo,
    fs: &dyn crate::computer::types::AsyncFileSystem,
    args: Option<&'a str>,
    ctx: &'a SubstitutionContext<'a>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<String, SkillPreparationError> {
    let body = load_skill_content_with_fs(skill, fs, cancellation).await?;
    expand_skill_content_bounded(&body, args, ctx, cancellation)
}

fn expand_skill_content_bounded<'a>(
    content: &'a str,
    args: Option<&'a str>,
    ctx: &'a SubstitutionContext<'a>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<String, SkillPreparationError> {
    let args_str = args.unwrap_or("");
    let argv: Vec<&str> = args_str.split_whitespace().collect();
    let mut output_len = 0usize;
    let args_substituted =
        walk_skill_substitutions(content, &argv, args_str, ctx, cancellation, |part| {
            output_len = output_len
                .checked_add(part.len())
                .ok_or(SkillPreparationError::OutputTooLarge)?;
            if output_len > MAX_PREPARED_SKILL_BODY_BYTES {
                return Err(SkillPreparationError::OutputTooLarge);
            }
            Ok(())
        })?;

    let suffix = if !args_substituted && !args_str.is_empty() {
        "\n\n**ARGUMENTS:** "
            .len()
            .checked_add(args_str.len())
            .ok_or(SkillPreparationError::OutputTooLarge)?
    } else {
        0
    };
    output_len = output_len
        .checked_add(suffix)
        .ok_or(SkillPreparationError::OutputTooLarge)?;
    if output_len > MAX_PREPARED_SKILL_BODY_BYTES {
        return Err(SkillPreparationError::OutputTooLarge);
    }

    let mut output = String::with_capacity(output_len);
    walk_skill_substitutions(content, &argv, args_str, ctx, cancellation, |part| {
        push_cancellable(&mut output, part, cancellation)
    })?;
    if suffix != 0 {
        push_cancellable(&mut output, "\n\n**ARGUMENTS:** ", cancellation)?;
        push_cancellable(&mut output, args_str, cancellation)?;
    }
    Ok(output)
}

fn push_cancellable(
    output: &mut String,
    text: &str,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(), SkillPreparationError> {
    let mut offset = 0usize;
    while offset < text.len() {
        if cancellation.is_cancelled() {
            return Err(SkillPreparationError::Cancelled);
        }
        let mut end = (offset + SKILL_PREPARATION_CHECK_INTERVAL).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        output.push_str(&text[offset..end]);
        offset = end;
    }
    Ok(())
}

/// Walk literal chunks and single-pass substitutions, checking cancellation
/// at bounded intervals without creating an intermediate expanded string.
fn walk_skill_substitutions<'a>(
    content: &'a str,
    argv: &[&'a str],
    args_str: &'a str,
    ctx: &'a SubstitutionContext<'a>,
    cancellation: &tokio_util::sync::CancellationToken,
    mut visit: impl FnMut(&'a str) -> Result<(), SkillPreparationError>,
) -> Result<bool, SkillPreparationError> {
    let mut cursor = 0usize;
    let mut args_substituted = false;
    while cursor < content.len() {
        if cancellation.is_cancelled() {
            return Err(SkillPreparationError::Cancelled);
        }
        let Some(dollar) = next_dollar(content, cursor, cancellation)? else {
            visit(&content[cursor..])?;
            break;
        };
        if dollar > cursor {
            visit(&content[cursor..dollar])?;
        }
        if let Some((end, replacement, consumes_args)) =
            skill_substitution_at(content, dollar, argv, args_str, ctx)
        {
            visit(replacement)?;
            args_substituted |= consumes_args;
            cursor = end;
        } else {
            visit("$")?;
            cursor = dollar + 1;
        }
    }
    if cancellation.is_cancelled() {
        return Err(SkillPreparationError::Cancelled);
    }
    Ok(args_substituted)
}

fn next_dollar(
    content: &str,
    mut cursor: usize,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Option<usize>, SkillPreparationError> {
    let bytes = content.as_bytes();
    while cursor < bytes.len() {
        if cancellation.is_cancelled() {
            return Err(SkillPreparationError::Cancelled);
        }
        let mut end = (cursor + SKILL_PREPARATION_CHECK_INTERVAL).min(bytes.len());
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(relative) = bytes[cursor..end].iter().position(|byte| *byte == b'$') {
            return Ok(Some(cursor + relative));
        }
        cursor = end;
    }
    Ok(None)
}

fn skill_substitution_at<'a, 'ctx>(
    content: &'a str,
    start: usize,
    argv: &[&'a str],
    args_str: &'a str,
    ctx: &'ctx SubstitutionContext<'a>,
) -> Option<(usize, &'a str, bool)> {
    let rest = content.get(start..)?;
    if let Some(after_prefix) = rest.strip_prefix("$ARGUMENTS[") {
        let digits = after_prefix.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after_prefix.as_bytes().get(digits) == Some(&b']') {
            let index = after_prefix[..digits].parse::<usize>().ok();
            let replacement = index
                .and_then(|index| argv.get(index).copied())
                .unwrap_or("");
            return Some((start + "$ARGUMENTS[".len() + digits + 1, replacement, true));
        }
    }
    if rest.starts_with("$ARGUMENTS") {
        return Some((start + "$ARGUMENTS".len(), args_str, true));
    }
    if let Some(after_dollar) = rest.strip_prefix('$') {
        let digits = after_dollar.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let token = &after_dollar[..digits];
            let end = start + 1 + digits;
            if let Ok(index) = token.parse::<usize>()
                && index < argv.len().max(1).saturating_add(20)
            {
                return Some((end, argv.get(index).copied().unwrap_or(""), true));
            }
        }
    }
    let (token_len, replacement) = if rest.starts_with("${SKILL_DIR}") {
        ("${SKILL_DIR}".len(), ctx.skill_dir)
    } else if rest.starts_with("${SESSION_ID}") {
        ("${SESSION_ID}".len(), ctx.session_id)
    } else if rest.starts_with("${GROW_PLUGIN_ROOT}") {
        ("${GROW_PLUGIN_ROOT}".len(), ctx.plugin_root)
    } else if rest.starts_with("${GROW_PLUGIN_DATA}") {
        ("${GROW_PLUGIN_DATA}".len(), ctx.plugin_data)
    } else {
        return None;
    };
    let end = start + token_len;
    Some((end, replacement.unwrap_or(&content[start..end]), false))
}

/// Locate the destination after the already-parsed label, preserving source spelling.
fn skill_link_destination_span(source: &str, reference: bool) -> Option<std::ops::Range<usize>> {
    let after_label = if reference {
        source.match_indices("]:").find_map(|(offset, _)| {
            let escapes = source[..offset]
                .bytes()
                .rev()
                .take_while(|b| *b == b'\\')
                .count();
            (escapes % 2 == 0).then_some(offset + 2)
        })?
    } else {
        // Destination/title are not text events. Nested markup (including code
        // and images) remains inside the label; outer wrappers span the whole link.
        let label_end = pulldown_cmark::Parser::new(source)
            .into_offset_iter()
            .map(|(_, range)| range.end)
            .filter(|end| *end < source.len())
            .max()
            .unwrap_or(0);
        label_end + source[label_end..].find("](")? + 2
    };
    let bytes = source.as_bytes();
    let mut start = after_label;
    while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    let angled = bytes.get(start) == Some(&b'<');
    let mut cursor = start + usize::from(angled);
    let mut depth = 0usize;
    while let Some(&byte) = bytes.get(cursor) {
        if byte == b'\\' {
            cursor += 2;
            continue;
        }
        if angled {
            if byte == b'>' {
                return Some(start..cursor + 1);
            }
        } else {
            match byte {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                b if b.is_ascii_whitespace() => break,
                _ => {}
            }
        }
        cursor += 1;
    }
    (!angled && cursor <= source.len() && cursor > start).then_some(start..cursor)
}

fn skill_link_destination_text(path: &str, angled: bool) -> String {
    let angled = angled || path.chars().any(char::is_whitespace);
    let mut result = String::new();
    if angled {
        result.push('<');
    }
    for ch in path.chars() {
        match ch {
            '&' => result.push_str("&amp;"),
            '\n' => result.push_str("&#10;"),
            '\r' => result.push_str("&#13;"),
            '\\' | '<' | '>' => {
                result.push('\\');
                result.push(ch);
            }
            '(' | ')' if !angled => {
                result.push('\\');
                result.push(ch);
            }
            _ => result.push(ch),
        }
    }
    if angled {
        result.push('>');
    }
    result
}

/// Strip trivial `Component::CurDir` (`.`) segments without lexically collapsing `..` across symlinks.
fn normalize_cur_dir_components(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, PathBuf};

    let mut out = PathBuf::new();
    for component in path.components() {
        if !matches!(component, Component::CurDir) {
            out.push(component.as_os_str());
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Anchor a directory path to an absolute path while preserving `..` on Unix and
/// handling drive-relative / root-relative paths on Windows via `std::path::absolute`.
fn anchor_path_absolute(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if path.is_absolute() {
        return Some(normalize_cur_dir_components(path));
    }
    if path.as_os_str().is_empty() {
        return std::env::current_dir()
            .ok()
            .map(|cwd| normalize_cur_dir_components(&cwd));
    }
    #[cfg(windows)]
    {
        std::path::absolute(path)
            .ok()
            .map(|abs| normalize_cur_dir_components(&abs))
    }
    #[cfg(not(windows))]
    {
        std::env::current_dir()
            .ok()
            .map(|cwd| normalize_cur_dir_components(&cwd.join(path)))
    }
}

/// Anchor a skill directory to an absolute path (normalizing trivial `.` components).
fn anchor_skill_dir(dir: &std::path::Path) -> std::path::PathBuf {
    anchor_path_absolute(dir).unwrap_or_else(|| normalize_cur_dir_components(dir))
}

/// Return the anchored host base directory for a filesystem-backed skill.
///
/// Returns `None` for empty or synthetic URI-backed paths (`://`). Bare relative
/// filenames (e.g. `"SKILL.md"`) anchor to the current working directory.
pub fn skill_base_dir(skill: &SkillInfo) -> Option<std::path::PathBuf> {
    if skill.path.is_empty() || skill.path.contains("://") {
        return None;
    }
    let parent = std::path::Path::new(&skill.path).parent()?;
    anchor_path_absolute(parent)
}

/// Walk literal chunks and single-pass static skill-location tokens
/// (`${SKILL_DIR}`, `${GROW_PLUGIN_ROOT}`, `${GROW_PLUGIN_DATA}`), leaving
/// invocation-time tokens (`$ARGUMENTS`, `$N`, `${SESSION_ID}`) untouched.
fn walk_static_skill_tokens<'a>(
    content: &'a str,
    skill_dir: Option<&'a str>,
    plugin_root: Option<&'a str>,
    plugin_data: Option<&'a str>,
    mut visit: impl FnMut(&'a str) -> Result<(), String>,
) -> Result<(), String> {
    let mut cursor = 0usize;
    while cursor < content.len() {
        let Some(rel) = content[cursor..].find("${") else {
            visit(&content[cursor..])?;
            break;
        };
        let start = cursor + rel;
        if start > cursor {
            visit(&content[cursor..start])?;
        }
        let rest = &content[start..];
        let matched = if rest.starts_with("${SKILL_DIR}") {
            Some(("${SKILL_DIR}".len(), skill_dir))
        } else if rest.starts_with("${GROW_PLUGIN_ROOT}") {
            Some(("${GROW_PLUGIN_ROOT}".len(), plugin_root))
        } else if rest.starts_with("${GROW_PLUGIN_DATA}") {
            Some(("${GROW_PLUGIN_DATA}".len(), plugin_data))
        } else {
            None
        };
        if let Some((token_len, replacement)) = matched {
            let end = start + token_len;
            visit(replacement.unwrap_or(&content[start..end]))?;
            cursor = end;
        } else {
            visit("${")?;
            cursor = start + 2;
        }
    }
    Ok(())
}

/// Expand only static skill-location tokens (`${SKILL_DIR}`, `${GROW_PLUGIN_ROOT}`,
/// `${GROW_PLUGIN_DATA}`) in a single non-cascading pass while bounding the output
/// byte size before allocating.
pub fn expand_static_skill_tokens_bounded(
    body: &str,
    skill: &SkillInfo,
    max_bytes: usize,
) -> Result<String, String> {
    let skill_dir_owned = skill_base_dir(skill).map(|p| p.to_string_lossy().into_owned());
    let skill_dir = skill_dir_owned.as_deref();
    let plugin_root = skill.plugin_root.as_deref();
    let plugin_data = skill.plugin_data.as_deref();

    let mut total_bytes = 0usize;
    walk_static_skill_tokens(body, skill_dir, plugin_root, plugin_data, |chunk| {
        total_bytes = total_bytes
            .checked_add(chunk.len())
            .filter(|&n| n <= max_bytes)
            .ok_or_else(|| {
                format!(
                    "Expanded skill '{}' exceeds the maximum body size of {max_bytes} bytes",
                    skill.name
                )
            })?;
        Ok(())
    })?;

    let mut output = String::with_capacity(total_bytes);
    walk_static_skill_tokens(body, skill_dir, plugin_root, plugin_data, |chunk| {
        output.push_str(chunk);
        Ok(())
    })?;
    Ok(output)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly percent-decode a UTF-8 path segment (rejects malformed `%` escapes,
/// ASCII control bytes including NUL/CR/LF, and invalid UTF-8).
fn percent_decode_utf8_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_val(*bytes.get(i + 1)?)?;
            let lo = hex_val(*bytes.get(i + 2)?)?;
            let decoded = (hi << 4) | lo;
            if decoded < 0x20 || decoded == 0x7f {
                return None;
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Returns true for paths that are rooted, absolute, or drive-prefixed on either
/// Unix or Windows (including `/...`, `\...`, and `[A-Za-z]:...`), which MUST NOT
/// be treated as skill-relative paths.
fn is_non_relative_link_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.first().is_some_and(|&b| b == b'/' || b == b'\\') {
        return true;
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    let p = std::path::Path::new(path);
    p.is_absolute()
        || p.has_root()
        || matches!(
            p.components().next(),
            Some(std::path::Component::Prefix(_) | std::path::Component::RootDir)
        )
}

/// Resolve a relative link destination against `anchored_skill_dir` and return
/// `(resolved_absolute_path, optional_fragment)` only when the target exists and
/// canonicalizes strictly within `skill_dir_canonical`.
fn resolve_contained_skill_target<'a>(
    url: &'a str,
    anchored_skill_dir: &std::path::Path,
    skill_dir_canonical: &std::path::Path,
) -> Option<(std::path::PathBuf, Option<&'a str>)> {
    if url.is_empty()
        || url.contains("://")
        || url.starts_with('#')
        || url.chars().any(char::is_control)
    {
        return None;
    }

    // 1. Exact literal match wins (handles real filenames containing `#` or `%`).
    if !is_non_relative_link_path(url) {
        let exact = anchored_skill_dir.join(url);
        if exact.exists()
            && let Ok(canonical) = dunce::canonicalize(&exact)
            && canonical.starts_with(skill_dir_canonical)
        {
            return Some((normalize_cur_dir_components(&exact), None));
        }
    }

    // 2. Split optional `#fragment` and resolve the file path portion (raw when `#` was split,
    //    then strict percent-decoded).
    let (path_part, fragment) = match url.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (url, None),
    };
    if path_part.is_empty() || is_non_relative_link_path(path_part) {
        return None;
    }

    if fragment.is_some() {
        let raw_candidate = anchored_skill_dir.join(path_part);
        if raw_candidate.exists()
            && let Ok(canonical) = dunce::canonicalize(&raw_candidate)
            && canonical.starts_with(skill_dir_canonical)
        {
            return Some((normalize_cur_dir_components(&raw_candidate), fragment));
        }
    }

    if path_part.contains('%')
        && let Some(decoded) = percent_decode_utf8_strict(path_part)
        && !is_non_relative_link_path(&decoded)
    {
        let decoded_candidate = anchored_skill_dir.join(&decoded);
        if decoded_candidate.exists()
            && let Ok(canonical) = dunce::canonicalize(&decoded_candidate)
            && canonical.starts_with(skill_dir_canonical)
        {
            return Some((normalize_cur_dir_components(&decoded_candidate), fragment));
        }
    }

    None
}

/// Resolve relative markdown link/image targets to absolute paths when
/// the referenced file exists inside `skill_dir`, optionally bounding the
/// projected output byte length in a single $O(N)$ pass before allocating.
pub fn resolve_skill_internal_links_bounded(
    body: &str,
    skill_dir: &std::path::Path,
    max_bytes: Option<usize>,
) -> Result<String, String> {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

    if let Some(cap) = max_bytes
        && body.len() > cap
    {
        return Err(format!(
            "Skill body exceeds the maximum size of {cap} bytes before link resolution"
        ));
    }

    let anchored_skill_dir = anchor_skill_dir(skill_dir);
    let Ok(skill_dir_canonical) = dunce::canonicalize(&anchored_skill_dir) else {
        return Ok(body.to_string());
    };

    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(body, options);

    let ref_def_spans: std::collections::HashMap<String, std::ops::Range<usize>> = parser
        .reference_definitions()
        .iter()
        .map(|(label, def)| (label.to_string(), def.span.clone()))
        .collect();

    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut seen_ranges: std::collections::HashSet<(usize, usize)> =
        std::collections::HashSet::new();
    let mut projected_len = body.len();

    for (event, event_range) in parser.into_offset_iter() {
        let (url, link_type, id) = match &event {
            Event::Start(Tag::Link {
                dest_url,
                link_type,
                id,
                ..
            }) => (dest_url, *link_type, id.as_ref()),
            Event::Start(Tag::Image {
                dest_url,
                link_type,
                id,
                ..
            }) => (dest_url, *link_type, id.as_ref()),
            _ => continue,
        };

        let Some((resolved, fragment)) =
            resolve_contained_skill_target(url.as_ref(), &anchored_skill_dir, &skill_dir_canonical)
        else {
            continue;
        };

        let span = match link_type {
            LinkType::Inline => Some(event_range.clone()),
            LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut => {
                ref_def_spans.get(id).cloned()
            }
            _ => None,
        };
        let Some(span) = span else { continue };
        let source = &body[span.clone()];
        let Some(destination) = skill_link_destination_span(source, link_type != LinkType::Inline)
        else {
            continue;
        };
        let range = span.start + destination.start..span.start + destination.end;
        if !seen_ranges.insert((range.start, range.end)) {
            continue;
        }
        let target_text = match fragment {
            Some(frag) => format!("{}#{frag}", resolved.to_string_lossy()),
            None => resolved.to_string_lossy().into_owned(),
        };
        let replacement = skill_link_destination_text(
            &target_text,
            source[destination.clone()].starts_with('<'),
        );
        let next_len = projected_len
            .checked_sub(range.len())
            .and_then(|n| n.checked_add(replacement.len()));
        match (next_len, max_bytes) {
            (Some(n), Some(cap)) if n > cap => {
                return Err(format!(
                    "Resolved skill links exceed the maximum body size of {cap} bytes"
                ));
            }
            (None, Some(cap)) => {
                return Err(format!(
                    "Resolved skill links exceed the maximum body size of {cap} bytes"
                ));
            }
            (Some(n), _) => projected_len = n,
            (None, None) => {
                return Err("Resolved skill body size overflowed".to_string());
            }
        }
        edits.push((range, replacement));
    }

    if edits.is_empty() {
        return Ok(body.to_string());
    }

    edits.sort_by_key(|(range, _)| range.start);
    let mut result = String::with_capacity(projected_len);
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        if range.start < cursor {
            continue;
        }
        result.push_str(&body[cursor..range.start]);
        result.push_str(&replacement);
        cursor = range.end;
    }
    result.push_str(&body[cursor..]);
    Ok(result)
}

/// Resolve relative markdown link/image targets to absolute paths when
/// the referenced file exists inside `skill_dir`.
pub fn resolve_skill_internal_links(body: &str, skill_dir: &std::path::Path) -> String {
    resolve_skill_internal_links_bounded(body, skill_dir, None)
        .unwrap_or_else(|_| body.to_string())
}

/// Split only complete frontmatter delimiter lines, matching the disk reader.
pub(super) fn split_skill_frontmatter(content: &str) -> Option<(&str, &str)> {
    let content = content.trim_start();
    let mut lines = content.split_inclusive('\n');
    let opening = lines.next()?;
    if opening.trim() != "---" {
        return None;
    }
    let yaml_start = opening.len();
    let mut offset = yaml_start;
    for line in lines {
        if line.trim() == "---" {
            return Some((
                &content[yaml_start..offset],
                &content[offset + line.len()..],
            ));
        }
        offset += line.len();
    }
    None
}

/// Extract the skill body after complete YAML frontmatter, trimming leading whitespace.
/// Without complete frontmatter, retain the content after leading whitespace.
pub fn extract_skill_body(content: &str) -> String {
    split_skill_frontmatter(content)
        .map_or(content, |(_, body)| body)
        .trim_start()
        .to_string()
}

const MAX_SKILL_BODY_FILE_BYTES: usize = 1024 * 1024;

/// Read a complete skill source file with a bounded probe for oversized input.
/// Frontmatter counts toward the source limit, though it is stripped later.
async fn read_skill_body_file(path: &std::path::Path) -> Result<String, String> {
    use tokio::io::AsyncReadExt;

    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Failed to read skill file '{}': {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take((MAX_SKILL_BODY_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| format!("Failed to read skill file '{}': {e}", path.display()))?;

    if bytes.len() > MAX_SKILL_BODY_FILE_BYTES {
        return Err(format!(
            "Skill file '{}' exceeds the maximum body file size of {MAX_SKILL_BODY_FILE_BYTES} bytes (1 MiB)",
            path.display()
        ));
    }

    String::from_utf8(bytes)
        .map_err(|e| format!("Skill file '{}' is not valid UTF-8: {e}", path.display()))
}

/// Synchronous counterpart of [`read_skill_body_file`] with the exact same 1 MiB
/// bounded probe and strict UTF-8 validation.
fn read_skill_body_file_sync(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;

    let file = std::fs::File::open(path)
        .map_err(|e| format!("Failed to read skill file '{}': {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take((MAX_SKILL_BODY_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read skill file '{}': {e}", path.display()))?;

    if bytes.len() > MAX_SKILL_BODY_FILE_BYTES {
        return Err(format!(
            "Skill file '{}' exceeds the maximum body file size of {MAX_SKILL_BODY_FILE_BYTES} bytes (1 MiB)",
            path.display()
        ));
    }

    String::from_utf8(bytes)
        .map_err(|e| format!("Skill file '{}' is not valid UTF-8: {e}", path.display()))
}

/// Shared static preparation pipeline for disk-backed skills (on-demand catalog &
/// agent preloading): strip frontmatter, expand static location tokens under the
/// 1 MiB cap, then resolve skill-internal Markdown links to absolute paths.
fn prepare_static_skill_body(raw_source: &str, skill: &SkillInfo) -> Result<String, String> {
    let stripped = extract_skill_body(raw_source);
    let expanded =
        expand_static_skill_tokens_bounded(&stripped, skill, MAX_PREPARED_SKILL_BODY_BYTES)?;
    match skill_base_dir(skill) {
        Some(skill_dir) => resolve_skill_internal_links_bounded(
            &expanded,
            &skill_dir,
            Some(MAX_PREPARED_SKILL_BODY_BYTES),
        )
        .map_err(|e| format!("Skill '{}': {e}", skill.name)),
        None => Ok(expanded),
    }
}

/// Synchronously load and prepare a skill body for the on-demand runtime catalog
/// (`build_skills_surface`). Preserves preloaded snapshots (including empty bodies).
pub fn load_skill_body_for_catalog_sync(skill: &SkillInfo) -> Result<String, String> {
    if let Some(body) = skill.body.as_ref() {
        return Ok(body.clone());
    }
    if skill.path.is_empty() || skill.path.contains("://") {
        return Err(format!(
            "Skill '{}' has no preloaded body (path '{}')",
            skill.name, skill.path
        ));
    }
    let source = read_skill_body_file_sync(std::path::Path::new(&skill.path))?;
    prepare_static_skill_body(&source, skill)
}

/// Asynchronously load and prepare a skill body for agent preloading
/// (`resolve_preloaded_skills`), sharing the exact static token expansion and
/// link resolution pipeline used by the on-demand catalog.
pub async fn load_preloaded_skill_content(skill: &SkillInfo) -> Result<String, String> {
    if let Some(body) = skill.body.as_ref() {
        return Ok(body.clone());
    }
    if skill.path.is_empty() || skill.path.contains("://") {
        return Err(format!(
            "Skill '{}' has no preloaded body (path '{}')",
            skill.name, skill.path
        ));
    }
    let source = read_skill_body_file(std::path::Path::new(&skill.path)).await?;
    prepare_static_skill_body(&source, skill)
}

/// Load skill content from its file, stripping YAML frontmatter.
///
/// Public entrypoint for the shell crate to load skill content at
/// prompt-assembly time. Preloaded bodies, including empty bodies, are snapshots.
pub async fn load_skill_content(skill: &SkillInfo) -> Result<String, String> {
    // Producers strip frontmatter before setting `body`. Re-strip would drop a
    // leading Markdown HR (`---`) and skip link resolution for disk skills.
    if let Some(body) = skill.body.as_ref() {
        return Ok(body.clone());
    }
    // Synthetic product paths are never on disk and require a preloaded body.
    if skill.path.contains("://") {
        return Err(format!(
            "Skill '{}' has no preloaded body (path '{}')",
            skill.name, skill.path
        ));
    }
    let path = std::path::Path::new(&skill.path);
    match read_skill_body_file(path).await {
        Ok(content) => {
            let body = extract_skill_body(&content);
            Ok(match path.parent() {
                Some(skill_dir) => resolve_skill_internal_links(&body, skill_dir),
                None => body,
            })
        }
        Err(e) => Err(e),
    }
}

/// Load skill body into SkillInfo.
pub async fn load_skill_with_body(skill: &SkillInfo) -> Result<SkillInfo, String> {
    let path = std::path::Path::new(&skill.path);
    let content = read_skill_body_file(path).await?;
    let body = extract_skill_body(&content);
    let body = match path.parent() {
        Some(skill_dir) => resolve_skill_internal_links(&body, skill_dir),
        None => body,
    };
    let mut loaded = skill.clone();
    loaded.body = Some(body);
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implementations::skills::types::SkillScope;

    #[test]
    fn bounded_skill_preparation_counts_suffix_and_replaces_once() {
        let cancellation = tokio_util::sync::CancellationToken::new();
        let context = SubstitutionContext {
            session_id: Some("session-value"),
            ..Default::default()
        };
        let expanded = expand_skill_content_bounded(
            "$ARGUMENTS ${SESSION_ID}",
            Some("${SESSION_ID}"),
            &context,
            &cancellation,
        )
        .unwrap();
        assert_eq!(expanded, "${SESSION_ID} session-value");
        assert_eq!(
            expand_skill_content_bounded(
                "x".repeat(MAX_PREPARED_SKILL_BODY_BYTES).as_str(),
                None,
                &SubstitutionContext::default(),
                &cancellation,
            )
            .unwrap()
            .len(),
            MAX_PREPARED_SKILL_BODY_BYTES
        );

        let error = expand_skill_content_bounded(
            "x".repeat(MAX_PREPARED_SKILL_BODY_BYTES - 1).as_str(),
            Some("x"),
            &SubstitutionContext::default(),
            &cancellation,
        )
        .unwrap_err();
        assert!(matches!(error, SkillPreparationError::OutputTooLarge));
    }

    #[test]
    fn bounded_skill_preparation_accepts_empty_and_rejects_large_replacement() {
        let cancellation = tokio_util::sync::CancellationToken::new();
        let context = SubstitutionContext::default();
        assert_eq!(
            expand_skill_content_bounded("", None, &context, &cancellation).unwrap(),
            ""
        );
        let large_args = "x".repeat(MAX_PREPARED_SKILL_BODY_BYTES + 1);
        let error =
            expand_skill_content_bounded("$ARGUMENTS", Some(&large_args), &context, &cancellation)
                .unwrap_err();
        assert!(matches!(error, SkillPreparationError::OutputTooLarge));
    }

    #[test]
    fn bounded_skill_preparation_observes_preexisting_cancellation() {
        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let error = expand_skill_content_bounded(
            "body",
            None,
            &SubstitutionContext::default(),
            &cancellation,
        )
        .unwrap_err();
        assert!(matches!(error, SkillPreparationError::Cancelled));
    }

    #[test]
    fn skill_envelope_escapes_attributes_and_preserves_body() {
        let name = "review\"<&";
        let args = "say \"hello\" <tag> & more";
        let body = "Raw <example> & **Markdown**";
        let block = build_skill_block(name, args, body);
        assert_eq!(
            block,
            "<skill name=\"review&quot;&lt;&amp;\" args=\"say &quot;hello&quot; &lt;tag&gt; &amp; more\">\nRaw <example> & **Markdown**\n</skill>"
        );
        assert_eq!(
            build_skill_block(name, "", body),
            "<skill name=\"review&quot;&lt;&amp;\">\nRaw <example> & **Markdown**\n</skill>"
        );
        let refs = [
            SkillRef {
                name,
                path: "/skills/\"<&/SKILL.md",
            },
            SkillRef {
                name,
                path: "/skills/\"<&/SKILL.md",
            },
        ];
        let info = build_skill_information(std::slice::from_ref(&block), &refs);
        let reference =
            "<skill name=\"review&quot;&lt;&amp;\" path=\"/skills/&quot;&lt;&amp;/SKILL.md\"/>";
        assert_eq!(info.matches(reference).count(), 1, "{info}");
        assert!(info.contains(&block));
    }

    #[test]
    fn test_escape_xml() {
        assert_eq!(escape_xml("hello"), "hello");
        assert_eq!(escape_xml("<script>"), "&lt;script&gt;");
        assert_eq!(escape_xml("a & b"), "a &amp; b");
        assert_eq!(escape_xml("say \"hi\""), "say &quot;hi&quot;");
    }

    #[test]
    fn test_extract_skill_body() {
        let content = r#"---
name: test
description: A test skill
---
This is the skill body.

It has multiple lines."#;

        let body = extract_skill_body(content);
        assert_eq!(body, "This is the skill body.\n\nIt has multiple lines.");
    }

    #[test]
    fn frontmatter_requires_complete_delimiter_lines() {
        for content in [
            "---not-frontmatter\nname: test\n---\nKeep this body",
            "---\nname: test\n---not-a-close\nKeep this body",
        ] {
            assert_eq!(extract_skill_body(content), content);
            assert!(
                super::super::discovery::parse_skill_frontmatter(content, Some("test")).is_err()
            );
        }
        for content in [
            "---\nname: test\n---\nBody",
            "---\r\nname: test\r\n---\r\nBody",
        ] {
            assert_eq!(extract_skill_body(content), "Body");
            assert!(
                super::super::discovery::parse_skill_frontmatter(content, Some("test")).is_ok()
            );
        }
        assert_eq!(extract_skill_body("---\nname: test\n---"), "");
    }

    #[test]
    fn test_extract_skill_body_no_frontmatter() {
        let content = "Just some content without frontmatter";
        let body = extract_skill_body(content);
        assert_eq!(body, content);
    }

    #[tokio::test]
    async fn empty_skill_snapshot_survives_disk_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "---\nname: empty\n---\n").unwrap();
        let skill = SkillInfo {
            name: "empty".into(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let frozen = load_skill_with_body(&skill).await.unwrap();
        std::fs::write(&path, "Changed after freezing").unwrap();
        assert_eq!(load_skill_content(&frozen).await.unwrap(), "");
        assert_eq!(
            load_skill_content(&skill).await.unwrap(),
            "Changed after freezing"
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(load_skill_content(&frozen).await.unwrap(), "");
        assert_eq!(frozen.body.as_deref(), Some(""));
    }

    #[tokio::test]
    async fn explicit_skill_body_read_accepts_file_at_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        let content = "x".repeat(MAX_SKILL_BODY_FILE_BYTES);
        std::fs::write(&path, &content).unwrap();
        let skill = SkillInfo {
            name: "at-limit".into(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };

        assert_eq!(load_skill_content(&skill).await.unwrap(), content);
        assert_eq!(
            load_skill_with_body(&skill).await.unwrap().body.as_deref(),
            Some(content.as_str())
        );
    }

    #[tokio::test]
    async fn explicit_skill_body_read_rejects_file_over_limit_without_partial_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "x".repeat(MAX_SKILL_BODY_FILE_BYTES + 1)).unwrap();
        let skill = SkillInfo {
            name: "over-limit".into(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };

        let content_error = load_skill_content(&skill).await.unwrap_err();
        assert!(content_error.contains(path.to_string_lossy().as_ref()));
        assert!(content_error.contains("1048576 bytes (1 MiB)"));

        let snapshot_error = load_skill_with_body(&skill).await.unwrap_err();
        assert!(snapshot_error.contains(path.to_string_lossy().as_ref()));
        assert!(snapshot_error.contains("1048576 bytes (1 MiB)"));
    }

    #[tokio::test]
    async fn explicit_skill_body_read_rejects_invalid_utf8_file_without_partial_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, b"valid-prefix\xfftrailing").unwrap();
        let skill = SkillInfo {
            name: "invalid-utf8".into(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };

        let content_error = load_skill_content(&skill).await.unwrap_err();
        assert!(content_error.contains("not valid UTF-8"), "{content_error}");
        assert!(
            !content_error.contains("valid-prefix"),
            "the read must not expose a valid prefix as partial content: {content_error}"
        );

        let snapshot_error = load_skill_with_body(&skill).await.unwrap_err();
        assert!(
            snapshot_error.contains("not valid UTF-8"),
            "{snapshot_error}"
        );
        assert!(
            !snapshot_error.contains("valid-prefix"),
            "the snapshot loader must not expose partial content: {snapshot_error}"
        );
    }

    #[tokio::test]
    async fn empty_preloaded_synthetic_body_is_authoritative() {
        let skill = SkillInfo {
            name: "empty".into(),
            path: "chat-product://empty".into(),
            body: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(load_skill_content(&skill).await.unwrap(), "");
    }

    #[tokio::test]
    async fn load_skill_content_trusts_preloaded_body_with_leading_hr() {
        let skill = SkillInfo {
            name: "hr-body".to_string(),
            display_name: None,
            description: "test".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "chat-product://hr-body".to_string(),
            scope: SkillScope::User,
            config_source: None,
            plugin_name: None,
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: true,
            paths: None,
            enabled: true,
            body: Some("---\n\nParagraph after a markdown HR.".to_string()),
        };
        let loaded = load_skill_content(&skill).await.unwrap();
        assert_eq!(loaded, "---\n\nParagraph after a markdown HR.");
    }

    #[tokio::test]
    async fn load_skill_content_rejects_synthetic_path_without_body() {
        let skill = SkillInfo {
            name: "pdf".to_string(),
            display_name: None,
            description: "test".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "chat-product://pdf".to_string(),
            scope: SkillScope::Server,
            config_source: None,
            plugin_name: None,
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: true,
            paths: None,
            enabled: true,
            body: None,
        };
        let err = load_skill_content(&skill).await.unwrap_err();
        assert!(err.contains("no preloaded body"), "{err}");
        assert!(err.contains("chat-product://pdf"), "{err}");
    }

    #[test]
    fn test_format_skill_name() {
        let skill = SkillInfo {
            name: "commit".to_string(),
            display_name: None,
            description: "test".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "/path".to_string(),
            scope: SkillScope::User,
            config_source: None,
            plugin_name: None,
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: false,
            paths: None,
            enabled: true,
            body: None,
        };
        assert_eq!(format_skill_name(&skill), "user:commit");

        let local_skill = SkillInfo {
            name: "build".to_string(),
            display_name: None,
            description: "test".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "/path".to_string(),
            scope: SkillScope::Local,
            config_source: None,
            plugin_name: None,
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: false,
            paths: None,
            enabled: true,
            body: None,
        };
        assert_eq!(format_skill_name(&local_skill), "local:build");
    }

    #[test]
    fn test_format_skill_name_plugin() {
        let skill = SkillInfo {
            name: "deploy".to_string(),
            display_name: None,
            description: "Deploy to staging".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "/path".to_string(),
            scope: SkillScope::Plugin,
            config_source: None,
            plugin_name: Some("my-plugin".to_string()),
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: false,
            paths: None,
            enabled: true,
            body: None,
        };
        // Plugin skills use plugin_name as prefix, not scope.
        assert_eq!(format_skill_name(&skill), "my-plugin:deploy");

        // Plugin skill without plugin_name falls back to scope.
        let mut no_name = skill.clone();
        no_name.plugin_name = None;
        assert_eq!(format_skill_name(&no_name), "plugin:deploy");
    }

    #[test]
    fn test_build_skill_message_exact_format() {
        let skill = SkillInfo {
            name: "commit".to_string(),
            display_name: None,
            description: "Create a git commit".to_string(),
            short_description: None,
            author: None,
            argument_hint: None,
            path: "/home/user/.grow/skills/commit/SKILL.md".to_string(),
            scope: SkillScope::User,
            config_source: None,
            plugin_name: None,
            plugin_version: None,
            plugin_root: None,
            plugin_data: None,
            allowed_tools: None,
            license: None,
            compatibility: None,
            metadata: None,

            user_invocable: true,
            disable_model_invocation: false,
            when_to_use: None,
            has_user_specified_description: false,
            paths: None,
            enabled: true,
            body: None,
        };

        let content = "# Git Commit Skill\n\nYou are helping the user create a commit.";
        let message = build_skill_message(&skill, content);

        // Assert the exact output so this breaks if any field or structural
        // detail changes (attribute order, newlines, tags).
        let expected = "\
<skill name=\"commit\" description=\"Create a git commit\" path=\"/home/user/.grow/skills/commit/SKILL.md\">
# Git Commit Skill

You are helping the user create a commit.
</skill>";
        assert_eq!(message, expected);
    }

    #[test]
    fn test_build_skill_message_special_chars_in_fields() {
        // Attribute values are escaped; the Markdown body stays verbatim.
        let skill = SkillInfo {
            name: "deploy-v2".to_string(),
            description: "Deploy \"staging\" & <prod>".to_string(),
            path: "/path/with spaces/SKILL.md".to_string(),
            ..SkillInfo::default()
        };

        let content = "Deploy instructions.";
        let message = build_skill_message(&skill, content);

        let expected = "\
<skill name=\"deploy-v2\" description=\"Deploy &quot;staging&quot; &amp; &lt;prod&gt;\" path=\"/path/with spaces/SKILL.md\">
Deploy instructions.
</skill>";
        assert_eq!(message, expected);
    }

    #[test]
    fn test_build_skill_message_empty_content() {
        let skill = SkillInfo {
            name: "empty".to_string(),
            description: "An empty skill".to_string(),
            path: "/skills/empty/SKILL.md".to_string(),
            ..SkillInfo::default()
        };

        let message = build_skill_message(&skill, "");

        let expected = "\
<skill name=\"empty\" description=\"An empty skill\" path=\"/skills/empty/SKILL.md\">

</skill>";
        assert_eq!(message, expected);
    }

    #[test]
    fn test_build_skill_message_multiline_content() {
        let skill = SkillInfo {
            name: "review".to_string(),
            description: "Review code".to_string(),
            path: "/repo/.grow/skills/review/SKILL.md".to_string(),
            ..SkillInfo::default()
        };

        let content = "# Code Review\n\nStep 1: Read the diff.\nStep 2: Check for bugs.\n\n## Checklist\n- Tests pass\n- No warnings";
        let message = build_skill_message(&skill, content);

        let expected = "\
<skill name=\"review\" description=\"Review code\" path=\"/repo/.grow/skills/review/SKILL.md\">
# Code Review

Step 1: Read the diff.
Step 2: Check for bugs.

## Checklist
- Tests pass
- No warnings
</skill>";
        assert_eq!(message, expected);
    }

    // ── apply_substitutions ─────────────────────────────────────────

    #[test]
    fn test_substitutions_arguments_full() {
        let mut content = "Run: $ARGUMENTS".to_string();
        apply_substitutions(
            &mut content,
            Some("fix typo"),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "Run: fix typo");
    }

    #[test]
    fn test_substitutions_indexed_arguments() {
        let mut content = "File: $ARGUMENTS[0], Action: $ARGUMENTS[1]".to_string();
        apply_substitutions(
            &mut content,
            Some("main.rs refactor"),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "File: main.rs, Action: refactor");
    }

    #[test]
    fn test_substitutions_shorthand_n() {
        let mut content = "Commit with message: $0".to_string();
        apply_substitutions(
            &mut content,
            Some("fix bug"),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "Commit with message: fix");
    }

    #[test]
    fn test_substitutions_skill_dir() {
        let mut content = "Config at ${SKILL_DIR}/config.json".to_string();
        apply_substitutions(
            &mut content,
            None,
            &SubstitutionContext {
                skill_dir: Some("/home/user/.grow/skills/deploy"),
                ..Default::default()
            },
        );
        assert_eq!(
            content,
            "Config at /home/user/.grow/skills/deploy/config.json"
        );
    }

    #[test]
    fn test_substitutions_missing_arg_index_becomes_empty() {
        let mut content = "Arg 0: $0, Arg 5: $5".to_string();
        apply_substitutions(
            &mut content,
            Some("only-one"),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "Arg 0: only-one, Arg 5: ");
    }

    #[test]
    fn test_no_substitutions_appends_suffix() {
        let mut content = "# Commit\n\nDo the commit.".to_string();
        apply_substitutions(
            &mut content,
            Some("fix bug"),
            &SubstitutionContext::default(),
        );
        assert_eq!(
            content,
            "# Commit\n\nDo the commit.\n\n**ARGUMENTS:** fix bug"
        );
    }

    #[test]
    fn test_no_substitutions_no_args_unchanged() {
        let mut content = "# Commit\n\nDo the commit.".to_string();
        apply_substitutions(&mut content, None, &SubstitutionContext::default());
        assert_eq!(content, "# Commit\n\nDo the commit.");
    }

    #[test]
    fn test_no_substitutions_empty_args_unchanged() {
        let mut content = "# Commit\n\nDo the commit.".to_string();
        apply_substitutions(&mut content, Some(""), &SubstitutionContext::default());
        assert_eq!(content, "# Commit\n\nDo the commit.");
    }

    #[test]
    fn test_session_id() {
        let mut content = "Session: ${SESSION_ID}".to_string();
        apply_substitutions(
            &mut content,
            None,
            &SubstitutionContext {
                session_id: Some("abc-123"),
                ..Default::default()
            },
        );
        assert_eq!(content, "Session: abc-123");
    }

    // ── plugin root/data substitution ───────────────────────────────

    #[test]
    fn test_plugin_root_and_data_substitution() {
        let mut content = "Root ${GROW_PLUGIN_ROOT}, data ${GROW_PLUGIN_DATA}".to_string();
        apply_substitutions(
            &mut content,
            None,
            &SubstitutionContext {
                plugin_root: Some("/plugins/vdc"),
                plugin_data: Some("/data/vdc"),
                ..Default::default()
            },
        );
        assert_eq!(content, "Root /plugins/vdc, data /data/vdc");
    }

    #[test]
    fn test_plugin_tokens_unchanged_when_root_none() {
        let mut content = "Root ${GROW_PLUGIN_ROOT}, data ${GROW_PLUGIN_DATA}".to_string();
        apply_substitutions(&mut content, None, &SubstitutionContext::default());
        assert_eq!(
            content,
            "Root ${GROW_PLUGIN_ROOT}, data ${GROW_PLUGIN_DATA}"
        );
    }

    #[test]
    fn test_plugin_token_with_args_appends_suffix() {
        // A path token expands, but with no argument token the args must still
        // be appended via the **ARGUMENTS:** suffix (not silently dropped).
        let mut content = "Run ${GROW_PLUGIN_ROOT}/tool.py".to_string();
        apply_substitutions(
            &mut content,
            Some("--flag"),
            &SubstitutionContext {
                plugin_root: Some("/plugins/vdc"),
                ..Default::default()
            },
        );
        assert_eq!(content, "Run /plugins/vdc/tool.py\n\n**ARGUMENTS:** --flag");
    }

    #[test]
    fn test_skill_dir_token_with_args_appends_suffix() {
        // Same rule for ${SKILL_DIR}: a metadata token expands, suffix still added.
        let mut content = "Config ${SKILL_DIR}/c.json".to_string();
        apply_substitutions(
            &mut content,
            Some("prod"),
            &SubstitutionContext {
                skill_dir: Some("/skills/deploy"),
                ..Default::default()
            },
        );
        assert_eq!(
            content,
            "Config /skills/deploy/c.json\n\n**ARGUMENTS:** prod"
        );
    }

    #[test]
    fn test_argument_token_with_path_token_no_suffix() {
        // When an argument token IS present, args expand inline and the path
        // token also expands; no **ARGUMENTS:** suffix is appended.
        let mut content = "Run ${GROW_PLUGIN_ROOT}/tool.py $ARGUMENTS".to_string();
        apply_substitutions(
            &mut content,
            Some("--flag"),
            &SubstitutionContext {
                plugin_root: Some("/plugins/vdc"),
                ..Default::default()
            },
        );
        assert_eq!(content, "Run /plugins/vdc/tool.py --flag");
    }

    // ── >9 indexed arguments ────────────────────────────────────────

    #[test]
    fn test_more_than_10_indexed_args() {
        let mut content = "Arg 12: $12".to_string();
        let many_args = "a b c d e f g h i j k l the-twelfth";
        apply_substitutions(
            &mut content,
            Some(many_args),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "Arg 12: the-twelfth");
    }

    // ── Mixed variables ─────────────────────────────────────────────

    #[test]
    fn test_mixed_arguments_and_skill_dir() {
        let mut content = "Deploy $0 from ${SKILL_DIR}. Full: $ARGUMENTS".to_string();
        apply_substitutions(
            &mut content,
            Some("staging --force"),
            &SubstitutionContext {
                skill_dir: Some("/skills/deploy"),
                ..Default::default()
            },
        );
        assert_eq!(
            content,
            "Deploy staging from /skills/deploy. Full: staging --force"
        );
    }

    #[test]
    fn substitutions_preserve_inserted_token_text() {
        let ctx = SubstitutionContext {
            skill_dir: Some("/dir/${SESSION_ID}"),
            session_id: Some("real-session"),
            ..Default::default()
        };
        for (template, args, expected) in [
            ("$ARGUMENTS", Some("${SESSION_ID}"), "${SESSION_ID}"),
            ("$ARGUMENTS[1]", Some("first $0"), "$0"),
            ("${SKILL_DIR}", None, "/dir/${SESSION_ID}"),
            ("$ARGUMENTS[1000000]", Some("first"), ""),
        ] {
            let mut content = template.to_owned();
            apply_substitutions(&mut content, args, &ctx);
            assert_eq!(content, expected, "template: {template}");
        }
    }

    #[test]
    fn test_unknown_dollar_tokens_left_unchanged() {
        let mut content = "Price: $100, var: ${UNKNOWN}".to_string();
        apply_substitutions(&mut content, None, &SubstitutionContext::default());
        assert_eq!(content, "Price: $100, var: ${UNKNOWN}");
    }

    #[test]
    fn test_dollar_amount_does_not_suppress_suffix() {
        // $100 should NOT trigger substitution mode — args should still
        // be appended as **ARGUMENTS:** suffix.
        let mut content = "Price: $100 per unit.".to_string();
        apply_substitutions(
            &mut content,
            Some("deploy staging"),
            &SubstitutionContext::default(),
        );
        assert_eq!(
            content,
            "Price: $100 per unit.\n\n**ARGUMENTS:** deploy staging"
        );
    }

    #[test]
    fn test_real_substitution_suppresses_suffix() {
        // When $ARGUMENTS is present, args are expanded inline
        // and **ARGUMENTS:** suffix is NOT appended.
        let mut content = "Run: $ARGUMENTS (cost: $100)".to_string();
        apply_substitutions(
            &mut content,
            Some("deploy"),
            &SubstitutionContext::default(),
        );
        assert_eq!(content, "Run: deploy (cost: $100)");
    }

    // ── extract_skill_display_text ──────────────────────────────────

    #[test]
    fn extract_skill_with_args() {
        let input = "<command-name>implement</command-name>\n\
                      <command-message>/implement</command-message>\n\
                      <command-args>fix the rendering bug</command-args>";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/implement fix the rendering bug".to_string()),
        );
    }

    #[test]
    fn extract_skill_without_args() {
        let input = "<command-name>deploy</command-name>\n\
                      <command-message>/deploy</command-message>";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/deploy".to_string()),
        );
    }

    #[test]
    fn extract_skill_empty_args() {
        let input = "<command-name>commit</command-name>\n\
                      <command-message>/commit</command-message>\n\
                      <command-args>  </command-args>";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/commit".to_string()),
        );
    }

    #[test]
    fn extract_skill_qualified_name() {
        let input = "<command-name>local:compact</command-name>\n\
                      <command-message>/local:compact</command-message>";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/local:compact".to_string()),
        );
    }

    #[test]
    fn extract_skill_returns_none_for_plain_text() {
        assert_eq!(extract_skill_display_text("just a normal message"), None);
    }

    #[test]
    fn extract_skill_returns_none_for_empty_text() {
        assert_eq!(extract_skill_display_text(""), None);
    }

    #[test]
    fn extract_skill_partial_xml_no_command_message() {
        let input = "<command-name>deploy</command-name>";
        assert_eq!(extract_skill_display_text(input), Some("/deploy".into()));
    }

    #[test]
    fn extract_skill_partial_xml_unclosed_command_message() {
        let input = "<command-name>deploy</command-name>\n\
                      <command-message>/deploy";
        // <command-message> present but unclosed — falls back to <command-name>.
        assert_eq!(extract_skill_display_text(input), Some("/deploy".into()));
    }

    #[test]
    fn extract_skill_name_only_with_args() {
        let input = "<command-name>review</command-name>\n\
                      <command-args>198653</command-args>";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/review 198653".into())
        );
    }

    #[test]
    fn extract_skill_truncated_args_no_close_tag() {
        // Generated display titles can truncate mid-args, losing </command-args>.
        let input = "<command-name>implement</command-name> \
                      <command-message>/implement</command-message> \
                      <command-args>there are still 2 issues * the reverse";
        assert_eq!(
            extract_skill_display_text(input),
            Some("/implement there are still 2 issues * the reverse".into())
        );
    }

    #[test]
    fn extract_skill_empty_command_message_falls_back_to_name() {
        let input = "<command-name>deploy</command-name>\n\
                      <command-message></command-message>";
        assert_eq!(extract_skill_display_text(input), Some("/deploy".into()));
    }

    #[test]
    fn extract_skill_empty_command_name_returns_none() {
        let input = "<command-name></command-name>";
        assert_eq!(extract_skill_display_text(input), None);
    }

    // ── build_skill_block ───────────────────────────────────────────

    #[test]
    fn test_build_skill_block_with_args() {
        let block = build_skill_block("commit", "fix typo", "# Commit\n\nMake a commit.");
        let expected = "\
<skill name=\"commit\" args=\"fix typo\">
# Commit

Make a commit.
</skill>";
        assert_eq!(block, expected);
    }

    #[test]
    fn test_build_skill_block_without_args() {
        let block = build_skill_block("review", "", "# Review\n\nReview code.");
        let expected = "\
<skill name=\"review\">
# Review

Review code.
</skill>";
        assert_eq!(block, expected);
    }

    // ── build_skill_information ─────────────────────────────────────

    #[test]
    fn test_build_skill_information_single() {
        let blocks = vec![build_skill_block("commit", "fix typo", "Body here.")];
        let refs = vec![SkillRef {
            name: "commit",
            path: "/home/user/.grow/skills/commit/SKILL.md",
        }];
        let result = build_skill_information(&blocks, &refs);
        assert!(result.starts_with("<skill_information>\n"));
        assert!(result.ends_with("\n</skill_information>"));
        assert!(result.contains("<skills_referenced>\n"));
        assert!(
            result.contains(
                "<skill name=\"commit\" path=\"/home/user/.grow/skills/commit/SKILL.md\"/>"
            )
        );
        assert!(result.contains("<skill name=\"commit\" args=\"fix typo\">"));
    }

    #[test]
    fn test_build_skill_information_multi() {
        let blocks = vec![
            build_skill_block("review", "fix auth", "Review body."),
            build_skill_block("lint", "--strict", "Lint body."),
        ];
        let refs = vec![
            SkillRef {
                name: "review",
                path: "/project/.grow/skills/review/SKILL.md",
            },
            SkillRef {
                name: "lint",
                path: "/project/.grow/skills/lint/SKILL.md",
            },
        ];
        let result = build_skill_information(&blocks, &refs);
        assert!(result.starts_with("<skill_information>\n"));
        assert!(result.contains("<skills_referenced>\n"));
        assert!(result.contains("<skill name=\"review\" path="));
        assert!(result.contains("<skill name=\"lint\" path="));
        assert!(result.contains("<skill name=\"review\" args=\"fix auth\">"));
        assert!(result.contains("<skill name=\"lint\" args=\"--strict\">"));
    }

    #[test]
    fn test_build_skill_information_deduplicates_refs() {
        let blocks = vec![
            build_skill_block("art", "a", "Body A."),
            build_skill_block("art", "b", "Body B."),
        ];
        let refs = vec![
            SkillRef {
                name: "art",
                path: "/skills/art/SKILL.md",
            },
            SkillRef {
                name: "art",
                path: "/skills/art/SKILL.md",
            },
        ];
        let result = build_skill_information(&blocks, &refs);
        // The path should appear only once in <skills_referenced>.
        assert_eq!(
            result
                .matches("<skill name=\"art\" path=\"/skills/art/SKILL.md\"/>")
                .count(),
            1,
            "duplicate refs should be deduplicated: {result}"
        );
        // Both <skill> content blocks still present.
        assert_eq!(result.matches("<skill name=\"art\" args=").count(), 2);
    }

    #[test]
    fn test_build_skill_information_empty() {
        let result = build_skill_information(&[], &[]);
        assert_eq!(result, "");
    }

    // ── resolve_skill_internal_links ────────────────────────────────

    #[test]
    fn internal_link_title_matching_destination_stays_literal() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        std::fs::write(root.join("guide.md"), "guide").unwrap();
        for (body, expected) in [
            (
                "[guide](guide.md \"guide.md\")".to_owned(),
                format!("[guide]({}/guide.md \"guide.md\")", root.display()),
            ),
            (
                "[guide][ref]\n\n[ref]: guide.md \"guide.md\"".to_owned(),
                format!(
                    "[guide][ref]\n\n[ref]: {}/guide.md \"guide.md\"",
                    root.display()
                ),
            ),
        ] {
            assert_eq!(resolve_skill_internal_links(&body, &root), expected);
        }
    }

    #[test]
    fn internal_link_resolution_preserves_labels_code_and_nested_images() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        std::fs::write(root.join("guide.md"), "guide").unwrap();
        let target = root.join("guide.md").display().to_string();
        for (body, expected) in [
            (
                "[guide.md](guide.md \"guide.md\")".to_owned(),
                format!("[guide.md]({target} \"guide.md\")"),
            ),
            (
                "[`fake](guide.md)` label](guide.md)".to_owned(),
                format!("[`fake](guide.md)` label]({target})"),
            ),
            ("[](guide.md)".to_owned(), format!("[]({target})")),
            (
                "[![image](guide.md)](guide.md)".to_owned(),
                format!("[![image]({target})]({target})"),
            ),
            (
                "[guide.md]\n\n[guide.md]: <guide.md> \"guide.md\"".to_owned(),
                format!("[guide.md]\n\n[guide.md]: <{target}> \"guide.md\""),
            ),
            (
                "`[guide](guide.md)`".to_owned(),
                "`[guide](guide.md)`".to_owned(),
            ),
        ] {
            assert_eq!(
                resolve_skill_internal_links(&body, &root),
                expected,
                "{body}"
            );
        }
    }

    #[test]
    fn internal_link_resolution_keeps_escaped_destinations_parseable() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap().join("skill root");
        std::fs::create_dir(&root).unwrap();
        for (file, body) in [
            ("guide(1).md", r"[guide](guide\(1\).md)"),
            ("a&b.md", "[guide](a&amp;b.md)"),
            ("with space.md", "[guide](<with space.md>)"),
        ] {
            std::fs::write(root.join(file), "guide").unwrap();
            let resolved = resolve_skill_internal_links(body, &root);
            let destinations: Vec<_> = pulldown_cmark::Parser::new(&resolved)
                .filter_map(|event| match event {
                    pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link {
                        dest_url, ..
                    }) => Some(dest_url.into_string()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                destinations,
                vec![root.join(file).display().to_string()],
                "{resolved}"
            );
        }
    }

    #[test]
    fn resolve_internal_links_blocks_path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join("skills").join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(tmp.path().join("secret.md"), "secret").unwrap();

        let body = "See [escape](../../secret.md) here.";
        let result = resolve_skill_internal_links(body, &skill_dir);
        assert_eq!(result, body);
    }

    #[test]
    fn resolve_internal_links_supports_fragments_percent_encoding_and_preserves_absolute() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let skill_dir = root.join("skills").join("impeccable");
        let refs = skill_dir.join("reference");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::write(refs.join("routing.md"), "# Workflow Questions").unwrap();
        std::fs::write(refs.join("my guide.md"), "# My Guide").unwrap();
        std::fs::write(refs.join("file#literal.md"), "# Literal Hash").unwrap();
        std::fs::write(root.join("outside.md"), "# Outside").unwrap();

        let routing_abs = refs.join("routing.md").display().to_string();
        let spaced_abs = refs.join("my guide.md").display().to_string();
        let literal_hash_abs = refs.join("file#literal.md").display().to_string();

        let body = format!(
            "- [Workflow](reference/routing.md#workflow-questions)\n\
             - [Top](#top)\n\
             - [Spaced](reference/my%20guide.md#sec)\n\
             - [LiteralHash](reference/file#literal.md)\n\
             - [Abs]({routing_abs}#already-abs)\n\
             - [Web](https://example.com/reference/routing.md#top)\n\
             - [Escape](../../outside.md#leak)\n\
             - [PctEscape](%2e%2e/%2e%2e/outside.md)\n"
        );
        let resolved = resolve_skill_internal_links(&body, &skill_dir);

        assert!(
            resolved.contains(&format!("[Workflow]({routing_abs}#workflow-questions)")),
            "expected fragment link rewritten, got:\n{resolved}"
        );
        assert!(resolved.contains("[Top](#top)"));
        assert!(
            resolved.contains(&format!("[Spaced](<{spaced_abs}#sec>)")),
            "expected percent-decoded spaced path wrapped in angle brackets with fragment, got:\n{resolved}"
        );
        assert!(
            resolved.contains(&format!("[LiteralHash]({literal_hash_abs})")),
            "literal filename with # must win over fragment splitting, got:\n{resolved}"
        );
        assert!(
            resolved.contains(&format!("[Abs]({routing_abs}#already-abs)")),
            "already-absolute destination with fragment must remain untouched, got:\n{resolved}"
        );
        assert!(resolved.contains("[Web](https://example.com/reference/routing.md#top)"));
        assert!(resolved.contains("[Escape](../../outside.md#leak)"));
        assert!(resolved.contains("[PctEscape](%2e%2e/%2e%2e/outside.md)"));
    }

    #[test]
    fn expand_static_skill_tokens_bounded_single_pass_and_enforces_cap() {
        let skill = SkillInfo {
            name: "deploy".into(),
            path: "/skills/${GROW_PLUGIN_ROOT}/SKILL.md".into(),
            plugin_root: Some("/plugin/root".into()),
            plugin_data: Some("/plugin/data".into()),
            ..Default::default()
        };

        let body = "dir=${SKILL_DIR} root=${GROW_PLUGIN_ROOT} data=${GROW_PLUGIN_DATA} args=$ARGUMENTS p0=$0 sid=${SESSION_ID}";
        let out = expand_static_skill_tokens_bounded(body, &skill, 4096).unwrap();
        assert_eq!(
            out,
            "dir=/skills/${GROW_PLUGIN_ROOT} root=/plugin/root data=/plugin/data args=$ARGUMENTS p0=$0 sid=${SESSION_ID}",
            "inserted SKILL_DIR containing another token must NOT cascade and invocation tokens must stay untouched"
        );

        let err = expand_static_skill_tokens_bounded("${SKILL_DIR}${SKILL_DIR}", &skill, 16)
            .unwrap_err();
        assert!(err.contains("exceeds the maximum body size"));
    }

    #[test]
    fn skill_base_dir_handles_absolute_relative_bare_and_synthetic_paths() {
        let cwd = std::env::current_dir().unwrap();
        let abs = SkillInfo {
            path: "/opt/skills/foo/./SKILL.md".into(),
            ..Default::default()
        };
        assert_eq!(
            skill_base_dir(&abs),
            Some(std::path::PathBuf::from("/opt/skills/foo"))
        );

        let bare = SkillInfo {
            path: "SKILL.md".into(),
            ..Default::default()
        };
        assert_eq!(skill_base_dir(&bare), Some(normalize_cur_dir_components(&cwd)));

        let dotted = SkillInfo {
            path: "./SKILL.md".into(),
            ..Default::default()
        };
        assert_eq!(skill_base_dir(&dotted), Some(normalize_cur_dir_components(&cwd)));

        let synth = SkillInfo {
            path: "bundled://skill/SKILL.md".into(),
            ..Default::default()
        };
        assert_eq!(skill_base_dir(&synth), None);

        let empty = SkillInfo {
            path: String::new(),
            ..Default::default()
        };
        assert_eq!(skill_base_dir(&empty), None);
    }

    #[test]
    fn load_skill_body_for_catalog_sync_prepares_links_tokens_and_bounds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let skill_dir = root.join("se");
        std::fs::create_dir_all(skill_dir.join("references")).unwrap();
        std::fs::write(skill_dir.join("references/rust.md"), "# Rust").unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: se\ndescription: SE rules\n---\n\nSee [Rust](references/rust.md#borrow) and `${SKILL_DIR}/scripts/check.py` and $ARGUMENTS.\n",
        )
        .unwrap();

        let skill = SkillInfo {
            name: "se".into(),
            description: "SE rules".into(),
            path: skill_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        let body = load_skill_body_for_catalog_sync(&skill).unwrap();
        assert!(!body.contains("description: SE rules"), "frontmatter must be stripped");
        assert!(body.contains(&format!(
            "[Rust]({}#borrow)",
            skill_dir.join("references/rust.md").display()
        )));
        assert!(body.contains(&format!("`{}/scripts/check.py`", skill_dir.display())));
        assert!(body.contains("$ARGUMENTS"));

        // Oversized (> 1 MiB) file must fail closed.
        let big_dir = root.join("big");
        std::fs::create_dir_all(&big_dir).unwrap();
        std::fs::write(big_dir.join("SKILL.md"), "a".repeat(MAX_SKILL_BODY_FILE_BYTES + 1))
            .unwrap();
        let big_skill = SkillInfo {
            name: "big".into(),
            path: big_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        assert!(load_skill_body_for_catalog_sync(&big_skill).is_err());

        // Preloaded empty snapshot is preserved.
        let snapshot = SkillInfo {
            name: "snap".into(),
            path: "bundled://snap".into(),
            body: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(load_skill_body_for_catalog_sync(&snapshot).unwrap(), "");

        // Synthetic skill without preloaded body fails closed.
        let synth_no_body = SkillInfo {
            name: "synth-missing".into(),
            path: "bundled://synth-missing".into(),
            body: None,
            ..Default::default()
        };
        assert!(load_skill_body_for_catalog_sync(&synth_no_body).is_err());

        // Invalid UTF-8 file fails closed.
        let bad_utf8_dir = root.join("bad-utf8");
        std::fs::create_dir_all(&bad_utf8_dir).unwrap();
        std::fs::write(bad_utf8_dir.join("SKILL.md"), [0xffu8, 0xfe, 0x00]).unwrap();
        let bad_utf8_skill = SkillInfo {
            name: "bad-utf8".into(),
            path: bad_utf8_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        assert!(load_skill_body_for_catalog_sync(&bad_utf8_skill).is_err());

        // ${SKILL_DIR} expansion bomb exceeding 1 MiB fails closed via load_skill_body_for_catalog_sync.
        let bomb_dir = root.join("very-long-directory-name-for-static-token-expansion-bomb-check");
        std::fs::create_dir_all(&bomb_dir).unwrap();
        // "${SKILL_DIR}" is 12 bytes; bomb_dir is >64 bytes, so 30_000 copies is ~360 KB on disk
        // but expands to > 1.8 MiB (> 1 MiB cap).
        std::fs::write(bomb_dir.join("SKILL.md"), "${SKILL_DIR}".repeat(30_000)).unwrap();
        let bomb_skill = SkillInfo {
            name: "bomb".into(),
            path: bomb_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        assert!(load_skill_body_for_catalog_sync(&bomb_skill).is_err());

        // ${SKILL_DIR} expands before link resolution without cascading into ${GROW_PLUGIN_ROOT},
        // and already-expanded absolute link with #sec stays untouched.
        let nocasc_dir = root.join("${GROW_PLUGIN_ROOT}");
        std::fs::create_dir_all(nocasc_dir.join("references")).unwrap();
        std::fs::write(nocasc_dir.join("references/rust.md"), "# Rust").unwrap();
        std::fs::write(
            nocasc_dir.join("SKILL.md"),
            "---\nname: nocasc\n---\n[Ref](${SKILL_DIR}/references/rust.md#sec) and [Rel](references/rust.md#ok)\n",
        )
        .unwrap();
        let nocasc_skill = SkillInfo {
            name: "nocasc".into(),
            path: nocasc_dir.join("SKILL.md").display().to_string(),
            plugin_root: Some("/should/not/cascade".into()),
            ..Default::default()
        };
        let nocasc_body = load_skill_body_for_catalog_sync(&nocasc_skill).unwrap();
        assert!(
            !nocasc_body.contains("/should/not/cascade"),
            "expanded SKILL_DIR must not cascade into GROW_PLUGIN_ROOT: {nocasc_body}"
        );
        assert!(nocasc_body.contains(&format!(
            "[Ref]({}/references/rust.md#sec)",
            nocasc_dir.display()
        )));
        assert!(nocasc_body.contains(&format!(
            "[Rel]({}#ok)",
            nocasc_dir.join("references/rust.md").display()
        )));
    }

    #[tokio::test]
    async fn load_preloaded_skill_content_matches_static_preparation_and_rejects_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let skill_dir = root.join("preload");
        std::fs::create_dir_all(skill_dir.join("references")).unwrap();
        std::fs::write(skill_dir.join("references/guide.md"), "# Guide").unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: preload\n---\nRead [Guide](./references/guide.md#intro) in `${SKILL_DIR}`.\n",
        )
        .unwrap();
        let skill = SkillInfo {
            name: "preload".into(),
            path: skill_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        let loaded = load_preloaded_skill_content(&skill).await.unwrap();
        assert!(loaded.contains(&format!(
            "[Guide]({}#intro)",
            skill_dir.join("references/guide.md").display()
        )));
        assert!(!loaded.contains("/./"), "redundant . segment must be stripped: {loaded}");
        assert!(loaded.contains(&format!("`{}`", skill_dir.display())));

        let synth_missing = SkillInfo {
            name: "synth".into(),
            path: "bundled://synth".into(),
            ..Default::default()
        };
        assert!(load_preloaded_skill_content(&synth_missing).await.is_err());
    }

    #[test]
    fn resolve_skill_internal_links_security_edges_curdir_percent_control_and_bounds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let skill_dir = root.join("edge-skill");
        let ref_dir = skill_dir.join("reference");
        std::fs::create_dir_all(&ref_dir).unwrap();
        std::fs::write(ref_dir.join("routing.md"), "# Routing").unwrap();
        std::fs::write(ref_dir.join("100%20literal.md"), "# Literal Percent").unwrap();
        std::fs::write(root.join("outside.md"), "# Secret").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("outside.md"), ref_dir.join("escape_link.md"))
                .unwrap();
            std::os::unix::fs::symlink(root.join("outside.md"), ref_dir.join("link out.md"))
                .unwrap();
        }

        let body = "\
- [DotRel](./reference/routing.md)
- [DotFrag](./reference/routing.md#borrow)
- [SelfDot](.)
- [LitPct](reference/100%20literal.md)
- [BadPct1](reference/routing%2.md)
- [BadPct2](reference/routing%ZZ.md)
- [NulPct](reference/routing%00.md)
- [LfPct](reference/routing%0A.md)
- [CrPct](reference/routing%0D.md)
- [BadUtf8](reference/%FF.md)
- [PctRootUnix](%2Fetc/passwd)
- [PctRootWin](%5Cwindows/system32)
- [RootSlash](/reference/routing.md#top)
- [RootBackslash](\\reference\\routing.md)
- [DriveRel](C:reference/routing.md)
- [PctDriveRel](C%3Areference/routing.md)
- [EntityNewline](reference/routing.md#top&#10;injected)
- [SymBare](reference/escape_link.md)
- [SymFrag](reference/escape_link.md#sec)
- [SymPct](reference/link%20out.md)
";

        let resolved = resolve_skill_internal_links(body, &skill_dir);
        let routing_abs = ref_dir.join("routing.md").display().to_string();
        let lit_pct_abs = ref_dir.join("100%20literal.md").display().to_string();

        // Redundant `.` segments stripped cleanly.
        assert!(
            resolved.contains(&format!("[DotRel]({routing_abs})")),
            "expected ./ stripped: {resolved}"
        );
        assert!(
            resolved.contains(&format!("[DotFrag]({routing_abs}#borrow)")),
            "expected ./ stripped with fragment: {resolved}"
        );
        assert!(
            resolved.contains(&format!("[SelfDot]({})", skill_dir.display())),
            "expected `.` resolved cleanly without trailing /. : {resolved}"
        );
        assert!(!resolved.contains("/./"), "no /./ may remain: {resolved}");

        // Literal `%` filename wins.
        assert!(resolved.contains(&format!("[LitPct]({lit_pct_abs})")));

        // Malformed percent, control bytes, invalid UTF-8, rooted/drive-relative, entity newline,
        // and symlinks pointing outside skill_dir MUST remain untouched.
        for untouched in [
            "[BadPct1](reference/routing%2.md)",
            "[BadPct2](reference/routing%ZZ.md)",
            "[NulPct](reference/routing%00.md)",
            "[LfPct](reference/routing%0A.md)",
            "[CrPct](reference/routing%0D.md)",
            "[BadUtf8](reference/%FF.md)",
            "[PctRootUnix](%2Fetc/passwd)",
            "[PctRootWin](%5Cwindows/system32)",
            "[RootSlash](/reference/routing.md#top)",
            "[RootBackslash](\\reference\\routing.md)",
            "[DriveRel](C:reference/routing.md)",
            "[PctDriveRel](C%3Areference/routing.md)",
            "[EntityNewline](reference/routing.md#top&#10;injected)",
            "[SymBare](reference/escape_link.md)",
            "[SymFrag](reference/escape_link.md#sec)",
            "[SymPct](reference/link%20out.md)",
        ] {
            assert!(
                resolved.contains(untouched),
                "expected `{untouched}` to stay untouched, got:\n{resolved}"
            );
        }

        // Verify rewritten markdown parses cleanly with pulldown_cmark without breaking links.
        let mut parsed_urls = Vec::new();
        for ev in pulldown_cmark::Parser::new(&resolved) {
            if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) = ev {
                parsed_urls.push(dest_url.into_string());
            }
        }
        assert!(parsed_urls.iter().any(|u| u == &routing_abs));
        assert!(parsed_urls.iter().any(|u| u == &format!("{routing_abs}#borrow")));
        assert!(parsed_urls.iter().any(|u| u == &lit_pct_abs));

        // Relative skill_dir (genuinely relative, without mutating process cwd) anchors cleanly
        // to an absolute path without redundant `.` segments.
        let cwd = std::env::current_dir().unwrap();
        let rel_dir = if let Ok(stripped) = skill_dir.strip_prefix(&cwd) {
            std::path::PathBuf::from(".").join(stripped)
        } else {
            let mut rel = std::path::PathBuf::new();
            for comp in cwd.components() {
                if matches!(comp, std::path::Component::Normal(_)) {
                    rel.push("..");
                }
            }
            for comp in skill_dir.components() {
                if matches!(comp, std::path::Component::Normal(_)) {
                    rel.push(comp.as_os_str());
                }
            }
            rel
        };
        assert!(rel_dir.is_relative(), "test fixture must be a relative path: {rel_dir:?}");
        if !cfg!(windows) || rel_dir.exists() {
            let rel_resolved =
                resolve_skill_internal_links("[R](./reference/routing.md#h)", &rel_dir);
            let rel_url = pulldown_cmark::Parser::new(&rel_resolved)
                .find_map(|ev| match ev {
                    pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                        Some(dest_url.into_string())
                    }
                    _ => None,
                })
                .expect("rewritten relative link must parse");
            let (rel_path_part, rel_frag) = rel_url.split_once('#').expect("fragment preserved");
            assert_eq!(rel_frag, "h");
            assert!(
                std::path::Path::new(rel_path_part).is_absolute(),
                "relative skill_dir must anchor to an absolute link path: {rel_path_part}"
            );
            assert!(
                !rel_path_part.contains("/./"),
                "no /./ in anchored path: {rel_path_part}"
            );
            assert_eq!(
                dunce::canonicalize(rel_path_part).unwrap(),
                ref_dir.join("routing.md")
            );
        }

        // Bounded link resolution fails closed before allocating when links amplify beyond cap.
        let tiny_file = skill_dir.join("a");
        std::fs::write(&tiny_file, "x").unwrap();
        let amplified = "[](a)".repeat(100);
        let err = resolve_skill_internal_links_bounded(&amplified, &skill_dir, Some(1024))
            .unwrap_err();
        assert!(err.contains("exceed the maximum body size"));

        // prepare_static_skill_body enforces the 1 MiB cap against link amplification too.
        // Derive repeats from the actual anchored target path length so short Linux `/tmp`
        // paths and longer macOS `/var/folders/...` paths both stay well under 1 MiB raw on
        // disk while deterministically exceeding `MAX_SKILL_BODY_FILE_BYTES` after expansion.
        let anchored_tiny_len = skill_dir.join("a").display().to_string().len();
        let expanded_entry_len = "[]()".len() + anchored_tiny_len;
        let repeats = MAX_SKILL_BODY_FILE_BYTES / expanded_entry_len + 1_000;
        let link_bomb = "[](a)".repeat(repeats);
        assert!(
            link_bomb.len() < MAX_SKILL_BODY_FILE_BYTES,
            "raw link_bomb must remain below MAX_SKILL_BODY_FILE_BYTES so amplification triggers the cap"
        );
        let skill_with_bomb = SkillInfo {
            name: "link-bomb".into(),
            path: skill_dir.join("SKILL.md").display().to_string(),
            ..Default::default()
        };
        let bomb_err = prepare_static_skill_body(&link_bomb, &skill_with_bomb)
            .expect_err("expanded link bomb must fail closed against 1 MiB cap");
        assert!(
            bomb_err.contains("exceed the maximum body size"),
            "unexpected error for link bomb: {bomb_err}"
        );
    }
}
