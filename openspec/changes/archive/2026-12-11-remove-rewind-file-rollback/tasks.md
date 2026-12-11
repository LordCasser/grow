# Tasks: Remove Workspace File Rollback from `/rewind`

- [x] 1. Delete `ShadowGitCheckpoints`, shadow-git fork/delete helpers, and `checkpoint_repo_dir` from `grow-runtime` and `config`.
- [x] 2. Remove `SessionToolGate::file_snapshots` and pre-tool checkpoint hooks from `crates/grow-runtime/src/tools.rs`.
- [x] 3. Simplify `RuntimeController` rewind methods and tests to pure conversation-timeline rewind.
- [x] 4. Streamline Pager `/rewind` (`views/rewind.rs`, `app/actions.rs`, `app/agent_view/rewind.rs`, `app/root/dispatch/rewind.rs`, `app/root/effects/mod.rs`) and its unit tests to pure conversation rewind without file modes or preview scans.
- [x] 5. Remove the resolved `/rewind` shadow-git checkpoint entry from `openspec/backlog.md` and verify `cargo test -p grow-runtime` and `cargo test -p pager --lib`.
- [x] 6. Align the Windows release gate and developer documentation with conversation rewind, then validate and archive the contract.
