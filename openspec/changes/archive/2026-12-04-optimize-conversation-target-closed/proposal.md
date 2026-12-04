# Change: Optimize `conversation_send` `target-closed` handling and child lifecycle ergonomics

## Why

In multi-agent Grow sessions, parents frequently fail with `Send to conversation → <child> Failed / A: target-closed / Error: target-closed`. Investigation across `solaris-agent` and `grow` identified four compounding causes:

1. **Missing `conversation_close` primitive**: `conversation_cancel` leaves `persistent` children `idle` (still occupying `max_active_children` slots). Models either hit `409 max-active-children` or spawn `ephemeral` children that auto-close immediately on turn end, causing `target-closed` races on follow-up `conversation_send`.
2. **Opaque `target-closed` receipt**: `send.rs` returns bare `{"conversationId"}` details and `collaboration.rs` discards `err.details`, delivering `{"error":{"code":"target-closed","message":"target-closed"}}` with zero recovery hint (`conversation_ask` vs `conversation_spawn`).
3. **Under-signaled sendability & retention**: `conversation_observe` lacks `acceptsSend`/`closedAt`, while tool schemas and Grow prompts omit `ephemeral` auto-close and `persistent` lifecycle guidance.
4. **Pager duplicate error display**: `communication_result` routes non-object failed `raw_output` into `answer`, rendering both `A: target-closed` and `Error: target-closed`.

## What Changes

- **Solaris built-in `conversation_close`** (`solaris-agent`):
  - Add reserved built-in tool `conversation_close(targetId)` mounted alongside `conversation_spawn`/`conversation_cancel` (`can_spawn`), enforcing strict descendant isolation (`404 conversation-not-found` / `403 not-descendant`) and closing the target descendant subtree atomically via `Session::conversations().close` so `max_active_children` slots are released cleanly.
- **Actionable `target-closed` receipt & sendability metadata** (`solaris-agent`):
  - Enrich `send.rs` `target-closed` error details with `retention`, optional `closedAt`, `canAsk: true`, and a retention-specific recovery `hint` (directing read-only follow-up to `conversation_ask` and new mutable work to `conversation_spawn`, never retrying `conversation_send`).
  - Preserve structured error `message` (derived from `details.hint` when present) and bounded `details` in `collaboration.rs` error receipts and `CallRecord.error`.
  - Add `acceptsSend` (and `closedAt` when closed) to `snapshot_observe_item` and `acceptsSend: true` to `conversation_spawn` return payloads.
  - Clarify `retention` (`ephemeral` auto-close vs `persistent` reuse + `conversation_close`) in `builtin_catalog.rs` tool descriptions and `delegation.md`.
- **Grow prompt clarity & Pager rendering** (`grow`):
  - Update `crates/codegen/agent/prompts/audience/primary.md` and `crates/grow-runtime/src/presets.rs` (including per-profile default retention annotations in the Orchestrator roster and `conversation_close` lifecycle guidance).
  - Fix `crates/codegen/pager/src/stream/tracker.rs` (`communication_result`) so failed non-object `raw_output` populates `error` (never `answer`), and render `conversation_close` as a first-class system-action row (`Close conversation → <target>`).
  - Pin updated `solaris-agent` rev in `Cargo.toml`/`Cargo.lock` and add unit + integration regression tests across both repos.

## Impact

- Affected specs: `local-coordination`
- Affected repos/crates:
  - `solaris-agent/rust/src/{definitions/tool.rs,runtime/tools/{builtin_catalog.rs,registry.rs,records.rs},runtime/collaboration/{send.rs,cancel.rs},runtime/execution/{turn_driver.rs,dispatch/collaboration.rs},runtime/prompts/runtime/delegation.md,session/{registry.rs,session.rs}}` + tests
  - `grow`: `Cargo.toml`, `Cargo.lock`, `crates/codegen/agent/prompts/audience/primary.md`, `crates/grow-runtime/src/{presets.rs,controller.rs}`, `crates/codegen/pager/src/{stream/tracker.rs,scrollback/blocks/tool/other.rs,views/dashboard/peek.rs}`
- `explore` (`read_only`) continues defaulting to `RetentionPolicy::Ephemeral` (preserving `task-planning` spec), while models can pass `retention: "persistent"` when follow-up turns are needed and retire finished persistent children via `conversation_close`.
