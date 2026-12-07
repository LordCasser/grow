# Proposal: prepare-release-v3-0-3

## Why

Prepare the Grow `v3.0.3` patch release containing the archived `2026-12-07-upgrade-solaris-v1-1-0` SDK upgrade (`solaris-agent v1.1.0`), sanitized upstream error diagnostic pass-through, notification hardening, and `invalid_request` context-overflow recovery parity. Because this change touches only release version metadata and release notes, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Bump `[workspace.package].version` in `Cargo.toml` from `3.0.2` to `3.0.3` and synchronize `Cargo.lock`.
- Add `changelogs/3.0.3.md` adhering to `scripts/validate-release.sh` contracts (no relative Markdown links).
- Tag annotated `v3.0.3` on `HEAD`, run `bash scripts/validate-release.sh v3.0.3`, push `main` + `v3.0.3`, and dispatch `.github/workflows/release.yml`.
