//! Machine-written UI state persisted atomically in `$GROW_HOME/state/ui.json`.
//!
//! Keeps ephemeral TUI state (`slash_mru`, dashboard `grouping`/`pinned`/`reorder`,
//! and `hints`) completely separate from human-authored `$GROW_HOME/config.toml`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{with_config_file_lock, write_bytes_atomically_preserving_mode};
use crate::paths::grow_paths;

/// Hard cap on `$GROW_HOME/state/ui.json` size when loading (2 MiB).
const MAX_UI_STATE_BYTES: u64 = 2 * 1024 * 1024;

/// Root JSON document stored at `$GROW_HOME/state/ui.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiStateDocument {
    /// Slash-command MRU recency timestamps (`canonical_name -> unix_secs`).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub slash_mru: HashMap<String, u64>,
    /// Ephemeral dashboard layout state (`grouping`, `pinned`, `reorder`).
    /// Note: `[dashboard].enabled` remains a human config flag in `config.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<DashboardUiState>,
    /// Dismissed/selected hint state (`project_picker_disabled`,
    /// `new_session_worktree`, `fork_worktree`, etc.).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub hints: serde_json::Map<String, serde_json::Value>,
}

/// Ephemeral persisted dashboard UI layout state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DashboardUiState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reorder: Vec<String>,
}

/// Load `$GROW_HOME/state/ui.json`, falling back to `Default` if missing,
/// oversized, or malformed.
pub fn load_ui_state() -> UiStateDocument {
    load_ui_state_from(&grow_paths().ui_state_file())
}

/// Path-injectable loader for [`load_ui_state`].
pub fn load_ui_state_from(path: &Path) -> UiStateDocument {
    let Ok(meta) = std::fs::metadata(path) else {
        return UiStateDocument::default();
    };
    if meta.len() > MAX_UI_STATE_BYTES {
        tracing::warn!(
            path = %path.display(),
            bytes = meta.len(),
            "state/ui.json exceeds size cap; ignoring"
        );
        return UiStateDocument::default();
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return UiStateDocument::default();
    };
    serde_json::from_str::<UiStateDocument>(&raw).unwrap_or_else(|err| {
        tracing::warn!(
            path = %path.display(),
            error = %err,
            "state/ui.json is malformed; using default UI state"
        );
        UiStateDocument::default()
    })
}

/// Atomically read-modify-write `$GROW_HOME/state/ui.json` under the sibling file lock.
pub fn mutate_ui_state<R>(mutate: impl FnOnce(&mut UiStateDocument) -> R) -> std::io::Result<R> {
    mutate_ui_state_at(&grow_paths().ui_state_file(), mutate)
}

/// Path-injectable variant of [`mutate_ui_state`].
pub fn mutate_ui_state_at<R>(
    path: &Path,
    mutate: impl FnOnce(&mut UiStateDocument) -> R,
) -> std::io::Result<R> {
    with_config_file_lock(path, || -> std::io::Result<R> {
        let mut doc = load_ui_state_from(path);
        let result = mutate(&mut doc);
        let bytes = serde_json::to_vec_pretty(&doc)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        write_bytes_atomically_preserving_mode(path, &bytes, 0o600)?;
        Ok(result)
    })?
}

/// Persist a single hint entry in `$GROW_HOME/state/ui.json`.
pub fn set_hint(key: &str, value: serde_json::Value) -> std::io::Result<()> {
    set_hint_at(&grow_paths().ui_state_file(), key, value)
}

/// Path-injectable variant of [`set_hint`].
pub fn set_hint_at(path: &Path, key: &str, value: serde_json::Value) -> std::io::Result<()> {
    let key = key.to_owned();
    mutate_ui_state_at(path, move |doc| {
        doc.hints.insert(key, value);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_corrupt_files_fall_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/ui.json");
        assert_eq!(load_ui_state_from(&path), UiStateDocument::default());

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_ui_state_from(&path), UiStateDocument::default());
    }

    #[test]
    fn concurrent_section_mutations_preserve_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/ui.json");

        set_hint_at(&path, "project_picker_disabled", serde_json::json!(true)).unwrap();
        mutate_ui_state_at(&path, |doc| {
            doc.slash_mru.insert("help".into(), 1_700_000_000);
        })
        .unwrap();
        mutate_ui_state_at(&path, |doc| {
            doc.dashboard = Some(DashboardUiState {
                grouping: Some("directory".into()),
                pinned: vec!["s:abc".into()],
                reorder: vec!["s:abc".into()],
            });
        })
        .unwrap();

        let loaded = load_ui_state_from(&path);
        assert_eq!(
            loaded.hints.get("project_picker_disabled"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(loaded.slash_mru.get("help"), Some(&1_700_000_000));
        assert_eq!(
            loaded.dashboard.as_ref().and_then(|d| d.grouping.as_deref()),
            Some("directory")
        );
    }
}
