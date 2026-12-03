//! Atomic `$GROW_HOME/config.toml` UI setting persistence and startup resolution.
//!
//! Centralizes all TUI setting writes (`[ui]`, `[models]`, `[cli]`, `[hints]`, `[toolset]`,
//! `[subagents]`) behind a single process-wide lock + `toml_edit` formatter so user comments
//! and provider sections are preserved verbatim.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::config::{mutate_toml_file_atomically, user_config_path};

/// Atomically set a nested key path (e.g. `&["ui", "vim_mode"]`) in `$GROW_HOME/config.toml`.
pub async fn persist_user_toml_setting(
    key_path: &[&str],
    value: toml_edit::Value,
) -> Result<(), String> {
    if key_path.is_empty() {
        return Err("empty setting path".to_string());
    }
    let path = user_config_path();
    let owned_path: Vec<String> = key_path.iter().map(|s| (*s).to_owned()).collect();
    mutate_toml_file_atomically(&path, None, move |doc| {
        let (tables, leaf_key) = owned_path.split_at(owned_path.len() - 1);
        let mut current: &mut toml_edit::Item = doc.as_item_mut();
        for seg in tables {
            let tbl = current
                .as_table_like_mut()
                .ok_or_else(|| anyhow::anyhow!("config segment '{seg}' parent is not a table"))?;
            if tbl.get(seg).is_none() || !tbl.get(seg).unwrap().is_table_like() {
                tbl.insert(seg, toml_edit::Item::Table(toml_edit::Table::new()));
            }
            current = tbl.get_mut(seg).unwrap();
        }
        let leaf_tbl = current
            .as_table_like_mut()
            .ok_or_else(|| anyhow::anyhow!("leaf parent is not a table"))?;
        leaf_tbl.insert(&leaf_key[0], toml_edit::Item::Value(value));
        Ok((true, ()))
    })
    .await
    .map_err(|e| e.to_string())
}

pub async fn persist_models_default(model_id: &str) -> Result<(), String> {
    persist_user_toml_setting(&["models", "default"], toml_edit::Value::from(model_id)).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeHintMode {
    #[default]
    Ask,
    Always,
    Never,
}

impl WorktreeHintMode {
    pub fn from_config_str(s: &str) -> Self {
        match s {
            "ask" => Self::Ask,
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Never,
        }
    }

    pub fn resolve_pair(hints: Option<&toml::Value>) -> (Self, Self) {
        let Some(tbl) = hints.and_then(toml::Value::as_table) else {
            return (Self::Ask, Self::Ask);
        };
        let new_mode = tbl
            .get("new_session_worktree_mode")
            .and_then(toml::Value::as_str)
            .map(Self::from_config_str)
            .unwrap_or(Self::Ask);
        let fork_mode = tbl
            .get("fork_worktree_mode")
            .and_then(toml::Value::as_str)
            .map(Self::from_config_str)
            .unwrap_or(Self::Ask);
        (new_mode, fork_mode)
    }

    pub fn resolve_pair_from_json(
        hints: &serde_json::Map<String, serde_json::Value>,
    ) -> (Self, Self) {
        let new_mode = hints
            .get("new_session_worktree_mode")
            .and_then(serde_json::Value::as_str)
            .map(Self::from_config_str)
            .unwrap_or(Self::Ask);
        let fork_mode = hints
            .get("fork_worktree_mode")
            .and_then(serde_json::Value::as_str)
            .map(Self::from_config_str)
            .unwrap_or(Self::Ask);
        (new_mode, fork_mode)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedContextualHints {
    pub undo: bool,
    pub plan_mode: bool,
    pub image_input: bool,
    pub send_now: bool,
    pub small_screen: bool,
    pub word_select: bool,
    pub ssh_wrap: bool,
}

impl Default for ResolvedContextualHints {
    fn default() -> Self {
        Self {
            undo: true,
            plan_mode: true,
            image_input: true,
            send_now: true,
            small_screen: true,
            word_select: true,
            ssh_wrap: true,
        }
    }
}

impl ResolvedContextualHints {
    pub fn from_toml(raw: Option<&toml::Value>) -> Self {
        let mut out = Self::default();
        let Some(ch) = raw
            .and_then(|r| r.get("ui"))
            .and_then(|u| u.get("contextual_hints"))
            .and_then(toml::Value::as_table)
        else {
            return out;
        };
        let b = |k: &str, def: bool| ch.get(k).and_then(toml::Value::as_bool).unwrap_or(def);
        out.undo = b("undo", true);
        out.plan_mode = b("plan_mode", true);
        out.image_input = b("image_input", true);
        out.send_now = b("send_now", true);
        out.small_screen = b("small_screen", true);
        out.word_select = b("word_select", true);
        out.ssh_wrap = b("ssh_wrap", true);
        out
    }
}

pub fn resolve_show_thinking_blocks(raw: Option<&toml::Value>) -> bool {
    if let Some(env_val) = config::env_bool("GROW_SHOW_THINKING_BLOCKS") {
        return env_val;
    }
    raw.and_then(|r| r.get("ui"))
        .and_then(|u| u.get("show_thinking_blocks"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

pub fn resolve_group_tool_verbs(raw: Option<&toml::Value>) -> bool {
    if let Some(env_val) = config::env_bool("GROW_GROUP_TOOL_VERBS") {
        return env_val;
    }
    raw.and_then(|r| r.get("ui"))
        .and_then(|u| u.get("group_tool_verbs"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

pub fn resolve_mouse_reporting_toggle(raw: Option<&toml::Value>) -> bool {
    if let Some(env_val) = config::env_bool("GROW_MOUSE_REPORTING_TOGGLE") {
        return env_val;
    }
    raw.and_then(|r| r.get("ui"))
        .and_then(|u| u.get("mouse_reporting_toggle"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

pub fn resolve_slash_command_tags(raw: Option<&toml::Value>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(tbl) = raw
        .and_then(|r| r.get("ui"))
        .and_then(|u| u.get("slash_command_tags"))
        .and_then(toml::Value::as_table)
    {
        for (k, v) in tbl {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_owned());
            }
        }
    }
    out
}

pub fn resolve_tips(raw: Option<&toml::Value>) -> Vec<String> {
    if let Some(arr) = raw
        .and_then(|r| r.get("ui"))
        .and_then(|u| u.get("tips"))
        .and_then(toml::Value::as_array)
    {
        let custom: Vec<String> = arr
            .iter()
            .filter_map(toml::Value::as_str)
            .map(str::to_owned)
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    vec![
        "Grow 3.0 runs on Solaris Agent Core: tools overlap asynchronously while child conversations isolate in worktrees.".to_string(),
        "Press Ctrl+X B to switch behaviors (Normal, Orchestrator, Plan, Goal).".to_string(),
        "Press Ctrl+X M to switch models or Ctrl+X E to adjust reasoning effort.".to_string(),
        "Use /loop <interval> <prompt> to schedule recurring checks directly inside the session.".to_string(),
        "Type ! <command> on an empty prompt to run a local shell command inline.".to_string(),
        "Use /btw <question> to ask a side question without polluting conversation history.".to_string(),
        "Use /fork to branch the current session into a Copy-on-Write volume or Git worktree.".to_string(),
        "Use /rewind to revert both conversation context and edited workspace files to a safe point.".to_string(),
        "Press Ctrl+\\ or run /dashboard to oversee and switch across local sessions.".to_string(),
        "Use /trajectory to inspect the causal session timeline in your browser.".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contextual_hints_and_worktree_modes_default_cleanly() {
        let hints = ResolvedContextualHints::from_toml(None);
        assert!(hints.undo && hints.plan_mode && hints.ssh_wrap);
        assert_eq!(
            WorktreeHintMode::resolve_pair(None),
            (WorktreeHintMode::Ask, WorktreeHintMode::Ask)
        );
    }
}
