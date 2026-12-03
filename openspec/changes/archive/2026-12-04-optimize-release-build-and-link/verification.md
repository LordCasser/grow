# Verification: optimize-release-build-and-link

## Profile Ablation (`aarch64-apple-darwin`, stripped)
- Pre-slimming baseline: `60.59 MiB` raw / `27.14 MiB` gz.
- `opt-level = 3, lto = "thin", incremental = false, cgu = 1, strip = "symbols"`: `54,390,800 B` (`51.87 MiB`), `24.06 MiB` gz, `383s`.
- `opt-level = "s", lto = "thin", incremental = false, cgu = 1, strip = "symbols"`: `46,333,232 B` (`44.19 MiB`), `18.24 MiB` gz, `285s`.
- `opt-level = "s", lto = "fat", incremental = false, cgu = 1, strip = "symbols"`: `35,161,184 B` (`33.53 MiB`), `16.39 MiB` gz, `358s`.

## Final Build & Runtime Verification
- `cargo build --profile release-dist --features release-dist -p cli --bin grow`: passed (`35,177,728 B`; after `strip` + `codesign --force --sign -`: `34,973,456 B` = `33.35 MiB`, `-45.0%` vs baseline).
- `codesign --verify --strict --verbose=2`: `valid on disk`, `satisfies its Designated Requirement`.
- Binary smoke test (`--version`): `grow 3.0.0 (616d4f367)`.
- `cargo test --locked -p crash-handler --lib`: 31 passed, 0 failed.
- `cargo test --locked -p pager-render --lib`: 1031 passed, 0 failed (1 ignored).
- `cargo test --locked -p diagnostics --lib`: 55 passed, 0 failed.
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests`: 35 passed, 1 skipped, 0 failed.
- Ruby YAML check on `.github/workflows/build-one.yml`: passed.
- Independent code review (`software-architect`): LGTM — verified all 10 target specs (`uwtable`/`.pdata` intact on Windows MSVC, frame pointers match `crash-handler/src/handler.rs`, macOS ObjC crates safe without `-ObjC`/`-undefined dynamic_lookup`, PE32+ checker verified on 8 synthetic images); minor polish items applied (PowerShell here-string pipe, `rsz > 0`, explicit `imp_rva != 0`, 5-DWORD zero sentinel).
- `openspec validate --all --strict --no-interactive`: passed.
