# Tasks: fix-solaris-tls-and-private-ci

- [x] 1. Update `LordCasser/solaris-agent` (`rust/Cargo.toml`) to gate `reqwest/default-tls` behind `default = ["default-tls"]` while keeping `http2` + `rustls-no-provider`, verify tests, commit, and push.
- [x] 2. Provision read-only Ed25519 deploy key on `LordCasser/solaris-agent` and configure `SOLARIS_AGENT_DEPLOY_KEY` secret on `LordCasser/grow` via `gh` CLI.
- [x] 3. Update Grow `Cargo.toml` (`solaris-agent` pinned git rev + `default-features = false`), `crates/codegen/update/Cargo.toml` (`system-proxy`), `crates/grow-runtime/{src/lib.rs,tests/e2e_runtime.rs}` (`install_ring_provider_once` ctor), and remove dead `bundle_fd` + `[build-dependencies]` from `crates/codegen/tools/{Cargo.toml,build.rs}`.
- [x] 4. Add `scripts/fetch-cargo-deps.sh` (with Windows `cygpath` normalization, quoted SSH args, `extraHeader` token fallback, and `--scrub-cache`) and wire private-repo pre-fetch, cache scrubbing, and `workflow_call.secrets` across `release.yml`, `build-one.yml` (incl. OHOS `git/db` handoff), `core-regression.yml`, `local-coordination.yml`, and `windows-session-storage.yml`.
- [x] 5. Update `docs/architecture/dependency-workarounds.md` and `docs/development.md`.
- [x] 6. Verify zero `aws-lc-rs`/`aws-lc-sys` in `cargo tree` and `Cargo.lock`, run Rust + Python tests (`grow-runtime`, `update`, `tools`, `agent`, `pager`, `hooks`, `mcp`, `cli`, `scripts/tests`), YAML syntax check, independent code review, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive.
