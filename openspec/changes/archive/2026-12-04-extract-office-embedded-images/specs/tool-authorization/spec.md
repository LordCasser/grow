# Delta: tool-authorization

## ADDED Requirements

### Requirement: Rich document reads extract bounded embedded raster images with sniffed MIME types
When `read_file` (or `hashline_read`) reads a rich document format that can embed images (`Docx`, `Pptx`, `Odt`, `Odp`, `Epub`, `Doc`, `Ppt`, `Rtf`), it SHALL extract eligible embedded raster images into `FileContent.extracted_images` under bounded size, dimension, deduplication, attempt, and initial-slice rules, and image pass-through compression SHALL always emit the magic-byte-sniffed MIME type rather than trusting container or extension metadata.

#### Scenario: Mismatched image extension or container MIME uses sniffed MIME on pass-through
- **WHEN** `compress_image_for_conversation` receives structurally complete JPEG bytes within byte and pixel budgets paired with an `original_mime` of `image/png`
- **THEN** it returns `mime_type == "image/jpeg"` matching the sniffed image bytes rather than `image/png`.

#### Scenario: Office document read extracts large deduplicated embedded raster images on initial slice
- **WHEN** `read_file` reads a DOCX/PPTX/ODT/ODP/EPUB/DOC/PPT/RTF file with `offset` omitted, `0`, or `1` and `limit` omitted or non-zero, and its Markdown slice fits within `MAX_NUM_TOKENS`
- **THEN** embedded raster images with at least `16_384` pixels and at most `MAX_DECODE_PIXELS` are deduplicated by content hash, compressed for multimodal delivery within bounded attempt/time limits, capped at 20 images, and returned in `FileContent.extracted_images` alongside a concise extraction notice in the text output, while tiny icons (`< 16_384` pixels), non-raster blobs, and individually corrupt assets are skipped without failing the read.

#### Scenario: Non-initial, tail, zero-limit, and oversized reads skip embedded image extraction
- **WHEN** `read_file` reads an Office/EPUB document with `offset > 1`, a negative tail `offset < 0`, `limit == 0`, or when the requested slice exceeds `MAX_NUM_TOKENS` (`FileTooLarge`)
- **THEN** embedded images are not re-extracted or attached, avoiding duplicate visual payloads across pagination and wasted decode work on tail, zero-line, or rejected oversized reads.

#### Scenario: Image-only rich document returns extracted images instead of an empty-file result
- **WHEN** `read_file` reads a rich document with no Markdown text body but one or more eligible embedded raster images with `offset` omitted, `0`, or `1` and `limit` omitted or non-zero
- **THEN** it returns `FileContent` containing the extracted images and a concise notice rather than an empty-content placeholder.

#### Scenario: Hashline read preserves extracted embedded images for converted rich documents
- **WHEN** `hashline_read` reads a rich document (text-plus-images or image-only) on an initial slice
- **THEN** it bypasses source-line hash anchor rewriting and returns `FileContent` with `extracted_images` preserved intact.
