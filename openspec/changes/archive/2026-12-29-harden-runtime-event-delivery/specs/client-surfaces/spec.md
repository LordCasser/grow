## ADDED Requirements

### Requirement: Headless event loop reconciles terminal state and output on lag or watch snapshot reconnect
In `crates/codegen/pager/src/headless.rs`, the headless event loop and cancel drain loop SHALL handle both `RuntimeRecvError::Lagged` and `RuntimeEvent::Snapshot` (emitted on Solaris `WatchStream` `slow-observer` reconnect) by draining any already-queued events in order and reconciling `"main"` turn status strictly after the run's pre-submission baseline turn/message watermark against authoritative runtime state (`reconcile_main_turn_for` and `has_pending_background_or_root_work`). Headless SHALL NOT hang waiting for a missed terminal event, SHALL NOT misattribute a prior turn's terminal state on `--resume`, and SHALL backfill missing assistant text, reasoning, tool calls, usage, and structured output cleanly across `Plain`, `Json`, `StreamingJson`, and `StreamingMessagesJson` without duplicating already-emitted prefixes or corrupting JSON/NDJSON output.

#### Scenario: Headless recovers cleanly when receiver delta budget overflows
- **WHEN** a headless run hits `RuntimeRecvError::Lagged` during a heavy streaming burst
- **THEN** headless continues draining non-droppable control/tool/terminal events, reconciles missing buffered output against persisted transcript state, emits valid terminal output (`Json` / `StreamingJson` / `StreamingMessagesJson` / `Plain`), and exits cleanly without hanging

#### Scenario: Headless reconciles when Solaris watch reconnects via Snapshot after turn completion
- **WHEN** Solaris `WatchStream` drops with `slow-observer` across turn completion and `spawn_watch_driver` emits `RuntimeEvent::Snapshot` without replaying `TurnCompleted`
- **THEN** headless detects the durable terminal state via `reconcile_main_turn_for`, populates final text, usage, and structured output without hanging, and honors `--wait-for-background` before exiting

#### Scenario: Resumed headless session does not exit early on a prior completed turn during lag reconciliation
- **WHEN** `grow -p --resume <session_id>` already has completed historical turns and encounters `Lagged` or `Snapshot` while the new turn is still active
- **THEN** reconciliation evaluates only turns created after the pre-submission baseline watermark, sees the run as still active, and waits for the new turn to settle
