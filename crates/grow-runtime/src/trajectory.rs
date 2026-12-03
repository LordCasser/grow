//! `/trajectory` local HTTP causal viewer over Solaris `journal.jsonl`.
//!
//! Spawns a lightweight `127.0.0.1:0` `axum` server that reads the active session's
//! Solaris orthogonal JSONL records (`conversation`, `turn`, `message`, `tool_call`,
//! `interaction`, `compaction`, `directive`, `safe_point`, `task_board`) read-only and renders an
//! interactive self-contained HTML causal inspector.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::response::{Html, Json};
use axum::routing::get;
use axum::Router;
use tokio::sync::oneshot;

#[derive(Clone)]
struct ViewerState {
    session_id: String,
    journal_path: PathBuf,
}

pub struct TrajectoryServerHandle {
    pub url: String,
    pub addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl TrajectoryServerHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for TrajectoryServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Read all valid JSONL records from `<session_dir>/journal.jsonl`.
pub fn read_session_journal_records(journal_path: &Path) -> std::io::Result<Vec<serde_json::Value>> {
    if !journal_path.is_file() {
        return Ok(Vec::new());
    }
    let file = std::fs::File::open(journal_path)?;
    let reader = BufReader::new(file);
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
    let state = Arc::new(ViewerState {
        session_id: session_id.into(),
        journal_path: session_dir.join(crate::storage::SESSION_JOURNAL_FILENAME),
    });

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/api/records", get(serve_records))
        .route("/api/trajectory", get(serve_records))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(TrajectoryServerHandle {
        url: format!("http://{addr}"),
        addr,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn serve_records(State(state): State<Arc<ViewerState>>) -> Json<serde_json::Value> {
    let records = read_session_journal_records(&state.journal_path).unwrap_or_default();
    Json(serde_json::json!({
        "sessionId": state.session_id,
        "count": records.len(),
        "records": records,
    }))
}

async fn serve_index(State(state): State<Arc<ViewerState>>) -> Html<String> {
    let html = TRAJECTORY_HTML_TEMPLATE.replace("__SESSION_ID__", &state.session_id);
    Html(html)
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
async function load() {
  const res = await fetch('/api/records');
  const data = await res.json();
  allRecords = data.records || [];
  const kinds = [...new Set(allRecords.map(r => r.kind || r.recordType || r.type || 'record'))].sort();
  const sel = document.getElementById('kind');
  const prev = sel.value;
  sel.innerHTML = '<option value="">All kinds (' + allRecords.length + ')</option>' +
    kinds.map(k => `<option value="${k}">${k}</option>`).join('');
  sel.value = prev;
  render();
}
function kindOf(r) { return r.kind || r.recordType || r.type || 'record'; }
function render() {
  const q = document.getElementById('q').value.toLowerCase();
  const k = document.getElementById('kind').value;
  const list = document.getElementById('list');
  list.innerHTML = '';
  allRecords.forEach((r, idx) => {
    const rk = kindOf(r);
    const raw = JSON.stringify(r);
    if (k && rk !== k) return;
    if (q && !raw.toLowerCase().includes(q)) return;
    const div = document.createElement('div');
    div.className = 'row';
    const seq = r.commitSeq ?? r.seq ?? idx;
    const conv = r.conversationId || (r.data && r.data.conversationId) || '';
    div.innerHTML = `<span class="tag ${rk}">${rk}</span><strong>#${seq}</strong> <span style="color:var(--muted)">${conv}</span>`;
    div.onclick = () => {
      document.querySelectorAll('.row').forEach(el => el.classList.remove('active'));
      div.classList.add('active');
      document.getElementById('detail').innerHTML = `<pre>${raw ? JSON.stringify(r, null, 2).replace(/</g, '&lt;') : ''}</pre>`;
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
    async fn trajectory_server_serves_solaris_jsonl_records() {
        diagnostics::tls::install_ring_provider_once();
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(crate::storage::SESSION_JOURNAL_FILENAME),
            "{\"seq\":1,\"kind\":\"conversation\",\"conversationId\":\"root\"}\n{\"seq\":2,\"kind\":\"turn\",\"status\":\"completed\"}\n",
        )
        .unwrap();

        let mut handle = start_trajectory_server("sess-demo", tmp.path())
            .await
            .unwrap();
        let resp: serde_json::Value = reqwest::get(format!("{}/api/records", handle.url))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["sessionId"], "sess-demo");
        assert_eq!(resp["count"], 2);
        handle.stop();
    }
}
