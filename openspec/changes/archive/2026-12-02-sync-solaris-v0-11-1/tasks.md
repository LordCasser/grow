# Tasks: Sync Solaris Agent SDK to v0.11.1

- [x] 1. Sync `Cargo.lock` to `solaris-agent 0.11.1` (`fa523099`).
- [x] 2. Fix `/implementation/compatible == false` auto-rebind check on session reopen in `crates/grow-runtime/src/controller.rs`, run `grow-runtime` unit tests, and rebuild `grow`.
- [x] 3. Run live DeepSeek `/v1/responses` (`deepseek/deepseek-flash`) end-to-end regression verification covering cold reopen of a v0.11.0 orchestrator session, fresh PTY `normal` → `orchestrator` switch (`tool_changes_notice`), multi-step tool call (`read_file`), and sideband.
- [x] 4. Record results in `verification.md`, run `openspec validate --all --strict --no-interactive`, archive the change, and notify the SDK agent.
