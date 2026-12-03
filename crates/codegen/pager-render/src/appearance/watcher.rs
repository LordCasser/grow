//! Appearance configuration loader (`[pager]` in `$GROW_HOME/config.toml`).
use super::config::AppearanceConfig;
use std::io;
use std::path::PathBuf;
use tokio::sync::watch;

/// Holds the resolved pager appearance configuration from `[pager]` in
/// `$GROW_HOME/config.toml`.
pub struct ConfigWatcher {
    rx: watch::Receiver<AppearanceConfig>,
    #[allow(dead_code)]
    state: WatcherState,
}
enum WatcherState {
    /// Static snapshot loaded at startup.
    Static {
        /// Keep sender alive so channel doesn't close.
        _tx: watch::Sender<AppearanceConfig>,
    },
}
impl ConfigWatcher {
    /// Start the config watcher from `[pager]` in `$GROW_HOME/config.toml`.
    pub async fn start() -> io::Result<Self> {
        Self::start_static()
    }
    /// Build a static config watcher from an already-parsed effective config
    /// without re-reading `$GROW_HOME/config.toml` from disk.
    pub fn from_toml(root: &toml::Value) -> Self {
        let config = root
            .get("pager")
            .cloned()
            .and_then(|pager_tbl| {
                pager_tbl
                    .try_into::<super::config::RawAppearanceConfig>()
                    .ok()
                    .map(AppearanceConfig::from)
            })
            .unwrap_or_default();
        let (tx, rx) = watch::channel(config);
        Self {
            rx,
            state: WatcherState::Static { _tx: tx },
        }
    }
    /// Get current config.
    pub fn current(&self) -> watch::Ref<'_, AppearanceConfig> {
        self.rx.borrow()
    }
    /// Wait for config to change. Never completes in static mode.
    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.rx.changed().await
    }
    /// Path to `$GROW_HOME/config.toml`.
    fn config_toml_path() -> PathBuf {
        crate::util::user_config_toml_path()
    }
    /// Start with `[pager]` config loaded from `$GROW_HOME/config.toml`.
    fn start_static() -> io::Result<Self> {
        let config = config::user_grow_home()
            .and_then(|_| std::fs::read_to_string(Self::config_toml_path()).ok())
            .and_then(|content| toml::from_str::<toml::Value>(&content).ok())
            .and_then(|root| root.get("pager").cloned())
            .and_then(|pager_tbl| {
                pager_tbl
                    .try_into::<super::config::RawAppearanceConfig>()
                    .ok()
                    .map(AppearanceConfig::from)
            })
            .unwrap_or_default();
        let (tx, rx) = watch::channel(config);
        Ok(Self {
            rx,
            state: WatcherState::Static { _tx: tx },
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn test_watcher_start() {
        let watcher = ConfigWatcher::start().await.unwrap();
        let config = watcher.current();
        let _ = config.scrollback.blocks.edit.indent;
        let _ = config.scrollback.blocks.edit.vpad;
    }
}
