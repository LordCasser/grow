# Design: optimize-release-build-and-link

## Profile Ablation Evidence (`aarch64-apple-darwin`, post-`aws-lc-sys` removal)

| Profile (`incremental=false`, `cgu=1`, `strip="symbols"`) | Build Time | Stripped Raw | `.tar.gz` (`gzip -6`) |
|---|---:|---:|---:|
| `opt-level = 3`, `lto = "thin"` | 383s | `51.87 MiB` | `24.06 MiB` |
| `opt-level = "s"`, `lto = "thin"` | 285s | `44.19 MiB` | `18.24 MiB` |
| `opt-level = "s"`, `lto = "fat"` | 358s | `33.53 MiB` | `16.39 MiB` |

`opt-level = "s"` + `lto = "fat"` reduces stripped binary size by `10.66 MiB` vs `opt=s, lto=thin` (well above the 2 MiB threshold) and builds 25s faster than the previous `opt=3, lto=thin` configuration.

## Unwind Tables, Frame Pointers, and Linker Safety

- `crates/codegen/crash-handler/src/handler.rs` captures crash backtraces by walking frame pointers (`Rbp` on Linux/macOS/Windows `x86_64`, `x29` on Linux/OHOS/macOS `aarch64`), not DWARF `.eh_frame` unwind tables.
- Therefore removing `-C force-unwind-tables=yes` (while never passing `-C force-unwind-tables=no` on Windows so Windows SEH `.pdata` stays intact) and setting `-C force-frame-pointers=yes` on the walked targets preserves signal/exception backtraces while cutting unwind table bloat.
- Removing macOS `-undefined dynamic_lookup` and `-ObjC` requires verifying that macOS Objective-C crates (`arboard`/`objc2`, `dark-light`, `notify`, `rustls-platform-verifier`) compile, ad-hoc codesign cleanly, and pass runtime tests without missing selectors.
- Removing `RUSTFLAGS: "-D warnings"` from `build-one.yml` stops Cargo from ignoring `[target.x86_64-pc-windows-msvc]` / `[target.aarch64-pc-windows-msvc]` `rustflags = ["-C", "target-feature=+crt-static", ...]`, and a stdlib-only Python PE32+ import-table check in the Windows smoke step enforces zero `VCRUNTIME140*`/`MSVCP140*` imports going forward.
