# Proposal: switch-solaris-agent-to-crates-io

## Why

`solaris-agent` has now been published publicly under Apache-2.0 to crates.io (`solaris-agent = "1.1.1"`, matching the `1.1.0` Schema v7 / `model-catalog@1.1.0` / `session-service@1.1.0` contract). Previously Grow depended on the private git repository `https://github.com/LordCasser/solaris-agent.git` (`tag = "v1.1.0"`), which forced every CI workflow to carry `SOLARIS_AGENT_DEPLOY_KEY` / `SOLARIS_AGENT_TOKEN` secrets, a bespoke `scripts/fetch-cargo-deps.sh` SSH/PAT pre-fetch wrapper, an `if: always()` cache-scrubbing step before `Swatinem/rust-cache` save, and a host-to-container `/opt/host-cargo-git` mount in the OHOS release build.

Now that `solaris-agent` `1.1.1` is publicly available on crates.io (and mirrored on `rsproxy.cn` for OHOS builds), all of that private-repository machinery is unnecessary complexity that hinders external contributors and forks from building Grow out of the box.

## What Changes

- Switch `[workspace.dependencies].solaris-agent` in `Cargo.toml` from `git = "https://github.com/LordCasser/solaris-agent.git", tag = "v1.1.0"` to public crates.io `version = "1.1.1"` while preserving `default-features = false, features = ["rustls-no-provider"]` (keeping `aws-lc-sys` out of `Cargo.lock`), and refresh `Cargo.lock`.
- Delete `scripts/fetch-cargo-deps.sh` and remove all private `SOLARIS_AGENT_DEPLOY_KEY` / `SOLARIS_AGENT_TOKEN` secrets, `Fetch cargo dependencies` steps, `Scrub private solaris-agent cache` steps, and the OHOS `/opt/host-cargo-git` bind mount across `.github/workflows/{release,build-one,core-regression,local-coordination,windows-session-storage}.yml`.
- Update `scripts/validate-release.sh` (dropping `scripts/fetch-cargo-deps.sh` from `bash -n`) and `scripts/tests/test_release_regression_contract.py` (replacing the private cache-scrub check with a contract check that `solaris-agent` is sourced from public crates.io and no private fetch/secret plumbing remains).
- Update `openspec/specs/model-sampling/spec.md`, `openspec/specs/development-workflow/spec.md`, `docs/development.md` (including `[patch.crates-io]` local override command), `docs/architecture/README.md`, `docs/architecture/dependency-workarounds.md`, `crates/grow-runtime/README.md`, `crates/grow-runtime/src/lib.rs`, and `crates/grow-runtime/src/controller.rs`.
