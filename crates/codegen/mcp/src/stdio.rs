//! Resilient stdio JSON-RPC transport and process-group-safe child wrapper for MCP servers.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rmcp::service::{RoleClient, RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, Command};
use tokio::sync::Mutex;
use tty_utils::{ProcessGroup, ProcessScope};

const DECODE_ERROR_SAMPLE_LEN: usize = 200;
const STDIO_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

fn is_ignorable_notification(line: &[u8]) -> bool {
    match serde_json::from_slice::<serde_json::Value>(line) {
        Ok(v) => v.get("id").is_none() && v.get("method").and_then(|m| m.as_str()).is_some(),
        Err(_) => false,
    }
}

/// Line-delimited JSON-RPC stdio transport that skips stray non-JSON stdout lines
/// instead of tearing down the MCP session.
pub struct ResilientRwTransport<R, W>
where
    R: AsyncRead,
    W: AsyncWrite,
{
    read: BufReader<R>,
    write: Arc<Mutex<Option<W>>>,
    server_name: String,
}

impl<R, W> ResilientRwTransport<R, W>
where
    R: AsyncRead + Send + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    pub fn new(read: R, write: W, server_name: String) -> Self {
        Self {
            read: BufReader::new(read),
            write: Arc::new(Mutex::new(Some(write))),
            server_name,
        }
    }

    fn record_decode_error(&self, line: &[u8], err: &serde_json::Error) {
        let sample: String = String::from_utf8_lossy(line)
            .chars()
            .take(DECODE_ERROR_SAMPLE_LEN)
            .collect();
        tracing::warn!(
            server = %self.server_name,
            error = %err,
            sample = %sample,
            "Skipping undecodable MCP stdout line; keeping transport alive",
        );
    }
}

impl<R, W> Transport<RoleClient> for ResilientRwTransport<R, W>
where
    R: AsyncRead + Send + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let lock = self.write.clone();
        async move {
            let mut bytes = serde_json::to_vec(&item).map_err(std::io::Error::other)?;
            bytes.push(b'\n');
            let mut guard = lock.lock().await;
            match guard.as_mut() {
                Some(write) => {
                    write.write_all(&bytes).await?;
                    write.flush().await
                }
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "transport is closed",
                )),
            }
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            let mut line = Vec::new();
            match self.read.read_until(b'\n', &mut line).await {
                Ok(0) => return None,
                Ok(_) => {}
                Err(e) => {
                    tracing::debug!(
                        server = %self.server_name,
                        error = %e,
                        "MCP stdio read error; closing transport",
                    );
                    return None;
                }
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                continue;
            }
            match serde_json::from_slice::<RxJsonRpcMessage<RoleClient>>(&line) {
                Ok(msg) => return Some(msg),
                Err(err) => {
                    if is_ignorable_notification(&line) {
                        tracing::trace!(
                            server = %self.server_name,
                            "Ignoring unrecognized MCP notification",
                        );
                    } else {
                        self.record_decode_error(&line, &err);
                    }
                }
            }
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        let mut guard = self.write.lock().await;
        drop(guard.take());
        Ok(())
    }
}

/// Non-panicking stdio child process wrapper that kills its process group on teardown.
pub struct SafeTokioChildProcess {
    child: Option<tokio::process::Child>,
    process_group: Option<Arc<ProcessGroup>>,
    transport: ResilientRwTransport<tokio::process::ChildStdout, tokio::process::ChildStdin>,
}

impl SafeTokioChildProcess {
    pub fn spawn(
        mut cmd: Command,
        scope: Option<&ProcessScope>,
        server_name: String,
    ) -> std::io::Result<(Self, Option<ChildStderr>)> {
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("stdin was already taken"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("stdout was already taken"))?;
        let stderr = child.stderr.take();

        let process_group = match ProcessGroup::new() {
            Ok(mut group) => match group.attach(&child) {
                Ok(()) => Some(Arc::new(group)),
                Err(e) => {
                    tracing::warn!("Failed to attach MCP child to process group: {e}");
                    None
                }
            },
            Err(e) => {
                tracing::warn!("Failed to create MCP child process group: {e}");
                None
            }
        };

        if let (Some(scope), Some(group)) = (scope, process_group.as_ref())
            && !scope.register(group)
        {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = child.kill().await;
                });
            } else {
                let _ = child.start_kill();
            }
            return Err(std::io::Error::other(
                "process scope already closed; MCP server not started",
            ));
        }

        Ok((
            Self {
                child: Some(child),
                process_group,
                transport: ResilientRwTransport::new(stdout, stdin, server_name),
            },
            stderr,
        ))
    }

    fn kill_process_group(&self) {
        if let Some(group) = &self.process_group
            && let Err(e) = group.kill()
        {
            tracing::warn!("Error killing MCP child process group: {e}");
        }
    }

    async fn graceful_shutdown(&mut self) -> std::io::Result<()> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        self.transport.close().await?;
        let result = tokio::select! {
            _ = tokio::time::sleep(STDIO_SHUTDOWN_GRACE) => {
                self.kill_process_group();
                child.kill().await
            }
            res = child.wait() => {
                self.kill_process_group();
                res.map(|_| ())
            }
        };
        self.process_group = None;
        result
    }
}

impl Drop for SafeTokioChildProcess {
    fn drop(&mut self) {
        self.kill_process_group();
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = child.kill().await;
            });
        } else {
            let _ = std::thread::Builder::new()
                .name("mcp-stdio-child-cleanup".to_string())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(async move {
                            let _ = child.kill().await;
                        });
                    } else {
                        let _ = child.start_kill();
                    }
                });
        }
    }
}

impl Transport<RoleClient> for SafeTokioChildProcess {
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.transport.send(item)
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        self.transport.receive()
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.graceful_shutdown().await
    }
}

/// Resolve `command` (including Windows `.cmd`/`.bat` wrappers) and spawn a detached stdio transport.
pub fn spawn_stdio_server(
    server_name: &str,
    command: &str,
    args: &[String],
    env: Option<&HashMap<String, String>>,
    cwd: Option<&Path>,
    scope: Option<&ProcessScope>,
) -> std::io::Result<SafeTokioChildProcess> {
    let path_override = env.and_then(|map| {
        map.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.as_str())
    });
    let base_dir = cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let resolved = if let Some(path) = path_override {
        which::which_in(command, Some(path), &base_dir).ok()
    } else {
        which::which(command).ok()
    };

    let (program, final_args): (PathBuf, Vec<String>) = match resolved {
        Some(path) if cfg!(windows) => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat") {
                let mut cmd_args = vec!["/C".to_string(), path.to_string_lossy().into_owned()];
                cmd_args.extend_from_slice(args);
                (PathBuf::from("cmd.exe"), cmd_args)
            } else {
                (path, args.to_vec())
            }
        }
        Some(path) => (path, args.to_vec()),
        None => (PathBuf::from(command), args.to_vec()),
    };

    let plan = sandbox::plan_child_command(&program, &base_dir).map_err(|e| {
        std::io::Error::other(format!(
            "sandbox plan for MCP server '{server_name}': {e}"
        ))
    })?;
    let mut cmd = Command::new(&plan.program);
    cmd.kill_on_drop(true)
        .args(&plan.prefix_args)
        .args(&final_args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if let Some(env_map) = env {
        for (k, v) in env_map {
            cmd.env(k, v);
        }
    }
    tty_utils::detach_command(&mut cmd);

    let (proc, stderr) = SafeTokioChildProcess::spawn(cmd, scope, server_name.to_string())?;
    if let Some(stderr) = stderr {
        let name = server_name.to_string();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(server = %name, "[mcp stderr] {line}");
            }
        });
    }
    Ok(proc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resilient_transport_skips_garbage_lines_before_jsonrpc() {
        let (mut client_rx, mut server_tx) = tokio::io::duplex(4096);
        let (server_rx, client_tx) = tokio::io::duplex(4096);
        drop(server_rx);
        let mut transport =
            ResilientRwTransport::new(&mut client_rx, client_tx, "demo".to_string());

        server_tx
            .write_all(b"npm warn deprecated something\nnot json at all\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"serverInfo\":{\"name\":\"demo\",\"version\":\"1.0\"}}}\n")
            .await
            .unwrap();
        drop(server_tx);

        let msg = transport.receive().await;
        assert!(msg.is_some(), "valid JSON-RPC frame after noise must arrive");
        assert!(transport.receive().await.is_none());
    }
}
