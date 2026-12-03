# Change: Refine Welcome World Tree Rune Ring to Smaller, Tighter Ancient Carved Style

## Why
The previous welcome emblem (`grow-big.txt` 80×35 and `grow-small.txt` 50×22) used 16 large, widely-spaced Elder Futhark runes inside a 15-dot ring band, making the outer ring feel loose and chunky rather than like an ancient engraved runestone seal.

## What Changes
- Regenerate `crates/codegen/pager/assets/logo/grow-big.txt` (80×35, pure `U+2800..U+28FF`) with a sleeker 9.9-dot double ring (`r = 58.6..68.5`), **32 smaller tightly-spaced angular Elder Futhark runes** (`5.5×3.9` dots, integer-snapped centers for crisp 1-dot stems, 4-way cardinal symmetry: Tiwaz N / Algiz E & W / Othala S), and a larger central half-decayed World Tree (`108` dots).
- Regenerate `crates/codegen/pager/assets/logo/grow-small.txt` (50×22, pure `U+2800..U+28FF`) with a tighter 8.8-dot double ring (`r = 33.7..42.5`), **18 smaller tightly-spaced crisp runes** (`4.4×3.3` dots, integer-snapped centers), and a larger central World Tree (`61` dots).
- Update the mutually exclusive trunk motif fingerprints in `logo.rs`, `agent_view/render.rs`, and `tests/pty_e2e/common.rs`.

## Impact
Pure visual Braille asset polish with zero behavior, layout-dimension (still 80×35 and 50×22), or contract changes; `skip_specs: true` is set and `openspec/specs/` is untouched.
