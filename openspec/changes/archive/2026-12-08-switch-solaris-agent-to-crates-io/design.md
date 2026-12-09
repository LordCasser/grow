# Design: switch-solaris-agent-to-crates-io

## Dependency Switch

- Replace the private Git dependency in root `Cargo.toml`:
  ```toml
  solaris-agent = { version = "1.1.1", default-features = false, features = ["rustls-no-provider"] }
  ```
- Retain `default-features = false, features = ["rustls-no-provider"]` so `solaris-agent`'s optional `default-tls` stays disabled and `reqwest` remains ring-only with zero `aws-lc-sys` / `aws-lc-rs` crates in `Cargo.lock`.
- `crates/codegen/pager/build.rs` already parses `version = "..."` from `Cargo.lock` for `name = "solaris-agent"`, so `SOLARIS_CORE_VERSION` automatically embeds `1.1.1`.
- Verify `solaris-agent` `1.1.1` is indexed on both crates.io and `https://rsproxy.cn/index/so/la/solaris-agent` (used by `scripts/build-ohos.sh`), with identical SHA-256 checksum `4cbb6f2caa989e11c0fe6c866efda6e2d423bfcd41c0d70bdb62cd6439f5c4b0`.

## CI & Script Simplification

- Delete `scripts/fetch-cargo-deps.sh` completely.
- Remove `SOLARIS_AGENT_DEPLOY_KEY` and `SOLARIS_AGENT_TOKEN` secret declarations/forwarding, `Fetch cargo dependencies`, and `Scrub private solaris-agent cache before cache save` from:
  - `.github/workflows/release.yml`
  - `.github/workflows/build-one.yml` (also removing the OHOS container `/opt/host-cargo-git` mount and `solaris-agent-*` git-db assertion, restoring the clean self-contained `scripts/build-ohos.sh` container invocation)
  - `.github/workflows/core-regression.yml`
  - `.github/workflows/local-coordination.yml`
  - `.github/workflows/windows-session-storage.yml` (also removing `scripts/fetch-cargo-deps.sh` from `pull_request.paths` and `push.paths`)
- Remove `scripts/fetch-cargo-deps.sh` from `bash -n` in `scripts/validate-release.sh`.
- Update `scripts/tests/test_release_regression_contract.py` so workflow contract tests assert:
  - `Cargo.toml` declares `solaris-agent` from crates.io (no `git =` pointing to `LordCasser/solaris-agent`),
  - `Cargo.lock` locks `solaris-agent` from `registry+https://github.com/rust-lang/crates.io-index` with zero `aws-lc-sys` / `aws-lc-rs` entries,
  - no workflow or `scripts/validate-release.sh` references `SOLARIS_AGENT_DEPLOY_KEY`, `SOLARIS_AGENT_TOKEN`, `fetch-cargo-deps.sh`, or `/opt/host-cargo-git`.

## Developer Workflow Update

- Local co-development with a sibling `../solaris-agent/rust` checkout now uses standard Cargo registry patching:
  ```sh
  cargo check --config 'patch.crates-io.solaris-agent.path="../solaris-agent/rust"'
  ```
