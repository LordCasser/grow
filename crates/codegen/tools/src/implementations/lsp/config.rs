//! LSP server configuration from `[lsp.servers.<name>]` in `$GROW_HOME/config.toml`
//! and trusted `<cwd>/.grow/config.toml`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::Deserialize;

pub const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 15_000;
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;
pub const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Load LSP servers from user/project `config.toml` (`[lsp.servers.<name>]`) and
/// return the [`ConfigSource`](crate::types::config_source::ConfigSource) of each.
pub fn load_servers_sourced(
    cwd: &Path,
    include_project: bool,
) -> BTreeMap<String, (LspServerConfig, crate::types::config_source::ConfigSource)> {
    use crate::types::config_source::ConfigSource;

    let user_path = crate::util::grow_home::grow_paths().config_file();
    let project_path = cwd.join(".grow").join("config.toml");

    let mut servers: BTreeMap<String, (LspServerConfig, ConfigSource)> = load_file(&user_path)
        .into_iter()
        .map(|(name, cfg)| {
            (
                name,
                (
                    cfg,
                    ConfigSource::User {
                        path: user_path.clone(),
                    },
                ),
            )
        })
        .collect();

    if include_project {
        for (name, cfg) in load_file(&project_path) {
            servers.insert(
                name,
                (
                    cfg,
                    ConfigSource::Project {
                        path: project_path.clone(),
                    },
                ),
            );
        }
    }

    servers
}

/// Drop repo-local (project-scoped) LSP servers from a sourced map when the
/// workspace is untrusted; keep user/plugin. Warns per drop. The trust verdict is
/// passed in (the folder-trust engine lives in the shell, out of this crate).
///
/// Single source of truth for the folder-trust LSP load gate, shared by the
/// workspace build path and the shell's per-session gate.
pub fn filter_project_lsp_when_untrusted(
    sourced: BTreeMap<String, (LspServerConfig, crate::types::config_source::ConfigSource)>,
    project_trusted: bool,
) -> BTreeMap<String, LspServerConfig> {
    use crate::types::config_source::ConfigSource;
    sourced
        .into_iter()
        .filter_map(|(name, (cfg, source))| {
            if !project_trusted && matches!(source, ConfigSource::Project { .. }) {
                tracing::warn!(
                    server = %name,
                    "folder untrusted: skipping repo-local (project-scoped) LSP server"
                );
                None
            } else {
                Some((name, cfg))
            }
        })
        .collect()
}

/// Load LSP server configs from `[lsp.servers.<name>]` in `$GROW_HOME/config.toml`
/// and `<cwd>/.grow/config.toml`. Project config overrides user config for the same server name.
pub fn load_servers(cwd: &Path) -> BTreeMap<String, LspServerConfig> {
    let user_path = crate::util::grow_home::grow_paths().config_file();
    let project_path = cwd.join(".grow").join("config.toml");

    let mut merged = load_file(&user_path);
    let project = load_file(&project_path);

    if !merged.is_empty() {
        tracing::info!(
            source = "user",
            path = %user_path.display(),
            servers = ?merged.keys().collect::<Vec<_>>(),
            "loaded user [lsp.servers] from config.toml"
        );
    }
    if !project.is_empty() {
        tracing::info!(
            source = "project",
            path = %project_path.display(),
            servers = ?project.keys().collect::<Vec<_>>(),
            "loaded project [lsp.servers] from config.toml"
        );
    }

    for (key, val) in project {
        merged.insert(key, val);
    }

    let mut ext_owners: HashMap<&str, &str> = HashMap::new();
    for (server_name, server_cfg) in &merged {
        for ext in server_cfg.extensions.keys() {
            if let Some(prev) = ext_owners.insert(ext.as_str(), server_name.as_str()) {
                tracing::warn!(
                    extension = ext,
                    server_a = prev,
                    server_b = server_name,
                    "extension claimed by multiple LSP servers; \
                     '{prev}' will handle it (first alphabetically)"
                );
            }
        }
    }

    if merged.is_empty() {
        tracing::info!(
            user = %user_path.display(),
            project = %project_path.display(),
            "no LSP servers configured"
        );
    }
    merged
}

/// Load `[lsp.servers.<name>]` from a `config.toml` file. Returns empty map when
/// missing, absent, or invalid.
pub fn load_file(path: &Path) -> BTreeMap<String, LspServerConfig> {
    if !path.is_file() {
        return BTreeMap::new();
    }
    let root = match config::load_config_file(path) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "failed to load config.toml for [lsp.servers]");
            return BTreeMap::new();
        }
    };
    let Ok(json_root) = serde_json::to_value(&root) else {
        return BTreeMap::new();
    };
    let Some(servers_val) = json_root.get("lsp").and_then(|l| l.get("servers")) else {
        return BTreeMap::new();
    };
    serde_json::from_value(servers_val.clone()).unwrap_or_else(|e| {
        tracing::warn!(path = %path.display(), ?e, "failed to parse [lsp.servers] in config.toml");
        BTreeMap::new()
    })
}

/// Resolve which LSP server handles a file based on extension.
pub fn resolve_server(
    servers: &BTreeMap<String, LspServerConfig>,
    path: &Path,
) -> Option<(String, String)> {
    let ext = path.extension()?.to_str()?;
    let dot_ext = format!(".{ext}");
    for (server_name, server_cfg) in servers {
        if let Some(lang_id) = server_cfg.extensions.get(&dot_ext) {
            return Some((server_name.clone(), lang_id.clone()));
        }
    }
    None
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum LspTransport {
    #[default]
    Stdio,
    Socket,
}

/// Which solution or projects the server should load once it is running.
///
/// Some servers do not derive their workspace from `rootUri`/`workspaceFolders`
/// and instead load it through a protocol extension. Roslyn is the notable one:
/// left alone it treats every file as a loose "miscellaneous file" and reports
/// no project-level diagnostics at all, until it is sent `solution/open` or
/// `project/open`. Wrappers such as `roslyn-language-server` do this for you; a
/// bare `Microsoft.CodeAnalysis.LanguageServer` does not.
///
/// Paths may be absolute or relative to the workspace root.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceOpen {
    /// A single solution file, sent as `solution/open`.
    #[serde(default)]
    pub solution: Option<String>,
    /// Project files, sent as `project/open`.
    #[serde(default)]
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LspServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub transport: LspTransport,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub extensions: HashMap<String, String>,
    #[serde(default)]
    pub initialization_options: Option<serde_json::Value>,
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
    #[serde(default)]
    pub workspace_folder: Option<String>,
    #[serde(default)]
    pub workspace_open: Option<WorkspaceOpen>,
    #[serde(default)]
    pub startup_timeout: Option<u64>,
    #[serde(default)]
    pub shutdown_timeout: Option<u64>,
    #[serde(default)]
    pub restart_on_crash: Option<bool>,
    #[serde(default)]
    pub max_restarts: Option<u32>,
}

impl LspServerConfig {
    pub fn startup_timeout_ms(&self) -> u64 {
        self.startup_timeout.unwrap_or(DEFAULT_STARTUP_TIMEOUT_MS)
    }

    pub fn shutdown_timeout_ms(&self) -> u64 {
        self.shutdown_timeout.unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT_MS)
    }

    pub fn restart_on_crash(&self) -> bool {
        self.restart_on_crash.unwrap_or(false)
    }

    /// Maximum restart attempts across the lifetime of a server monitor.
    /// This is a lifetime restart budget, not a per-crash-episode counter.
    pub fn max_restarts(&self) -> u32 {
        self.max_restarts.unwrap_or(3)
    }

    /// The directory this server should treat as its workspace: the per-server
    /// override if there is one, otherwise the session cwd. Everything that
    /// needs to name the server's root — `rootUri`, `workspaceFolders`,
    /// `workspace_open` — resolves it here so they cannot drift apart.
    pub fn effective_root<'a>(
        &'a self,
        workspace_root: &'a std::path::Path,
    ) -> &'a std::path::Path {
        self.workspace_folder
            .as_deref()
            .map(std::path::Path::new)
            .unwrap_or(workspace_root)
    }
}

#[cfg(test)]
mod tests {
    use super::{LspServerConfig, filter_project_lsp_when_untrusted};
    use crate::types::config_source::ConfigSource;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn sourced() -> BTreeMap<String, (LspServerConfig, ConfigSource)> {
        let mut m = BTreeMap::new();
        m.insert(
            "proj".to_string(),
            (
                LspServerConfig::default(),
                ConfigSource::Project {
                    path: PathBuf::from("/repo/.grow/config.toml"),
                },
            ),
        );
        m.insert(
            "usr".to_string(),
            (
                LspServerConfig::default(),
                ConfigSource::User {
                    path: PathBuf::from("/home/.grow/config.toml"),
                },
            ),
        );
        m
    }

    #[test]
    fn loads_lsp_servers_from_config_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            r#"
[lsp.servers.rust]
command = "rust-analyzer"
args = ["--stdio"]

[lsp.servers.rust.extensions]
".rs" = "rust"
"#,
        )
        .unwrap();
        let loaded = super::load_file(&cfg_path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded["rust"].command, "rust-analyzer");
        assert_eq!(loaded["rust"].args, vec!["--stdio"]);
        assert_eq!(
            loaded["rust"].extensions.get(".rs").map(String::as_str),
            Some("rust")
        );
    }

    #[test]
    fn untrusted_drops_only_project_keeps_user() {
        let kept = filter_project_lsp_when_untrusted(sourced(), false);
        assert_eq!(kept.len(), 1);
        assert!(!kept.contains_key("proj"));
        assert!(kept.contains_key("usr"));
    }

    #[test]
    fn trusted_keeps_all_including_project() {
        let kept = filter_project_lsp_when_untrusted(sourced(), true);
        assert_eq!(kept.len(), 2);
        assert!(kept.contains_key("proj"));
        assert!(kept.contains_key("usr"));
    }

    #[test]
    fn server_config_requires_canonical_snake_case_fields() {
        let canonical: LspServerConfig = serde_json::from_value(serde_json::json!({
            "command": "rust-analyzer",
            "initialization_options": {"cargo": {"allFeatures": true}},
            "workspace_folder": "/repo",
            "startup_timeout": 1000,
            "restart_on_crash": true,
            "max_restarts": 2
        }))
        .unwrap();
        assert_eq!(canonical.command, "rust-analyzer");
        assert_eq!(canonical.workspace_folder.as_deref(), Some("/repo"));

        for obsolete in [
            "extensionToLanguage",
            "extensionToLanguageId",
            "initializationOptions",
            "workspaceFolder",
            "workspaceOpen",
            "startupTimeout",
            "shutdownTimeout",
            "restartOnCrash",
            "maxRestarts",
        ] {
            let mut value = serde_json::json!({"command": "server"});
            value[obsolete] = serde_json::json!({});
            assert!(
                serde_json::from_value::<LspServerConfig>(value).is_err(),
                "obsolete field {obsolete} must be rejected"
            );
        }
    }
}
