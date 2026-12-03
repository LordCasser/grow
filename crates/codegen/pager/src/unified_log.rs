//! Unified log forwarding for the pager.
//!
//! Buffers log entries in memory with bounded byte/entry budgets and flushes
//! batches asynchronously to the local log sink (`$GROW_HOME/logs/pager.jsonl`
//! by default). Call [`init`] once at startup, then use [`info`], [`warn`],
//! [`error`], [`debug`] from anywhere.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use diagnostics::unified_log::{ClientLogEntry, LogLevel, LogNotificationParams, LogSource};

const MAX_ENTRY_BYTES: usize = 64 * 1024;
const MAX_PENDING_BYTES: usize = 1024 * 1024;
const MAX_PENDING_ENTRIES: usize = 256;
const MAX_BATCH_BYTES: usize = 256 * 1024;
const MAX_BATCH_ENTRIES: usize = 16;

pub struct LogBatchRequest {
    pub params: LogNotificationParams,
    pub response_tx: tokio::sync::oneshot::Sender<Result<(), String>>,
}

pub type LogSinkTx = tokio::sync::mpsc::UnboundedSender<LogBatchRequest>;
pub type LogSinkRx = tokio::sync::mpsc::UnboundedReceiver<LogBatchRequest>;

struct QueuedEntry {
    seq: u64,
    bytes: usize,
    entry: ClientLogEntry,
}

#[derive(Default)]
struct QueueState {
    entries: VecDeque<QueuedEntry>,
    bytes: usize,
    accepted_seq: u64,
}

struct Forwarder {
    started: OnceLock<()>,
    queue: Mutex<QueueState>,
    wake: tokio::sync::Notify,
    settled: tokio::sync::watch::Sender<u64>,
    warned_about_drops: AtomicBool,
}

static FORWARDER: LazyLock<Arc<Forwarder>> = LazyLock::new(|| Arc::new(Forwarder::new()));
const FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Initialize the unified log forwarder writing NDJSON entries under `$GROW_HOME/logs/pager.jsonl`.
pub fn init() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LogBatchRequest>();
    if !FORWARDER.initialize(tx) {
        return;
    }
    tokio::runtime::Handle::current().spawn(async move {
        while let Some(batch) = rx.recv().await {
            let entries = batch.params.entries;
            let res = tokio::task::spawn_blocking(move || append_entries_to_disk(&entries))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = batch.response_tx.send(res);
        }
    });
}

/// Initialize the unified log forwarder with a custom batch sink channel.
pub fn init_with_sink(tx: LogSinkTx) {
    let _ = FORWARDER.initialize(tx);
}

fn append_entries_to_disk(entries: &[ClientLogEntry]) -> io::Result<()> {
    let dir = config::grow_home().join("logs");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("pager.jsonl");
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    for entry in entries {
        if let Ok(line) = serde_json::to_string(entry) {
            writeln!(file, "{line}")?;
        }
    }
    Ok(())
}

fn now_ts() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn push_entry(lvl: LogLevel, msg: &str, sid: Option<&str>, ctx: Option<serde_json::Value>) {
    let entry = ClientLogEntry {
        ts: now_ts(),
        pid: std::process::id(),
        ver: version::VERSION.to_owned(),
        lvl,
        sid: sid.map(Into::into),
        msg: msg.into(),
        ctx,
    };
    FORWARDER.push(entry);
}

fn build_params(entries: Vec<ClientLogEntry>) -> Option<LogNotificationParams> {
    if entries.is_empty() {
        return None;
    }
    Some(LogNotificationParams {
        src: LogSource::GrowPager,
        entries,
    })
}

async fn send_batch(params: LogNotificationParams, tx: &LogSinkTx) {
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    if tx.send(LogBatchRequest { params, response_tx }).is_err() {
        return;
    }
    let _ = response_rx.await;
}

impl Forwarder {
    fn new() -> Self {
        let (settled, _) = tokio::sync::watch::channel(0);
        Self {
            started: OnceLock::new(),
            queue: Mutex::new(QueueState::default()),
            wake: tokio::sync::Notify::new(),
            settled,
            warned_about_drops: AtomicBool::new(false),
        }
    }

    /// Only the successful installer may start the sender.
    fn initialize(self: &Arc<Self>, tx: LogSinkTx) -> bool {
        if self.started.set(()).is_err() {
            return false;
        }
        let worker = Arc::clone(self);
        tokio::runtime::Handle::current().spawn(async move { worker.run(tx).await });
        self.wake.notify_one();
        true
    }

    fn push(&self, entry: ClientLogEntry) {
        let Some(bytes) = bounded_entry_size(&entry) else {
            self.warn_drop();
            return;
        };
        let Ok(mut queue) = self.queue.lock() else {
            return;
        };
        if queue.entries.len() >= MAX_PENDING_ENTRIES
            || queue.bytes.saturating_add(bytes) > MAX_PENDING_BYTES
        {
            drop(queue);
            self.warn_drop();
            return;
        }
        queue.accepted_seq = queue.accepted_seq.saturating_add(1);
        let seq = queue.accepted_seq;
        queue.bytes += bytes;
        queue.entries.push_back(QueuedEntry { seq, bytes, entry });
        if queue.entries.len() >= MAX_BATCH_ENTRIES && self.started.get().is_some() {
            self.wake.notify_one();
        }
    }

    fn warn_drop(&self) {
        if !self.warned_about_drops.swap(true, Ordering::Relaxed) {
            tracing::warn!("pager unified log entry dropped at forwarding budget");
        }
    }

    fn take_batch(&self) -> Option<(Vec<ClientLogEntry>, u64)> {
        let mut queue = self.queue.lock().ok()?;
        let mut entries = Vec::new();
        let mut batch_bytes = 0;
        let mut last_seq = 0;
        while let Some(front) = queue.entries.front() {
            if entries.len() >= MAX_BATCH_ENTRIES
                || (!entries.is_empty() && batch_bytes + front.bytes > MAX_BATCH_BYTES)
            {
                break;
            }
            let queued = queue.entries.pop_front().expect("front exists");
            queue.bytes -= queued.bytes;
            batch_bytes += queued.bytes;
            last_seq = queued.seq;
            entries.push(queued.entry);
        }
        (!entries.is_empty()).then_some((entries, last_seq))
    }

    async fn run(self: Arc<Self>, tx: LogSinkTx) {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = self.wake.notified() => {},
                _ = interval.tick() => {},
            }
            while let Some((entries, last_seq)) = self.take_batch() {
                if let Some(params) = build_params(entries) {
                    let _ = tokio::time::timeout(FLUSH_WAIT, send_batch(params, &tx)).await;
                }
                self.settled.send_replace(last_seq);
            }
        }
    }

    fn flush(&self) {
        if self.started.get().is_some() {
            self.wake.notify_one();
        }
    }

    async fn flush_blocking(&self) {
        if self.started.get().is_none() {
            return;
        }
        let target = match self.queue.lock() {
            Ok(queue) => queue.accepted_seq,
            Err(_) => return,
        };
        if target == 0 {
            return;
        }
        let mut settled = self.settled.subscribe();
        let deadline = tokio::time::Instant::now() + FLUSH_WAIT;
        self.flush();
        while *settled.borrow_and_update() < target {
            if tokio::time::timeout_at(deadline, settled.changed())
                .await
                .is_err()
            {
                break;
            }
        }
    }
}

struct BoundedCounter(usize);

impl Write for BoundedCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_ENTRY_BYTES.saturating_sub(self.0) {
            return Err(io::Error::other("pager log entry exceeds byte budget"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn bounded_entry_size(entry: &ClientLogEntry) -> Option<usize> {
    let mut counter = BoundedCounter(0);
    serde_json::to_writer(&mut counter, entry).ok()?;
    Some(counter.0)
}

/// Wake the single sender to flush buffered entries to the sink.
pub fn flush() {
    FORWARDER.flush();
}

/// Wait at most two seconds for all entries accepted before this call to settle.
pub async fn flush_blocking() {
    FORWARDER.flush_blocking().await;
}

/// Log an info-level entry.
pub fn info(msg: &str, sid: Option<&str>, ctx: Option<serde_json::Value>) {
    push_entry(LogLevel::Info, msg, sid, ctx);
}

/// Log a warn-level entry.
pub fn warn(msg: &str, sid: Option<&str>, ctx: Option<serde_json::Value>) {
    push_entry(LogLevel::Warn, msg, sid, ctx);
}

/// Log an error-level entry.
pub fn error(msg: &str, sid: Option<&str>, ctx: Option<serde_json::Value>) {
    push_entry(LogLevel::Error, msg, sid, ctx);
}

/// Log a debug-level entry.
pub fn debug(msg: &str, sid: Option<&str>, ctx: Option<serde_json::Value>) {
    push_entry(LogLevel::Debug, msg, sid, ctx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::runtime::Handle;

    fn entry(message: &str) -> ClientLogEntry {
        ClientLogEntry {
            ts: now_ts(),
            pid: 1,
            ver: "test".into(),
            lvl: LogLevel::Info,
            sid: None,
            msg: message.into(),
            ctx: None,
        }
    }

    async fn receive(rx: &mut LogSinkRx) -> LogNotificationParams {
        let batch = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("forwarding timeout")
            .expect("channel closed");
        let _ = batch.response_tx.send(Ok(()));
        batch.params
    }

    #[tokio::test]
    async fn unified_log_plain_thread_batch_uses_initialization_runtime() {
        let forwarder = Arc::new(Forwarder::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        let producer = Arc::clone(&forwarder);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            for n in 0..16 {
                producer.push(entry(&n.to_string()));
            }
        })
        .join()
        .unwrap();
        let params = receive(&mut rx).await;
        assert_eq!(params.entries.len(), 16);
        assert_eq!(params.entries[0].msg, "0");
        assert_eq!(params.entries[15].msg, "15");
        assert!(forwarder.queue.lock().unwrap().entries.is_empty());
    }

    #[tokio::test]
    async fn unified_log_preinit_flushes_preserve_entries_and_duplicate_init_keeps_owner() {
        let forwarder = Arc::new(Forwarder::new());
        forwarder.push(entry("startup"));
        forwarder.flush();
        forwarder.flush_blocking().await;
        assert_eq!(forwarder.queue.lock().unwrap().entries.len(), 1);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        let (other_tx, mut other_rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(!forwarder.initialize(other_tx));
        let ((), params) = tokio::join!(forwarder.flush_blocking(), receive(&mut rx));
        assert_eq!(params.entries[0].msg, "startup");
        assert!(other_rx.try_recv().is_err());
        assert!(forwarder.queue.lock().unwrap().entries.is_empty());
    }

    #[tokio::test]
    async fn unified_log_flush_releases_unacknowledged_batch_at_deadline() {
        let forwarder = Arc::new(Forwarder::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        forwarder.push(entry("held by peer"));
        let task_forwarder = Arc::clone(&forwarder);
        let started = tokio::time::Instant::now();
        let flushing = tokio::spawn(async move { task_forwarder.flush_blocking().await });
        let batch = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(FLUSH_WAIT + std::time::Duration::from_secs(2), flushing)
            .await
            .expect("flush exceeded watchdog")
            .unwrap();
        assert!(started.elapsed() >= FLUSH_WAIT);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !batch.response_tx.is_closed() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("worker did not release timed-out acknowledgement");
        assert!(batch.response_tx.send(Ok(())).is_err());
        assert!(forwarder.queue.lock().unwrap().entries.is_empty());
        assert!(rx.try_recv().is_err(), "timeout must not retry");
    }

    #[tokio::test]
    async fn unified_log_flush_closed_peer_finishes_without_deadline() {
        let forwarder = Arc::new(Forwarder::new());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        drop(rx);
        forwarder.push(entry("disconnected"));
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            forwarder.flush_blocking(),
        )
        .await
        .expect("closed channel should finish promptly");
    }

    #[tokio::test]
    async fn preinit_queue_rejects_oversize_and_new_entries_at_capacity() {
        let forwarder = Forwarder::new();
        let oversized = entry(&"x".repeat(MAX_ENTRY_BYTES));
        assert!(bounded_entry_size(&oversized).is_none());
        forwarder.push(oversized);
        for n in 0..MAX_PENDING_ENTRIES {
            forwarder.push(entry(&n.to_string()));
        }
        forwarder.push(entry("rejected"));
        let queue = forwarder.queue.lock().unwrap();
        assert_eq!(queue.entries.len(), MAX_PENDING_ENTRIES);
        assert_eq!(queue.accepted_seq, MAX_PENDING_ENTRIES as u64);
        assert_eq!(queue.entries.front().unwrap().entry.msg, "0");
        assert_eq!(
            queue.entries.back().unwrap().entry.msg,
            (MAX_PENDING_ENTRIES - 1).to_string()
        );
        assert!(queue.bytes <= MAX_PENDING_BYTES);
    }

    #[tokio::test]
    async fn preinit_queue_obeys_aggregate_byte_budget() {
        let forwarder = Forwarder::new();
        let large = entry(&"x".repeat(MAX_ENTRY_BYTES / 2));
        let bytes = bounded_entry_size(&large).unwrap();
        let accepted = MAX_PENDING_BYTES / bytes;
        assert!(accepted < MAX_PENDING_ENTRIES);
        for _ in 0..accepted {
            forwarder.push(large.clone());
        }
        forwarder.push(large);
        let queue = forwarder.queue.lock().unwrap();
        assert_eq!(queue.entries.len(), accepted);
        assert_eq!(queue.bytes, accepted * bytes);
        assert!(queue.bytes <= MAX_PENDING_BYTES);
    }

    #[tokio::test]
    async fn earlier_batch_is_included_in_later_exit_flush() {
        let forwarder = Arc::new(Forwarder::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        for n in 0..MAX_BATCH_ENTRIES {
            forwarder.push(entry(&n.to_string()));
        }
        let first = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        forwarder.push(entry("after first batch"));
        assert!(
            rx.try_recv().is_err(),
            "second batch bypassed the first ACK"
        );
        let waiting = Arc::clone(&forwarder);
        let mut flush = tokio::spawn(async move { waiting.flush_blocking().await });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut flush)
                .await
                .is_err(),
            "exit flush returned before an earlier batch settled"
        );
        let _ = first.response_tx.send(Ok(()));
        let second = receive(&mut rx).await;
        assert_eq!(second.entries.len(), 1);
        assert_eq!(second.entries[0].msg, "after first batch");
        tokio::time::timeout(std::time::Duration::from_secs(1), flush)
            .await
            .expect("exit flush did not reach prior accepted frontier")
            .unwrap();
    }

    #[tokio::test]
    async fn concurrent_flushes_wait_for_the_same_accepted_frontier() {
        let forwarder = Arc::new(Forwarder::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(forwarder.initialize(tx));
        forwarder.push(entry("shared"));
        let a = Arc::clone(&forwarder);
        let b = Arc::clone(&forwarder);
        let mut first = tokio::spawn(async move { a.flush_blocking().await });
        let mut second = tokio::spawn(async move { b.flush_blocking().await });
        let batch = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut first)
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut second)
                .await
                .is_err()
        );
        let _ = batch.response_tx.send(Ok(()));
        tokio::time::timeout(std::time::Duration::from_secs(1), first)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        assert!(
            rx.try_recv().is_err(),
            "concurrent flush duplicated the batch"
        );
    }
}
