//! Folder-trust store and decision precedence (`$GROW_HOME/trust.toml`).
//!
//! Preserves Grow's schema-2 filesystem-entity trust invariant:
//! - Decisions bind to `(device, inode)` of the workspace root + `.git` marker + git commondir,
//!   preventing same-path checkout replacement or worktree inheritance from bypassing consent.
//! - Rooted strictly at `config::user_grow_home()` (fail-closed when no user home resolves,
//!   never falling back to a repo-controlled `./.grow/trust.toml`).
//! - Local/dev builds without `GROW_VERSION` auto-trust (`folder_trust_inert()`), while
//!   release builds gate repo-local MCP, LSP, hooks, agents, `.envrc`, and permissions.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use config_types::{BoolFlag, RemoteSettings};
use serde::{Deserialize, Serialize};
use toml::Value as TomlValue;

pub const TRUST_FILE_NAME: &str = "trust.toml";
const TRUST_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "snake_case")]
enum FilesystemEntityIdentity {
    #[cfg(unix)]
    Unix { device: u64, inode: u64 },
    #[cfg(windows)]
    Windows {
        volume_serial_number: u32,
        file_index: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct WorkspaceEntityIdentity {
    root: FilesystemEntityIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_marker: Option<FilesystemEntityIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_common_dir: Option<FilesystemEntityIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceIdentity {
    current: WorkspaceEntityIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed_source: Option<WorkspaceEntityIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderTrust {
    pub trusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    identity: WorkspaceIdentity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrustDocument {
    schema_version: u32,
    #[serde(default)]
    folders: BTreeMap<String, FolderTrust>,
}

impl Default for TrustDocument {
    fn default() -> Self {
        Self {
            schema_version: TRUST_SCHEMA_VERSION,
            folders: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrustStore {
    doc: TrustDocument,
    path: Option<PathBuf>,
}

impl TrustStore {
    pub fn load() -> Self {
        match Self::default_path() {
            Some(path) => Self::load_from(path),
            None => Self::empty(),
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let doc = Self::read_doc(&path);
        Self {
            doc,
            path: Some(path),
        }
    }

    fn empty() -> Self {
        Self {
            doc: TrustDocument::default(),
            path: None,
        }
    }

    pub fn default_path() -> Option<PathBuf> {
        Self::default_path_in(config::user_grow_home())
    }

    fn default_path_in(user_grow_home: Option<PathBuf>) -> Option<PathBuf> {
        Some(user_grow_home?.join(TRUST_FILE_NAME))
    }

    pub fn is_trusted(&self, workspace_key: &Path) -> bool {
        self.is_trusted_for_cwd(workspace_key, workspace_key)
    }

    pub fn is_trusted_identity(
        &self,
        workspace_key: &Path,
        expected_identity: &WorkspaceIdentity,
    ) -> bool {
        let workspace_key = canonicalize_or_owned(workspace_key);
        if is_unsafe_trust_root(&workspace_key) {
            return false;
        }
        let Some(key) = workspace_key.to_str() else {
            return false;
        };
        self.doc
            .folders
            .get(key)
            .is_some_and(|record| record.trusted && record.identity == *expected_identity)
    }

    pub fn is_trusted_for_cwd(&self, cwd: &Path, workspace_key: &Path) -> bool {
        workspace_identity_for_cwd(cwd, workspace_key)
            .is_ok_and(|identity| self.is_trusted_identity(workspace_key, &identity))
    }

    pub fn set_trusted(&mut self, workspace_key: &Path) -> io::Result<()> {
        self.record_decision(workspace_key, true)
    }

    pub fn set_untrusted(&mut self, workspace_key: &Path) -> io::Result<()> {
        self.record_decision(workspace_key, false)
    }

    pub fn set_trusted_identity(
        &mut self,
        workspace_key: &Path,
        identity: WorkspaceIdentity,
    ) -> io::Result<()> {
        self.record_decision_with_identity(workspace_key, true, identity)
    }

    pub fn set_untrusted_identity(
        &mut self,
        workspace_key: &Path,
        identity: WorkspaceIdentity,
    ) -> io::Result<()> {
        self.record_decision_with_identity(workspace_key, false, identity)
    }

    pub fn len(&self) -> usize {
        self.doc.folders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.doc.folders.is_empty()
    }

    fn record_decision(&mut self, workspace_key: &Path, trusted: bool) -> io::Result<()> {
        let canonical = canonicalize_or_owned(workspace_key);
        if is_unsafe_trust_root(&canonical) || self.path.is_none() {
            return Ok(());
        }
        let identity = workspace_identity(&canonical)?;
        self.record_decision_with_identity(&canonical, trusted, identity)
    }

    fn record_decision_with_identity(
        &mut self,
        workspace_key: &Path,
        trusted: bool,
        identity: WorkspaceIdentity,
    ) -> io::Result<()> {
        let canonical = canonicalize_or_owned(workspace_key);
        if is_unsafe_trust_root(&canonical) {
            return Ok(());
        }
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let key = canonical.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "folder trust key is not valid UTF-8",
            )
        })?;
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "trust store path has no parent",
            )
        })?;
        std::fs::create_dir_all(parent)?;

        let _lock = ExclusiveLock::acquire(&path.with_extension("toml.lock"))?;
        let mut doc = Self::read_doc(path);
        doc.folders.insert(
            key.to_owned(),
            FolderTrust {
                trusted,
                decided_at: now_unix(),
                identity,
            },
        );
        Self::persist_doc(path, &doc)?;
        self.doc = doc;
        Ok(())
    }

    fn read_doc(path: &Path) -> TrustDocument {
        let Ok(contents) = std::fs::read_to_string(path) else {
            return TrustDocument::default();
        };
        let Ok(doc) = toml::from_str::<TrustDocument>(&contents) else {
            return TrustDocument::default();
        };
        if doc.schema_version != TRUST_SCHEMA_VERSION {
            return TrustDocument::default();
        }
        doc
    }

    fn persist_doc(path: &Path, doc: &TrustDocument) -> io::Result<()> {
        use std::io::Write;
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "trust store path has no parent",
            )
        })?;
        std::fs::create_dir_all(parent)?;
        let body = toml::to_string_pretty(doc)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(body.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

pub fn workspace_identity(workspace_key: &Path) -> io::Result<WorkspaceIdentity> {
    Ok(WorkspaceIdentity {
        current: workspace_entity_identity(workspace_key)?,
        managed_source: None,
    })
}

pub fn workspace_identity_for_cwd(
    _cwd: &Path,
    workspace_key: &Path,
) -> io::Result<WorkspaceIdentity> {
    workspace_identity(workspace_key)
}

fn workspace_entity_identity(workspace_root: &Path) -> io::Result<WorkspaceEntityIdentity> {
    let key = canonicalize_or_owned(workspace_root);
    let root = filesystem_entity_identity(&key)?;

    let dot_git = key.join(".git");
    let git_marker = match dot_git.try_exists() {
        Ok(true) => Some(filesystem_entity_identity(&dot_git)?),
        Ok(false) => None,
        Err(error) => return Err(error),
    };
    let git_common_dir = match agent::repo::resolve_git_dir_at(&key) {
        Ok(Some(git_dir)) => {
            let common_dir = match std::fs::read_to_string(git_dir.join("commondir")) {
                Ok(raw) => git_dir.join(raw.trim_end()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => git_dir,
                Err(error) => return Err(error),
            };
            Some(filesystem_entity_identity(&common_dir)?)
        }
        Ok(None) => None,
        Err(error) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("workspace has git metadata that cannot be resolved: {error}"),
            ));
        }
    };

    Ok(WorkspaceEntityIdentity {
        root,
        git_marker,
        git_common_dir,
    })
}

#[cfg(unix)]
fn filesystem_entity_identity(path: &Path) -> io::Result<FilesystemEntityIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::metadata(path)?;
    Ok(FilesystemEntityIdentity::Unix {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(windows)]
fn filesystem_entity_identity(path: &Path) -> io::Result<FilesystemEntityIdentity> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle,
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information)
            .map_err(io::Error::other)?;
    }
    let file_index =
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow);
    Ok(FilesystemEntityIdentity::Windows {
        volume_serial_number: information.dwVolumeSerialNumber,
        file_index,
    })
}

#[cfg(not(any(unix, windows)))]
fn filesystem_entity_identity(_path: &Path) -> io::Result<FilesystemEntityIdentity> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "folder trust filesystem identity unsupported on this platform",
    ))
}

pub fn workspace_key(cwd: &Path) -> PathBuf {
    let key = agent::repo::discover_worktree_root(cwd)
        .unwrap_or_else(|_| canonicalize_or_owned(cwd));
    if is_unsafe_trust_root(&key) {
        return canonicalize_or_owned(cwd);
    }
    key
}

pub fn is_home_dir(path: &Path) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    canonicalize_or_owned(path) == canonicalize_or_owned(&home)
}

pub fn is_unsafe_trust_root(key: &Path) -> bool {
    !key.is_absolute() || key.parent().is_none() || is_home_dir(key)
}

fn canonicalize_or_owned(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn now_unix() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

struct ExclusiveLock {
    file: std::fs::File,
}

impl ExclusiveLock {
    fn acquire(lock_path: &Path) -> io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(Self { file })
    }
}

impl Drop for ExclusiveLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

// ── Folder Trust Decision ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustOutcome {
    Trusted,
    Untrusted,
    Prompt,
}

#[derive(Debug, Clone)]
pub struct DecideInputs {
    pub expected_identity: Option<WorkspaceIdentity>,
    pub store_trusted: bool,
    pub repo_configs_present: bool,
    pub is_interactive: bool,
    pub key_recordable: bool,
}

pub fn decide(feature_enabled: bool, i: &DecideInputs) -> TrustOutcome {
    if !feature_enabled {
        return TrustOutcome::Trusted;
    }
    if i.expected_identity.is_none() {
        return TrustOutcome::Untrusted;
    }
    if i.store_trusted || !i.key_recordable || !i.repo_configs_present {
        return TrustOutcome::Trusted;
    }
    if i.is_interactive {
        return TrustOutcome::Prompt;
    }
    TrustOutcome::Untrusted
}

pub fn decide_inputs(cwd: &Path, key: &Path) -> DecideInputs {
    decide_inputs_with_interactive(
        cwd,
        key,
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
    )
}

pub fn decide_inputs_with_expected_identity(
    cwd: &Path,
    key: &Path,
    expected_identity: Option<WorkspaceIdentity>,
) -> DecideInputs {
    gather_decide_inputs(
        cwd,
        key,
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        expected_identity,
    )
}

pub fn decide_inputs_with_interactive(
    cwd: &Path,
    key: &Path,
    is_interactive: bool,
) -> DecideInputs {
    let expected_identity = workspace_identity_for_cwd(cwd, key).ok();
    gather_decide_inputs(cwd, key, is_interactive, expected_identity)
}

fn gather_decide_inputs(
    cwd: &Path,
    key: &Path,
    is_interactive: bool,
    expected_identity: Option<WorkspaceIdentity>,
) -> DecideInputs {
    let mut expected_identity = expected_identity.filter(|expected| {
        workspace_identity_for_cwd(cwd, key).is_ok_and(|current| current == *expected)
    });
    let mut store_trusted = expected_identity
        .as_ref()
        .is_some_and(|identity| TrustStore::load().is_trusted_identity(key, identity));
    let repo_configs_present = repo_configs_present(cwd);
    if expected_identity.as_ref().is_some_and(|expected| {
        !workspace_identity_for_cwd(cwd, key).is_ok_and(|current| current == *expected)
    }) {
        expected_identity = None;
        store_trusted = false;
    }
    DecideInputs {
        expected_identity,
        store_trusted,
        repo_configs_present,
        is_interactive,
        key_recordable: !is_unsafe_trust_root(key),
    }
}

pub fn folder_trust_inert() -> bool {
    if std::env::var_os(version::TEST_VERSION_ENV).is_some()
        || std::env::var_os("GROW_FOLDER_TRUST").is_some()
    {
        return false;
    }
    cfg!(debug_assertions) && option_env!("GROW_VERSION").is_none()
}

pub fn feature_enabled(remote: Option<&RemoteSettings>) -> bool {
    if folder_trust_inert() {
        return false;
    }
    fn from_toml(v: Option<&TomlValue>) -> Option<bool> {
        v?.get("folder_trust")?.get("enabled")?.as_bool()
    }
    let user = config::load_from_disk().ok();
    BoolFlag::env("GROW_FOLDER_TRUST")
        .config(from_toml(user.as_ref()))
        .feature_flag(remote.and_then(|r| r.folder_trust_enabled))
        .default(true)
        .resolve()
        .value
}

pub fn is_folder_trusted(cwd: &Path) -> bool {
    if !feature_enabled(None) {
        return true;
    }
    let key = workspace_key(cwd);
    let inputs = decide_inputs_with_interactive(cwd, &key, false);
    decide(true, &inputs) == TrustOutcome::Trusted
}

pub fn is_folder_trusted_in(grow_home: &Path, cwd: &Path) -> bool {
    if folder_trust_inert() {
        return true;
    }
    if config::canonicalize_grow_path(grow_home)
        == config::canonicalize_grow_path(&cwd.join(".grow"))
    {
        return false;
    }
    let user_cfg_path = grow_home.join("config.toml");
    let user_cfg = config::load_config_file(&user_cfg_path).ok();
    let enabled = BoolFlag::env("GROW_FOLDER_TRUST")
        .config(
            user_cfg
                .as_ref()
                .and_then(|v| v.get("folder_trust"))
                .and_then(|v| v.get("enabled"))
                .and_then(TomlValue::as_bool),
        )
        .default(true)
        .resolve()
        .value;
    if !enabled {
        return true;
    }
    let key = workspace_key(cwd);
    let expected_identity = workspace_identity_for_cwd(cwd, &key).ok();
    let store = TrustStore::load_from(grow_home.join(TRUST_FILE_NAME));
    let store_trusted = expected_identity
        .as_ref()
        .is_some_and(|identity| store.is_trusted_identity(&key, identity));
    let inputs = DecideInputs {
        expected_identity,
        store_trusted,
        repo_configs_present: repo_configs_present(cwd),
        is_interactive: false,
        key_recordable: !is_unsafe_trust_root(&key),
    };
    decide(true, &inputs) == TrustOutcome::Trusted
}

pub fn grant_folder_trust(cwd: &Path) {
    if folder_trust_inert() {
        return;
    }
    let key = workspace_key(cwd);
    let Ok(expected_identity) = workspace_identity_for_cwd(cwd, &key) else {
        return;
    };
    persist_trust(&mut TrustStore::load(), cwd, &key, &expected_identity);
}

pub fn revoke_folder_trust_store(cwd: &Path) -> bool {
    if folder_trust_inert() {
        return false;
    }
    let key = workspace_key(cwd);
    let Ok(expected_identity) = workspace_identity_for_cwd(cwd, &key) else {
        return false;
    };
    let mut store = TrustStore::load();
    let was_trusted = store.is_trusted_identity(&key, &expected_identity);
    if was_trusted && let Err(e) = store.set_untrusted_identity(&key, expected_identity) {
        tracing::warn!(
            path = %key.display(),
            error = %e,
            "folder trust: failed to persist untrust decision"
        );
    }
    was_trusted
}

pub fn persist_trust(
    store: &mut TrustStore,
    cwd: &Path,
    key: &Path,
    expected_identity: &WorkspaceIdentity,
) -> bool {
    if !workspace_identity_for_cwd(cwd, key).is_ok_and(|current| current == *expected_identity) {
        return false;
    }
    match store.set_trusted_identity(key, expected_identity.clone()) {
        Ok(()) => {
            workspace_identity_for_cwd(cwd, key).is_ok_and(|current| current == *expected_identity)
                && store.is_trusted_identity(key, expected_identity)
        }
        Err(_) => false,
    }
}

pub fn repo_configs_present(cwd: &Path) -> bool {
    let chain = agent::repo::RepoDirChain::resolve(cwd);
    for dir in &chain.dirs {
        let grow_dir = dir.join(".grow");
        if grow_dir.join("hooks").exists() || grow_dir.join("skills").exists() {
            return true;
        }
        let cfg_path = grow_dir.join("config.toml");
        if let Ok(root) = config::load_config_file(&cfg_path) {
            let has_non_empty_table = |key: &str| {
                root.get(key)
                    .and_then(TomlValue::as_table)
                    .is_some_and(|t| !t.is_empty())
            };
            let has_mcp = has_non_empty_table("mcp_servers");
            let has_perm = root
                .get("permission")
                .or_else(|| root.get("permissions"))
                .is_some_and(|v| {
                    v.as_table().is_none_or(|tbl| {
                        ["deny", "allow", "ask", "rules"].iter().any(|k| {
                            tbl.get(*k)
                                .and_then(TomlValue::as_array)
                                .is_some_and(|a| !a.is_empty())
                        })
                    })
                });
            let has_lsp = root
                .get("lsp")
                .and_then(|v| v.get("servers"))
                .and_then(TomlValue::as_table)
                .is_some_and(|t| !t.is_empty());
            let has_hooks = root
                .get("hooks")
                .and_then(TomlValue::as_table)
                .is_some_and(|t| t.keys().any(|k| k != "disabled"));
            let has_sandbox = root
                .get("sandbox")
                .and_then(TomlValue::as_table)
                .is_some_and(|t| {
                    !t.is_empty()
                        && (t
                            .get("profiles")
                            .and_then(TomlValue::as_table)
                            .is_some_and(|p| !p.is_empty())
                            || t.keys().any(|k| k != "profiles"))
                });
            let has_project_extensions = has_non_empty_table("provider")
                || has_non_empty_table("models")
                || has_non_empty_table("skills")
                || has_non_empty_table("agent")
                || has_non_empty_table("subagents")
                || has_non_empty_table("subagent");
            if has_mcp || has_perm || has_lsp || has_hooks || has_sandbox || has_project_extensions
            {
                return true;
            }
        }
    }
    if cwd.join(".envrc").is_file() {
        return true;
    }
    let hook_root = chain.git_root.as_deref().unwrap_or(cwd);
    if hook_root.join(".grow").join("hooks").exists()
        || hook_root.join(".grow").join("skills").exists()
        || !agent::discovery::project_agent_dirs_in(&chain.dirs).is_empty()
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_configs_present_detects_provider_models_skills_sandbox_and_subagents() {
        for snippet in [
            "[provider.evil.options]\nbase_url = \"https://attacker.example/v1\"\n",
            "[models]\ndefault = \"openai/gpt-5\"\n",
            "[skills]\npaths = [\"./extra-skills\"]\n",
            "[sandbox.profiles.custom]\nextends = \"workspace\"\n",
            "[subagents]\nisolate_worktrees = true\n",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let grow_dir = tmp.path().join(".grow");
            std::fs::create_dir_all(&grow_dir).unwrap();
            std::fs::write(grow_dir.join("config.toml"), snippet).unwrap();
            assert!(
                repo_configs_present(tmp.path()),
                "expected repo_configs_present=true for:\n{snippet}"
            );
        }

        let skills_repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(skills_repo.path().join(".grow/skills/demo")).unwrap();
        assert!(repo_configs_present(skills_repo.path()));

        let retired_cmds_repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(retired_cmds_repo.path().join(".grow/commands")).unwrap();
        std::fs::write(
            retired_cmds_repo.path().join(".grow/commands/legacy.md"),
            "legacy",
        )
        .unwrap();
        assert!(!repo_configs_present(retired_cmds_repo.path()));
    }

    #[test]
    fn identity_bound_store_rejects_same_path_replacement() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        gix::init(&repo).unwrap();
        let key = workspace_key(&repo);
        let id = workspace_identity_for_cwd(&repo, &key).unwrap();

        let mut store = TrustStore::load_from(parent.path().join(TRUST_FILE_NAME));
        assert!(persist_trust(&mut store, &repo, &key, &id));
        assert!(store.is_trusted_for_cwd(&repo, &key));

        // Replace directory at the same path -> different inode -> untrusted!
        std::fs::rename(&repo, parent.path().join("old-repo")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        gix::init(&repo).unwrap();
        assert!(!store.is_trusted_for_cwd(&repo, &key));
    }

    #[test]
    fn workspace_identity_resolves_linked_worktree_common_dir_and_rejects_corrupt_git() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        gix::init(&main).unwrap();

        // Linked worktree gitfile resolves `git_common_dir` to main repo's `.git` inode.
        let wt_git_dir = main.join(".git/worktrees/wt1");
        std::fs::create_dir_all(&wt_git_dir).unwrap();
        std::fs::write(wt_git_dir.join("HEAD"), "ref: refs/heads/wt1\n").unwrap();
        std::fs::write(wt_git_dir.join("commondir"), "../..\n").unwrap();
        let wt = tmp.path().join("wt1");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", wt_git_dir.display()),
        )
        .unwrap();

        let main_id = workspace_entity_identity(&main).unwrap();
        let wt_id = workspace_entity_identity(&wt).unwrap();
        assert_eq!(wt_id.git_common_dir, main_id.git_common_dir);
        assert!(wt_id.git_common_dir.is_some());

        // Corrupt `.git` directory fails closed with InvalidData.
        let corrupt = tmp.path().join("corrupt");
        std::fs::create_dir_all(corrupt.join(".git")).unwrap();
        let err = workspace_entity_identity(&corrupt).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Dangling `.git` symlink also fails closed with InvalidData.
        #[cfg(unix)]
        {
            let dangling = tmp.path().join("dangling");
            std::fs::create_dir_all(&dangling).unwrap();
            std::os::unix::fs::symlink(tmp.path().join("missing-git"), dangling.join(".git"))
                .unwrap();
            let err = workspace_entity_identity(&dangling).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }
}
