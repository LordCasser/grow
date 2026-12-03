# Tasks

- [x] Fix Pager early-return exit bypass and `RecvError::Lagged` history reconciliation in `crates/codegen/pager/src/app/root/event_loop.rs`, and emit fresh snapshot reconciliation on `WatchStream` `slow-observer` reconnect in `controller.rs`.
- [x] Wire `cfg.compaction_model` into `compact_session_for`, add `BTW_PROBE_TIMEOUT`/`RECAP_TIMEOUT` in `sideband.rs`, and persist `last_recap_main_turn` in `GrowSessionMeta` & `RecapGateState`.
- [x] Thread `root_cwd` into `wrap_mcp_tool` (`tools.rs` & `controller.rs`), wire `ctx.cancel` via `tokio::select!`, and record MCP call input/output on `LiveToolGateState`.
- [x] Fail closed when an existing workflow journal fails to load in `crates/grow-runtime/src/workflow_host.rs`.
- [x] Bound `notify_session_end` with a 3s timeout in `teardown_session_state`, scope `RuntimeHooks` mutations & persistent `Add`/`Remove` to `grow_home` in `hooks_bridge.rs`, and add missing fields to `ConfigDomainHashes` in `live_config.rs`.
- [x] Support `write`, `hashline_*`, and `GrowHashline:` prefix in `infer_tool_kind` & `build_tool_approval_view` (`runtime_handler.rs`).
- [x] Add unit tests covering corrupt workflow journal fail-closed, recap watermark persistence across resume, `grow_home`-scoped hooks Add/Remove, `ConfigDomainHashes` coverage, and Hashline/`write` tool classification.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
