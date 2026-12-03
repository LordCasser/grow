//! Shared test utilities for the pager crate.
//!
//! Compiled only in `#[cfg(test)]` builds. Import via `crate::test_util`.

/// Minimal `AgentView` for unit tests outside the dispatch/handler modules
/// (which keep their own richer factories).
pub fn make_agent_view(session_id: Option<&str>, cwd: &str) -> crate::app::agent_view::AgentView {
    crate::app::agent_view::test_agent_view(session_id, std::path::PathBuf::from(cwd))
}

/// RAII guard for temporarily overriding an environment variable.
///
/// Captures the original value on construction and restores it on drop.
/// Used by theme and persist tests to redirect `HOME`/`USERPROFILE` to
/// temp directories without affecting the real user config.
pub struct EnvVarGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    /// Override `key` to `value` (paths, URLs, flags — anything OsStr-able),
    /// returning a guard that restores the original on drop.
    pub fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let original = std::env::var_os(key);
        unsafe {
            std::env::set_var(key, value);
        }
        Self { key, original }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        unsafe {
            if let Some(value) = &self.original {
                std::env::set_var(self.key, value);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }
}

/// Shared GROW_HOME boundary fixture for the resume-by-title startup and
/// pre-sandbox tests.
///
/// Callers run in an exact-test child process with `GROW_HOME` set before the
/// test harness starts. The parent owns the temporary directory for the full
/// child lifetime, so this fixture never mutates process environment.
pub struct GrowHomeFixture {
    home: std::path::PathBuf,
    cwd: tempfile::TempDir,
    cleanup: Vec<std::path::PathBuf>,
}

impl Drop for GrowHomeFixture {
    fn drop(&mut self) {
        for dir in &self.cleanup {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Default for GrowHomeFixture {
    fn default() -> Self {
        Self::new()
    }
}

impl GrowHomeFixture {
    pub fn new() -> Self {
        let home = std::env::var_os("GROW_HOME")
            .map(std::path::PathBuf::from)
            .expect("isolated child test must receive GROW_HOME");
        let cwd = tempfile::tempdir().expect("cwd tempdir");
        Self {
            home,
            cwd,
            cleanup: Vec::new(),
        }
    }

    /// Canonicalized so the session metadata cwd matches what production
    /// path resolution sees (macOS tempdirs are symlinked). Tests pass this
    /// through the explicit `*_for_cwd` seams; the process cwd is never
    /// mutated.
    pub fn cwd_str(&self) -> String {
        dunce::canonicalize(self.cwd.path())
            .expect("canonicalize cwd")
            .to_string_lossy()
            .to_string()
    }

    /// Seed a minimal persisted Solaris session for `id` under `$GROW_HOME/state/sessions/<id>/`,
    /// merging `extra` fields on top into `session:meta.metadata` (no legacy `meta.json`).
    pub fn write_summary(&mut self, cwd: &str, id: &str, extra: serde_json::Value) {
        let volume_dir = self.session_volume_dir(id);
        let files_dir = self.session_files_dir(id);
        for dir in [&volume_dir, &files_dir] {
            if !self.cleanup.contains(dir) {
                self.cleanup.push(dir.clone());
            }
        }
        let mut meta = grow_runtime::storage::GrowSessionMeta::new(id, std::path::Path::new(cwd));
        meta.created_at_ms = 1_751_328_000_000;
        meta.updated_at_ms = 1_751_328_000_000;
        meta.model = Some("grow-build".into());
        let mut v = serde_json::to_value(&meta).unwrap();
        if let Some(map) = extra.as_object() {
            for (k, val) in map {
                v[k.as_str()] = val.clone();
            }
            if !map.contains_key("created_at_ms")
                && let Some(iso) = map.get("created_at").and_then(|s| s.as_str())
                && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso)
            {
                v["created_at_ms"] = serde_json::json!(dt.timestamp_millis());
            }
            if !map.contains_key("updated_at_ms")
                && let Some(iso) = map.get("updated_at").and_then(|s| s.as_str())
                && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso)
            {
                v["updated_at_ms"] = serde_json::json!(dt.timestamp_millis());
            }
        }
        let merged: grow_runtime::storage::GrowSessionMeta = serde_json::from_value(v).unwrap();
        grow_runtime::storage::create_metadata_only_session_in(&self.home, &merged).unwrap();
    }

    /// Delete a previously written session dir (concurrent-delete simulation).
    pub fn remove_session(&self, _cwd: &str, id: &str) {
        let _ = std::fs::remove_dir_all(self.session_volume_dir(id));
        let _ = std::fs::remove_dir_all(self.session_files_dir(id));
    }

    fn session_volume_dir(&self, id: &str) -> std::path::PathBuf {
        config::GrowPaths::from_root(&self.home).session_volume_dir(id)
    }

    fn session_files_dir(&self, id: &str) -> std::path::PathBuf {
        config::GrowPaths::from_root(&self.home).session_files_dir(id)
    }
}

/// Run a process-global-home test in its own exact-test child.
///
/// `grow_home()` is cached process-wide. Setting `GROW_HOME` inside the normal
/// parallel unit-test process races with both other environment readers and
/// the first cache initialization, so tests that need a private home must get
/// it from the environment before their process starts.
pub fn run_with_isolated_grow_home(test_name: &str) -> bool {
    const CHILD_MARKER: &str = "GROW_PAGER_ISOLATED_HOME_TEST";
    if std::env::var_os(CHILD_MARKER).is_some() {
        return false;
    }

    // `module_path!()` includes the crate name, while libtest's exact test
    // names start at the first module inside the crate.
    let test_name = test_name.strip_prefix("pager::").unwrap_or(test_name);

    let home = tempfile::tempdir().expect("isolated GROW_HOME");
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env("GROW_HOME", home.path())
        .env(CHILD_MARKER, "1")
        .output()
        .expect("run isolated test child");
    assert!(
        output.status.success(),
        "isolated test {test_name} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("test {test_name} ... ok")),
        "isolated child did not run exact test {test_name}\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    true
}
