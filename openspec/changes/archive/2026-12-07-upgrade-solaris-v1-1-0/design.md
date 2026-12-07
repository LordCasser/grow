# Design: upgrade-solaris-v1-1-0

## Context & Solaris v1.1.0 Contract

`solaris-agent v1.1.0` (`tag = "v1.1.0"`, commit `9669778b`) introduces two host-relevant behavioral upgrades with zero Rust API breakage:

1. **Bounded upstream error diagnostics (`model-catalog@1.1.0`, `session-service@1.1.0`)**:
   - Across HTTP non-2xx (except HTTP 407 which remains zero-body/zero-details), 2xx non-SSE JSON error bodies, and SSE error frames, `solaris-agent` preserves per-code allowlisted diagnostics:
     - `transport`: `{ transport: { source, elapsedMs, bytes?, status? }, upstream?: { type?, code?, message? } }` (where `source` uses Solaris's canonical `TRANSPORT_SOURCES` tokens such as `"http-response-5xx"`)
     - `rate-limit`: `{ status?: 429, retryAfterMs?, upstream?: { type?, code?, message? } }`
     - `model-error`: `{ status?: 200..=599, upstream?: { type?, code?, message? } }`
     - `invalid-request`: `{ status?: 400..=499, upstream?: { type?, code?, message? } }`
     - `model-auth`: `{ status?: 401|403, upstream?: { type?, code?, message? } }`
     - `context-overflow`: `{ status?: 400|413, upstream?: { type?, code?, message? } }`
     - `invalid-stream` (2xx non-SSE): `{ status: 200..=299, code?, upstream?: { type?, code?, message? } }` (mutually exclusive with `{ reason }` on SSE/L2 validation errors).
   - `upstream.type` and `upstream.code` are validated ASCII tokens (`<= 64` bytes).
   - `upstream.message` is trimmed, truncated safely at a UTF-8 codepoint boundary to `<= 4096` UTF-8 bytes, and **unredacted** (may contain newlines, tabs, ANSI/VT escape sequences, or control characters).
   - Identical sanitized `details` are persisted on `attempt.error.details`, `turn.error.details`, live WatchStream (`attempt_retry`, `turn_failed`), `Session::turns()`, and `SessionInspector::turns()`.

2. **`invalid_request` context-overflow parity**:
   - `GENERIC_OVERFLOW_ERROR_TYPES` now includes `"invalid_request"` (ASCII case-insensitive), so an upstream returning HTTP 400/413 or SSE error frames with `"type": "invalid_request"` (or `"code": "invalid_request"`) and an overflow message classifies as `context-overflow` and triggers Solaris's automatic blocking compaction + retry.

## Grow Adaptation Design

### 1. Dependency Pin & Crate Wiring
- `Cargo.toml`: update `solaris-agent` from `tag = "v1.0.0"` to `tag = "v1.1.0"`.
- Refresh `Cargo.lock` with `CARGO_NET_GIT_FETCH_WITH_CLI=true cargo update -p solaris-agent`.
- `crates/grow-runtime/Cargo.toml`: add `strip-ansi-escapes = { workspace = true }` (already pinned at `0.2.1` in workspace `Cargo.toml`; zero new third-party dependencies).
- `crates/codegen/pager/build.rs` automatically embeds `SOLARIS_CORE_VERSION = "1.1.0"` from `Cargo.lock`.

### 2. Terminal-Safe Upstream Error Formatting (`crates/grow-runtime/src/controller.rs` & `lib.rs`)

#### `sanitize_upstream_error_message(raw: &str) -> Option<String>`
Because `solaris-agent` passes through raw upstream message bytes (`<= 4096` bytes) without stripping terminal control sequences, and because `strip-ansi-escapes 0.2.1` (`vte::Performer::execute`) only preserves `'\n'` while silently discarding `'\t'`, `'\r'`, `'\x0B'`, and `'\x0C'` (which would glue words like `"col1\tcol2\rline2"` into `"col1col2line2"`):
1. Pre-replace `'\r' | '\t' | '\x0B' | '\x0C' | '\u{0085}'` with `'\n'` before calling `strip_ansi_escapes::strip_str` (preserving word boundaries across `vte` execution without weakening CSI/OSC/DCS stripping).
2. Run `strip_ansi_escapes::strip_str` to neutralize CSI, OSC, DCS, APC, and other VT/ANSI escape sequences.
3. Map `'\n' | '\u{0085}'` to `' '`, drop remaining Unicode control characters (`ch.is_control()`) and Unicode bidi override/isolate characters (`\u{061C}`, `\u{200E}`, `\u{200F}`, `\u{202A}..=\u{202E}`, `\u{2066}..=\u{2069}`), and collapse whitespace runs into single ASCII spaces via `split_whitespace().collect::<Vec<_>>().join(" ")`.
4. Return `None` when empty; otherwise return the full sanitized message (already bounded to `<= 4096` UTF-8 bytes by Solaris, and `SessionEventBlock` in Pager wraps long `TurnFailed` lines cleanly while `storage.rs::clamp_goal_state` bounds Goal pause text inside the 16 KiB `session:meta` budget).

#### `format_runtime_error_details(d: &Map<String, Value>) -> Option<String>`
Preserve all existing structured fields in their exact existing order and formatting, while integrating `upstream.code` and `upstream.message`:
1. `transport.source` / `source`
2. `HTTP <status>` (from `transport.status` or `status`)
3. `upstream.type` (safe token)
4. `upstream.code` (omitted if empty or ASCII case-insensitively equal to `upstream.type`)
5. top-level `code` (on 2xx non-SSE `invalid-stream`, omitted if ASCII case-insensitively equal to `upstream.type` or `upstream.code`)
6. `reason`
7. `"{est} > {avail} input tokens"`
8. `"retry after <duration>"`
9. `"limit <duration>"`
10. `"{bytes} B"`
11. `"<elapsed>"`
12. `upstream_msg` (from `upstream.message` via `sanitize_upstream_error_message`):
    - Join structured metadata tokens with `", "` into `meta: Option<String>`.
    - When `meta.is_some()`, suppress `upstream_msg` if it equals `upstream.type`, `upstream.code`, or top-level `code` ASCII case-insensitively (avoiding redundant output such as `"invalid_request — invalid_request"`).
    - Combine `(meta, upstream_msg)`:
      - `(Some(m), Some(u))` -> `format!("{m} — {u}")`
      - `(Some(m), None)` -> `m` (100% backward-compatible with every existing test)
      - `(None, Some(u))` -> `u`
      - `(None, None)` -> `None`

#### `format_turn_failed_watch_message(ev: &Value, code: &str) -> String`
- Sanitize `raw_msg` (`ev.pointer("/error/message")`) through `sanitize_upstream_error_message` as well.
- Combine `(raw_msg, detail_str)`:
  - `(Some(msg), Some(det))` when `!msg.eq_ignore_ascii_case(code) && !msg.eq_ignore_ascii_case(&det)` -> `format!("{msg} ({det})")` (avoiding `"foo (foo)"`)
  - `(_, Some(det))` -> `det`
  - `(Some(msg), None)` -> `msg`
  - `(None, None)` -> `code.to_owned()`
- Example outputs:
  - SSE `cyber_policy` `model-error`: `"invalid_request — This content was flagged for possible cybersecurity risk..."` -> Pager renders `✗ Turn failed in 29s: [model-error] invalid_request — This content was flagged for possible cybersecurity risk...`
  - HTTP 400 `invalid-request`: `"HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"` -> Pager renders `✗ Turn failed in 4s: [invalid-request] HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo`

#### Single Canonical `format_turn_failed_detail` & Watchdog Persisted-Turn Parity
- Move the canonical `pub fn format_turn_failed_detail(code: &str, message: &str) -> String` into `crates/grow-runtime/src/controller.rs` (and re-export it from `crates/grow-runtime/src/lib.rs`), including `"model-auth" => Some("Model provider authentication failed")` in the empty/code-only fallback table.
- In `controller.rs::query_prompt_status_for`, when a persisted turn has `status == "failed" | "error"`:
  - Extract `code = turn.get("code").or_else(|| turn.pointer("/error/code")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())`.
  - When `Some(code)`, compute `formatted = format_turn_failed_watch_message(turn, code)` and return `Some(format_turn_failed_detail(code, &formatted))`.
  - When `None`, fall back to `turn.pointer("/error/message").or_else(|| turn.get("error")).and_then(Value::as_str).and_then(sanitize_upstream_error_message)`.
- `crates/codegen/pager/src/app/runtime_handler.rs` delegates `format_turn_failed_detail` directly to `grow_runtime::format_turn_failed_detail`, guaranteeing single ownership and byte-for-byte parity between live `TurnFailed` events and persisted-turn watchdog recovery (including empty-detail `model-auth` fallback).

### 3. Pager, Notifications & Headless Adaptation
- `crates/codegen/pager/src/app/runtime_handler.rs`:
  - `format_attempt_retry_reason`: split off any `" — "` upstream-message tail before splitting comma-separated metadata so the single-line `Retrying (...)` status indicator stays compact even when retryable `transport`/`rate-limit` errors include `upstream.message`.
  - Delegate `format_turn_failed_detail` to `grow_runtime::format_turn_failed_detail`.
- `crates/codegen/pager/src/app/agent_view/turn_completion.rs`:
  - In `terminal_notification`, clamp the `NotificationEventKind::AgentError` body (`Error: <detail>`) to a compact single-line preview (`<= 200` Unicode scalar values, truncating with `"…"` when longer) so 4 KiB upstream diagnostics remain fully visible in scrollback without overflowing terminal notification OSC/DCS buffers.
- `crates/codegen/pager/src/notifications/protocol.rs`:
  - Extract a pure `format_notification_sequence` helper called by `emit_notification` that defensively normalizes `\r`/`\n`/`\t`/`\x0B`/`\x0C` to spaces, strips remaining C0/DEL/C1 control characters (`ch.is_control()`, including `\x07` BEL, `\x1b` ESC, and `\u{009C}` ST), and collapses whitespace in both `title` and `body` before embedding them into OSC 9 / OSC 99 / OSC 777 / tmux DCS passthrough sequences.
- `crates/codegen/pager/src/headless.rs`:
  - Extract a single helper `headless_turn_failed_stop_reason(code: &str) -> Option<&'static str>` mapping `"context-overflow" | "context-length-exceeded" | "context_window_exceeded"` to `Some("context_window_exceeded")` and call it from **both** `RuntimeEvent::TurnFailed` match arms (cancel-drain loop and main event loop).

### 4. Documentation Alignment
- Update `solaris-agent` version strings (`v1.0.0` -> `v1.1.0`, and `lib.rs` `v0.8.0` -> `v1.1.0`) in `docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`, `crates/grow-runtime/src/lib.rs`, and `crates/grow-runtime/src/controller.rs`.

## Verification Strategy

1. Unit tests in `crates/grow-runtime/src/controller.rs`:
   - `sanitize_upstream_error_message`: verifies `"col1\tcol2\rline2"` -> `"col1 col2 line2"`, CRLF, vertical tab/form feed, CSI/OSC/DCS escapes, C0/C1 controls, and Unicode bidi overrides.
   - `format_turn_failed_watch_message` & `format_turn_failed_detail`: covers all v1.1.0 upstream error shapes: SSE `model-error` (`invalid_request` + `cyber_policy` message), HTTP 400 `invalid-request` (`status` + `type` + `code` + `message`), deduplicated `type == code`, `upstream.message` matching `upstream.type`/`upstream.code` suppression, `raw_msg == det` deduplication, message-only `upstream`, `model-auth` (with and without upstream message), `rate-limit`, `transport` (`http-response-5xx`) with `upstream.message`, and `invalid-stream` 2xx non-SSE with `upstream`.
   - Live real-HTTP integration test against `solaris-agent v1.1.0` (`DefaultProtocol` + local `TcpListener`) verifying:
     1. HTTP 400 JSON error and SSE `event: error` (`type: "invalid_request"` + `cyber_policy` prose) propagate end-to-end into `RuntimeEvent::TurnFailed { code, message }` AND `query_prompt_status_for` with identical formatted sanitized upstream feedback;
     2. HTTP 400 `"type": "invalid_request"` with context-overflow message triggers Solaris v1.1.0 automatic blocking compaction + retry and completes the turn cleanly.
2. Unit tests in `crates/codegen/pager/`:
   - `runtime_handler.rs`: `format_attempt_retry_reason` stays compact (`"http-response-5xx, HTTP 502"`) when `detail` includes `" — <long upstream message>"`, and `format_turn_failed_detail` renders `[model-error] invalid_request — ...`, `[invalid-request] HTTP 400, ...`, and `[model-auth] Model provider authentication failed`.
   - `turn_completion/tests.rs`: verifies `AgentError` notification body clamps long (`> 200` char) errors with `"…"` while `SessionEvent::TurnFailed` in scrollback retains the full sanitized text.
   - `notifications/protocol.rs`: verifies `format_notification_sequence` strips embedded `\x07` (BEL), `\x1b` (ESC), C1 controls, and newlines from `title` and `body` across OSC 9 / OSC 99 / OSC 777.
   - `headless_tests.rs`: verifies `headless_turn_failed_stop_reason` maps `"context-overflow"`, `"context-length-exceeded"`, and `"context_window_exceeded"` to `Some("context_window_exceeded")` and returns `None` for other codes.
3. Full test verification under Rust `1.93.1`: `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, `cargo clippy --no-deps`, and `openspec validate --all --strict --no-interactive`.
