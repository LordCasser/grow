# Change: Align Welcome Logo Cardinal Runes (N/S/E/W) to Exact Integer Symmetry

## Why
The previous Braille emblem (`grow-big.txt` 80×35 and `grow-small.txt` 50×22) centered its concentric rings on half-integer coordinates (`79.5, 69.5` and `49.5, 43.5`) while snapping rune centers to integer coordinates (`80, 70` and `50, 44`), shifting North/South runes 0.5 dot right and West/East runes 0.5 dot down, clipping South Othala's inner legs, crowding all four cardinal runes within 1 dot of the rings, and leaving East/West empty on `grow-small.txt` (18 runes).

## What Changes
- Regenerate `crates/codegen/pager/assets/logo/grow-big.txt` (80×35, pure `U+2800..U+28FF`) with exact integer center `(80, 70)`, ring radii `r = 57..69` (`r_mid = 63`), symmetric 32-rune spacing (`min radial gap = 2.52` dots), and razor-sharp 1-dot mirror-symmetric 7×5 cardinal runes (Tiwaz N, Algiz E/W, Othala S) with 2 clear dots on both inside and outside.
- Regenerate `crates/codegen/pager/assets/logo/grow-small.txt` (50×22, pure `U+2800..U+28FF`) with exact integer center `(50, 44)`, ring radii `r = 33..43` (`r_mid = 38`), 20 runes (divisible by 4 for exact 4-way cardinal symmetry, `min radial gap = 2.44` dots), and crisp 5×5 cardinal runes.
- Update mutually exclusive trunk motif fingerprints in `logo.rs`, `agent_view/render.rs`, and `tests/pty_e2e/common.rs`.

## Impact
Pure visual Braille asset polish with zero behavior, layout-dimension (still 80×35 and 50×22), or contract changes; `skip_specs: true` is set and `openspec/specs/` is untouched.
