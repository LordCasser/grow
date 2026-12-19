//! In-app how-to documentation data (embedded markdown).
//!
//! Single source of truth: two static arrays (`USER_GUIDE`, `REFERENCE_DOCS`)
//! hold every doc. All lookups and picker entries borrow those arrays.

/// A compile-time document entry. All fields are `&'static str`.
#[derive(Debug)]
pub struct Doc {
    pub filename: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub content: &'static str,
}

// ── Static doc tables ────────────────────────────────────────────────────────

macro_rules! guide {
    ($file:literal, $title:literal, $desc:literal) => {
        Doc {
            filename: $file,
            title: $title,
            description: $desc,
            content: include_str!(concat!("../docs/user-guide/", $file)),
        }
    };
}

pub static USER_GUIDE: &[Doc] = &[
    guide!(
        "01-getting-started.md",
        "Getting Started",
        "Installation, first launch, and basic interaction"
    ),
    guide!(
        "02-authentication.md",
        "Authentication",
        "Provider API keys, environment variables, and local endpoints"
    ),
    guide!(
        "03-keyboard-shortcuts.md",
        "Keyboard Shortcuts",
        "Complete reference for all TUI key bindings"
    ),
    guide!(
        "04-slash-commands.md",
        "Slash Commands",
        "All / commands, including behaviors, goals, and session tools"
    ),
    guide!(
        "05-configuration.md",
        "Configuration",
        "config.toml, [pager] appearance, environment variables, file locations"
    ),
    guide!(
        "06-theming.md",
        "Theming and Appearance",
        "Themes, color support, [pager] appearance customization"
    ),
    guide!(
        "07-mcp-servers.md",
        "MCP Servers",
        "Setting up external tool integrations via MCP"
    ),
    guide!(
        "08-skills.md",
        "Skills",
        "Creating and using reusable prompt packages"
    ),
    guide!(
        "10-hooks.md",
        "Hooks",
        "Project lifecycle scripts for pre/post tool-use events"
    ),
    guide!(
        "11-custom-models.md",
        "Custom Models",
        "BYOK, Ollama, OpenAI-compatible endpoints"
    ),
    guide!(
        "12-project-rules.md",
        "Project Rules (AGENTS.md)",
        "Per-directory instructions and precedence rules"
    ),
    guide!(
        "14-headless-mode.md",
        "Headless Mode and Scripting",
        "Non-interactive CLI for automation and CI/CD"
    ),
    guide!(
        "16-subagents.md",
        "Subagents",
        "Spawning parallel child agents with specialized roles"
    ),
    guide!(
        "17-sessions.md",
        "Session Management",
        "Save, load, resume, rewind, and compact sessions"
    ),
    guide!(
        "18-sandbox.md",
        "Sandbox Mode",
        "OS-level filesystem and network isolation"
    ),
    guide!(
        "19-plan-mode.md",
        "Plan Mode",
        "Structured planning with approval dialogs"
    ),
    guide!(
        "20-background-tasks.md",
        "Background Tasks and Monitoring",
        "Background commands, /loop, monitor, scheduler"
    ),
    guide!(
        "21-terminal-support.md",
        "Terminal Support and Troubleshooting",
        "tmux, Byobu, Zellij, SSH, truecolor, clipboard, and diagnostics"
    ),
    guide!(
        "22-permissions-and-safety.md",
        "Permissions and Safety",
        "Modes, authorization order, allow/ask/deny rules, matching, and hooks"
    ),
    guide!(
        "23-dashboard.md",
        "Agent Dashboard",
        "Live multi-session roster: peek, dispatch, pin, stop, and search"
    ),
    guide!(
        "24-monitoring-usage.md",
        "Local Diagnostics and Usage",
        "Inspect local logs and usage without telemetry uploads"
    ),
    guide!(
        "25-custom-logo.md",
        "Customizing the Grow Logo",
        "Replace the built-in character-art logo with UTF-8 files"
    ),
];

/// Non-user-guide reference docs. Separate from USER_GUIDE because they
/// live under `docs/` (not `docs/user-guide/`), are not extracted to disk,
/// and do not follow the NN-*.md managed naming pattern. Bundled via
/// `include_str!` so they are available at runtime without a docs path.
static REFERENCE_DOCS: &[Doc] = &[Doc {
    filename: "custom-hooks.md",
    title: "Creating Custom Hooks",
    description: "Writing your own hooks and matchers",
    content: include_str!("../docs/custom-hooks.md"),
}];

// ── Public API ───────────────────────────────────────────────────────────────

/// Every bundled document in display order.
pub fn all_docs() -> impl Iterator<Item = &'static Doc> {
    USER_GUIDE.iter().chain(REFERENCE_DOCS.iter())
}

/// Find a doc by title (case-insensitive). Returns the static entry.
pub fn find_doc(title: &str) -> Option<&'static Doc> {
    all_docs().find(|d| d.title.eq_ignore_ascii_case(title))
}

/// All doc titles, zero allocation.
pub fn all_titles() -> impl Iterator<Item = &'static str> {
    all_docs().map(|d| d.title)
}

/// Returns the content of a how-to document by exact title match (case-insensitive).
pub fn get_howto_doc(title: &str) -> Option<&'static str> {
    find_doc(title).map(|d| d.content)
}

/// Returns a list of available how-to titles for the model to choose from.
pub fn list_howto_titles() -> Vec<String> {
    all_titles().map(String::from).collect()
}

const USER_GUIDE_STAMP_FILE: &str = ".stamp";

fn user_guide_stamp() -> String {
    // Deterministic FNV-1a 64-bit hash across all embedded filenames and contents
    // so both release version bumps and dev content edits invalidate the cache.
    let mut hash: u64 = 0xcbf29ce484222325;
    for doc in USER_GUIDE {
        for &b in doc.filename.as_bytes().iter().chain(b"\0").chain(doc.content.as_bytes()).chain(b"\0") {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{}:{}:{hash:016x}\n", version::VERSION, USER_GUIDE.len())
}

/// Extract user-guide docs to `<grow_home>/cache/docs/user-guide/`.
///
/// Called from the pager binary startup so the model can read them from disk.
/// Skips redundant file writes and stale-file scans when the version/content
/// `.stamp` already matches the current build.
pub fn extract_user_guide_docs(grow_home: &std::path::Path) {
    let docs_dir = config::GrowPaths::from_root(grow_home)
        .docs_dir()
        .join("user-guide");
    let stamp_path = docs_dir.join(USER_GUIDE_STAMP_FILE);
    let expected_stamp = user_guide_stamp();
    if std::fs::read_to_string(&stamp_path)
        .ok()
        .is_some_and(|existing| existing == expected_stamp)
    {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&docs_dir) {
        tracing::warn!(error = %e, "Failed to create user-guide docs directory");
        return;
    }
    let mut all_written = true;
    for doc in USER_GUIDE {
        if let Err(e) = std::fs::write(docs_dir.join(doc.filename), doc.content) {
            all_written = false;
            tracing::debug!(error = %e, filename = doc.filename, "Failed to extract user-guide doc");
        }
    }
    // Clean up stale managed docs (files removed from USER_GUIDE since last run).
    // Only remove files matching the managed naming pattern (NN-*.md).
    if let Ok(entries) = std::fs::read_dir(&docs_dir) {
        let valid: std::collections::HashSet<&str> =
            USER_GUIDE.iter().map(|d| d.filename).collect();
        for dir_entry in entries.flatten() {
            if let Some(name) = dir_entry.file_name().to_str() {
                let is_managed = name.len() > 3
                    && name.as_bytes()[0].is_ascii_digit()
                    && name.as_bytes()[1].is_ascii_digit()
                    && name.as_bytes()[2] == b'-'
                    && name.ends_with(".md");
                if is_managed
                    && !valid.contains(name)
                    && let Err(e) = std::fs::remove_file(dir_entry.path())
                {
                    tracing::debug!(error = %e, filename = name, "Failed to remove stale user-guide doc");
                }
            }
        }
    }
    if all_written {
        let _ = std::fs::write(&stamp_path, expected_stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_guide_entries_are_valid() {
        for doc in USER_GUIDE {
            assert!(!doc.content.is_empty(), "Doc {} is empty", doc.filename);
            assert!(
                !doc.title.is_empty(),
                "Doc {} has empty title",
                doc.filename
            );
            assert!(
                !doc.description.is_empty(),
                "Doc {} has empty description",
                doc.filename
            );
            assert!(
                doc.content.starts_with('#'),
                "Doc {} should start with a markdown header",
                doc.filename
            );
        }
    }

    #[test]
    fn user_guide_entries_have_no_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for doc in USER_GUIDE {
            assert!(
                seen.insert(doc.filename),
                "Duplicate doc in list: {}",
                doc.filename
            );
        }
    }

    #[test]
    fn all_docs_includes_all_user_guide_docs() {
        let entries: Vec<_> = all_docs().collect();
        assert_eq!(entries.len(), USER_GUIDE.len() + REFERENCE_DOCS.len());
        for (i, doc) in USER_GUIDE.iter().enumerate() {
            assert_eq!(entries[i].title, doc.title, "Entry {} title mismatch", i);
        }
    }

    #[test]
    fn find_doc_is_case_insensitive() {
        let doc = find_doc("getting started").expect("should find Getting Started");
        assert_eq!(doc.title, "Getting Started");
        assert!(find_doc("nonexistent guide").is_none());
    }

    #[test]
    fn all_titles_covers_both_tables() {
        let titles: Vec<_> = all_titles().collect();
        assert_eq!(titles.len(), USER_GUIDE.len() + REFERENCE_DOCS.len());
    }

    #[test]
    fn get_howto_doc_delegates_to_find_doc() {
        assert!(get_howto_doc("Getting Started").is_some());
        assert!(get_howto_doc("Creating Custom Hooks").is_some());
        assert!(get_howto_doc("no such doc").is_some() == false);
    }

    #[test]
    fn list_howto_titles_returns_all() {
        let titles = list_howto_titles();
        assert_eq!(titles.len(), USER_GUIDE.len() + REFERENCE_DOCS.len());
    }

    #[test]
    fn extract_writes_docs_and_cleans_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let docs_dir = config::GrowPaths::from_root(tmp.path())
            .docs_dir()
            .join("user-guide");

        std::fs::create_dir_all(&docs_dir).unwrap();
        std::fs::write(docs_dir.join("99-removed.md"), "stale").unwrap();
        std::fs::write(docs_dir.join("notes.md"), "user notes").unwrap();

        extract_user_guide_docs(tmp.path());

        for doc in USER_GUIDE {
            let path = docs_dir.join(doc.filename);
            assert!(path.exists(), "Expected doc {} to exist", doc.filename);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                doc.content,
                "Content mismatch for {}",
                doc.filename
            );
        }
        assert!(
            !docs_dir.join("99-removed.md").exists(),
            "Stale doc should be cleaned up"
        );
        assert!(
            docs_dir.join("notes.md").exists(),
            "User file should not be deleted"
        );
        assert!(
            docs_dir.join(USER_GUIDE_STAMP_FILE).exists(),
            "Stamp file should be written after extraction"
        );

        // Second call with matching stamp skips redundant file writes.
        let sentinel_path = docs_dir.join(USER_GUIDE[0].filename);
        std::fs::write(&sentinel_path, "sentinel").unwrap();
        extract_user_guide_docs(tmp.path());
        assert_eq!(
            std::fs::read_to_string(&sentinel_path).unwrap(),
            "sentinel",
            "Matching stamp should skip rewriting already-extracted docs"
        );

        // Mismatched stamp forces full re-extraction.
        std::fs::write(docs_dir.join(USER_GUIDE_STAMP_FILE), "stale-stamp\n").unwrap();
        extract_user_guide_docs(tmp.path());
        assert_eq!(
            std::fs::read_to_string(&sentinel_path).unwrap(),
            USER_GUIDE[0].content,
            "Mismatched stamp must re-extract docs"
        );
    }

    #[test]
    fn embedded_docs_exclude_retired_v2_keys_and_invalid_hook_events() {
        const FORBIDDEN: &[&str] = &[
            "auth_provider",
            "GROW_API_KEY",
            "GROW_CLI_CHAT_PROXY_BASE_URL",
            "GROW_SUBAGENTS",
            "GROW_RESPECT_GITIGNORE",
            "GROW_PLUGIN_ROOT",
            "GROW_PLUGIN_DATA",
            "MCP_TIMEOUT",
            "GROW_MCP_STARTUP_TIMEOUT_SECS",
            "default_reasoning_effort",
            "[session]",
            "respect_gitignore",
            "[toolset.bash]",
            "max_output_bytes",
            "hooks.PreToolUse",
            "| `Notification` |",
            "\"toolName\": \"run_terminal_cmd\"",
        ];

        for doc in all_docs() {
            for needle in FORBIDDEN {
                assert!(
                    !doc.content.contains(needle),
                    "Embedded doc {} contains retired/invalid token `{needle}`",
                    doc.filename
                );
            }
        }
    }
}
