## MODIFIED Requirements

### Requirement: Release notes live at a crate-independent repository path
Official release publication (`.github/workflows/release.yml`) and local release preflight (`scripts/validate-release.sh`) SHALL both resolve versioned release notes from `changelogs/${version}.md`, and automated workflow contract tests (`scripts/tests/test_release_regression_contract.py`) SHALL fail closed if workflow files or release validation scripts drift to removed crate paths, invalid Cargo/cross/`run_exact_cargo_test.py` package targets (including `--lib` on bin-only packages), broken Windows trigger paths, invalid YAML (fail-closed on POSIX), missing smoke scripts, private `solaris-agent` git/secret fetch plumbing, or `aws-lc-sys`/`aws-lc-rs` regressions in `Cargo.lock`.

#### Scenario: Release notes path and workflow targets stay synchronized
- **WHEN** `python3 -m unittest discover -s scripts/tests` runs locally or in CI
- **THEN** contract tests verify that `.github/workflows/release.yml` and `scripts/validate-release.sh` agree on `changelogs/${version}.md`, every Cargo/cross/`run_exact_cargo_test.py` package target in `.github/workflows/*.yml` exists in `cargo metadata` (with a matching `lib` target whenever `--lib` is used), every Windows trigger path pattern matches repository files, all workflow YAML files parse cleanly, `solaris-agent` resolves from public crates.io with zero `aws-lc-sys`/`aws-lc-rs` packages and zero stale private deploy-key/fetch-script workflow references, and zero references to deleted v2 crates or removed ACP scripts remain.
