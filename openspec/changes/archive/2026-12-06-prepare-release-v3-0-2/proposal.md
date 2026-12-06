# Proposal: prepare-release-v3-0-2

## Why

Prepare the Grow `v3.0.2` minimal patch release containing the archived `2026-12-06-fix-command-hazard-always-approve-and-scoping` permission-authorization and approval-surface hardening fix. Because this change touches only release version metadata and release notes, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Bump `[workspace.package].version` in `Cargo.toml` from `3.0.1` to `3.0.2` and synchronize `Cargo.lock`.
- Add `changelogs/3.0.2.md` adhering to `scripts/validate-release.sh` contracts (no relative Markdown links).
- Tag annotated `v3.0.2` on `HEAD`, run `bash scripts/validate-release.sh v3.0.2`, push `main` + `v3.0.2`, and dispatch `.github/workflows/release.yml`.
