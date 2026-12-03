# Verification: prune-dead-deps-and-features

## Automated Checks

- `cargo tree --locked -p cli -e normal --target all -i ptyctl` / `-i alacritty_terminal` / `-i axum` / `-i matchit` / `-i tungstenite` → all empty
- `cargo tree --locked -p cli -e normal -f "{p} [{f}]" -i reqwest` → `reqwest v0.13.4 [__rustls,__tls,brotli,deflate,gzip,http2,json,rustls-no-provider,socks,stream,system-proxy]` (`blocking` & `multipart` removed, dropping `mime_guess`; `socks`, `tools/brotli`, and `update/system-proxy` explicitly preserved)
- `cargo tree --locked -p cli -e normal -f "{p} [{f}]" -i syntect` → `html` feature removed
- Bundled SQLite archive (`libsqlite3.a`): trimmed from `4.15 MB` → `2.95 MB` (`-1.20 MB`), stripping `FTS3`, `FTS3_PARENTHESIS`, `FTS5`, `RTREE`, `DBSTAT_VTAB`, `STAT4`, `SOUNDEX` while preserving `SQLITE_ENABLE_JSON1` (`json_valid`/`json_extract`)
- `cargo test --locked -p grow-runtime --lib -- trajectory` → **1 passed, 0 failed** (HTML escaping, `HEAD`, query string, `/api/records`, `/api/trajectory`, `GET /missing -> 404`, `POST /missing -> 404`, `POST /api/records -> 405 + Allow: GET, HEAD`, clean keep-alive teardown)
- `cargo test -p grow-runtime --lib --quiet` → **102 passed, 0 failed**
- `cargo test -p fast-worktree --lib --quiet` → **176 passed, 0 failed** (including all `json_valid`/`json_extract` metadata queries)
- `cargo test -p sqlite-journal --lib --quiet` → **19 passed, 0 failed**
- `cargo test -p markdown --lib --quiet` → **505 passed, 0 failed, 1 ignored**
- `cargo test -p update --lib --quiet` → **133 passed, 0 failed**
- `cargo test --locked -p tools --lib -- web_fetch::client --quiet` → **62 passed, 0 failed**
- `cargo check --locked -p cli --bin grow` → **0 warnings, 0 errors**

## Independent Code Review

- Reviewed by `software-architect` subagent (`c2a28a83-a116-45aa-ba20-bdc64e31d86e`).
- Initial review caught 1 Blocking (restoring zero-dep `reqwest/socks` to preserve SOCKS proxy support), 4 Important (resilient accept-error loop, `TokioTimer` header read timeout, route-first `GET`/`HEAD` dispatch, expanded trajectory tests), and 2 Minor items (permit-before-accept backpressure, accurate OpenSpec/SQLite comments).
- All 7 items remediated and verified with final verdict **LGTM**.
