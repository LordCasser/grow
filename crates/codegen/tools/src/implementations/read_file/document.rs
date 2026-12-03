//! Document detection and bounded conversion through anydoc.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use image::ImageReader;
use sha2::{Digest as _, Sha256};

use crate::util::base64_images::ExtractedImage;

use super::image::{MAX_DECODE_PIXELS, compress_image_for_conversation};

pub const MAX_DOCUMENT_BYTES: usize = 50 * 1024 * 1024;
pub const DOCUMENT_PROCESS_TIMEOUT: Duration = Duration::from_secs(60);
/// Minimum pixel area (128×128) for embedded Office/EPUB raster images; skips
/// bullets, decorative spacers, and tiny icons before compression/upscaling.
pub const MIN_DOCUMENT_IMAGE_PIXELS: u64 = 16_384;
/// Maximum embedded raster images extracted per document read (matches PDF cap).
pub const MAX_EXTRACTED_DOCUMENT_IMAGES: usize = 20;
/// Upper bound on compression attempts per read so crafted documents with many
/// corrupt raster blobs cannot pin a blocking worker thread past timeout.
const MAX_EXTRACTION_ATTEMPTS: usize = 64;

pub fn supports_embedded_images(format: anydoc::Format) -> bool {
    matches!(
        format,
        anydoc::Format::Docx
            | anydoc::Format::Pptx
            | anydoc::Format::Odt
            | anydoc::Format::Odp
            | anydoc::Format::Epub
            | anydoc::Format::Doc
            | anydoc::Format::Ppt
            | anydoc::Format::Rtf
    )
}

pub fn detect_format(bytes: &[u8], path: &Path) -> Option<anydoc::Format> {
    anydoc::Format::from_bytes(bytes).or_else(|| anydoc::Format::from_path(path))
}

pub fn format_label(format: anydoc::Format) -> &'static str {
    match format {
        anydoc::Format::Doc | anydoc::Format::Docx => "Word document",
        anydoc::Format::Odt => "OpenDocument text",
        anydoc::Format::Pdf => "PDF",
        anydoc::Format::Ppt | anydoc::Format::Pptx => "PowerPoint document",
        anydoc::Format::Rtf => "RTF document",
        anydoc::Format::Epub => "EPUB document",
        anydoc::Format::Excel => "Excel workbook",
        anydoc::Format::Ods => "OpenDocument spreadsheet",
        anydoc::Format::Odp => "OpenDocument presentation",
        anydoc::Format::Csv => "CSV document",
    }
}

pub async fn run_bounded_document_task<B, T, F>(
    file_bytes: B,
    path: &Path,
    format_label: &str,
    task: F,
) -> Result<T, String>
where
    B: AsRef<[u8]> + Send + 'static,
    T: Send + 'static,
    F: FnOnce(B) -> Result<T, String> + Send + 'static,
{
    let size_bytes = file_bytes.as_ref().len();
    if size_bytes > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "{format_label} file is {:.1} MB, exceeds the {:.0} MB limit.",
            size_bytes as f64 / 1_048_576.0,
            MAX_DOCUMENT_BYTES as f64 / 1_048_576.0,
        ));
    }

    tracing::info!(
        size_bytes,
        format_label,
        "processing document"
    );

    let result = tokio::time::timeout(
        DOCUMENT_PROCESS_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(file_bytes)))
        }),
    )
    .await;

    match result {
        Ok(Ok(Ok(result))) => result,
        Err(_) => Err(format!(
            "{format_label} processing timed out after {}s: {}",
            DOCUMENT_PROCESS_TIMEOUT.as_secs(),
            path.display()
        )),
        Ok(Ok(Err(_))) => Err(format!(
            "{format_label} processing failed (internal error): {}",
            path.display()
        )),
        Ok(Err(error)) => Err(format!("{format_label} processing failed: {error}")),
    }
}

pub async fn convert_to_markdown<B>(
    file_bytes: B,
    path: &Path,
    format: anydoc::Format,
) -> Result<String, String>
where
    B: AsRef<[u8]> + Send + 'static,
{
    let label = format_label(format);
    run_bounded_document_task(
        file_bytes,
        path,
        label,
        move |bytes| match anydoc::to_markdown_bytes(bytes.as_ref(), format) {
            Ok(markdown) => Ok(markdown),
            Err(error) => Err(format!(
                "Failed to convert {label} with anydoc ({}): {error}",
                error.code()
            )),
        },
    )
    .await
}

/// Extract eligible embedded raster images from a rich document via `anydoc::to_document`.
///
/// Filters out non-raster assets, tiny icons (`< 16_384` pixels), and pixel-bomb headers
/// (`> MAX_DECODE_PIXELS`) *before* `compress_image_for_conversation` so small GIF/ICO/PNG
/// icons are never upscaled, deduplicates by SHA-256 content hash, bounds compression
/// attempts and wall-clock time, and caps output at [`MAX_EXTRACTED_DOCUMENT_IMAGES`].
pub async fn extract_embedded_images<B>(
    file_bytes: B,
    path: &Path,
    format: anydoc::Format,
) -> Result<Vec<ExtractedImage>, String>
where
    B: AsRef<[u8]> + Send + 'static,
{
    if !supports_embedded_images(format) {
        return Ok(Vec::new());
    }
    let label = format_label(format);
    let deadline = Instant::now() + DOCUMENT_PROCESS_TIMEOUT;
    run_bounded_document_task(file_bytes, path, label, move |bytes| {
        extract_embedded_images_inner(bytes.as_ref(), format, deadline)
    })
    .await
}

fn extract_embedded_images_inner(
    bytes: &[u8],
    format: anydoc::Format,
    deadline: Instant,
) -> Result<Vec<ExtractedImage>, String> {
    let doc = match anydoc::to_document(bytes, format) {
        Ok(doc) => doc,
        Err(error) => {
            tracing::warn!(
                format = ?format,
                code = error.code(),
                %error,
                "skipping embedded image extraction after anydoc parse error"
            );
            return Ok(Vec::new());
        }
    };
    // Drop parsed AST blocks/notes immediately before image decoding/compression.
    let anydoc::model::Document { assets, .. } = doc;

    let mut seen_hashes: HashSet<[u8; 32]> = HashSet::new();
    let mut extracted = Vec::new();
    let mut attempts = 0usize;

    for asset in assets {
        if Instant::now() >= deadline {
            tracing::warn!("document embedded image extraction stopped at deadline");
            break;
        }
        if asset.bytes.is_empty() {
            continue;
        }
        // Pre-check format and dimensions BEFORE compression so non-raster blobs
        // (SVG/WMF/EMF/OLE), tiny icons (< 16_384 px), and declared pixel bombs
        // (> MAX_DECODE_PIXELS) are skipped without upscaling or wasting hash/decode work.
        let Ok(reader) = ImageReader::new(Cursor::new(&asset.bytes)).with_guessed_format() else {
            continue;
        };
        let Some(sniffed_format) = reader.format() else {
            continue;
        };
        let Ok((width, height)) = reader.into_dimensions() else {
            continue;
        };
        let area = u64::from(width) * u64::from(height);
        if !(MIN_DOCUMENT_IMAGE_PIXELS..=MAX_DECODE_PIXELS).contains(&area) {
            continue;
        }

        let digest: [u8; 32] = Sha256::digest(&asset.bytes).into();
        if !seen_hashes.insert(digest) {
            continue;
        }

        if attempts >= MAX_EXTRACTION_ATTEMPTS {
            tracing::warn!(
                limit = MAX_EXTRACTION_ATTEMPTS,
                "document embedded image extraction reached max compression attempts"
            );
            break;
        }
        attempts += 1;

        let sniffed_mime = sniffed_format.to_mime_type().to_string();
        match compress_image_for_conversation(asset.bytes, sniffed_mime) {
            Ok((encoded_bytes, mime_type)) => {
                extracted.push(ExtractedImage {
                    data: base64::engine::general_purpose::STANDARD.encode(encoded_bytes),
                    mime_type,
                });
                if extracted.len() == MAX_EXTRACTED_DOCUMENT_IMAGES {
                    tracing::warn!(
                        limit = MAX_EXTRACTED_DOCUMENT_IMAGES,
                        "document embedded image extraction reached per-read limit"
                    );
                    break;
                }
            }
            Err(error) => {
                tracing::warn!(
                    origin_part = %asset.origin_part,
                    %error,
                    "skipping embedded document image that cannot be prepared for vision"
                );
            }
        }
    }

    Ok(extracted)
}

#[cfg(test)]
pub(crate) fn make_test_docx(paragraphs: &[&str], images: &[(&str, &[u8])]) -> Vec<u8> {
    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let name_bytes = name.as_bytes();
            let crc = crc32fast::hash(data);
            let len = data.len() as u32;
            let local_offset = out.len() as u32;

            // Local file header (PK\x03\x04)
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // compression: stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            // Central directory header (PK\x01\x02)
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // stored
            central.extend_from_slice(&0u16.to_le_bytes()); // mod time
            central.extend_from_slice(&0u16.to_le_bytes()); // mod date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk start
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);

        // End of central directory (PK\x05\x06)
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk num
        out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="jpg" ContentType="image/jpeg"/>
  <Default Extension="gif" ContentType="image/gif"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let mut doc_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    let mut body = String::new();
    for para in paragraphs {
        body.push_str(&format!("<w:p><w:r><w:t>{para}</w:t></w:r></w:p>"));
    }
    let mut media_entries: Vec<(String, &[u8])> = Vec::new();
    for (idx, &(filename, data)) in images.iter().enumerate() {
        let rid = format!("rImg{}", idx + 1);
        doc_rels.push_str(&format!(
            r#"<Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{filename}"/>"#
        ));
        body.push_str(&format!(
            r#"<w:p><w:r><w:drawing><wp:inline><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="{rid}"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        ));
        media_entries.push((format!("word/media/{filename}"), data));
    }
    doc_rels.push_str("</Relationships>");

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
  <w:body>{body}</w:body>
</w:document>"#
    );

    let mut entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ];
    for (part, bytes) in &media_entries {
        entries.push((part.as_str(), bytes));
    }
    build_stored_zip(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_prefers_content_over_extension() {
        let path = Path::new("wrong.docx");
        assert_eq!(
            detect_format(br"{\rtf1\ansi hello}", path),
            Some(anydoc::Format::Rtf)
        );
    }

    #[test]
    fn csv_uses_extension_fallback() {
        assert_eq!(
            detect_format(b"name,value\na,1\n", Path::new("data.csv")),
            Some(anydoc::Format::Csv)
        );
    }

    #[tokio::test]
    async fn converts_rtf_to_markdown() {
        let result = convert_to_markdown(
            br"{\rtf1\ansi Hello \b world\b0}".to_vec(),
            Path::new("note.rtf"),
            anydoc::Format::Rtf,
        )
        .await
        .unwrap();
        assert!(result.contains("Hello"));
        assert!(result.contains("**world**"));
    }

    fn make_png(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb(color),
        ));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    fn make_jpeg(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb(color),
        ));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
        buf.into_inner()
    }

    fn make_gif(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb(color),
        ));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Gif).unwrap();
        buf.into_inner()
    }

    #[tokio::test]
    async fn docx_extracts_large_images_dedups_and_rejects_tiny_icons_corrupt_and_non_raster() {
        let tiny_png_icon = make_png(16, 16, [255, 0, 0]);
        let tiny_gif_icon = make_gif(16, 16, [0, 255, 0]);
        let diagram = make_png(200, 150, [10, 90, 180]);
        let mislabeled_jpeg = make_jpeg(180, 160, [200, 80, 30]);
        let svg_blob = b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='10' height='10'/></svg>";
        // Corrupt PNG: valid IHDR (200x150) + corrupted IDAT so `into_dimensions` succeeds
        // but decode fails — must skip gracefully without breaking extraction of valid images.
        let mut corrupt_png = make_png(200, 150, [99, 88, 77]);
        let idat_pos = corrupt_png.windows(4).position(|w| w == b"IDAT").unwrap();
        for b in corrupt_png.iter_mut().skip(idat_pos + 8) {
            *b ^= 0xA5;
        }
        corrupt_png.truncate(idat_pos + 24);

        let docx = make_test_docx(
            &["Architecture overview"],
            &[
                ("icon.png", &tiny_png_icon),
                ("icon.gif", &tiny_gif_icon),  // tiny GIF skipped before transcode/upscaling
                ("corrupt.png", &corrupt_png), // corrupt raster skipped gracefully
                ("diagram_a.png", &diagram),
                ("diagram_dup.png", &diagram), // duplicate bytes -> deduped
                ("photo_mislabeled.png", &mislabeled_jpeg), // JPEG bytes inside .png part
                ("vector.png", svg_blob),      // non-raster -> skipped
            ],
        );

        let images = extract_embedded_images(docx, Path::new("spec.docx"), anydoc::Format::Docx)
            .await
            .unwrap();
        assert_eq!(
            images.len(),
            2,
            "expected 2 images (16x16 PNG/GIF icons, corrupt PNG, duplicate, and SVG skipped)"
        );
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(
            images[1].mime_type, "image/jpeg",
            "sniffed MIME must override mismatched .png part extension"
        );
    }

    #[tokio::test]
    async fn docx_embedded_images_are_capped_at_max_per_read() {
        let mut distinct: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 0..(MAX_EXTRACTED_DOCUMENT_IMAGES + 5) {
            distinct.push((
                format!("img_{i}.png"),
                make_png(160, 160, [(i * 9) as u8, 50, (255 - i * 7) as u8]),
            ));
        }
        let refs: Vec<(&str, &[u8])> = distinct
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        let docx = make_test_docx(&["Many figures"], &refs);

        let images = extract_embedded_images(docx, Path::new("many.docx"), anydoc::Format::Docx)
            .await
            .unwrap();
        assert_eq!(images.len(), MAX_EXTRACTED_DOCUMENT_IMAGES);
    }

    #[tokio::test]
    async fn docx_without_images_returns_empty_vec() {
        let docx = make_test_docx(&["Plain text only"], &[]);
        let images = extract_embedded_images(docx, Path::new("plain.docx"), anydoc::Format::Docx)
            .await
            .unwrap();
        assert!(images.is_empty());
    }
}
