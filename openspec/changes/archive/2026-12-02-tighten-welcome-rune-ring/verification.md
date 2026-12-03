# Verification: tighten-welcome-rune-ring

## Asset Verification
- `crates/codegen/pager/assets/logo/grow-big.txt`: 80 columns × 35 rows, pure Unicode Braille (`U+2800..U+28FF`), 32 tightly-spaced Elder Futhark runes (`5.5×3.9` dots) inside a 9.9-dot double ring, central World Tree `108` dots, mutually exclusive trunk motif `⠉⠹⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⡿⠁`.
- `crates/codegen/pager/assets/logo/grow-small.txt`: 50 columns × 22 rows, pure Unicode Braille (`U+2800..U+28FF`), 18 tightly-spaced Elder Futhark runes (`4.4×3.3` dots) inside an 8.8-dot double ring, central World Tree `61` dots, mutually exclusive trunk motif `⣀⣀⣴⣿⣿⣿⣿⣿⣿⣦⣄⣀`.
- Visually verified rasterized terminal previews (`final_big_32.png` and `final_small_18.png`): crisp 1-dot stems via integer center snapping, zero rune blobbing, clean ring separation.

## Automated Checks
- `cargo test --offline -p pager --lib -- views::welcome:: empty_state_logo_tests`: **62 passed, 0 failed** (includes `logo_assets_are_grow_braille_emblems`, `hero_gate_constants_calibrated_to_assets`, `empty_scrollback_renders_centered_big_logo`, `medium_area_renders_small_logo_only`).
- `cargo test --offline -p pager --test pty_e2e_smoke --no-run`: **compiled cleanly** (verifying updated `tests/pty_e2e/common.rs` motifs).
- `cargo build --offline --bin grow`: **succeeded**.
