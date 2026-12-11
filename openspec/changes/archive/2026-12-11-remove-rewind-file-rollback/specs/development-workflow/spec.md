## MODIFIED Requirements

### Requirement: Windows session storage gate covers v3 Solaris volumes, drafts, and atomic publication
The Windows session storage workflow (`.github/workflows/windows-session-storage.yml`) SHALL filter `pull_request` and `push` triggers on active v3 storage, draft, export, atomic-config, and path-boundary sources (`crates/grow-runtime/src/storage.rs`, `crates/grow-runtime/src/controller.rs`, `crates/grow-runtime/tests/e2e_runtime.rs`, `crates/codegen/pager/src/local_drafts.rs`, `crates/codegen/pager/src/export_cmd.rs`, `crates/codegen/config/src/fs_atomic.rs`, `crates/codegen/config/src/paths.rs`, `crates/codegen/paths/**`) alongside direct Cargo/script inputs, and its path-independent `workflow_call` release gate SHALL prove v3 Solaris per-session volume locking/fork/atomic deletion (`grow-runtime`), conversation rewind preserves workspace files (`grow-runtime`), Windows no-replace local draft quarantine and rekeying (`pager::local_drafts`), cross-platform export publication (`pager::export_cmd`), and atomic config locking (`config::fs_atomic`) via exact Cargo test selections.

#### Scenario: Windows storage source change triggers storage regression
- **WHEN** a commit modifies v3 session storage, conversation rewind, draft/export publication, atomic config writes, `GrowPaths` / `paths`, or direct build/script inputs
- **THEN** `.github/workflows/windows-session-storage.yml` triggers on `pull_request` and `push` to `main`, and every exact Cargo test selection runs on `windows-2025`.

#### Scenario: Windows storage release gate fails on volume or publication defect
- **WHEN** a Solaris per-session volume lock/delete/fork, conversation rewind workspace preservation, local-draft no-replace quarantine, export publication, or config file-lock test fails on the validated release commit
- **THEN** the Windows storage gate fails and blocks release publication.
