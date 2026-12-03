# Design: extract-office-embedded-images

## Guardrails

1. **Sniffed MIME on pass-through (`read_file/image.rs`)**:
   - When `compress_image_for_conversation` takes the pass-through branch for structurally complete JPEG/PNG/WebP bytes within byte and dimension budgets, return `format.to_mime_type().to_string()` from `image::guess_format(&raw_bytes)` rather than echoing `original_mime`.
2. **Pre-compression dimension filter & bounded work (`read_file/document.rs`)**:
   - Inspect each `Asset::bytes` with `ImageReader::new(Cursor::new(&bytes)).with_guessed_format()` + `into_dimensions()` **before** hashing or calling `compress_image_for_conversation`.
   - Skip non-raster assets (SVG, WMF, EMF, OLE blobs, unknown formats), tiny decorative assets (`< 16_384` px), and declared pixel bombs (`> MAX_DECODE_PIXELS`), preventing tiny icons (e.g. `16×16` GIF/ICO/PNG) from being upscaled to `128×128` during transcoding/re-encoding.
   - Destructure `Document { assets, .. }` before iterating to drop AST blocks/notes early, cap total compression attempts (`MAX_EXTRACTION_ATTEMPTS = 64`), and check an `Instant` deadline (`DOCUMENT_PROCESS_TIMEOUT`) inside the loop.
   - Share `Arc<[u8]>` zero-copy across `convert_to_markdown` and `extract_embedded_images` (gated on `len <= MAX_DOCUMENT_BYTES`), avoiding duplicating up to 50 MB buffers.
3. **Deduplication, cap, and ordering**:
   - Deduplicate surviving assets by `Sha256::digest(&asset.bytes)` in document order so repeated slide backgrounds or logos are emitted once.
   - Stop after `MAX_EXTRACTED_DOCUMENT_IMAGES = 20` images per read.
   - Skip individual corrupt/un-decodable assets with `tracing::warn!` without failing Markdown conversion.
4. **Initial-slice & token-budget gating (`grow_build/read_file/mod.rs`)**:
   - Only trigger `extract_embedded_images` for the 8 asset-producing formats (`Docx | Pptx | Odt | Odp | Epub | Doc | Ppt | Rtf`), on initial slices (`input.offset.is_none_or(|o| o == 0 || o == 1) && input.limit != Some(0)` — skipping `offset > 1`, negative tail `offset < 0`, and zero-line `limit == Some(0)`), and **after** `token_count <= MAX_NUM_TOKENS` passes.
   - For image-only documents (empty Markdown body on an initial slice), extract embedded images and emit a concise note so the file is not misrepresented as empty.
   - `hashline_read` returns `ReadFileOutput::FileContent(fc)` untouched for any `detect_format(...) == Some(_)` document, preserving `fc.extracted_images` for both text-plus-images and image-only documents.
   - Non-vision models gracefully degrade multimodal `ContentPart::image` parts inside Solaris (`model_supports_image`), while text Markdown remains intact.
