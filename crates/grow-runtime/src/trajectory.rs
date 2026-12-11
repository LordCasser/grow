//! `/trajectory` local HTTP causal viewer over Solaris `journal.jsonl`.
//!
//! Spawns a lightweight `127.0.0.1:0` `hyper` HTTP/1 server gated behind a per-launch
//! 128-bit random capability URL prefix (`/<token>`), strict loopback `Host` header
//! validation (blocking DNS-rebinding cross-origin reads), `Content-Security-Policy`,
//! DOM-XSS-safe record rendering, metadata-only `HEAD` responses, and bounded JSONL reads.

use std::convert::Infallible;
use std::io::{BufRead, BufReader, Read as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ALLOW, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST};
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_CONCURRENT_CONNECTIONS: usize = 64;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);
const CONNECTION_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const MAX_TRAJECTORY_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;
const TRAJECTORY_CSP: &str =
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'";

#[derive(Clone)]
struct ViewerState {
    session_id: String,
    journal_path: PathBuf,
    token: String,
    port: u16,
}

pub struct TrajectoryServerHandle {
    pub url: String,
    pub addr: SocketAddr,
    shutdown: CancellationToken,
}

impl TrajectoryServerHandle {
    pub fn stop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Drop for TrajectoryServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Read valid JSONL records from `<session_dir>/journal.jsonl`, bounded to 64 MiB so
/// corrupt or oversized files cannot exhaust host memory.
pub fn read_session_journal_records(journal_path: &Path) -> std::io::Result<Vec<serde_json::Value>> {
    if !journal_path.is_file() {
        return Ok(Vec::new());
    }
    let file = std::fs::File::open(journal_path)?;
    let reader = BufReader::new(file.take(MAX_TRAJECTORY_JOURNAL_BYTES));
    let mut out = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            out.push(val);
        }
    }
    Ok(out)
}

/// Start a local loopback HTTP trajectory viewer for `volume_dir`.
pub async fn start_trajectory_server(
    session_id: impl Into<String>,
    volume_dir: &Path,
) -> std::io::Result<TrajectoryServerHandle> {
    start_trajectory_server_at(
        session_id,
        volume_dir,
        "127.0.0.1:0".parse().expect("valid loopback addr"),
    )
    .await
}

/// Start a local HTTP trajectory viewer bound to `bind_addr`.
pub async fn start_trajectory_server_at(
    session_id: impl Into<String>,
    session_dir: &Path,
    bind_addr: SocketAddr,
) -> std::io::Result<TrajectoryServerHandle> {
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    let addr = listener.local_addr()?;
    let token = uuid::Uuid::new_v4().simple().to_string();

    let state = Arc::new(ViewerState {
        session_id: session_id.into(),
        journal_path: session_dir.join(crate::storage::SESSION_JOURNAL_FILENAME),
        token: token.clone(),
        port: addr.port(),
    });

    let shutdown = CancellationToken::new();
    let server_shutdown = shutdown.clone();
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

    tokio::spawn(async move {
        loop {
            let permit = tokio::select! {
                biased;
                _ = server_shutdown.cancelled() => break,
                res = permits.clone().acquire_owned() => match res {
                    Ok(permit) => permit,
                    Err(_) => break,
                },
            };
            let accept_res = tokio::select! {
                biased;
                _ = server_shutdown.cancelled() => break,
                res = listener.accept() => res,
            };
            let (stream, _) = match accept_res {
                Ok(conn) => conn,
                Err(err) if is_transient_connection_error(&err) => {
                    drop(permit);
                    continue;
                }
                Err(_) => {
                    drop(permit);
                    tokio::select! {
                        biased;
                        _ = server_shutdown.cancelled() => break,
                        _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                    }
                }
            };
            let conn_state = state.clone();
            let conn_shutdown = server_shutdown.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let io = TokioIo::new(stream);
                let service = service_fn(move |req| {
                    let req_state = conn_state.clone();
                    async move { Ok::<_, Infallible>(handle_request(req, req_state).await) }
                });
                let conn = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(HEADER_READ_TIMEOUT)
                    .serve_connection(io, service);
                tokio::pin!(conn);
                tokio::select! {
                    _ = conn.as_mut() => {}
                    _ = conn_shutdown.cancelled() => {
                        conn.as_mut().graceful_shutdown();
                        let _ = tokio::time::timeout(CONNECTION_SHUTDOWN_GRACE, conn).await;
                    }
                }
            });
        }
    });

    Ok(TrajectoryServerHandle {
        url: format!("http://{addr}/{token}"),
        addr,
        shutdown,
    })
}

fn is_transient_connection_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
    )
}

fn is_allowed_loopback_host(host_header: Option<&str>, expected_port: u16) -> bool {
    let Some(raw) = host_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    let (host, port_opt) = if let Some(rest) = lower.strip_prefix('[') {
        let Some((v6, after)) = rest.split_once(']') else {
            return false;
        };
        let port = match after.strip_prefix(':') {
            Some(p) => match p.parse::<u16>() {
                Ok(num) => Some(num),
                Err(_) => return false,
            },
            None if after.is_empty() => None,
            None => return false,
        };
        (v6, port)
    } else if let Some((h, p)) = lower.rsplit_once(':') {
        let Ok(num) = p.parse::<u16>() else {
            return false;
        };
        (h, Some(num))
    } else {
        (lower.as_str(), None)
    };

    if !matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return false;
    }
    match port_opt {
        Some(p) => p == expected_port,
        None => expected_port == 80,
    }
}

async fn handle_request(req: Request<Incoming>, state: Arc<ViewerState>) -> Response<Full<Bytes>> {
    let host_hdr = req.headers().get(HOST).and_then(|v| v.to_str().ok());
    if !is_allowed_loopback_host(host_hdr, state.port) {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .header("x-content-type-options", "nosniff")
            .body(Full::new(Bytes::from_static(
                b"Forbidden: invalid Host header",
            )))
            .expect("valid 403 response");
    }

    let path = req.uri().path();
    let prefix = format!("/{}", state.token);
    let Some(subpath) = path.strip_prefix(&prefix) else {
        return not_found();
    };

    match subpath {
        "" | "/" => match *req.method() {
            Method::GET | Method::HEAD => serve_index(&state),
            _ => method_not_allowed(),
        },
        "/api/records" | "/api/trajectory" => match *req.method() {
            Method::HEAD => serve_records_head(&state),
            Method::GET => serve_records(state).await,
            _ => method_not_allowed(),
        },
        _ => not_found(),
    }
}

fn not_found() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from_static(b"Not Found")))
        .expect("valid 404 response")
}

fn method_not_allowed() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::METHOD_NOT_ALLOWED)
        .header(ALLOW, "GET, HEAD")
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from_static(b"Method Not Allowed")))
        .expect("valid 405 response")
}

fn serve_records_head(state: &ViewerState) -> Response<Full<Bytes>> {
    let _ = std::fs::metadata(&state.journal_path);
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::new()))
        .expect("valid HEAD JSON response")
}

async fn serve_records(state: Arc<ViewerState>) -> Response<Full<Bytes>> {
    let journal_path = state.journal_path.clone();
    let records = tokio::task::spawn_blocking(move || read_session_journal_records(&journal_path))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let payload = serde_json::json!({
        "sessionId": state.session_id,
        "count": records.len(),
        "records": records,
    });
    let body = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from(body)))
        .expect("valid JSON response")
}

fn serve_index(state: &ViewerState) -> Response<Full<Bytes>> {
    let escaped_id = escape_html(&state.session_id);
    let records_path = format!("/{}/api/records", state.token);
    let html = TRAJECTORY_HTML_TEMPLATE
        .replace("__SESSION_ID__", &escaped_id)
        .replace("__RECORDS_PATH__", &records_path);
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .header(CONTENT_SECURITY_POLICY, TRAJECTORY_CSP)
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from(html)))
        .expect("valid HTML response")
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

const TRAJECTORY_HTML_TEMPLATE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>Grow v3 Trajectory · __SESSION_ID__</title>
<style>
  :root {
    --bg: #0f1117; --panel: #171a22; --border: #282e3d;
    --fg: #e5e9f0; --muted: #8b95a7; --accent: #7aa2f7;
    --turn: #bb9af7; --tool: #7dcfff; --msg: #9ece6a; --warn: #e0af68;
  }
  * { box-sizing: border-box; }
  body { margin: 0; font: 13px/1.5 ui-monospace, SFMono-Regular, Menlo, monospace; background: var(--bg); color: var(--fg); }
  header { padding: 14px 20px; border-bottom: 1px solid var(--border); display: flex; justify-content: space-between; align-items: center; background: var(--panel); position: sticky; top: 0; z-index: 5; }
  header h1 { margin: 0; font-size: 14px; font-weight: 600; color: var(--accent); }
  .controls { display: flex; gap: 10px; align-items: center; }
  input, select, button { background: var(--bg); color: var(--fg); border: 1px solid var(--border); border-radius: 6px; padding: 5px 10px; font: inherit; }
  main { display: grid; grid-template-columns: 420px 1fr; height: calc(100vh - 53px); }
  #list { overflow-y: auto; border-right: 1px solid var(--border); }
  .row { padding: 9px 14px; border-bottom: 1px solid var(--border); cursor: pointer; }
  .row:hover, .row.active { background: #1f2433; }
  .tag { display: inline-block; padding: 1px 6px; border-radius: 4px; font-size: 11px; margin-right: 6px; background: #242b3d; color: var(--accent); }
  .tag.turn { color: var(--turn); } .tag.tool { color: var(--tool); } .tag.message { color: var(--msg); } .tag.interaction, .tag.compaction { color: var(--warn); }
  #detail { overflow-y: auto; padding: 18px; }
  pre { margin: 0; white-space: pre-wrap; word-break: break-word; background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 14px; }
</style>
</head>
<body>
<header>
  <h1>Grow v3 · Solaris Journal Trajectory (__SESSION_ID__)</h1>
  <div class="controls">
    <input id="q" placeholder="Filter records..." />
    <select id="kind"><option value="">All kinds</option></select>
    <button id="reload">Reload</button>
  </div>
</header>
<main>
  <div id="list"></div>
  <div id="detail"><pre>Select a journal record on the left to inspect its full causal payload.</pre></div>
</main>
<script>
let allRecords = [];
function esc(s) {
  return String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}
async function load() {
  const res = await fetch('__RECORDS_PATH__');
  const data = await res.json();
  allRecords = data.records || [];
  const kinds = [...new Set(allRecords.map(r => String(r.kind || r.recordType || r.type || 'record')))].sort();
  const sel = document.getElementById('kind');
  const prev = sel.value;
  sel.innerHTML = '<option value="">All kinds (' + allRecords.length + ')</option>' +
    kinds.map(k => `<option value="${esc(k)}">${esc(k)}</option>`).join('');
  sel.value = prev;
  render();
}
function kindOf(r) { return String(r.kind || r.recordType || r.type || 'record'); }
function render() {
  const q = document.getElementById('q').value.toLowerCase();
  const k = document.getElementById('kind').value;
  const list = document.getElementById('list');
  list.replaceChildren();
  allRecords.forEach((r, idx) => {
    const rk = kindOf(r);
    const raw = JSON.stringify(r);
    if (k && rk !== k) return;
    if (q && !raw.toLowerCase().includes(q)) return;
    const div = document.createElement('div');
    div.className = 'row';
    const seq = r.commitSeq ?? r.seq ?? idx;
    const conv = r.conversationId || (r.data && r.data.conversationId) || '';
    const safeTagClass = rk.replace(/[^a-zA-Z0-9_-]/g, '');
    div.innerHTML = `<span class="tag ${safeTagClass}">${esc(rk)}</span><strong>#${esc(seq)}</strong> <span style="color:var(--muted)">${esc(conv)}</span>`;
    div.onclick = () => {
      document.querySelectorAll('.row').forEach(el => el.classList.remove('active'));
      div.classList.add('active');
      const pre = document.createElement('pre');
      pre.textContent = raw ? JSON.stringify(r, null, 2) : '';
      document.getElementById('detail').replaceChildren(pre);
    };
    list.appendChild(div);
  });
}
document.getElementById('q').oninput = render;
document.getElementById('kind').onchange = render;
document.getElementById('reload').onclick = load;
load();
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn trajectory_server_enforces_token_host_csp_and_serves_solaris_jsonl_records() {
        diagnostics::tls::install_ring_provider_once();
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(crate::storage::SESSION_JOURNAL_FILENAME),
            "{\"seq\":1,\"kind\":\"conversation\",\"conversationId\":\"root-<img onerror=alert(1)>\"}\n{\"seq\":2,\"kind\":\"turn\",\"status\":\"completed\"}\n",
        )
        .unwrap();

        let mut handle = start_trajectory_server("sess-<demo>&\"'", tmp.path())
            .await
            .unwrap();
        assert_ne!(
            handle.url,
            format!("http://{}", handle.addr),
            "trajectory handle URL must include a random capability token path"
        );
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // Bare root without capability token returns 404.
        let unauth_root = client
            .get(format!("http://{}/", handle.addr))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_root.status(), reqwest::StatusCode::NOT_FOUND);
        let unauth_api = client
            .get(format!("http://{}/api/records", handle.addr))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_api.status(), reqwest::StatusCode::NOT_FOUND);

        // DNS-rebinding Host header is rejected with 403 Forbidden even with valid token.
        let rebind_resp = client
            .get(format!("{}/api/records", handle.url))
            .header("Host", "evil.attacker.example")
            .send()
            .await
            .unwrap();
        assert_eq!(rebind_resp.status(), reqwest::StatusCode::FORBIDDEN);

        // Valid capability URL (with or without trailing slash) serves CSP-protected HTML.
        let index_no_slash = client.get(&handle.url).send().await.unwrap();
        assert_eq!(index_no_slash.status(), reqwest::StatusCode::OK);
        assert_eq!(
            index_no_slash
                .headers()
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok()),
            Some(TRAJECTORY_CSP)
        );

        let index_resp = client.get(format!("{}/", handle.url)).send().await.unwrap();
        assert_eq!(index_resp.status(), reqwest::StatusCode::OK);
        let html = index_resp.text().await.unwrap();
        assert!(html.contains("sess-&lt;demo&gt;&amp;&quot;&#x27;"));
        assert!(!html.contains("sess-<demo>"));
        assert!(html.contains("function esc(s)"));
        assert!(html.contains("pre.textContent ="));

        let head_index = client.head(format!("{}/", handle.url)).send().await.unwrap();
        assert_eq!(head_index.status(), reqwest::StatusCode::OK);
        assert!(
            head_index
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<usize>().ok())
                .is_some_and(|n| n > 0)
        );
        assert!(head_index.bytes().await.unwrap().is_empty());

        let resp: serde_json::Value = client
            .get(format!("{}/api/records?ts=1", handle.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["sessionId"], "sess-<demo>&\"'");
        assert_eq!(resp["count"], 2);

        let head_records = client
            .head(format!("{}/api/records", handle.url))
            .send()
            .await
            .unwrap();
        assert_eq!(head_records.status(), reqwest::StatusCode::OK);
        assert!(head_records.bytes().await.unwrap().is_empty());

        let alias_resp: serde_json::Value = client
            .get(format!("{}/api/trajectory", handle.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(alias_resp["count"], 2);

        let not_found = client
            .get(format!("{}/missing", handle.url))
            .send()
            .await
            .unwrap();
        assert_eq!(not_found.status(), reqwest::StatusCode::NOT_FOUND);

        let post_missing = client
            .post(format!("{}/missing", handle.url))
            .send()
            .await
            .unwrap();
        assert_eq!(post_missing.status(), reqwest::StatusCode::NOT_FOUND);

        let not_allowed = client
            .post(format!("{}/api/records", handle.url))
            .send()
            .await
            .unwrap();
        assert_eq!(not_allowed.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            not_allowed.headers().get("allow").and_then(|v| v.to_str().ok()),
            Some("GET, HEAD")
        );

        let addr = handle.addr;
        handle.stop();
        let mut stopped = false;
        for _ in 0..40 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(stopped, "trajectory server listener did not shut down cleanly");
    }
}
