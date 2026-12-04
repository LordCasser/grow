# Design: Optimize `conversation_send` `target-closed` handling and child lifecycle ergonomics

## Context

In Solaris (`solaris-agent`), child conversations have two retention policies:
- `ephemeral`: automatically transitions to `lifecycle = "closed"` when a turn completes, fails, or is cancelled.
- `persistent`: transitions to `lifecycle = "idle"` after a turn ends, staying sendable via `conversation_send` while occupying a slot in the parent's `max_active_children` budget (`16` in Grow).

Today:
1. Models have `conversation_spawn`, `conversation_observe`, `conversation_ask`, `conversation_send`, and `conversation_cancel`, but **no `conversation_close` tool**. `conversation_cancel` leaves `persistent` children `idle`, so long-running sessions cannot reclaim slots without choosing `ephemeral`, which then triggers `target-closed` on follow-up `conversation_send`.
2. `send.rs` fails with bare `Error::new("target-closed", 409).with_details(json!({"conversationId": target_id}))`, and `dispatch/collaboration.rs:462-473` drops `err.details` and writes `error_content(&err.code, Some(&err.to_string()))` (`{"error":{"code":"target-closed","message":"target-closed"}}`).
3. `snapshot_observe_item` omits `acceptsSend` and `closedAt`.
4. `crates/codegen/pager/src/stream/tracker.rs:2451-2456` places non-object `raw_output` on failed communication tool calls into `CommunicationResult.answer`, rendering both `A: target-closed` and `Error: target-closed`.

## Goals / Non-Goals

- **Goals**:
  - Give parents a first-class, strict-descendant `conversation_close` built-in tool to retire finished persistent children and reclaim `max_active_children` slots without resorting to premature `ephemeral` retention.
  - Turn `target-closed` failures from an opaque bare code into a structured, bounded, self-healing error receipt explaining why the target closed and what tool to use next (`conversation_ask` vs `conversation_spawn`).
  - Surface `acceptsSend` / `closedAt` on `conversation_observe` snapshots (and `acceptsSend` on `conversation_spawn` receipts) and clarify retention/lifecycle rules in Solaris & Grow prompts.
  - Fix Pager's duplicate `A:` + `Error:` display for failed communication calls and style `conversation_close` as a first-class system action.
- **Non-Goals**:
  - Do NOT allow reopening a `closed` conversation (irreversibility is a core Solaris durability & slot invariant).
  - Do NOT change `explore` (`read_only`) from `RetentionPolicy::Ephemeral` (preserves archived `task-planning` spec).
  - Do NOT auto-redirect `conversation_send` into spawning a new conversation behind the model's back (implicit spawning would surprise context ownership and worktree isolation).

## Decisions

### 1. Built-in `conversation_close` & convergent subtree closure in `solaris-agent`
- Add `"conversation_close"` to `RESERVED_TOOL_NAMES` (`definitions/tool.rs`) and `build_conversation_close_tool()` in `runtime/tools/builtin_catalog.rs`:
  - Parameters: `{"type": "object", "required": ["targetId"], "additionalProperties": false, "properties": {"targetId": {"type": "string", "minLength": 1}}}`.
  - Mounted in `runtime/tools/registry.rs` inside `if can_spawn` (alongside `conversation_spawn` and `conversation_cancel`, preserving leaf-profile isolation `P1-9`).
- Dedicated `parse_close_arguments` in `runtime/collaboration/cancel.rs`:
  - Enforces `additionalProperties: false` (rejecting unknown keys with `400 invalid-tool-arguments`) and requires non-empty trimmed string `targetId`.
- Dispatch in `runtime/execution/dispatch/collaboration.rs`:
  - Replace the `_ => run_conversation_ask(...)` wildcard arm with explicit `"conversation_close"`, `"conversation_ask"`, and an explicit error fallback for any unknown name.
  - Validate existence (`404 conversation-not-found`) and strict descendant relation (`is_descendant_in_records(ws, &drv_s.cid, &tid)` → `403 not-descendant`).
  - Wire `call_cancel` cooperatively into `SidebandOptions.cancel` in `run_conversation_ask` so closing/cancelling a parent mid-`conversation_ask` aborts immediately instead of waiting on `TurnScheduler::stop()` timeout.
  - Add `ExecutionHost::close_conversation(&self, caller_id: String, cid: String) -> BoxFuture<Result<Value>>` delegating to `Session::close_conversation_for_tool(&caller_id, &cid)` (which calls `close_subtree_internal(&cid, Some(&caller_id))` so descendant authorization is enforced atomically under `with_state` on every convergence round without `reparent` TOCTOU).
- **Convergent abort-then-atomic-commit `close_subtree_internal(&self, conversation_id: &str, required_ancestor: Option<&str>)`** in `session/directive/control.rs` (invoked by both `Session::conversations().close(&cid)` and `ExecutionHost::close_conversation`):
  1. Under `with_state`: verify `conversation_id` exists (`404 conversation-not-found`), verify `is_descendant_in_records` when `required_ancestor` is `Some` (`403 not-descendant`), and BFS-collect all nodes (`all_subtree_ids`) and all non-closed nodes (`target_ids`) in `conversation_id`'s subtree.
  2. Check if ANY `tid` in `target_ids` has `is_driver_running(tid)` OR `compactor.is_running(tid)`. If so, drop `with_state`, abort those live drivers (`abort_for_cancel().await`, serialized per-driver via `abort_lock` so concurrent `cancel`/`close` callers cannot prematurely flip `running = false`, with `complete_turn`/`fail_turn` also guarding against resurrecting `"closed"` conversations) and cancel their compactions (`compactor.cancel_conversation(tid).await`), and **loop back to step 1** (bounded retry guard).
  3. Once step 1 observes zero live drivers and zero live compactions across the entire non-closed subtree **while still holding `with_state`**, perform ALL cleanup and permanent closure in **one atomic commit** via shared `settle_conversation_for_stop_locked`:
     - Settle pending HITL interactions, queued `pending_directive` records, `running` turns, `running` calls (`result-unknown` / `cancelled`), and unpaired `assistant(toolCalls)`, strip `pauseReason`/`pauseNote`, and set `lifecycle = "closed"`, `closedAt = stamp`, `updatedAt = stamp`.
     - If `session:meta.foregroundConversationId` is inside `seen` (`all_subtree_ids`) and `"main"` is non-closed and not in `seen`, atomically reset `foregroundConversationId` to `"main"` in `session:meta`.
     - Commit via `commit_with_timeline_point(&changes, "conversation-turn")` whenever any turn/call/message/interaction was settled (or `commit_changes(&changes)` otherwise).
  4. Outside `with_state`: call `self.interactions.finalize_settled_records(&settled_hitl)`, stop ALL background tasks (including `detached` tasks) across `all_subtree_ids` (even when `already_closed == true`, notifying waiters only when tasks were removed) via `BackgroundTaskManager::stop_conversation(&self, conversation_id: &str)`, and call `self.notify_state_change()` whenever a commit occurred.
- **Return contracts**:
  - `Session::conversations().close(&cid) -> Result<Value>` continues returning the updated root `ConversationRecord` (100% host API compatibility).
  - `conversation_close` tool receipt returns compact JSON:
    `{"conversationId": tid, "lifecycle": "closed", "closedAt": <iso>, "closedSubtreeCount": count, "alreadyClosed": bool}`.

### 2. Actionable `target-closed` & `max-active-children` receipts + sanitized bounded error helper (`solaris-agent`)
- In `runtime/collaboration/send.rs`:
  ```rust
  if target["lifecycle"].as_str() == Some("closed") {
      let retention = target["retention"].as_str().unwrap_or("persistent");
      let hint = if retention == "ephemeral" {
          format!(
              "Conversation '{target_id}' used ephemeral retention and permanently auto-closed when its turn ended. Do not retry conversation_send; use conversation_ask for read-only questions against its closed context, or conversation_spawn (with retention='persistent' if follow-up turns are needed) for new work."
          )
      } else {
          format!(
              "Conversation '{target_id}' is permanently closed and cannot receive inbox messages. Do not retry conversation_send; use conversation_ask for read-only questions against its closed context, or conversation_spawn a new conversation for new work."
          )
      };
      let mut details = json!({
          "conversationId": target_id,
          "retention": retention,
          "canAsk": true,
          "hint": hint,
      });
      if let Some(ca) = target.get("closedAt").filter(|v| v.is_string()) {
          details["closedAt"] = ca.clone();
      }
      return Err(Error::new("target-closed", 409).with_details(details));
  }
  ```
- In `session/registry.rs`: add `"hint": "Call conversation_close(targetId) on finished persistent children to free slots."` to the `409 max-active-children` error details.
- In `runtime/tools/records.rs`: add `bounded_error_receipt_and_record(code: &str, message: Option<&str>, details: Option<&Value>) -> (String, Value)` strictly enforcing `ERROR_CONTENT_MAX_BYTES` via `serialized_inner_json_bytes(...)` on BOTH `receiptContent` and `CallRecord.error` (omitting `details` when `None` or `Value::Null`, dropping `details` and truncating `message` when over budget).
- In `runtime/execution/dispatch/collaboration.rs`: extract ONE shared `collaboration_error_receipt_and_record(err: &Error) -> (String, Value)` helper used across all three error arms (`L98-109`, `L242-253`, `L462-473`):
  1. Sanitize model errors first: `let safe_details = if err.is_model_error { public_diagnostics(&err.code, err.details.as_ref()) } else { err.details.clone() };`.
  2. Derive `msg` from `safe_details["hint"]`, then `safe_details["message"]`, else `err.to_string()`.
  3. Build bounded `(receipt_content, call_error_value)` via `bounded_error_receipt_and_record`.
- `session/events.rs` (`post_event` on closed conversation) keeps `Error::new("target-closed", 409)` with `{"conversationId": cid}`.

### 3. `conversation_observe` & `conversation_spawn` sendability fields + prompt updates
- `session/registry.rs`:
  - `snapshot_observe_item`: add `"acceptsSend": conv["lifecycle"].as_str() != Some("closed")` and optional `"closedAt"` when present. Note: `paused` conversations have `acceptsSend = true` because `conversation_send` durably queues messages into a paused target's inbox (`woke = false`).
  - `spawn_child` return JSON: add `"acceptsSend": rec["lifecycle"].as_str() != Some("closed")`.
- `solaris-agent` prompts & schemas:
  - `builtin_catalog.rs`: clarify `retention` on `conversation_spawn`, non-closed precondition (and `paused` durable queuing) on `conversation_send`, `acceptsSend`/`closedAt` on `conversation_observe`, and `conversation_close` description.
  - `delegation.md`: document `retention` lifecycle, `conversation_close`, and `conversation_ask` read-only access on closed targets (keeping `COMMUNICATION_ONLY_PROMPT` untouched for leaf isolation `P1-9`).
  - Update affected module `README.md` files (`definitions/`, `runtime/tools/`, `runtime/collaboration/`, `runtime/execution/dispatch/`, `runtime/scheduler/`).
- Grow prompts:
  - `crates/codegen/agent/prompts/audience/primary.md` (`<conversation_coordination>`): cover BOTH primary (`Normal`/`Plan`/`Goal`) and Orchestrator modes — explicitly state that read-only profiles (such as `explore`) default to `ephemeral` and permanently auto-close on turn end (check `retention` returned by `conversation_spawn`, pass `retention: "persistent"` upfront for multi-turn follow-up, never race `conversation_send` against a running `ephemeral` turn), check `acceptsSend`/`lifecycle` before `conversation_send`, use `conversation_ask` on closed conversations, retire finished `persistent` children with `conversation_close`, and for worktree-isolated children call `worktree_land(action="apply"|"discard")` and then `conversation_close(targetId)` (closing alone leaves the git worktree intact on disk).
  - `crates/grow-runtime/src/presets.rs` (`render_orchestrator_system_prompt` & `behavior_overlay_prompt(Orchestrator)`): annotate profile retention in the delegatable roster (`read-only, ephemeral by default` vs `isolated git worktree, persistent` / `read-write, persistent`), include `conversation_close` in the Orchestrator tool list & coordination rules, state `worktree_land` + `conversation_close` ordering, and state the `closed` → `conversation_ask` / `conversation_spawn` rule.

### 4. Grow Pager rendering & activity wiring (`crates/codegen/pager`)
- `crates/codegen/pager/src/stream/tracker.rs`:
  - In `communication_result`: when `raw` is NOT an object (`Value::String`, etc.) and `tc.status == Failed`, return `CommunicationResult { error: json_text(raw), ..Default::default() }` instead of placing the error into `answer`.
  - In `system_control_tool_call_to_block`: handle `"conversation_close"` alongside `"conversation_cancel"` (`Close conversation → <target>`, status `Closing` / `Closed` / `Failed`, `with_system_action()`, `with_target_conversation_id()`), and extract replay JSON error text (`raw_output["error"]` via `json_text`) before falling back to `content_text(tc)` so failed `conversation_close`/`conversation_cancel` rows render clean error text on BOTH live watch and history replay.
  - In `system_tool_activity_description`: add `"conversation_close"` (`Closing <target>` / `Closing conversation`).
- `crates/codegen/pager/src/app/runtime_handler.rs`:
  - In `format_child_tool_activity`: add `"conversation_close" => "Closing conversation".to_owned()`.
  - In `ensure_child_subagent_inner`: preserve terminal `"cancelled"` and `"failed"` statuses when a closed child snapshot arrives immediately after `TurnCancelled` or `TurnFailed` (instead of overwriting with `"completed"`).
- `crates/codegen/pager/src/views/dashboard/peek.rs` (`"Close conversation"`) and `scrollback/blocks/tool/other.rs` doc comment so live title refresh & dashboard peek treat `conversation_close` identically to `conversation_cancel`.

## Verification Plan

1. `solaris-agent` tests:
   - `conversation_send` to closed `ephemeral` child and closed `persistent` child returns `target-closed` receipt containing `retention`, `canAsk: true`, `closedAt`, and tailored `hint`; `max-active-children` includes `conversation_close` hint.
   - `conversation_close` on strict descendant: closes idle, paused (with pending HITL / unpaired tool calls / queued directives), AND running child subtrees with grandchildren atomically, stops detached background tasks via `BackgroundTaskManager::stop_conversation`, resets `foregroundConversationId` if closed, frees parent's `max_active_children` slot (verifying immediate re-spawn at the limit), is idempotent on already-closed strict descendants (`alreadyClosed = true`, `closedSubtreeCount = 0`), rejects unknown args (`400`), missing targets (`404`), and non-descendants (`403`), and stays unmounted on leaf profiles (`P1-9`).
   - `conversation_observe` reports `acceptsSend: true` on open/paused children and `acceptsSend: false` + `closedAt` on closed children; `conversation_ask` continues working read-only on closed children (including ones closed while paused with unpaired tool calls!).
   - `bounded_error_receipt_and_record` bounds oversized details strictly to `ERROR_CONTENT_MAX_BYTES` (`serialized_inner_json_bytes`), and model errors from `conversation_ask` are sanitized via `public_diagnostics`.
2. Grow tests:
   - `agent` + `grow-runtime`: verify primary (`Normal`) & Orchestrator prompts include `conversation_close`, retention defaults, and `worktree_land` + `conversation_close` ordering; verify live Solaris `conversation_send` to closed child surfaces structured `target-closed` hint and `conversation_close` reclaims child slots.
   - `pager`: verify failed `conversation_send` with BOTH bare string `raw_output = "target-closed"` AND structured JSON `{"error":{"code":"target-closed","message":"...","details":{...}}}` renders ONLY under Error (ZERO `A:` answer section!), `conversation_close` renders `"Close conversation → <title>"` (live + replay error extraction + title refresh), `system_tool_activity_description` & `format_child_tool_activity` format `conversation_close`, and closing a running child preserves `"cancelled"` status.
