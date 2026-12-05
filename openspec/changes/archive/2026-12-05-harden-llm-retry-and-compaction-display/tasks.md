# Tasks: harden-llm-retry-and-compaction-display

- [x] 1. Author OpenSpec proposal, design, delta specs (`model-sampling` & `client-surfaces`), and tasks and validate strict OpenSpec schema
- [x] 2. Run independent `software-architect` adversarial review on the design and incorporate all Blocking/Important findings (B1, I1-I4)
- [x] 3. Implement `ModelRetryConfig`, `stream_idle_timeout_ms`, strict fail-closed `[retry]` parsing/validation, user-only project-merge protection, and dedicated `ConfigDomain::Retry` in `crates/grow-runtime/src/{config.rs,live_config.rs}`
- [x] 4. Wire `limits.model_retry`, `limits.stream_idle_timeout_ms`, and isolated `ConfigDomain::Retry` profile-only live reload in `crates/grow-runtime/src/controller.rs`
- [x] 5. Surface `delay_ms` in `TurnActivity::Retrying` with shared overflow-safe formatting across `pager` and `pager-minimal`, remove dead `PendingCompaction`/`defer_compaction`/`note_context_used`, and route compaction notices through `StreamUpdateTracker::record_compaction_block` (safe mid-stream preview-anchor insertion + immediate tail append)
- [x] 6. Update developer docs (`docs/architecture/README.md`, `crates/grow-runtime/README.md`) and add unit + E2E tests in `grow-runtime`, `pager`, and `pager-minimal`
- [x] 7. Run targeted Rust 1.93.1 test suites + `openspec validate --all --strict --no-interactive` and perform independent `software-architect` code review
- [x] 8. Archive OpenSpec change and re-run full OpenSpec + archived validation
