# Tasks: optimize-release-build-and-link

- [x] 1. Run `opt-level` × `lto` ablation benchmark and record measured size/time numbers.
- [x] 2. Update `Cargo.toml` (`[profile.release-dist]` and `anyhow` without legacy `backtrace` feature).
- [x] 3. Update `.cargo/config.toml` per-target `rustflags` (drop `force-unwind-tables=yes` and dead macOS PyO3 flags; add `force-frame-pointers=yes` on `crash-handler`-walked targets; keep Windows `+crt-static` and Linux/OHOS RELRO/NX).
- [x] 4. Remove Windows `RUSTFLAGS: "-D warnings"` override from `.github/workflows/build-one.yml` and add PE32+ static-CRT verification to Windows smoke test.
- [x] 5. Verify `release-dist` build, `codesign --force --sign -` + `codesign --verify --strict`, macOS/workspace tests, `crash-handler` tests, `scripts/tests`, independent code review, `openspec validate --all --strict --no-interactive`, write `verification.md`, and archive.
