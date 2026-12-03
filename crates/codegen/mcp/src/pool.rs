//! Process-scoped, event-driven async MCP client pool supporting `stdio` and `Streamable HTTP`.
//!
//! Designed for zero-blocking session startup:
//! - [`McpPool::sync_configs_background`] updates the slot table immediately, emits initial
//!   [`McpPoolEvent::Progress`], and spawns concurrent per-server handshakes guarded by
//!   monotonic per-slot generations and a pool-wide [`CancellationToken`].
//! - Each slot maintains a lock-free cached [`McpServerSnapshot`] so UI/runtime reads
//!   ([`McpPool::list_servers_now`], [`McpPool::progress_snapshot`], [`McpPool::list_ready_tools_now`])
//!   never stall behind an in-flight handshake.
//! - Each live connection installs a [`PoolClientHandler`] that listens for server-pushed
//!   `notifications/tools/list_changed`, refreshes the server's tool catalog, and broadcasts
//!   [`McpPoolEvent::ToolsListChanged`] + [`McpPoolEvent::ServerUpdated`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use config_types::{McpServerConfig, McpServerTransportConfig};
use indexmap::IndexMap;
use parking_lot::RwLock;
use rmcp::ServiceExt;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ContentBlock, Implementation,
    ProtocolVersion,
};
use rmcp::service::{NotificationContext, RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tty_utils::ProcessScope;

use crate::mcp_http_client::{McpHttpClient, WarnBudget};
use crate::stdio::spawn_stdio_server;

pub const MCP_TOOL_NAME_DELIMITER: &str = "__";
pub const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 30;
const DEFAULT_TOOL_TIMEOUT_SECS: u64 = 120;

pub fn initialization_budget(startup_timeout_sec: u64) -> Duration {
    Duration::from_secs(startup_timeout_sec.saturating_mul(2).saturating_add(5))
}

fn build_http_client_resilient(
    header_map: reqwest::header::HeaderMap,
) -> Result<reqwest::Client, String> {
    let hdr_clone = header_map.clone();
    match std::panic::catch_unwind(move || {
        reqwest::Client::builder()
            .default_headers(hdr_clone)
            .build()
    }) {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => reqwest::Client::builder()
            .no_proxy()
            .default_headers(header_map)
            .build()
            .map_err(|e| e.to_string()),
    }
}

pub fn format_qualified_mcp_tool_name(server_name: &str, tool_name: &str) -> String {
    format!("mcp__{server_name}{MCP_TOOL_NAME_DELIMITER}{tool_name}")
}

pub fn split_qualified_mcp_tool_name(qualified: &str) -> Option<(&str, &str)> {
    let rest = qualified.strip_prefix("mcp__")?;
    rest.split_once(MCP_TOOL_NAME_DELIMITER)
}

fn transport_summary_for(config: &McpServerConfig) -> String {
    match &config.transport {
        McpServerTransportConfig::Stdio { command, args, .. } => {
            if args.is_empty() {
                format!("stdio: {command}")
            } else {
                format!("stdio: {command} {}", args.join(" "))
            }
        }
        McpServerTransportConfig::StreamableHttp { url, .. } => format!("http: {url}"),
    }
}

fn convert_rmcp_tools(
    server_name: &str,
    max_access: tool_protocol::ToolAccess,
    raw_tools: Vec<rmcp::model::Tool>,
) -> Vec<McpToolDescriptor> {
    raw_tools
        .into_iter()
        .map(|t| {
            let tool_name = t.name.into_owned();
            let read_only_hint = t
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false);
            let input_schema = serde_json::Value::Object(t.input_schema.as_ref().clone());
            McpToolDescriptor {
                qualified_name: format_qualified_mcp_tool_name(server_name, &tool_name),
                server_name: server_name.to_owned(),
                tool_name,
                description: t.description.map(|d| d.into_owned()).unwrap_or_default(),
                input_schema,
                read_only_hint,
                max_access,
            }
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("MCP server '{0}' not found")]
    ServerNotFound(String),
    #[error("MCP server '{0}' is disabled")]
    ServerDisabled(String),
    #[error("MCP server '{server}' failed to spawn: {message}")]
    SpawnFailed { server: String, message: String },
    #[error("MCP server '{server}' handshake timed out after {timeout:?}")]
    Timeout { server: String, timeout: Duration },
    #[error("MCP server '{server}' handshake failed: {message}")]
    HandshakeFailed { server: String, message: String },
    #[error("MCP tool '{server}/{tool}' call failed: {message}")]
    ToolCallFailed {
        server: String,
        tool: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpServerStatus {
    Disabled,
    Connecting,
    Ready { tool_count: usize },
    Failed { error: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerSnapshot {
    pub name: String,
    pub transport_summary: String,
    pub enabled: bool,
    pub status: McpServerStatus,
    pub tools: Vec<McpToolDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolDescriptor {
    pub qualified_name: String,
    pub server_name: String,
    pub tool_name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub read_only_hint: bool,
    pub max_access: tool_protocol::ToolAccess,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpImageContent {
    pub media_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpCallResult {
    pub content_text: String,
    pub images: Vec<McpImageContent>,
    pub is_error: bool,
}

/// Real-time lifecycle events emitted by [`McpPool`].
#[derive(Debug, Clone)]
pub enum McpPoolEvent {
    /// Aggregate background initialization progress across enabled servers.
    /// `connected` is the count of settled (`Ready` + `Failed`) servers out of `total` enabled.
    Progress {
        connected: usize,
        total: usize,
        ready: usize,
    },
    /// Individual server status or tool catalog updated.
    ServerUpdated(McpServerSnapshot),
    /// A server was removed from the active configuration.
    ServerRemoved { server_name: String },
    /// An already-connected server sent `notifications/tools/list_changed` and its tools refreshed.
    ToolsListChanged {
        server_name: String,
        tools: Vec<McpToolDescriptor>,
    },
}

/// `rmcp` client handler that forwards `notifications/tools/list_changed` without blocking the
/// transport receive loop.
#[derive(Clone)]
struct PoolClientHandler {
    config: ClientConfig,
    tools_changed_tx: mpsc::UnboundedSender<()>,
}

impl ClientHandler for PoolClientHandler {
    fn get_info(&self) -> ClientConfig {
        self.config.clone()
    }

    fn on_tool_list_changed(
        &self,
        _context: NotificationContext<RoleClient>,
    ) -> impl std::future::Future<Output = ()> + Send + '_ {
        let _ = self.tools_changed_tx.send(());
        std::future::ready(())
    }
}

struct ConnectedClient {
    service: Arc<RunningService<RoleClient, PoolClientHandler>>,
    tools: Vec<McpToolDescriptor>,
    /// Cancels the per-connection `notifications/tools/list_changed` refresher task on disconnect.
    listener_cancel: CancellationToken,
}

struct ServerSlot {
    name: String,
    config: McpServerConfig,
    base_cwd: PathBuf,
    status: McpServerStatus,
    connected: Option<ConnectedClient>,
    warn_budget: WarnBudget,
}

struct SlotHandle {
    generation: AtomicU64,
    /// Lock-free (short RwLock) desired config + latest snapshot for instant non-blocking reads.
    desired_config: RwLock<(McpServerConfig, PathBuf)>,
    snapshot: RwLock<McpServerSnapshot>,
    /// Async mutex serializing connect/disconnect/tool-call mutations on this server only.
    inner: tokio::sync::Mutex<ServerSlot>,
}

impl SlotHandle {
    fn new(name: String, cfg: McpServerConfig, cwd: PathBuf) -> Self {
        let status = if cfg.enabled {
            McpServerStatus::Connecting
        } else {
            McpServerStatus::Disabled
        };
        let snap = McpServerSnapshot {
            name: name.clone(),
            transport_summary: transport_summary_for(&cfg),
            enabled: cfg.enabled,
            status: status.clone(),
            tools: Vec::new(),
        };
        let slot = ServerSlot {
            name,
            config: cfg.clone(),
            base_cwd: cwd.clone(),
            status,
            connected: None,
            warn_budget: WarnBudget::default(),
        };
        Self {
            generation: AtomicU64::new(1),
            desired_config: RwLock::new((cfg, cwd)),
            snapshot: RwLock::new(snap),
            inner: tokio::sync::Mutex::new(slot),
        }
    }

    fn publish_snapshot(&self, slot: &ServerSlot) -> McpServerSnapshot {
        let status = match (&slot.status, &slot.connected) {
            (McpServerStatus::Ready { .. }, Some(conn)) if conn.service.is_transport_closed() => {
                McpServerStatus::Failed {
                    error: "transport closed".to_string(),
                }
            }
            _ => slot.status.clone(),
        };
        let tools = slot
            .connected
            .as_ref()
            .map(|c| c.tools.clone())
            .unwrap_or_default();
        let snap = McpServerSnapshot {
            name: slot.name.clone(),
            transport_summary: transport_summary_for(&slot.config),
            enabled: slot.config.enabled,
            status,
            tools,
        };
        *self.snapshot.write() = snap.clone();
        snap
    }
}

/// Process-wide MCP connection pool shared across sessions in a single `grow` process.
///
/// Switching sessions in the TUI closes and reopens Solaris `AgentServer` volumes,
/// while keeping MCP child processes and HTTP streams alive here without re-handshaking.
#[derive(Clone)]
pub struct McpPool {
    slots: Arc<RwLock<IndexMap<String, Arc<SlotHandle>>>>,
    process_scope: ProcessScope,
    cancel: CancellationToken,
    event_tx: broadcast::Sender<McpPoolEvent>,
}

impl Default for McpPool {
    fn default() -> Self {
        Self::new()
    }
}

impl McpPool {
    pub fn new() -> Self {
        let (event_tx, _) = broadcast::channel(512);
        Self {
            slots: Arc::new(RwLock::new(IndexMap::new())),
            process_scope: ProcessScope::new(),
            cancel: CancellationToken::new(),
            event_tx,
        }
    }

    /// Subscribe to real-time [`McpPoolEvent`] lifecycle notifications.
    pub fn subscribe(&self) -> broadcast::Receiver<McpPoolEvent> {
        self.event_tx.subscribe()
    }

    /// Instant, non-blocking aggregate progress across enabled servers:
    /// `(settled_count, total_enabled, ready_count)`.
    pub fn progress_snapshot(&self) -> (usize, usize, usize) {
        let guard = self.slots.read();
        let mut total = 0usize;
        let mut settled = 0usize;
        let mut ready = 0usize;
        for handle in guard.values() {
            let snap = handle.snapshot.read();
            if !snap.enabled {
                continue;
            }
            total += 1;
            match snap.status {
                McpServerStatus::Ready { .. } => {
                    settled += 1;
                    ready += 1;
                }
                McpServerStatus::Failed { .. } => {
                    settled += 1;
                }
                McpServerStatus::Connecting | McpServerStatus::Disabled => {}
            }
        }
        (settled, total, ready)
    }

    fn emit_progress(&self) {
        let (connected, total, ready) = self.progress_snapshot();
        let _ = self.event_tx.send(McpPoolEvent::Progress {
            connected,
            total,
            ready,
        });
    }

    /// Non-blocking background synchronization of the pool with a resolved `mcpServers` map.
    ///
    /// - Updates the slot registry immediately without awaiting any handshake.
    /// - Unchanged, healthy servers stay connected without re-handshaking.
    /// - Newly added, re-enabled, or transport-modified servers connect concurrently in the
    ///   background, guarded by per-slot generation tokens so superseded handshakes never
    ///   clobber newer state.
    /// - Removed or disabled servers disconnect asynchronously.
    /// - Returns the spawned background task handles (callers like [`Self::sync_configs`] or tests
    ///   may await them; interactive startup simply drops them).
    pub fn sync_configs_background(
        &self,
        configs: IndexMap<String, McpServerConfig>,
        cwd: &Path,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let mut removed: Vec<(String, Arc<SlotHandle>)> = Vec::new();
        let mut to_disconnect: Vec<(Arc<SlotHandle>, McpServerConfig, PathBuf, u64)> = Vec::new();
        let mut to_connect: Vec<(Arc<SlotHandle>, McpServerConfig, PathBuf, u64)> = Vec::new();
        let mut immediate_updates: Vec<McpServerSnapshot> = Vec::new();
        let cwd_buf = cwd.to_path_buf();

        {
            let mut guard = self.slots.write();
            let incoming_names: std::collections::HashSet<&str> =
                configs.keys().map(String::as_str).collect();
            let stale_keys: Vec<String> = guard
                .keys()
                .filter(|k| !incoming_names.contains(k.as_str()))
                .cloned()
                .collect();
            for key in stale_keys {
                if let Some(handle) = guard.shift_remove(&key) {
                    handle.generation.fetch_add(1, Ordering::AcqRel);
                    removed.push((key, handle));
                }
            }

            for (name, cfg) in configs {
                if let Some(existing) = guard.get(&name).cloned() {
                    let (prev_cfg, prev_cwd) = existing.desired_config.read().clone();
                    let cur_snap = existing.snapshot.read().clone();

                    let transport_changed = prev_cfg.transport != cfg.transport
                        || prev_cfg.startup_timeout_sec != cfg.startup_timeout_sec
                        || prev_cfg.max_access != cfg.max_access
                        || prev_cfg.expose_image_base64 != cfg.expose_image_base64
                        || prev_cwd != cwd_buf;
                    let enabled_changed = prev_cfg.enabled != cfg.enabled;

                    *existing.desired_config.write() = (cfg.clone(), cwd_buf.clone());

                    if !cfg.enabled {
                        if enabled_changed || cur_snap.enabled || cur_snap.status != McpServerStatus::Disabled {
                            let next_gen = existing.generation.fetch_add(1, Ordering::AcqRel) + 1;
                            let next_snap = McpServerSnapshot {
                                name: name.clone(),
                                transport_summary: transport_summary_for(&cfg),
                                enabled: false,
                                status: McpServerStatus::Disabled,
                                tools: Vec::new(),
                            };
                            *existing.snapshot.write() = next_snap.clone();
                            immediate_updates.push(next_snap);
                            to_disconnect.push((existing, cfg, cwd_buf.clone(), next_gen));
                        }
                        continue;
                    }

                    let is_healthy_or_inflight = matches!(
                        cur_snap.status,
                        McpServerStatus::Ready { .. } | McpServerStatus::Connecting
                    );
                    let already_failed = matches!(cur_snap.status, McpServerStatus::Failed { .. });

                    if (is_healthy_or_inflight || already_failed)
                        && !transport_changed
                        && !enabled_changed
                    {
                        // Still update non-transport timeouts on the inner slot if unlocked.
                        if let Ok(mut locked) = existing.inner.try_lock() {
                            locked.config = cfg;
                            locked.base_cwd = cwd_buf.clone();
                        }
                        continue;
                    }

                    let next_gen = existing.generation.fetch_add(1, Ordering::AcqRel) + 1;
                    let next_snap = McpServerSnapshot {
                        name: name.clone(),
                        transport_summary: transport_summary_for(&cfg),
                        enabled: true,
                        status: McpServerStatus::Connecting,
                        tools: Vec::new(),
                    };
                    *existing.snapshot.write() = next_snap.clone();
                    immediate_updates.push(next_snap);
                    to_connect.push((existing, cfg, cwd_buf.clone(), next_gen));
                } else {
                    let handle = Arc::new(SlotHandle::new(name.clone(), cfg.clone(), cwd_buf.clone()));
                    let init_snap = handle.snapshot.read().clone();
                    guard.insert(name, Arc::clone(&handle));
                    immediate_updates.push(init_snap);
                    if cfg.enabled {
                        to_connect.push((handle, cfg, cwd_buf.clone(), 1));
                    }
                }
            }
        }

        for (server_name, _) in &removed {
            let _ = self.event_tx.send(McpPoolEvent::ServerRemoved {
                server_name: server_name.clone(),
            });
        }
        for snap in immediate_updates {
            let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap));
        }
        self.emit_progress();

        let mut handles = Vec::with_capacity(removed.len() + to_disconnect.len() + to_connect.len());

        for (_, slot_handle) in removed {
            handles.push(tokio::spawn(async move {
                let mut locked = slot_handle.inner.lock().await;
                Self::disconnect_slot(&mut locked).await;
            }));
        }

        for (slot_handle, cfg, cwd_dir, expected_gen) in to_disconnect {
            let pool = self.clone();
            handles.push(tokio::spawn(async move {
                let mut locked = slot_handle.inner.lock().await;
                if slot_handle.generation.load(Ordering::Acquire) != expected_gen {
                    return;
                }
                locked.config = cfg;
                locked.base_cwd = cwd_dir;
                Self::disconnect_slot(&mut locked).await;
                locked.status = McpServerStatus::Disabled;
                let snap = slot_handle.publish_snapshot(&locked);
                let _ = pool.event_tx.send(McpPoolEvent::ServerUpdated(snap));
                pool.emit_progress();
            }));
        }

        for (slot_handle, cfg, cwd_dir, expected_gen) in to_connect {
            let pool = self.clone();
            handles.push(tokio::spawn(async move {
                pool.run_connect_task(slot_handle, cfg, cwd_dir, expected_gen)
                    .await;
            }));
        }

        handles
    }

    async fn run_connect_task(
        &self,
        slot_handle: Arc<SlotHandle>,
        cfg: McpServerConfig,
        cwd_dir: PathBuf,
        expected_gen: u64,
    ) {
        if self.cancel.is_cancelled()
            || slot_handle.generation.load(Ordering::Acquire) != expected_gen
        {
            return;
        }
        let mut locked = slot_handle.inner.lock().await;
        if self.cancel.is_cancelled()
            || slot_handle.generation.load(Ordering::Acquire) != expected_gen
        {
            return;
        }
        locked.config = cfg;
        locked.base_cwd = cwd_dir;
        Self::disconnect_slot(&mut locked).await;
        if !locked.config.enabled {
            locked.status = McpServerStatus::Disabled;
            let snap = slot_handle.publish_snapshot(&locked);
            let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap));
            self.emit_progress();
            return;
        }

        let res = Self::connect_slot(
            &mut locked,
            &slot_handle,
            expected_gen,
            &self.process_scope,
            &self.cancel,
            self.event_tx.clone(),
        )
        .await;

        // Guard against superseded config updates or pool shutdown during the async handshake.
        if self.cancel.is_cancelled()
            || slot_handle.generation.load(Ordering::Acquire) != expected_gen
        {
            Self::disconnect_slot(&mut locked).await;
            return;
        }

        let _ = res;
        let snap = slot_handle.publish_snapshot(&locked);
        let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap));
        self.emit_progress();
    }

    /// Synchronize the pool with a resolved `mcpServers` map and wait until all initiated
    /// handshakes/disconnects settle.
    pub async fn sync_configs(&self, configs: IndexMap<String, McpServerConfig>, cwd: &Path) {
        let handles = self.sync_configs_background(configs, cwd);
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// Instant, non-blocking snapshot of all configured servers (never blocks on in-flight handshakes).
    pub fn list_servers_now(&self) -> Vec<McpServerSnapshot> {
        let entries: Vec<Arc<SlotHandle>> = self.slots.read().values().cloned().collect();
        let mut out = Vec::with_capacity(entries.len());
        for handle in entries {
            // Opportunistically refresh transport-closed status when slot mutex is uncontended.
            if let Ok(mut locked) = handle.inner.try_lock()
                && matches!(locked.status, McpServerStatus::Ready { .. })
                && locked
                    .connected
                    .as_ref()
                    .is_some_and(|c| c.service.is_transport_closed())
            {
                locked.status = McpServerStatus::Failed {
                    error: "transport closed".to_string(),
                };
                out.push(handle.publish_snapshot(&locked));
                continue;
            }
            out.push(handle.snapshot.read().clone());
        }
        out
    }

    pub async fn list_servers(&self) -> Vec<McpServerSnapshot> {
        self.list_servers_now()
    }

    pub async fn list_tools(&self) -> Vec<McpToolDescriptor> {
        self.list_ready_tools_now()
    }

    /// Snapshot tools from all currently-ready MCP servers without blocking on
    /// slots that are still mid-handshake.
    pub fn list_ready_tools_now(&self) -> Vec<McpToolDescriptor> {
        self.list_servers_now()
            .into_iter()
            .filter(|s| s.enabled && matches!(s.status, McpServerStatus::Ready { .. }))
            .flat_map(|s| s.tools)
            .collect()
    }

    /// Snapshot the current ready tools for a single server without blocking.
    pub fn server_snapshot_now(&self, server_name: &str) -> Option<McpServerSnapshot> {
        let handle = self.slots.read().get(server_name).cloned()?;
        Some(handle.snapshot.read().clone())
    }

    /// Non-blocking enable/disable of an existing server in the pool.
    pub fn set_server_enabled_background(
        &self,
        server_name: &str,
        enabled: bool,
    ) -> Result<tokio::task::JoinHandle<Result<McpServerSnapshot, McpError>>, McpError> {
        let handle = self
            .slots
            .read()
            .get(server_name)
            .cloned()
            .ok_or_else(|| McpError::ServerNotFound(server_name.to_string()))?;

        let (mut cfg, cwd_dir) = handle.desired_config.read().clone();
        cfg.enabled = enabled;
        *handle.desired_config.write() = (cfg.clone(), cwd_dir.clone());

        let expected_gen = handle.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let provisional_snap = McpServerSnapshot {
            name: server_name.to_owned(),
            transport_summary: transport_summary_for(&cfg),
            enabled,
            status: if enabled {
                McpServerStatus::Connecting
            } else {
                McpServerStatus::Disabled
            },
            tools: Vec::new(),
        };
        *handle.snapshot.write() = provisional_snap.clone();
        let _ = self
            .event_tx
            .send(McpPoolEvent::ServerUpdated(provisional_snap));
        self.emit_progress();

        let pool = self.clone();
        Ok(tokio::spawn(async move {
            let mut locked = handle.inner.lock().await;
            if pool.cancel.is_cancelled()
                || handle.generation.load(Ordering::Acquire) != expected_gen
            {
                return Ok(handle.snapshot.read().clone());
            }
            locked.config = cfg;
            locked.base_cwd = cwd_dir;
            Self::disconnect_slot(&mut locked).await;
            if enabled {
                let _ = Self::connect_slot(
                    &mut locked,
                    &handle,
                    expected_gen,
                    &pool.process_scope,
                    &pool.cancel,
                    pool.event_tx.clone(),
                )
                .await;
                if pool.cancel.is_cancelled()
                    || handle.generation.load(Ordering::Acquire) != expected_gen
                {
                    Self::disconnect_slot(&mut locked).await;
                    return Ok(handle.snapshot.read().clone());
                }
            } else {
                locked.status = McpServerStatus::Disabled;
            }
            let snap = handle.publish_snapshot(&locked);
            let _ = pool.event_tx.send(McpPoolEvent::ServerUpdated(snap.clone()));
            pool.emit_progress();
            Ok(snap)
        }))
    }

    pub async fn set_server_enabled(
        &self,
        server_name: &str,
        enabled: bool,
    ) -> Result<McpServerSnapshot, McpError> {
        let task = self.set_server_enabled_background(server_name, enabled)?;
        task.await.map_err(|e| McpError::HandshakeFailed {
            server: server_name.to_owned(),
            message: e.to_string(),
        })?
    }

    pub async fn restart_server(&self, server_name: &str) -> Result<McpServerSnapshot, McpError> {
        let handle = self
            .slots
            .read()
            .get(server_name)
            .cloned()
            .ok_or_else(|| McpError::ServerNotFound(server_name.to_string()))?;
        let (cfg, cwd_dir) = handle.desired_config.read().clone();
        if !cfg.enabled {
            return Err(McpError::ServerDisabled(server_name.to_string()));
        }
        let expected_gen = handle.generation.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut snap = handle.snapshot.write();
            snap.status = McpServerStatus::Connecting;
            snap.tools.clear();
            let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap.clone()));
        }
        self.emit_progress();

        let mut locked = handle.inner.lock().await;
        if handle.generation.load(Ordering::Acquire) != expected_gen {
            return Ok(handle.snapshot.read().clone());
        }
        locked.config = cfg;
        locked.base_cwd = cwd_dir;
        Self::disconnect_slot(&mut locked).await;
        let res = Self::connect_slot(
            &mut locked,
            &handle,
            expected_gen,
            &self.process_scope,
            &self.cancel,
            self.event_tx.clone(),
        )
        .await;
        let snap = handle.publish_snapshot(&locked);
        let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap.clone()));
        self.emit_progress();
        res?;
        Ok(snap)
    }

    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Result<McpCallResult, McpError> {
        let handle = self
            .slots
            .read()
            .get(server_name)
            .cloned()
            .ok_or_else(|| McpError::ServerNotFound(server_name.to_string()))?;

        let (service, timeout_secs, expose_image_base64) = {
            let mut locked = handle.inner.lock().await;
            if !locked.config.enabled {
                return Err(McpError::ServerDisabled(server_name.to_string()));
            }
            let needs_reconnect = locked
                .connected
                .as_ref()
                .is_none_or(|c| c.service.is_transport_closed());
            if needs_reconnect {
                let gen_now = handle.generation.load(Ordering::Acquire);
                Self::disconnect_slot(&mut locked).await;
                let connect_res = Self::connect_slot(
                    &mut locked,
                    &handle,
                    gen_now,
                    &self.process_scope,
                    &self.cancel,
                    self.event_tx.clone(),
                )
                .await;
                let snap = handle.publish_snapshot(&locked);
                let _ = self.event_tx.send(McpPoolEvent::ServerUpdated(snap));
                self.emit_progress();
                connect_res?;
            }
            let conn = locked
                .connected
                .as_ref()
                .expect("connected after successful connect_slot");
            let timeout = locked
                .config
                .tool_timeouts
                .as_ref()
                .and_then(|m| m.get(tool_name).copied())
                .or(locked.config.tool_timeout_sec)
                .unwrap_or(DEFAULT_TOOL_TIMEOUT_SECS);
            (
                Arc::clone(&conn.service),
                timeout,
                locked.config.expose_image_base64.unwrap_or(false),
            )
        };

        let mut params = CallToolRequestParams::new(tool_name.to_string());
        params.arguments = Some(arguments);

        let result = tokio::time::timeout(
            Duration::from_secs(timeout_secs),
            service.call_tool(params),
        )
        .await
        .map_err(|_| McpError::ToolCallFailed {
            server: server_name.to_string(),
            tool: tool_name.to_string(),
            message: format!("timed out after {timeout_secs}s"),
        })?
        .map_err(|e| McpError::ToolCallFailed {
            server: server_name.to_string(),
            tool: tool_name.to_string(),
            message: e.to_string(),
        })?;

        let mut text_parts = Vec::new();
        let mut images = Vec::new();
        for block in result.content {
            match block {
                ContentBlock::Text(t) => text_parts.push(t.text),
                ContentBlock::Image(img) => {
                    if expose_image_base64 {
                        text_parts.push(format!("data:{};base64,{}", img.mime_type, img.data));
                    }
                    images.push(McpImageContent {
                        media_type: img.mime_type,
                        data_base64: img.data,
                    });
                }
                ContentBlock::Resource(res) => match res.resource {
                    rmcp::model::ResourceContents::TextResourceContents { uri, text, .. } => {
                        text_parts.push(format!("[Resource {uri}]\n{text}"));
                    }
                    rmcp::model::ResourceContents::BlobResourceContents {
                        uri, mime_type, ..
                    } => {
                        text_parts.push(format!(
                            "[Binary resource {uri} ({})]",
                            mime_type.unwrap_or_else(|| "application/octet-stream".to_string())
                        ));
                    }
                    _ => {}
                },
                ContentBlock::Audio(_) => {
                    text_parts.push("[Audio content omitted]".to_string());
                }
                ContentBlock::ResourceLink(link) => {
                    text_parts.push(format!("[Resource link: {} ({})]", link.name, link.uri));
                }
                _ => {}
            }
        }

        Ok(McpCallResult {
            content_text: text_parts.join("\n"),
            images,
            is_error: result.is_error.unwrap_or(false),
        })
    }

    pub async fn shutdown_all(&self) {
        // Cancel all pending background handshakes and tool-change listeners first.
        self.cancel.cancel();
        // Terminate child stdio MCP processes immediately so in-flight stdio handshakes unwind.
        self.process_scope.kill_all();
        let handles: Vec<Arc<SlotHandle>> = {
            let mut guard = self.slots.write();
            guard.drain(..).map(|(_, v)| v).collect()
        };
        for handle in handles {
            handle.generation.fetch_add(1, Ordering::AcqRel);
            // Never stall process exit waiting on a hanging remote HTTP handshake.
            if let Ok(mut locked) = handle.inner.try_lock() {
                let _ = tokio::time::timeout(
                    Duration::from_millis(250),
                    Self::disconnect_slot(&mut locked),
                )
                .await;
            }
        }
    }

    /// Build HTTP `StreamableHttpClientTransport` for one-shot diagnostic probing.
    pub fn build_http_transport(
        server_name: &str,
        url: &str,
        bearer_token_env_var: Option<&str>,
        headers: Option<&std::collections::HashMap<String, String>>,
    ) -> Result<StreamableHttpClientTransport<McpHttpClient<reqwest::Client>>, String> {
        let mut header_map = reqwest::header::HeaderMap::new();
        if let Some(hdrs) = headers {
            for (k, v) in hdrs {
                if let (Ok(name), Ok(val)) = (
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                    v.parse::<reqwest::header::HeaderValue>(),
                ) {
                    header_map.insert(name, val);
                }
            }
        }
        if let Some(env_var) = bearer_token_env_var
            && let Ok(token) = std::env::var(env_var)
            && let Ok(val) = format!("Bearer {token}").parse::<reqwest::header::HeaderValue>()
        {
            header_map.insert(reqwest::header::AUTHORIZATION, val);
        }
        let req_client = build_http_client_resilient(header_map)?;
        let throttled = McpHttpClient::new(req_client, server_name, WarnBudget::default());
        Ok(StreamableHttpClientTransport::with_client(
            throttled,
            StreamableHttpClientTransportConfig::with_uri(url),
        ))
    }

    async fn disconnect_slot(slot: &mut ServerSlot) {
        if let Some(conn) = slot.connected.take() {
            conn.listener_cancel.cancel();
            if let Ok(owned) = Arc::try_unwrap(conn.service) {
                let _ = owned.cancel().await;
            }
        }
    }

    async fn connect_slot(
        slot: &mut ServerSlot,
        slot_handle: &Arc<SlotHandle>,
        expected_gen: u64,
        scope: &ProcessScope,
        pool_cancel: &CancellationToken,
        event_tx: broadcast::Sender<McpPoolEvent>,
    ) -> Result<(), McpError> {
        slot.status = McpServerStatus::Connecting;
        let startup_timeout = Duration::from_secs(
            slot.config
                .startup_timeout_sec
                .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SECS),
        );
        let client_cfg = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new(
                format!("grow-{}", slot.name),
                version::VERSION.to_string(),
            ),
        )
        .with_protocol_version(ProtocolVersion::V_2025_06_18);

        let (tools_changed_tx, mut tools_changed_rx) = mpsc::unbounded_channel();
        let handler = PoolClientHandler {
            config: client_cfg,
            tools_changed_tx,
        };

        let service_res: Result<RunningService<RoleClient, PoolClientHandler>, McpError> =
            match &slot.config.transport {
                McpServerTransportConfig::Stdio {
                    command,
                    args,
                    env,
                    cwd,
                } => {
                    let resolved_cwd = cwd
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| slot.base_cwd.clone());
                    let transport_res = spawn_stdio_server(
                        &slot.name,
                        command,
                        args,
                        env.as_ref(),
                        Some(&resolved_cwd),
                        Some(scope),
                    )
                    .map_err(|e| McpError::SpawnFailed {
                        server: slot.name.clone(),
                        message: e.to_string(),
                    });
                    match transport_res {
                        Err(err) => Err(err),
                        Ok(transport) => tokio::select! {
                            biased;
                            _ = pool_cancel.cancelled() => Err(McpError::HandshakeFailed {
                                server: slot.name.clone(),
                                message: "cancelled".to_string(),
                            }),
                            res = tokio::time::timeout(startup_timeout, handler.serve(transport)) => {
                                res.map_err(|_| McpError::Timeout {
                                    server: slot.name.clone(),
                                    timeout: startup_timeout,
                                })
                                .and_then(|inner| inner.map_err(|e| McpError::HandshakeFailed {
                                    server: slot.name.clone(),
                                    message: e.to_string(),
                                }))
                            }
                        },
                    }
                }
                McpServerTransportConfig::StreamableHttp {
                    url,
                    bearer_token_env_var,
                    headers,
                    ..
                } => {
                    let mut header_map = reqwest::header::HeaderMap::new();
                    if let Some(hdrs) = headers {
                        for (k, v) in hdrs {
                            if let (Ok(name), Ok(val)) = (
                                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                                v.parse::<reqwest::header::HeaderValue>(),
                            ) {
                                header_map.insert(name, val);
                            }
                        }
                    }
                    if let Some(env_var) = bearer_token_env_var
                        && let Ok(token) = std::env::var(env_var)
                        && let Ok(val) =
                            format!("Bearer {token}").parse::<reqwest::header::HeaderValue>()
                    {
                        header_map.insert(reqwest::header::AUTHORIZATION, val);
                    }
                    match build_http_client_resilient(header_map).map_err(|message| {
                        McpError::HandshakeFailed {
                            server: slot.name.clone(),
                            message,
                        }
                    }) {
                        Err(err) => Err(err),
                        Ok(req_client) => {
                            let throttled = McpHttpClient::new(
                                req_client,
                                slot.name.as_str(),
                                slot.warn_budget.clone(),
                            );
                            let transport = StreamableHttpClientTransport::with_client(
                                throttled,
                                StreamableHttpClientTransportConfig::with_uri(url.as_str()),
                            );
                            tokio::select! {
                                biased;
                                _ = pool_cancel.cancelled() => Err(McpError::HandshakeFailed {
                                    server: slot.name.clone(),
                                    message: "cancelled".to_string(),
                                }),
                                res = tokio::time::timeout(startup_timeout, handler.serve(transport)) => {
                                    res.map_err(|_| McpError::Timeout {
                                        server: slot.name.clone(),
                                        timeout: startup_timeout,
                                    })
                                    .and_then(|inner| inner.map_err(|e| McpError::HandshakeFailed {
                                        server: slot.name.clone(),
                                        message: e.to_string(),
                                    }))
                                }
                            }
                        }
                    }
                }
            };

        let service = match service_res {
            Ok(svc) => svc,
            Err(err) => {
                slot.status = McpServerStatus::Failed {
                    error: err.to_string(),
                };
                return Err(err);
            }
        };

        let tools_res = tokio::select! {
            biased;
            _ = pool_cancel.cancelled() => Err(McpError::HandshakeFailed {
                server: slot.name.clone(),
                message: "cancelled".to_string(),
            }),
            res = tokio::time::timeout(startup_timeout, service.list_all_tools()) => {
                res.map_err(|_| McpError::Timeout {
                    server: slot.name.clone(),
                    timeout: startup_timeout,
                })
                .and_then(|r| {
                    r.map_err(|e| McpError::HandshakeFailed {
                        server: slot.name.clone(),
                        message: e.to_string(),
                    })
                })
            }
        };

        match tools_res {
            Ok(raw_tools) => {
                let descriptors =
                    convert_rmcp_tools(&slot.name, slot.config.max_access, raw_tools);
                let count = descriptors.len();
                let service_arc = Arc::new(service);
                let listener_cancel = pool_cancel.child_token();

                // Spawn non-owning refresher task for server-pushed `notifications/tools/list_changed`.
                let listener_slot = Arc::downgrade(slot_handle);
                let listener_service = Arc::downgrade(&service_arc);
                let listener_token = listener_cancel.clone();
                let server_name = slot.name.clone();
                let max_access = slot.config.max_access;
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = listener_token.cancelled() => break,
                            ev = tools_changed_rx.recv() => {
                                if ev.is_none() {
                                    break;
                                }
                                // Drain burst notifications before issuing one `tools/list`.
                                while tools_changed_rx.try_recv().is_ok() {}
                                let (Some(slot_ref), Some(svc)) =
                                    (listener_slot.upgrade(), listener_service.upgrade())
                                else {
                                    break;
                                };
                                if slot_ref.generation.load(Ordering::Acquire) != expected_gen {
                                    break;
                                }
                                let Ok(Ok(raw)) = tokio::time::timeout(
                                    Duration::from_secs(15),
                                    svc.list_all_tools(),
                                )
                                .await
                                else {
                                    continue;
                                };
                                let mut locked = slot_ref.inner.lock().await;
                                if slot_ref.generation.load(Ordering::Acquire) != expected_gen {
                                    break;
                                }
                                let refreshed = convert_rmcp_tools(&server_name, max_access, raw);
                                let refreshed_count = refreshed.len();
                                if let Some(ref mut conn) = locked.connected {
                                    conn.tools = refreshed.clone();
                                    locked.status = McpServerStatus::Ready {
                                        tool_count: refreshed_count,
                                    };
                                    let snap = slot_ref.publish_snapshot(&locked);
                                    let _ = event_tx.send(McpPoolEvent::ToolsListChanged {
                                        server_name: server_name.clone(),
                                        tools: refreshed,
                                    });
                                    let _ = event_tx.send(McpPoolEvent::ServerUpdated(snap));
                                }
                            }
                        }
                    }
                });

                slot.status = McpServerStatus::Ready { tool_count: count };
                slot.connected = Some(ConnectedClient {
                    service: service_arc,
                    tools: descriptors,
                    listener_cancel,
                });
                Ok(())
            }
            Err(err) => {
                let _ = service.cancel().await;
                slot.status = McpServerStatus::Failed {
                    error: err.to_string(),
                };
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_mcp_tool_name_round_trips() {
        let q = format_qualified_mcp_tool_name("github", "create_issue");
        assert_eq!(q, "mcp__github__create_issue");
        assert_eq!(
            split_qualified_mcp_tool_name(&q),
            Some(("github", "create_issue"))
        );
        assert_eq!(split_qualified_mcp_tool_name("read_file"), None);
    }

    #[tokio::test]
    async fn disabled_server_stays_disconnected_in_pool() {
        let pool = McpPool::new();
        let mut cfgs = IndexMap::new();
        cfgs.insert(
            "demo".to_string(),
            McpServerConfig {
                transport: McpServerTransportConfig::Stdio {
                    command: "nonexistent-mcp-binary".to_string(),
                    args: vec![],
                    env: None,
                    cwd: None,
                },
                enabled: false,
                max_access: tool_protocol::ToolAccess::All,
                setup: None,
                startup_timeout_sec: Some(2),
                tool_timeout_sec: None,
                tool_timeouts: None,
                expose_image_base64: None,
            },
        );
        pool.sync_configs(cfgs, Path::new(".")).await;
        let servers = pool.list_servers().await;
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].status, McpServerStatus::Disabled);
        assert!(pool.list_tools().await.is_empty());
        assert_eq!(pool.progress_snapshot(), (0, 0, 0));
    }

    #[tokio::test]
    async fn background_sync_returns_immediately_and_emits_progress_events() {
        let pool = McpPool::new();
        let mut rx = pool.subscribe();
        let mut cfgs = IndexMap::new();
        cfgs.insert(
            "missing_srv".to_string(),
            McpServerConfig {
                transport: McpServerTransportConfig::Stdio {
                    command: "definitely-nonexistent-mcp-binary-v3".to_string(),
                    args: vec![],
                    env: None,
                    cwd: None,
                },
                enabled: true,
                max_access: tool_protocol::ToolAccess::All,
                setup: None,
                startup_timeout_sec: Some(1),
                tool_timeout_sec: None,
                tool_timeouts: None,
                expose_image_base64: None,
            },
        );

        let started = std::time::Instant::now();
        let handles = pool.sync_configs_background(cfgs, Path::new("."));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "background sync must return immediately"
        );
        // Immediate non-blocking snapshot shows the server enabled before handshake finishes.
        let immediate = pool.list_servers_now();
        assert_eq!(immediate.len(), 1);
        assert_eq!(immediate[0].name, "missing_srv");
        assert!(immediate[0].enabled);

        for h in handles {
            let _ = h.await;
        }
        assert_eq!(pool.progress_snapshot(), (1, 1, 0));
        let settled = pool.list_servers_now();
        assert!(matches!(settled[0].status, McpServerStatus::Failed { .. }));

        let mut saw_progress_settled = false;
        while let Ok(ev) = rx.try_recv() {
            if let McpPoolEvent::Progress {
                connected,
                total,
                ready,
            } = ev
                && connected == 1
                && total == 1
                && ready == 0
            {
                saw_progress_settled = true;
            }
        }
        assert!(saw_progress_settled, "expected final settled Progress event");
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn superseded_background_disable_clears_slot_cleanly() {
        let pool = McpPool::new();
        let mut cfgs = IndexMap::new();
        cfgs.insert(
            "slow".to_string(),
            McpServerConfig {
                transport: McpServerTransportConfig::Stdio {
                    command: "sleep".to_string(),
                    args: vec!["5".to_string()],
                    env: None,
                    cwd: None,
                },
                enabled: true,
                max_access: tool_protocol::ToolAccess::All,
                setup: None,
                startup_timeout_sec: Some(5),
                tool_timeout_sec: None,
                tool_timeouts: None,
                expose_image_base64: None,
            },
        );

        let _h1 = pool.sync_configs_background(cfgs.clone(), Path::new("."));
        assert_eq!(pool.progress_snapshot(), (0, 1, 0));

        // Immediately disable in memory — generation advances, snapshot flips to Disabled at once.
        cfgs.get_mut("slow").unwrap().enabled = false;
        let _h2 = pool.sync_configs_background(cfgs, Path::new("."));
        assert_eq!(pool.progress_snapshot(), (0, 0, 0));
        let snaps = pool.list_servers_now();
        assert_eq!(snaps[0].status, McpServerStatus::Disabled);
        assert!(!snaps[0].enabled);

        pool.shutdown_all().await;
    }
}
