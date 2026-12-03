//! Reducer metadata, model catalog state, and streaming tracker for `pager`.

pub mod meta;
pub mod model_state;
pub mod tracker;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::event_model;

pub use model_state::ModelState;

/// CLI and startup flags threaded from `PagerArgs` into the local runtime session.
#[derive(Clone, Default)]
pub struct ConnectFlags {
    pub runtime: Option<Arc<grow_runtime::RuntimeController>>,
    /// This consumer implements Started/Discarded/Accepted preview reduction.
    pub sampling_attempt_lifecycle: bool,
    pub subagents: bool,
    /// Session-scoped `--laziness-debug-log <path>` override.
    pub laziness_debug_log: Option<PathBuf>,
    /// Client identifier for session metadata.
    pub client_identifier: Option<String>,
    /// Hunk tracker mode (`agent_only`, `all_dirty`, `off`).
    pub hunk_tracker_mode: Option<String>,
    /// Terminal capability flag.
    pub terminal: bool,
    /// Filesystem read capability flag.
    pub fs_read: bool,
    /// Filesystem write capability flag.
    pub fs_write: bool,
    /// Installer field for `config.toml`.
    pub installer: Option<String>,
    /// Extra rules appended to the system prompt (from `--rules`).
    pub rules: Option<String>,
    /// Override reasoning effort for all models.
    pub reasoning_effort_override: Option<grow_runtime::ReasoningEffort>,
    /// CLI permission rules from `--allow` / `--deny` flags.
    pub permission_rules: grow_runtime::PermissionRules,
    /// Seed sessions with this canonical permission mode.
    pub default_permission_mode: grow_runtime::PermissionMode,
}

impl fmt::Debug for ConnectFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectFlags")
            .field(
                "runtime",
                &self.runtime.as_ref().map(|_| "<RuntimeController>"),
            )
            .field(
                "sampling_attempt_lifecycle",
                &self.sampling_attempt_lifecycle,
            )
            .field("subagents", &self.subagents)
            .field("laziness_debug_log", &self.laziness_debug_log)
            .field("client_identifier", &self.client_identifier)
            .field("hunk_tracker_mode", &self.hunk_tracker_mode)
            .field("terminal", &self.terminal)
            .field("fs_read", &self.fs_read)
            .field("fs_write", &self.fs_write)
            .field("installer", &self.installer)
            .field("rules", &self.rules)
            .field("reasoning_effort_override", &self.reasoning_effort_override)
            .field("permission_rules", &self.permission_rules)
            .field("default_permission_mode", &self.default_permission_mode)
            .finish()
    }
}

/// Write `config.toml` fields based on CLI flags (such as `--installer`).
pub fn apply_config_writes(flags: &ConnectFlags) {
    let Some(ref installer) = flags.installer else {
        return;
    };
    let config_path = config::grow_home().join("config.toml");
    let _ = apply_config_writes_at(&config_path, installer);
}

fn apply_config_writes_at(config_path: &std::path::Path, installer: &str) -> anyhow::Result<()> {
    let installer = installer.to_owned();
    let res = grow_runtime::config::mutate_toml_file_atomically_sync(config_path, None, move |doc| {
        let cli = doc
            .entry("cli")
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        let Some(tbl) = cli.as_table_mut() else {
            return Ok((false, ()));
        };
        tbl["installer"] = toml_edit::value(installer.as_str());
        Ok((true, ()))
    });
    if let Err(ref e) = res {
        tracing::warn!(error = %e, path = %config_path.display(), "failed to write config.toml");
    }
    res
}

/// Parse `availableCommands` from metadata.
pub fn parse_available_commands(meta: Option<&event_model::Meta>) -> Vec<event_model::AvailableCommand> {
    meta.and_then(|m| m.get("availableCommands"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_available_commands_from_meta() {
        let meta = serde_json::json!({
            "availableCommands": [
                {
                    "name": "compact",
                    "description": "Compact conversation history",
                    "input": { "hint": "<focus>" }
                },
                {
                    "name": "goal",
                    "description": "Manage session goal"
                }
            ]
        });
        let cmds = parse_available_commands(meta.as_object());
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "compact");
        assert_eq!(cmds[0].description, "Compact conversation history");
        assert!(cmds[0].input.is_some());
        assert_eq!(cmds[1].name, "goal");
        assert!(cmds[1].input.is_none());
    }

    #[test]
    fn parse_available_commands_missing_key_returns_empty() {
        let meta = serde_json::json!({ "growShell": true });
        let cmds = parse_available_commands(meta.as_object());
        assert!(cmds.is_empty());
    }

    #[test]
    fn parse_available_commands_none_meta_returns_empty() {
        let cmds = parse_available_commands(None);
        assert!(cmds.is_empty());
    }

    #[test]
    fn parse_available_commands_invalid_json_returns_empty() {
        let meta = serde_json::json!({
            "availableCommands": "not-an-array"
        });
        let cmds = parse_available_commands(meta.as_object());
        assert!(cmds.is_empty());
    }

    #[test]
    fn apply_config_writes_at_refuses_to_clobber_malformed_config_and_preserves_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let broken = "[provider.openai\napi_key = \"sk-keep\"\n";
        std::fs::write(&path, broken).unwrap();
        assert!(apply_config_writes_at(&path, "homebrew").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

        let valid = "[models]\ndefault = \"openai/gpt-5\"\n";
        std::fs::write(&path, valid).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        apply_config_writes_at(&path, "homebrew").unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("openai/gpt-5"), "existing keys must survive: {body}");
        assert!(body.contains("installer = \"homebrew\""), "installer must be written: {body}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
