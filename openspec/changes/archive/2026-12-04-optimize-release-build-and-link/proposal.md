# Change: optimize-release-build-and-link

## Why

Empirical profiling of the stripped `release-dist` `grow` binary (`60.59 MiB` raw / `27.14 MiB` gz before Change 2) revealed three build-configuration sources of bloat and one Windows CI linker hazard:
1. `[profile.release-dist]` inherited `incremental = true` from `[profile.release]`, stayed at `opt-level = 3` + `lto = "thin"`, and left `strip = false`. Ablation on `aarch64-apple-darwin` measured `opt=3, lto=thin` (`51.87 MiB`, 383s), `opt=s, lto=thin` (`44.19 MiB`, 285s), and `opt=s, lto=fat` (`33.53 MiB`, 358s — both smaller by `10.66 MiB` and faster than `opt=3, lto=thin`).
2. `.cargo/config.toml` forced `-C force-unwind-tables=yes` globally even though all release/dev profiles use `panic = "abort"` (emitting ~15–20 MiB of dead `.eh_frame`/`__unwind_info` and triggering macOS `ld: __eh_frame section too large` warnings) and retained unused macOS PyO3 flags (`-undefined dynamic_lookup`, `-ObjC`). Meanwhile `crash-handler` actually walks frame pointers (`Rbp`/`x29`) on Linux x64/arm64, OHOS arm64, macOS x64, and Windows x64.
3. `.github/workflows/build-one.yml` set `RUSTFLAGS: "-D warnings"` on the Windows release build, which silently overrode `.cargo/config.toml` `-C target-feature=+crt-static` and made `grow.exe` dynamically depend on `VCRUNTIME140.dll`.
4. Root `Cargo.toml` declared legacy empty feature `anyhow = { version = "1", features = ["backtrace"] }` with zero `.backtrace()` call sites.

This change modifies build/linker flags only without changing user-facing behavior or external contracts; `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Update `[profile.release-dist]` in `Cargo.toml`: `incremental = false`, `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`, `debug = 0`, `split-debuginfo = "off"`.
- Drop unused `backtrace` feature from `anyhow` in root `Cargo.toml`.
- Update `.cargo/config.toml`: remove global `-C force-unwind-tables=yes` and dead macOS PyO3 `-undefined dynamic_lookup` / `-ObjC` flags; add `-C force-frame-pointers=yes` on the exact architectures walked by `crates/codegen/crash-handler/src/handler.rs` (`x86_64-apple-darwin`, Linux `x86_64`/`aarch64` glibc & musl, `aarch64-unknown-linux-ohos`, `x86_64-pc-windows-msvc`); keep `aarch64-apple-darwin` (ABI default), `riscv64gc-unknown-linux-gnu`, and `aarch64-pc-windows-msvc` clean; preserve Linux/OHOS RELRO/NX hardening and Windows `+crt-static`.
- Remove `RUSTFLAGS: "-D warnings"` from `.github/workflows/build-one.yml`'s Windows build step and add a PE import check in the Windows smoke test verifying `grow.exe` does not dynamically import `VCRUNTIME140*.dll`/`MSVCP140*.dll`.

## Impact

- Affected specs: None (`skip_specs: true`).
- Affected code: `Cargo.toml`, `.cargo/config.toml`, `.github/workflows/build-one.yml`.
