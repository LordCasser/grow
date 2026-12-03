# Design: Sync Solaris Agent SDK to v0.11.1

`Cargo.toml` already pins `solaris-agent = { path = "../solaris-agent/rust" }`. Running `cargo test --offline -p grow-runtime --lib` and `cargo build --offline --bin grow` updates `Cargo.lock` to `solaris-agent 0.11.1` with zero code churn in Grow, preserving full v6 session volume compatibility.

Live verification exercises `RuntimeController` directly (in an isolated temp `$GROW_HOME` using the user's real `deepseek` `api_backend = "responses"` endpoint) across:
1. Turn 1 in `normal` mode (establishing `announcedToolPool`),
2. Switching to `BehaviorId::Orchestrator` (narrowing tools to trigger Layer 7 `tool_changes_notice`) and executing a real turn + multi-step tool call (`read_file`),
3. Sideband (`session_recap` / title generation with `tools_mode = Disabled`),
4. Re-opening a v0.11.0-era session volume (or cold reopen) cleanly.
