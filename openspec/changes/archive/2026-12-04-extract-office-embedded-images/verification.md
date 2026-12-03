# Verification: extract-office-embedded-images

## Automated Checks

- `cargo test --locked -p tools --lib -- read_file` → **164 passed, 0 failed**
  - `read_file::image::tests::compress_passthrough_returns_sniffed_mime_on_mismatch` → PASS (`.png` containing JPEG returns `"image/jpeg"`)
  - `read_file::document::tests::docx_extracts_large_images_dedups_and_rejects_tiny_icons_corrupt_and_non_raster` → PASS (`16×16` PNG/GIF rejected before upscaling, corrupt PNG skipped gracefully, duplicate deduped, mismatched `.png` containing JPEG sniffed as `image/jpeg`, SVG skipped)
  - `read_file::document::tests::docx_embedded_images_are_capped_at_max_per_read` → PASS (capped at 20 images)
  - `read_file::document::tests::docx_without_images_returns_empty_vec` → PASS
  - `grow_build::read_file::tests::read_file_docx_extracts_images_only_on_initial_slice_and_skips_oversized` → PASS (initial slices `None`/`0`/`1`, skipped slices `offset=2`/`offset=-5`/`limit=0`, `FileTooLarge` skip, image-only DOCX with streaming delta parity, image-only `limit=0`, plain no-image DOCX)
  - `grow_build_hashline::read_file::tests::hashline_read_preserves_docx_embedded_images` → PASS (text+image and image-only DOCX preserve `extracted_images`)
- `cargo test --locked -p tools --lib --quiet` → **2099 passed, 0 failed, 7 ignored**
- `cargo check --locked -p cli --bin grow` → **0 warnings, 0 errors**
- `openspec validate --all --strict --no-interactive` → **18 passed, 0 failed** (pre-archive)

## Independent Code Review

- Reviewed by `software-architect` subagent (`5c5366bd-f319-4b3f-97dd-aef7eb7ec1ea`).
- Initial review caught 1 Blocking (aligning OpenSpec contract with negative tail `offset < 0`), 3 Important (zero-copy `Arc<[u8]>` buffer sharing gated on `MAX_DOCUMENT_BYTES`, `MAX_EXTRACTION_ATTEMPTS = 64` + deadline + `MAX_DECODE_PIXELS` pre-check, `limit == Some(0)` consistency), and 5 Minor items.
- All items remediated and verified with final verdict **LGTM**.
