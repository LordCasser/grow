# Proposal: prepare-release-v3-0-1

## Why

Prepare the Grow `v3.0.1` patch release containing the archived Skill relative-path fix, LLM exponential-backoff retry & chronological compaction display hardening, Goal/session naming & `/resume` unification, and `solaris-agent v1.0.0` GA pin upgrade. Because this change touches only release version metadata and release notes, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Bump `[workspace.package].version` in `Cargo.toml` from `3.0.0` to `3.0.1` and synchronize `Cargo.lock`.
- Add `changelogs/3.0.1.md` adhering to `scripts/validate-release.sh` contracts (no relative Markdown links).
- Tag annotated `v3.0.1` on `HEAD`, run `bash scripts/validate-release.sh v3.0.1`, push `main` + `v3.0.1`, and dispatch `.github/workflows/release.yml`.
