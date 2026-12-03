# Change: prune-dead-deps-and-features

## Why

Several unused production dependencies and compile-time features remain linked into the `grow` binary:
1. `grow-runtime` still lists `ptyctl` in `[dependencies]` with zero callers, pulling `ptyctl` and `alacritty_terminal` into `cli`.
2. `grow-runtime/src/trajectory.rs` is the sole non-test user of `axum` (3 tiny `GET` routes over loopback), pulling `axum`, `axum-core`, `axum-macros`, `matchit`, `tokio-tungstenite`, and `tungstenite` into `cli`.
3. Root `Cargo.toml` enables unused `reqwest` features (`blocking`, `multipart`) and unused `syntect/html` feature.
4. Bundled `libsqlite3-sys` compiles unused SQLite extensions (`FTS3`, `FTS5`, `RTREE`, `DBSTAT_VTAB`, `STAT4`, `SOUNDEX`) even though v3 only uses core SQLite + `JSON1` (`fast-worktree`, `sqlite-journal`).

This change is pure dependency/feature pruning preserving all external contracts; `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Remove dead `ptyctl` dependency from `crates/grow-runtime/Cargo.toml`.
- Replace `axum` in `crates/grow-runtime/src/trajectory.rs` with raw `hyper::server::conn::http1` + `hyper_util::rt::{TokioIo, TokioTimer}` + `http_body_util::Full` (all already linked via `reqwest`), removing `axum` from `grow-runtime`'s production `[dependencies]`, and explicitly declare `serde_json/raw_value` in `crates/codegen/pager/Cargo.toml` (previously enabled transitively by `axum`).
- Remove unused `blocking` and `multipart` from root workspace `reqwest` features while explicitly preserving `socks`, `brotli` (in `crates/codegen/tools/Cargo.toml`), and `system-proxy` (in `crates/codegen/update/Cargo.toml`).
- Remove unused `html` from root workspace `syntect` features.
- Configure `LIBSQLITE3_FLAGS` in `.cargo/config.toml` `[env]` to undefine unused SQLite extensions (`FTS3`, `FTS3_PARENTHESIS`, `FTS5`, `RTREE`, `DBSTAT_VTAB`, `STAT4`, `SOUNDEX`) while strictly preserving `SQLITE_ENABLE_JSON1`.

## Impact

- Affected specs: None (`skip_specs: true`).
- Affected code: `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `crates/grow-runtime/Cargo.toml`, `crates/grow-runtime/src/trajectory.rs`, `crates/codegen/pager/Cargo.toml`.
