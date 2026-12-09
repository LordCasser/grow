# Tasks: switch-solaris-agent-to-crates-io

- [x] Switch `[workspace.dependencies].solaris-agent` in `Cargo.toml` to crates.io `version = "1.1.1"` (`default-features = false, features = ["rustls-no-provider"]`) and refresh `Cargo.lock` under Rust `1.93.1` with zero `aws-lc-sys`/`aws-lc-rs` packages.
- [x] Delete `scripts/fetch-cargo-deps.sh` and remove private `SOLARIS_AGENT_DEPLOY_KEY` / `SOLARIS_AGENT_TOKEN` secrets, pre-fetch steps, cache-scrubbing steps, and the OHOS `/opt/host-cargo-git` mount from `.github/workflows/{release,build-one,core-regression,local-coordination,windows-session-storage}.yml`.
- [x] Update `scripts/validate-release.sh` and `scripts/tests/test_release_regression_contract.py` to enforce public crates.io sourcing for `solaris-agent` and reject stale private fetch/secret plumbing or `aws-lc-sys`/`aws-lc-rs` regressions.
- [x] Update `docs/development.md`, `docs/architecture/README.md`, `docs/architecture/dependency-workarounds.md`, `crates/grow-runtime/README.md`, `crates/grow-runtime/src/lib.rs`, and `crates/grow-runtime/src/controller.rs`.
- [x] Verify under Rust `1.93.1` (`cargo test --locked -p grow-runtime --lib`, `cargo check --locked -p cli --bin grow`, `python3 -m unittest discover -s scripts/tests`, `openspec validate --all --strict --no-interactive`), check off tasks, and archive the OpenSpec change.
