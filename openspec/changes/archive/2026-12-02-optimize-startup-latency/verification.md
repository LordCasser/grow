# Verification: Optimize Startup Latency

## Automated Tests & Build
- `cargo test --offline -p pager-render --lib kitty_keyboard`: **6 passed, 0 failed** (includes new `kkp_probe_parses_supported_and_da1_only_replies`).
- `cargo test --offline -p pager-render --lib appearance::cache`: **22 passed, 0 failed**.
- `cargo test --offline -p grow-runtime --lib`: **69 passed, 0 failed**.
- `cargo test --offline -p pager --lib docs::tests`: **19 passed, 0 failed** (includes `.stamp` skip and stale-stamp re-extraction assertions).
- `cargo build --offline --bin grow`: **succeeded**.

## PTY + `GROW_INSTRUMENTATION=1` Benchmark (`./target/debug/grow`, 19 MCP servers, 14 user agents, 21 skills)
| Metric | Before | After | Delta |
| --- | --- | --- | --- |
| Welcome `first_paint` (KKP reply) | `95.7 – 187.4 ms` | `43.0 – 43.9 ms` | **-55% ~ -77%** |
| Welcome `first_paint` (silent / no KKP reply) | `2,086.8 ms` | `271.0 ms` | **-1,815.8 ms (-87.0%)** |
| `pager.startup.pre_event_loop` | `45.5 ms` | `6.1 ms` | **-86.5%** |
| `config_load_us` (in `pager::app::run`) | `2,086 µs` | `20 µs` | **-99.0% (104×)** |
| `event_loop` init (`pre_event_loop` → Frame 1) | `55.2 ms` | `13.0 ms` | **-76.4%** |
| `--continue` `first_paint` | `105.9 – 113.7 ms` | `75.2 ms` | **-29% ~ -34%** |
| `--continue` `first_paint` → `replay.finalize` | `146.6 ms` | `98.2 ms` | **-33.0%** |
| `skill_discovery` scans per session open | 3 (`~35 ms`) | 1 (`14.8 ms`) | **-2 full scans** |
