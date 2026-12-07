# Design: prepare-release-v3-0-4

- Follow the official Grow release contract verified by `scripts/validate-release.sh` and `.github/workflows/release.yml`:
  - `Cargo.toml` workspace version `3.0.4` synchronized in `Cargo.lock` (`cargo metadata --locked --no-deps --offline`).
  - `changelogs/3.0.4.md` with absolute links only.
  - Clean committed tree on `main` with annotated tag `v3.0.4` pointing to `HEAD`.
  - Release execution delegated exclusively to `.github/workflows/release.yml` dispatched from `main`.
