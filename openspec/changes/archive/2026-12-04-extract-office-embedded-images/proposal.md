# Change: extract-office-embedded-images

## Why

`anydoc 0.2.5` exposes embedded binary assets (`Document::assets`) for rich Office/OpenDocument/EPUB/RTF formats (`Docx`, `Pptx`, `Odt`, `Odp`, `Epub`, `Doc`, `Ppt`, `Rtf`), yet `read_file` currently calls only `anydoc::to_markdown_bytes` and silently discards embedded diagrams, screenshots, and figures. Meanwhile, `read_file/image.rs`'s pass-through fast path returns the caller-supplied `original_mime` instead of the magic-byte sniffed MIME type, which would mislabel embedded assets whose container metadata disagrees with their actual image bytes.

## What Changes

- Fix `crates/codegen/tools/src/implementations/read_file/image.rs` pass-through fast path to return the sniffed `format.to_mime_type()` rather than trusting caller-supplied `original_mime`.
- Add `supports_embedded_images` and `extract_embedded_images` in `crates/codegen/tools/src/implementations/read_file/document.rs` using `anydoc::to_document` inside `run_bounded_document_task` (sharing `Arc<[u8]>` zero-copy without cloning up to 50 MB buffers) for the 8 asset-producing formats (`Docx`, `Pptx`, `Odt`, `Odp`, `Epub`, `Doc`, `Ppt`, `Rtf`), with pre-compression pixel-dimension filtering (`16_384..=MAX_DECODE_PIXELS` so tiny icons/spacers and pixel-bomb headers are skipped before upscaling/hashing), SHA-256 content-hash deduplication, bounded compression attempts (`MAX_EXTRACTION_ATTEMPTS = 64`) and deadline, per-read cap (`MAX_EXTRACTED_DOCUMENT_IMAGES = 20`), and resilient per-asset error skipping.
- Wire embedded document image extraction into `crates/codegen/tools/src/implementations/grow_build/read_file/mod.rs` gated on initial slices (`offset` omitted, `0`, or `1` with `limit != Some(0)`, skipping `offset > 1`, negative tail `offset < 0`, and `limit == Some(0)`) and executed only after the `MAX_NUM_TOKENS` check succeeds (also handling image-only documents whose Markdown body is empty), while preserving `hashline_read` passthrough and Solaris non-vision model graceful degradation.
- Update `read_file`, concise `read_file`, and `hashline_read` descriptions to mention embedded image extraction for Office/OpenDocument/EPUB/RTF documents alongside PDFs.
- Add unit tests covering pass-through MIME sniffing (`.png` containing JPEG bytes), small-icon rejection (`16×16` PNG & GIF), corrupt-asset resilience, DOCX image extraction + dedup + cap, initial offsets (`None`/`0`/`1`), skipped slices (`offset > 1`, `offset < 0`, `limit == 0`), `FileTooLarge` skipping, image-only DOCX (streaming & `hashline_read`), and clean no-image DOCX.

## Impact

- Affected specs: `tool-authorization` (ADDED requirement for embedded document image extraction and sniffed image pass-through MIME).
- Affected code: `crates/codegen/tools/Cargo.toml`, `crates/codegen/tools/src/implementations/read_file/{image.rs,document.rs}`, `crates/codegen/tools/src/implementations/grow_build/read_file/mod.rs`, `crates/codegen/tools/src/implementations/grow_build_concise/read_file.rs`, `crates/codegen/tools/src/implementations/grow_build_hashline/read_file.rs`.
