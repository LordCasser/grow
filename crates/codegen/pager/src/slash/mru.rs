//! Slash command MRU / recency stored under `slash_mru` in `$GROW_HOME/state/ui.json`.
//!
//! Flat `command → last_used` map (canonical names). Tiebreaks use recency
//! decay (7-day half-life, 0.1 floor). Bounded to [`MAX_ENTRIES`].
//!
//! Ownership: each [`crate::slash::SlashController`] holds an
//! `Rc<RefCell<SlashMru>>` (single-threaded UI; no mutex). `AppView` owns one
//! store and injects it into every controller (agent prompts + dashboard
//! dispatch) so they stay in sync — no process-global singleton. Default and
//! test controllers get an isolated in-memory store (no disk I/O).
//!
//! Persistence: a `touch` only marks the store dirty (never blocks the UI on
//! disk). When a command is recorded, the controller hands an owned
//! [`MruSnapshot`] within the loader's 1 MiB byte allowance to [`persist_async`],
//! which serializes writes through one long-lived background thread via
//! `config::ui_state::mutate_ui_state_at` (locked atomic write preserving
//! sibling `dashboard` and `hints` sections in `$GROW_HOME/state/ui.json`).

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const RECENCY_HALF_LIFE_SECS: f64 = 7.0 * 86_400.0;
const RECENCY_FLOOR: f64 = 0.1;
const MAX_ENTRIES: usize = 256;
const MAX_STORE_BYTES: u64 = 1_048_576;

#[derive(Debug)]
pub struct SlashMru {
    by_command: HashMap<String, u64>,
    loaded: bool,
    dirty: bool,
    /// When false (tests), never touch disk.
    persist_enabled: bool,
    #[cfg(test)]
    store_path_override: Option<PathBuf>,
}

impl Default for SlashMru {
    fn default() -> Self {
        Self {
            by_command: HashMap::new(),
            loaded: false,
            dirty: false,
            persist_enabled: true,
            #[cfg(test)]
            store_path_override: None,
        }
    }
}

impl SlashMru {
    pub fn new() -> Self {
        Self::default()
    }

    /// Isolated store for unit tests (no disk I/O).
    pub fn new_in_memory() -> Self {
        Self {
            loaded: true,
            persist_enabled: false,
            ..Self::default()
        }
    }

    fn store_path(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(path) = &self.store_path_override {
            return path.clone();
        }
        config::grow_paths().ui_state_file()
    }

    fn normalize_command(command_name: &str) -> Option<String> {
        let name = command_name.trim().trim_start_matches('/');
        if name.is_empty() {
            None
        } else {
            Some(name.to_string())
        }
    }

    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Recency-with-decay tiebreak score.
    fn recency_score(last_used: u64, now: u64) -> u64 {
        if last_used == 0 {
            return 0;
        }
        let age = now.saturating_sub(last_used) as f64;
        let factor = (0.5_f64.powf(age / RECENCY_HALF_LIFE_SECS)).max(RECENCY_FLOOR);
        ((last_used as f64) * factor) as u64
    }

    fn ensure_loaded(&mut self) {
        if self.loaded || !self.persist_enabled {
            if !self.loaded {
                self.loaded = true;
            }
            return;
        }
        let path = self.store_path();
        self.load_from_path(&path);
    }

    fn load_from_path(&mut self, path: &std::path::Path) {
        match read_store(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.loaded = true;
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "slash MRU: read failed; using empty store, persistence disabled for session"
                );
                self.loaded = true;
                self.persist_enabled = false;
            }
            Ok(bytes) => match serde_json::from_slice::<config::ui_state::UiStateDocument>(&bytes) {
                Ok(doc) => {
                    self.by_command = doc.slash_mru;
                    self.trim_to_cap();
                    self.loaded = true;
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "slash MRU: corrupt ui.json ignored"
                    );
                    self.loaded = true;
                }
            },
        }
    }

    fn trim_to_cap(&mut self) {
        if self.by_command.len() <= MAX_ENTRIES {
            return;
        }
        let mut entries: Vec<(String, u64)> = self.by_command.drain().collect();
        entries.sort_by(|a, b| b.1.cmp(&a.1));
        entries.truncate(MAX_ENTRIES);
        self.by_command = entries.into_iter().collect();
    }

    /// Record use of a canonical command name (ignores typed prefix; flat model).
    pub fn touch(&mut self, _typed_prefix: &str, command_name: &str) {
        let Some(cmd) = Self::normalize_command(command_name) else {
            return;
        };
        self.ensure_loaded();
        let now = Self::now_secs();
        self.by_command.insert(cmd, now);
        self.trim_to_cap();
        if self.persist_enabled {
            self.dirty = true;
        }
    }

    pub fn last_used(&mut self, _typed_prefix: &str, command_name: &str) -> u64 {
        let Some(cmd) = Self::normalize_command(command_name) else {
            return 0;
        };
        self.ensure_loaded();
        self.by_command.get(&cmd).copied().unwrap_or(0)
    }

    pub fn rank_score(&mut self, _typed_prefix: &str, command_name: &str) -> u64 {
        let ts = self.last_used("", command_name);
        Self::recency_score(ts, Self::now_secs())
    }

    /// Take an owned, `Send` snapshot to persist when dirty; clears the dirty
    /// flag. Returns `None` when persistence is disabled (tests) or nothing
    /// changed. The snapshot is written off the UI thread by [`persist_async`].
    pub fn take_persist_snapshot(&mut self) -> Option<MruSnapshot> {
        if !self.persist_enabled || !self.dirty {
            return None;
        }
        let encoded_len = serde_json::to_vec(&self.by_command).ok()?.len();
        self.dirty = false;
        Some(MruSnapshot {
            path: self.store_path(),
            by_command: self.by_command.clone(),
            encoded_len,
        })
    }

    /// Re-flag unpersisted changes after a failed write so the next
    /// [`Self::take_persist_snapshot`] retries. No-op when persistence is off.
    pub fn mark_dirty(&mut self) {
        if self.persist_enabled {
            self.dirty = true;
        }
    }

    #[cfg(test)]
    pub fn seed_for_test(&mut self, _prefix: &str, command_name: &str, last_used: u64) {
        self.loaded = true;
        self.persist_enabled = false;
        if let Some(cmd) = Self::normalize_command(command_name) {
            self.by_command.insert(cmd, last_used);
        }
    }
}

fn read_store(path: &std::path::Path) -> io::Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_STORE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "UI state store is not a regular file within the byte allowance",
        ));
    }
    read_store_bytes(file, MAX_STORE_BYTES)
}

fn read_store_bytes(reader: impl Read, allowance: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(allowance + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > allowance {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "UI state store exceeds the byte allowance",
        ));
    }
    Ok(bytes)
}

/// An owned, `Send` snapshot of the MRU ready to write to `$GROW_HOME/state/ui.json`.
#[derive(Debug)]
pub struct MruSnapshot {
    path: PathBuf,
    by_command: HashMap<String, u64>,
    encoded_len: usize,
}

impl MruSnapshot {
    fn within_byte_allowance(&self) -> bool {
        self.encoded_len <= MAX_STORE_BYTES as usize
    }

    /// Locked atomic merge into `$GROW_HOME/state/ui.json` (preserving sibling
    /// `dashboard` and `hints` sections). Returns `true` on success.
    fn write(&self) -> bool {
        if !self.within_byte_allowance() {
            tracing::debug!(
                size_bytes = self.encoded_len,
                max_bytes = MAX_STORE_BYTES,
                "slash MRU: persist failed; snapshot exceeds byte allowance"
            );
            return false;
        }
        let entries = self.by_command.clone();
        match config::ui_state::mutate_ui_state_at(&self.path, move |doc| {
            doc.slash_mru = entries;
        }) {
            Ok(()) => true,
            Err(e) => {
                tracing::debug!(error = %e, "slash MRU: persist failed");
                false
            }
        }
    }
}

/// One pending complete snapshot, plus a bounded notification channel.
/// The worker never holds the pending lock during file IO.
struct MruWriter {
    wake: SyncSender<()>,
    pending: Arc<Mutex<Option<MruSnapshot>>>,
}

impl MruWriter {
    fn channel() -> (Self, Receiver<()>) {
        let (wake, receiver) = mpsc::sync_channel(1);
        (
            Self {
                wake,
                pending: Arc::new(Mutex::new(None)),
            },
            receiver,
        )
    }

    fn submit(&self, snapshot: MruSnapshot) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        *pending = Some(snapshot);
        match self.wake.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => true,
            Err(TrySendError::Disconnected(())) => {
                *pending = None;
                false
            }
        }
    }
}

fn write_pending_snapshots(receiver: Receiver<()>, pending: Arc<Mutex<Option<MruSnapshot>>>) {
    while receiver.recv().is_ok() {
        let snapshot = match pending.lock() {
            Ok(mut pending) => pending.take(),
            Err(_) => return,
        };
        if let Some(snapshot) = snapshot {
            snapshot.write();
        }
    }
}

/// Hand off a complete snapshot without doing file IO on the caller thread.
pub fn persist_async(snapshot: MruSnapshot) -> bool {
    if !snapshot.within_byte_allowance() {
        tracing::debug!(
            size_bytes = snapshot.encoded_len,
            max_bytes = MAX_STORE_BYTES,
            "slash MRU: handoff rejected; snapshot exceeds byte allowance"
        );
        return false;
    }

    static WRITER: OnceLock<Option<MruWriter>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (writer, receiver) = MruWriter::channel();
        let pending = Arc::clone(&writer.pending);
        match std::thread::Builder::new()
            .name("slash-mru-writer".to_string())
            .spawn(move || write_pending_snapshots(receiver, pending))
        {
            Ok(_) => Some(writer),
            Err(e) => {
                tracing::debug!(error = %e, "slash MRU: writer thread spawn failed");
                None
            }
        }
    });
    writer
        .as_ref()
        .is_some_and(|writer| writer.submit(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn make_snapshot(path: PathBuf, by_command: HashMap<String, u64>) -> MruSnapshot {
        let encoded_len = serde_json::to_vec(&by_command).unwrap().len();
        MruSnapshot {
            path,
            by_command,
            encoded_len,
        }
    }

    #[test]
    fn pending_snapshots_coalesce_and_worker_publishes_latest() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let (writer, receiver) = MruWriter::channel();
        for timestamp in 1..=1000 {
            assert!(writer.submit(make_snapshot(
                path.clone(),
                HashMap::from([("model".to_string(), timestamp)]),
            )));
        }
        assert!(!path.exists(), "submission must not perform file IO");
        let latest = writer
            .pending
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .by_command["model"];
        assert_eq!(latest, 1000);
        let pending = Arc::clone(&writer.pending);
        drop(writer);
        let worker = std::thread::spawn(move || write_pending_snapshots(receiver, pending));
        worker.join().unwrap();
        let loaded = config::ui_state::load_ui_state_from(&path);
        assert_eq!(loaded.slash_mru.get("model"), Some(&1000));
    }

    #[test]
    fn in_flight_snapshot_does_not_block_or_replace_latest_pending() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let (writer, receiver) = MruWriter::channel();
        assert!(writer.submit(make_snapshot(
            path.clone(),
            HashMap::from([("first".to_string(), 1)]),
        )));
        receiver.recv().unwrap();
        let in_flight = writer.pending.lock().unwrap().take().unwrap();
        for (cmd, ts) in [("middle", 2), ("latest", 3)] {
            assert!(writer.submit(make_snapshot(
                path.clone(),
                HashMap::from([(cmd.to_string(), ts)]),
            )));
        }
        assert!(in_flight.write());
        assert_eq!(
            config::ui_state::load_ui_state_from(&path).slash_mru.get("first"),
            Some(&1)
        );
        let pending = Arc::clone(&writer.pending);
        drop(writer);
        write_pending_snapshots(receiver, pending);
        let loaded = config::ui_state::load_ui_state_from(&path);
        assert_eq!(loaded.slash_mru.get("latest"), Some(&3));
    }

    #[test]
    fn disconnected_writer_rejects_without_synchronous_write() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        fs::write(&path, b"existing").unwrap();
        let (writer, receiver) = MruWriter::channel();
        drop(receiver);
        assert!(!writer.submit(make_snapshot(
            path.clone(),
            HashMap::from([("new".to_string(), 1)]),
        )));
        assert!(writer.pending.lock().unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), b"existing");
    }

    #[test]
    fn bounded_reader_handles_exact_limit_and_growth() {
        for length in [0, 8, 9, 128] {
            let mut reader = io::Cursor::new(vec![b' '; length]);
            let result = read_store_bytes(&mut reader, 8);
            assert_eq!(result.is_ok(), length <= 8);
            assert_eq!(reader.position(), length.min(9) as u64);
        }
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"1234").unwrap();
        assert_eq!(file.metadata().unwrap().len(), 4);
        let mut other_handle = file.try_clone().unwrap();
        other_handle.write_all(&[b'x'; 64]).unwrap();
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(0)).unwrap();
        assert!(read_store_bytes(&mut file, 4).is_err());
        assert_eq!(file.stream_position().unwrap(), 5);
    }

    #[test]
    fn oversized_store_disables_persistence_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let mut bytes = br#"{"slash_mru":{"model":42}}"#.to_vec();
        bytes.resize(MAX_STORE_BYTES as usize, b' ');
        fs::write(&path, &bytes).unwrap();
        let mut exact = SlashMru::new();
        exact.load_from_path(&path);
        assert_eq!(exact.last_used("", "model"), 42);
        assert!(exact.persist_enabled);
        bytes.push(b' ');
        fs::write(&path, &bytes).unwrap();
        let mut over = SlashMru::new();
        over.load_from_path(&path);
        assert!(over.loaded);
        assert!(!over.persist_enabled);
        over.touch("", "plan");
        assert!(over.take_persist_snapshot().is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn snapshot_write_preserves_sibling_ui_state_and_enforces_allowance() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        config::ui_state::set_hint_at(&path, "project_picker_disabled", serde_json::json!(true))
            .unwrap();

        assert!(make_snapshot(path.clone(), HashMap::from([("find".into(), 1)])).write());
        let loaded = config::ui_state::load_ui_state_from(&path);
        assert_eq!(loaded.slash_mru.get("find"), Some(&1));
        assert_eq!(
            loaded.hints.get("project_picker_disabled"),
            Some(&serde_json::json!(true))
        );

        let oversized = MruSnapshot {
            path: path.clone(),
            by_command: HashMap::new(),
            encoded_len: MAX_STORE_BYTES as usize + 1,
        };
        assert!(!oversized.write());
        let after = config::ui_state::load_ui_state_from(&path);
        assert_eq!(after.slash_mru.get("find"), Some(&1));
    }

    #[test]
    fn controller_rejects_oversized_snapshot_and_retains_dirty_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let mut store = SlashMru::new();
        store.loaded = true;
        store.store_path_override = Some(path.clone());
        let shared = std::rc::Rc::new(std::cell::RefCell::new(store));
        let mut controller = crate::slash::SlashController::with_mru(
            crate::slash::registry::CommandRegistry::new(Vec::new()),
            directory.path().to_path_buf(),
            std::rc::Rc::clone(&shared),
        );

        let command = format!("oversized-{}", "x".repeat(MAX_STORE_BYTES as usize));
        controller.record_command_use("", &command);

        assert!(
            shared.borrow().dirty,
            "rejected handoff must keep the store retryable"
        );
        assert!(!path.exists(), "rejected handoff must not publish a file");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn missing_corrupt_and_large_entry_count_keep_existing_policy() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        for bytes in [None, Some(b"invalid json".as_slice())] {
            if let Some(bytes) = bytes {
                fs::write(&path, bytes).unwrap();
            }
            let mut store = SlashMru::new();
            store.load_from_path(&path);
            assert!(store.loaded && store.persist_enabled);
            store.touch("", "plan");
            assert!(store.take_persist_snapshot().is_some());
        }
        let entries: HashMap<String, u64> = (0..300).map(|i| (format!("command-{i}"), i)).collect();
        let doc = config::ui_state::UiStateDocument {
            slash_mru: entries,
            ..Default::default()
        };
        fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        let mut store = SlashMru::new();
        store.load_from_path(&path);
        assert_eq!(store.by_command.len(), MAX_ENTRIES);
        assert_eq!(store.last_used("", "command-299"), 299);
        assert!(!store.by_command.contains_key("command-0"));
    }

    #[cfg(unix)]
    #[test]
    fn loader_accepts_regular_symlink_and_rejects_fifo_without_writer() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let link = directory.path().join("link");
        let fifo = directory.path().join("fifo");
        fs::write(&path, br#"{"slash_mru":{"model":42}}"#).unwrap();
        symlink(&path, &link).unwrap();
        let mut store = SlashMru::new();
        store.load_from_path(&link);
        assert_eq!(store.last_used("", "model"), 42);
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let dir_path = directory.path().to_path_buf();
        let worker = std::thread::spawn(move || {
            for path in [fifo, dir_path] {
                let mut store = SlashMru::new();
                store.load_from_path(&path);
                assert!(store.loaded && !store.persist_enabled);
                store.touch("", "plan");
                assert!(store.take_persist_snapshot().is_none());
            }
            tx.send(()).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn concurrent_snapshot_writers_publish_complete_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui.json");
        let maps: Vec<HashMap<String, u64>> = (0..4)
            .map(|index| {
                HashMap::from([(
                    format!("command-{index}-{}", "x".repeat(index * 512)),
                    index as u64 + 1,
                )])
            })
            .collect();
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = maps
                .iter()
                .map(|entries| {
                    let path = &path;
                    let maps = &maps;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        for _ in 0..12 {
                            assert!(make_snapshot(path.clone(), entries.clone()).write());
                            let loaded = config::ui_state::load_ui_state_from(path);
                            assert!(maps.contains(&loaded.slash_mru), "mixed or partial snapshot");
                        }
                    })
                })
                .collect();
            for job in jobs {
                job.join().unwrap();
            }
        });
    }

    #[test]
    fn touch_is_flat_by_command() {
        let mut mru = SlashMru::new_in_memory();
        mru.touch("p", "pager-headless");
        mru.touch("q", "quit");
        assert!(mru.last_used("anything", "pager-headless") > 0);
        assert!(mru.last_used("x", "quit") > 0);
        assert_eq!(mru.last_used("p", "quit"), mru.last_used("q", "quit"));
    }

    #[test]
    fn strips_leading_slash_on_command() {
        let mut mru = SlashMru::new_in_memory();
        mru.touch("m", "/model");
        assert!(mru.last_used("", "model") > 0);
        assert_eq!(mru.last_used("", "/model"), mru.last_used("", "model"));
    }

    #[test]
    fn recency_decays_stale_entries() {
        let now = 1_700_000_000_u64;
        let recent = SlashMru::recency_score(now - 60, now);
        let week_old = SlashMru::recency_score(now - 7 * 86_400, now);
        let month_old = SlashMru::recency_score(now - 30 * 86_400, now);
        assert!(recent > week_old);
        assert!(week_old > month_old);
        assert!(month_old > 0);
        assert_eq!(SlashMru::recency_score(0, now), 0);
    }

    #[test]
    fn in_memory_store_never_dirties_for_disk() {
        let mut mru = SlashMru::new_in_memory();
        mru.touch("p", "plan");
        assert!(!mru.dirty);
        assert!(mru.take_persist_snapshot().is_none());
    }

    #[test]
    fn dirty_store_yields_one_snapshot_then_clears() {
        let mut mru = SlashMru::new();
        mru.loaded = true;
        mru.touch("p", "plan");
        assert!(mru.dirty);
        assert!(mru.take_persist_snapshot().is_some());
        assert!(!mru.dirty);
        assert!(mru.take_persist_snapshot().is_none());
    }

    #[test]
    fn mark_dirty_requeues_after_failed_write() {
        let mut mru = SlashMru::new();
        mru.loaded = true;
        mru.touch("p", "plan");
        assert!(mru.take_persist_snapshot().is_some());
        assert!(mru.take_persist_snapshot().is_none());
        mru.mark_dirty();
        assert!(mru.take_persist_snapshot().is_some());
    }

    #[test]
    fn mark_dirty_noop_when_persistence_disabled() {
        let mut mru = SlashMru::new_in_memory();
        mru.mark_dirty();
        assert!(!mru.dirty);
        assert!(mru.take_persist_snapshot().is_none());
    }
}
