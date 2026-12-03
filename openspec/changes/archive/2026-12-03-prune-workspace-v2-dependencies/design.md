# Design: prune-workspace-v2-dependencies

## Reachability Audit
A deterministic BFS over all workspace member `Cargo.toml` files (`dependencies`, `dev-dependencies`, `build-dependencies`, and target-specific sections) starting from `cli` established:
1. Exactly two workspace members are unreachable from `cli` (and have no binaries):
   - `crates/codegen/fsnotify` (0 reverse dependents; previously used only by deleted V2 `workspace` crate; pulled in `git2` with `vendored-libgit2` and `notify-debouncer-full`).
   - `crates/codegen/tracing-macros` (only reverse dependent was `fsnotify` dev-dependency).
2. Exactly 28 entries in root `[workspace.dependencies]` have zero `workspace = true` references across all remaining members.

## Scope Guard
- Do NOT remove `sqlite-journal` (used by `fast-worktree`), `ptyctl` (used by `grow-runtime` & `pager-pty-harness`), `notify` (used by `pager-render`), or any other crate with active reverse dependencies.
- Do NOT alter `[workspace.lints]` or runtime code.
