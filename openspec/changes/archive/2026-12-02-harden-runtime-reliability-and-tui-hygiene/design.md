# Design: Harden Runtime Reliability, Sidebands, MCP/Hooks Lifecycle, and TUI Hygiene

## 1. Pager Exit & Lag Reconciliation
- `crates/codegen/pager/src/app/root/event_loop.rs`: replace the early `return Ok(make_run_result(&app))` inside the nested `runtime_rx.try_recv()` drain loop with a `should_exit` boolean that breaks out of the outer `loop`, guaranteeing post-loop `checkpoint_local_drafts` and `notification_service.shutdown()` execute.
- On `lagged == true`: after applying fresh `RuntimeEvent::Snapshot` for each open session, request the latest history page (`agent.request_latest_history_page(&mut lag_effects)`) for open agents bound to that session and process the resulting effects so dropped streaming/tool deltas reconcile.
- In `spawn_watch_driver` (`crates/grow-runtime/src/controller.rs`): pass `Arc<RwLock<RuntimeConfig>>`; after a `slow-observer` reconnect, emit a fresh `RuntimeEvent::Snapshot` from live state and attempt idle control flush / draft queue drain if `main` settled while disconnected.

## 2. Compaction Model, Sideband Timeouts & Persistent Recap Watermark
- `compact_session_for`: map `cfg.compaction_model` through `state.model_key_map` and populate `CompactOptions.model`.
- `sideband.rs`: add `BTW_PROBE_TIMEOUT = Duration::from_secs(45)` and `RECAP_TIMEOUT = Duration::from_secs(20)` wrapping `conv.sideband(opts)` in `tokio::time::timeout`.
- `storage.rs`: add `#[serde(default)] pub last_recap_main_turn: usize` to `GrowSessionMeta`.
- `controller.rs`: initialize `RecapGateState::with_watermark(initial_last_turn_ms, meta.last_recap_main_turn)`; persist `meta.last_recap_main_turn` on `commit_recap` and reset to healed turn count on conversation rewind.

## 3. MCP Tool Execution Hardening (`tools.rs`)
- Thread `root_cwd: PathBuf` through `build_initial_mcp_tool_groups` -> `build_mcp_tool_group_update` -> `wrap_mcp_tool`.
- In `wrap_mcp_tool`'s `approval_fn`, compute `effective_cwd` from `eval_ctx.conversation_metadata["cwd"]` with fallback `&root_cwd`.
- In `wrap_mcp_tool`'s `execute`, record `gate.record_call_input(&ctx.call_ref, &args)`, race `pool.call_tool(...)` against `ctx.cancel.changed()` via `tokio::select!`, return a `"cancelled"` Solaris error on cancellation, and record `gate.record_call_output(&ctx.call_ref, &val)` on completion.

## 4. Corrupt Workflow Journal Fail-Closed (`workflow_host.rs`)
- When `journal_path.is_file()` and `Journal::load_storage(...)` returns `Err(err)`, skip executing the Rhai script and settle the run with `WorkflowOutcome::Failed { error: format!("corrupt workflow journal '{}': {err}", journal_path.display()) }` so already-committed side effects are never replayed.

## 5. Hooks Teardown Timeout, Scoped Persistence & Live Config Hashes
- `teardown_session_state` (`controller.rs`): wrap `state.hooks.notify_session_end(...)` in `tokio::time::timeout(Duration::from_secs(3), ...)`.
- `hooks_bridge.rs`: retain `grow_home: Option<PathBuf>` and `extra_sources: RwLock<Vec<PathBuf>>`. Scope `Enable`/`Disable`/`ToggleSource` to `grow_home/config.toml` via `hooks::trust::{enable,disable}_hook_in_config`, read/persist `[hooks].extra_sources` in `config.toml` for `Add`/`Remove`, and load `extra_sources` in `discover_registry`.
- `live_config.rs`: include `session_title_model` in `models` hash, `sandbox_profile` & `goal_verify_completion` in `permissions` hash, and `file_toolset` in `agents_cfg` hash.

## 6. Hashline & `write` Tool Display Classification (`runtime_handler.rs`)
- Strip `"GrowHashline:"` as well as `"Grow:"` in `infer_tool_kind` and `build_tool_approval_view`.
- Classify `"hashline_read"` as `Read`, `"write" | "hashline_edit"` as `Edit` (and `is_edit = true`), and `"hashline_grep"` as `Search`.
