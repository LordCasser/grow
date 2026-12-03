# Design: prune-dead-deps-and-features

## Lightweight Loopback Trajectory Server (`grow-runtime/src/trajectory.rs`)

- Replace `axum::Router` + `axum::serve` with a minimal `tokio::net::TcpListener` accept loop (acquiring a bounded semaphore permit before `accept()`, continuing on transient connection errors, and backing off on OS accept errors) serving each connection via `hyper::server::conn::http1::Builder::new()` + `hyper_util::rt::{TokioIo, TokioTimer}` (30s `header_read_timeout`) + `http_body_util::Full<bytes::Bytes>`.
- Routes preserved identically (route matched before method):
  - `GET`/`HEAD /` → `200 OK`, `content-type: text/html; charset=utf-8` (with HTML-escaped `session_id`)
  - `GET`/`HEAD /api/records` and `GET`/`HEAD /api/trajectory` → `200 OK`, `content-type: application/json` (`{ sessionId, count, records }`, reading the JSONL file via `tokio::task::spawn_blocking`)
  - Non-`GET`/`HEAD` methods on known routes → `405 Method Not Allowed` (`Allow: GET, HEAD`); unknown paths → `404 Not Found`
- Graceful shutdown: use `tokio_util::sync::CancellationToken` triggered by `TrajectoryServerHandle::stop()` / `Drop` to stop the accept loop and trigger `conn.as_mut().graceful_shutdown()` on active connections.
- Keep `axum` out of `grow-runtime` `[dependencies]` (remains only in dev/test harness crates); declare `serde_json/raw_value` explicitly on `crates/codegen/pager/Cargo.toml`.

## Preserved Feature Constraints

- `Cargo.toml`: `reqwest` retains `socks` (zero extra crates, preserves SOCKS4/5/5h proxy environments).
- `crates/codegen/tools/Cargo.toml`: `reqwest` MUST retain `brotli` (plus `gzip`, `deflate`) for `web_fetch`.
- `crates/codegen/update/Cargo.toml`: `reqwest` MUST retain `system-proxy` for corporate proxy auto-update.
- Bundled SQLite (`LIBSQLITE3_FLAGS`): MUST retain `SQLITE_ENABLE_JSON1` (required by `fast-worktree/src/db/queries.rs` `json_valid`/`json_extract` queries); disable only `FTS3`, `FTS3_PARENTHESIS`, `FTS5`, `RTREE`, `DBSTAT_VTAB`, `STAT4`, and `SOUNDEX`.
