# Change: fix-solaris-tls-and-private-ci

## Why

1. **Duplicate TLS crypto provider regression (`aws-lc-sys` alongside `ring`)**: Grow explicitly standardized on `reqwest/rustls-no-provider` + `ring` (`docs/architecture/dependency-workarounds.md` §1) to keep the binary lean and preserve OpenHarmony (`aarch64-unknown-linux-ohos`) cross-compilation without CMake/NASM. Migrating to `solaris-agent` introduced `reqwest = { version = "0.13", features = ["json", "stream"] }` without `default-features = false`, silently re-introducing `aws-lc-rs`/`aws-lc-sys` (+1.82 MiB linked into `grow`) alongside `ring`.
2. **Private `solaris-agent` CI buildability**: Root `Cargo.toml` referenced `solaris-agent = { path = "../solaris-agent/rust" }`, which cannot resolve on GitHub Actions runners (including AlmaLinux, `cross`, and OpenHarmony Docker containers). Switching to a commit-pinned git dependency with least-privilege CI deploy-key fetching restores reproducible builds across all 10 release targets.
3. **Dead `tools/build.rs` `bundle_fd` code**: `tools/Cargo.toml` still carried `[build-dependencies]` (`reqwest/blocking`, `flate2`, `sha2`, `tar`) solely for an unreferenced `CARGO_FEATURE_PI` `bundle_fd()` branch, compiling an entire HTTP/TLS stack for the build-script host target.

This change preserves runtime behavior and external user-facing contracts (`update` explicitly retains `reqwest/system-proxy`, `solaris-agent` retains `http2`, and all existing CLI/TUI/TLS behavior stays unchanged); therefore `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- In `LordCasser/solaris-agent` (`rust/Cargo.toml`): switch `reqwest` to `default-features = false, features = ["json", "stream", "http2", "rustls-no-provider"]` and expose `default = ["default-tls"]` (`default-tls = ["reqwest/default-tls"]`) so standalone consumers remain zero-config while Grow can disable `default-tls`.
- In Grow root `Cargo.toml`: point `solaris-agent` to the pinned commit in `https://github.com/LordCasser/solaris-agent.git` with `default-features = false`.
- In `crates/codegen/update/Cargo.toml`: explicitly enable `reqwest` `system-proxy` feature so updater OS proxy behavior does not regress after dropping `solaris-agent`'s `reqwest/default`.
- In `crates/grow-runtime/src/lib.rs` and `crates/grow-runtime/tests/e2e_runtime.rs`: install the `ring` rustls `CryptoProvider` via `#[ctor::ctor]` so library and integration tests succeed without `aws-lc-rs`.
- In `crates/codegen/tools/{Cargo.toml,build.rs}`: remove dead `bundle_fd` (`CARGO_FEATURE_PI`) code and its unused `[build-dependencies]`.
- Add `scripts/fetch-cargo-deps.sh` using step-scoped `GIT_CONFIG_COUNT` + pinned GitHub SSH host key (supporting read-only `SOLARIS_AGENT_DEPLOY_KEY` with `http.<url>.extraHeader` `SOLARIS_AGENT_TOKEN` fallback, Windows Git Bash `cygpath` normalization and shell-quoted SSH paths, and `--scrub-cache` cleanup before `Swatinem/rust-cache` post-save so private `solaris-agent` artifacts are never cached onto public `main`) and wire it across `release.yml` (using `--offline` in `validate`), `build-one.yml` (including OHOS container read-only `git/db` copy), `core-regression.yml`, `local-coordination.yml`, and `windows-session-storage.yml`.
- Provision least-privilege read-only deploy key `grow-ci-readonly` on `LordCasser/solaris-agent` and store its private key in `LordCasser/grow` secret `SOLARIS_AGENT_DEPLOY_KEY`.
- Update `docs/architecture/dependency-workarounds.md` and `docs/development.md` for local `solaris-agent` co-development override instructions.

## Impact

- Affected specs: None (`skip_specs: true`, build/dependency/CI fix preserving behavior).
- Affected code: `Cargo.toml`, `Cargo.lock`, `crates/codegen/update/Cargo.toml`, `crates/grow-runtime/src/lib.rs`, `crates/grow-runtime/tests/e2e_runtime.rs`, `crates/codegen/tools/{Cargo.toml,build.rs}`, `scripts/fetch-cargo-deps.sh`, `.github/workflows/{release,build-one,core-regression,local-coordination,windows-session-storage}.yml`, `docs/architecture/dependency-workarounds.md`, `docs/development.md`.
