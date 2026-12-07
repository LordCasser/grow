# Proposal: prepare-release-v3-0-4

## Why

Prepare the Grow `v3.0.4` patch release containing the archived `2026-12-07-unify-headless-resume-resolution` fix: unifying Headless (`grow -p`) session startup onto canonical `session_startup`, closing cross-worktree title and bare `--resume` hijacking, removing dead v2 worktree remote-restore deferral, and normalizing relative `--cwd` paths. Because this change touches only release version metadata and release notes, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Bump `[workspace.package].version` in `Cargo.toml` from `3.0.3` to `3.0.4` and synchronize `Cargo.lock`.
- Add `changelogs/3.0.4.md` adhering to `scripts/validate-release.sh` contracts (no relative Markdown links).
- Tag annotated `v3.0.4` on `HEAD`, run `bash scripts/validate-release.sh v3.0.4`, push `main` + `v3.0.4`, and dispatch `.github/workflows/release.yml`.
