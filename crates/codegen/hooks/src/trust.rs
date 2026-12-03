use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

// ── Hook enable/disable (`[hooks].disabled` in `$GROW_HOME/config.toml`) ──────

/// Check whether a hook is disabled by name in `$GROW_HOME/config.toml` (`[hooks].disabled`).
pub fn is_hook_disabled(hook_name: &str) -> bool {
    match disabled_hooks_config_path() {
        Some(path) => is_hook_disabled_in_config(hook_name, &path),
        None => false,
    }
}

pub fn is_hook_disabled_in_config(hook_name: &str, config_path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(config_path) else {
        return false;
    };
    let Ok(root) = toml::from_str::<toml::Value>(&content) else {
        return false;
    };
    root.get("hooks")
        .and_then(|h| h.get("disabled"))
        .and_then(toml::Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(toml::Value::as_str)
                .any(|s| s.trim() == hook_name)
        })
}

/// Disable a hook by name in `$GROW_HOME/config.toml` (`[hooks].disabled`).
pub fn disable_hook(hook_name: &str) -> Result<(), String> {
    let path = disabled_hooks_config_path()
        .ok_or_else(|| "no user grow home (set $GROW_HOME or $HOME)".to_string())?;
    disable_hook_in_config(hook_name, &path)
}

pub fn disable_hook_in_config(hook_name: &str, config_path: &Path) -> Result<(), String> {
    let name = hook_name.trim().to_owned();
    if name.is_empty() {
        return Ok(());
    }
    config::fs_atomic::mutate_toml_file_atomically(config_path, move |doc| {
        let mut set = read_disabled_set(doc);
        if !set.insert(name) {
            return Ok((false, ()));
        }
        write_disabled_set(doc, &set)?;
        Ok((true, ()))
    })
    .map_err(|e| format!("failed to update [hooks].disabled in config.toml: {e}"))
}

/// Enable a hook by name (remove from `[hooks].disabled` in `$GROW_HOME/config.toml`).
pub fn enable_hook(hook_name: &str) -> Result<bool, String> {
    match disabled_hooks_config_path() {
        Some(path) => enable_hook_in_config(hook_name, &path),
        None => Ok(false),
    }
}

pub fn enable_hook_in_config(hook_name: &str, config_path: &Path) -> Result<bool, String> {
    if !config_path.exists() {
        return Ok(false);
    }
    let name = hook_name.trim().to_owned();
    config::fs_atomic::mutate_toml_file_atomically(config_path, move |doc| {
        let mut set = read_disabled_set(doc);
        if !set.remove(&name) {
            return Ok((false, false));
        }
        write_disabled_set(doc, &set)?;
        Ok((true, true))
    })
    .map_err(|e| format!("failed to update [hooks].disabled in config.toml: {e}"))
}

fn read_disabled_set(doc: &toml_edit::DocumentMut) -> BTreeSet<String> {
    doc.get("hooks")
        .and_then(|item| item.get("disabled"))
        .and_then(|item| item.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn write_disabled_set(
    doc: &mut toml_edit::DocumentMut,
    set: &BTreeSet<String>,
) -> Result<(), String> {
    let hooks_item = doc.entry("hooks").or_insert_with(toml_edit::table);
    let hooks_table = hooks_item
        .as_table_mut()
        .ok_or_else(|| "`hooks` in config.toml is not a table".to_string())?;
    let mut arr = toml_edit::Array::new();
    for entry in set {
        arr.push(entry.as_str());
    }
    hooks_table.insert("disabled", toml_edit::value(arr));
    Ok(())
}

/// Returns the path to `$GROW_HOME/config.toml`, or `None` when no user grow
/// home resolves.
fn disabled_hooks_config_path() -> Option<PathBuf> {
    Some(config::GrowPaths::resolve()?.config_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_and_enable_hook_round_trip_in_config_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[ui]\ncompact_mode = true\n").unwrap();

        assert!(!is_hook_disabled_in_config("global/safety:pre_tool_use[0]", &cfg));
        disable_hook_in_config("global/safety:pre_tool_use[0]", &cfg).unwrap();
        assert!(is_hook_disabled_in_config("global/safety:pre_tool_use[0]", &cfg));

        // Idempotent second disable.
        disable_hook_in_config("global/safety:pre_tool_use[0]", &cfg).unwrap();

        // Sibling sections preserved.
        let raw = std::fs::read_to_string(&cfg).unwrap();
        assert!(raw.contains("compact_mode = true"));
        assert!(raw.contains("disabled = [\"global/safety:pre_tool_use[0]\"]"));

        assert!(enable_hook_in_config("global/safety:pre_tool_use[0]", &cfg).unwrap());
        assert!(!is_hook_disabled_in_config("global/safety:pre_tool_use[0]", &cfg));
        assert!(!enable_hook_in_config("global/safety:pre_tool_use[0]", &cfg).unwrap());
    }
}
