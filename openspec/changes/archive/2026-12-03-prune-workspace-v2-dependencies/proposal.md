# Proposal: prune-workspace-v2-dependencies

## Why
After migrating Grow V3 onto `solaris-agent` and removing superseded V2 runtime crates and tools, the root workspace `Cargo.toml` still declares 28 zero-reference `[workspace.dependencies]` entries (including V2-only crates such as `async-openai`, `eventsource-stream`, `fastrace`, `pprof`, `prometheus`, `reqwest-middleware`, `tower-http`, `ring`) plus two workspace member crates (`crates/codegen/fsnotify` and `crates/codegen/tracing-macros`) that are completely unreachable from `cli` and all remaining workspace members. Removing these dead crates and unused dependency declarations eliminates unnecessary `Cargo.lock` bloat (including `vendored-libgit2` via `fsnotify`) and keeps the V3 workspace graph clean.

## What Changes
- Remove unreachable leaf workspace crates `crates/codegen/fsnotify` and `crates/codegen/tracing-macros` from root `Cargo.toml` `[workspace].members` and delete their source directories.
- Remove the 28 strictly unreferenced `[workspace.dependencies]` entries from root `Cargo.toml`:
  `assert_matches`, `async-openai`, `backon`, `backtrace`, `env_logger`, `eventsource-stream`, `fastrace`, `gethostname`, `glob`, `hashbrown`, `jsonschema`, `mockito`, `moka`, `notify-debouncer-mini`, `once_cell`, `petgraph`, `pprof`, `prometheus`, `rayon`, `reqwest-middleware`, `ring`, `runfiles`, `siphasher`, `smallvec`, `tokio-stream`, `tower-http`, `walkdir`, `zstd`.
- Keep all live crates (`sqlite-journal` used by `fast-worktree`, `ptyctl` used by `grow-runtime`/`pager-pty-harness`, `notify` used by `pager-render`, etc.) intact.
- Refresh `Cargo.lock` via `cargo check --workspace` and verify workspace tests.
