//! PDF text extraction and raster-image routing shared by read tools.

use std::collections::HashSet;
use std::io::{Cursor, Read};

use base64::Engine as _;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_inspector::{DetectionConfig, PdfOptions, ScanStrategy};
use weezl::{BitOrder, decode::Decoder as LzwDecoder};

use crate::util::base64_images::ExtractedImage;

use super::document::run_bounded_document_task;
use super::image::compress_image_for_conversation;

/// Maximum pages selected explicitly in one `read_file` call.
pub const PDF_MAX_PAGES_PER_READ: usize = 20;

const MAX_IMAGES_PER_PAGE: usize = 4;
const MAX_EXTRACTED_IMAGES: usize = 20;
const PDF_AUTO_IMAGE_PAGE_LIMIT: usize = 10;
const MIN_IMAGE_PIXELS: u64 = 16_384;
/// Matches [`super::image`]'s pre-decode pixel cap so oversized image streams are
/// rejected before decompressing.
const MAX_PDF_IMAGE_PIXELS: u64 = 178_956_970;
/// Hard ceiling on decompressed bytes for any single PDF image stream (64 MiB),
/// bounding zlib/LZW decompression bombs regardless of declared dimensions.
const MAX_PDF_IMAGE_DECODE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FORM_DEPTH: usize = 8;
const MAX_PARENT_DEPTH: usize = 64;
const MAX_DEREF_DEPTH: usize = 16;
const MAX_FILTER_CHAIN: usize = 8;

#[derive(Debug)]
pub struct PdfExtraction {
    pub markdown: String,
    pub page_count: usize,
    pub visual_pages: Vec<usize>,
    pub images: Vec<ExtractedImage>,
}

pub async fn extract_pdf(
    file_bytes: Vec<u8>,
    path: &std::path::Path,
    pages: Option<String>,
    images_only: bool,
) -> Result<PdfExtraction, String> {
    run_bounded_document_task(file_bytes, path, "PDF", move |bytes| {
        extract_pdf_inner(bytes, pages.as_deref(), images_only)
    })
    .await
}

/// Parse a page range specification into sorted, deduplicated 0-based indices.
pub fn parse_page_range(spec: &str, page_count: usize) -> Result<Vec<usize>, String> {
    let mut pages = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((start, end)) = part.split_once('-') {
            let start: usize = start
                .trim()
                .parse()
                .map_err(|_| format!("invalid page number: '{}'", start.trim()))?;
            let end = if end.trim().is_empty() {
                page_count
            } else {
                end.trim()
                    .parse()
                    .map_err(|_| format!("invalid page number: '{}'", end.trim()))?
            };
            if start < 1 || start > page_count {
                return Err(format!(
                    "page {start} out of range (document has {page_count} pages)"
                ));
            }
            if start > end {
                return Err(format!(
                    "invalid page range: {start}-{end} (start must be ≤ end)"
                ));
            }
            pages.extend((start..=end.min(page_count)).map(|page| page - 1));
        } else {
            let page: usize = part
                .parse()
                .map_err(|_| format!("invalid page number: '{part}'"))?;
            if page < 1 || page > page_count {
                return Err(format!(
                    "page {page} out of range (document has {page_count} pages)"
                ));
            }
            pages.push(page - 1);
        }
    }
    pages.sort_unstable();
    pages.dedup();
    if pages.len() > PDF_MAX_PAGES_PER_READ {
        return Err(format!(
            "requested {} pages, maximum is {PDF_MAX_PAGES_PER_READ} per call",
            pages.len()
        ));
    }
    if pages.is_empty() {
        return Err("no pages specified".to_string());
    }
    Ok(pages)
}

fn extract_pdf_inner(
    bytes: Vec<u8>,
    pages_spec: Option<&str>,
    images_only: bool,
) -> Result<PdfExtraction, String> {
    let detection = DetectionConfig {
        strategy: ScanStrategy::Full,
        ..DetectionConfig::default()
    };
    let initial = pdf_inspector::process_pdf_mem_with_options(
        &bytes,
        PdfOptions::detect_only().detection(detection),
    )
    .map_err(|error| format!("Failed to inspect PDF: {error}"))?;
    let page_count = initial.page_count as usize;
    if page_count == 0 {
        return Err("PDF has no pages".to_string());
    }
    if images_only && pages_spec.is_none() && page_count > PDF_AUTO_IMAGE_PAGE_LIMIT {
        return Err(format!(
            "PDF has {page_count} pages, which exceeds the {PDF_AUTO_IMAGE_PAGE_LIMIT}-page automatic image-extraction limit. Use `pages` to select up to {PDF_MAX_PAGES_PER_READ} pages."
        ));
    }
    let selected_pages = match pages_spec {
        Some(spec) => parse_page_range(spec, page_count)?,
        None => (0..page_count).collect(),
    };

    let mut visual_pages = if images_only {
        selected_pages.clone()
    } else {
        initial
            .pages_needing_ocr
            .iter()
            .filter_map(|page| usize::try_from(*page).ok()?.checked_sub(1))
            .filter(|page| selected_pages.binary_search(page).is_ok())
            .collect::<Vec<_>>()
    };
    let markdown = if images_only {
        String::new()
    } else {
        let selected = selected_pages
            .iter()
            .map(|page| *page as u32)
            .collect::<Vec<_>>();
        let extracted = pdf_inspector::extract_pages_markdown_mem(&bytes, Some(&selected))
            .map_err(|error| format!("Failed to extract PDF text: {error}"))?;
        visual_pages.extend(
            extracted
                .pages_needing_ocr
                .iter()
                .filter_map(|page| usize::try_from(*page).ok()?.checked_sub(1)),
        );
        extracted
            .pages
            .into_iter()
            .filter_map(|page| {
                let markdown = page.markdown.trim();
                (!markdown.is_empty()).then(|| markdown.to_owned())
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    visual_pages.sort_unstable();
    visual_pages.dedup();
    if pages_spec.is_none() && visual_pages.len() > PDF_AUTO_IMAGE_PAGE_LIMIT {
        return Err(format!(
            "PDF has {} pages requiring visual analysis, which exceeds the {PDF_AUTO_IMAGE_PAGE_LIMIT}-page automatic image-extraction limit. Use `pages` to select up to {PDF_MAX_PAGES_PER_READ} pages.",
            visual_pages.len()
        ));
    }

    let images = extract_page_images(&bytes, &visual_pages)?;
    Ok(PdfExtraction {
        markdown,
        page_count,
        visual_pages,
        images,
    })
}

/// Load a PDF with `lopdf` using an empty user password so owner-encrypted PDFs
/// decrypt their streams and unpack compressed object streams (`ObjStm`) in one pass,
/// while genuinely user-password-protected PDFs fail cleanly with `InvalidPassword`.
fn load_lopdf_document(bytes: &[u8]) -> Result<Document, String> {
    Document::load_mem_with_options(bytes, lopdf::LoadOptions::with_password(""))
        .map_err(|error| format!("Failed to open PDF images: {error}"))
}

fn extract_page_images(
    bytes: &[u8],
    page_indices: &[usize],
) -> Result<Vec<ExtractedImage>, String> {
    if page_indices.is_empty() {
        return Ok(Vec::new());
    }
    let doc = load_lopdf_document(bytes)?;
    let pages = doc.get_pages();
    let mut output = Vec::new();

    'pages: for &page_index in page_indices {
        let page_num = u32::try_from(page_index + 1)
            .map_err(|_| format!("Failed to read PDF page {}: index overflow", page_index + 1))?;
        let Some(&page_id) = pages.get(&page_num) else {
            return Err(format!(
                "Failed to read PDF page {}: page not found",
                page_index + 1
            ));
        };
        let Some(resources) = find_page_resources(&doc, page_id) else {
            tracing::warn!(
                page = page_index + 1,
                "PDF page requiring visual analysis has no image resources"
            );
            continue;
        };
        let mut candidates = Vec::new();
        let mut visited_forms = HashSet::new();
        let mut visited_images = HashSet::new();
        collect_image_candidates(
            &doc,
            resources,
            0,
            &mut visited_forms,
            &mut visited_images,
            &mut candidates,
        );
        candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.area));

        let mut page_extracted = 0usize;
        for candidate in candidates {
            if page_extracted == MAX_IMAGES_PER_PAGE {
                break;
            }
            let (img_bytes, mime_type) =
                match encode_image(&doc, candidate.stream, candidate.width, candidate.height) {
                    Ok(encoded) => encoded,
                    Err(error) => {
                        tracing::warn!(%error, "skipping unsupported PDF image");
                        continue;
                    }
                };
            match compress_image_for_conversation(img_bytes, mime_type) {
                Ok((encoded_bytes, mime_type)) => {
                    output.push(ExtractedImage {
                        data: base64::engine::general_purpose::STANDARD.encode(encoded_bytes),
                        mime_type,
                    });
                    page_extracted += 1;
                    if output.len() == MAX_EXTRACTED_IMAGES {
                        tracing::warn!(
                            limit = MAX_EXTRACTED_IMAGES,
                            "PDF image extraction reached the per-read image limit"
                        );
                        break 'pages;
                    }
                }
                Err(error) => tracing::warn!(
                    page = page_index + 1,
                    %error,
                    "skipping PDF image that cannot be prepared for vision"
                ),
            }
        }
    }
    Ok(output)
}

/// Resolve an indirect reference chain up to [`MAX_DEREF_DEPTH`] hops, returning
/// the final resolved `ObjectId` (if the input was indirect) alongside the object.
fn resolve_object_with_id<'a>(
    doc: &'a Document,
    mut obj: &'a Object,
) -> Option<(Option<ObjectId>, &'a Object)> {
    let mut last_id = None;
    for _ in 0..MAX_DEREF_DEPTH {
        match obj {
            Object::Reference(id) => {
                last_id = Some(*id);
                obj = doc.get_object(*id).ok()?;
            }
            other => return Some((last_id, other)),
        }
    }
    None
}

/// Resolve an indirect reference chain up to [`MAX_DEREF_DEPTH`] hops.
fn resolve_object<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Object> {
    resolve_object_with_id(doc, obj).map(|(_, resolved)| resolved)
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    resolve_object(doc, obj)?.as_dict().ok()
}

fn resolve_int(doc: &Document, obj: &Object) -> Option<i64> {
    resolve_object(doc, obj)?.as_i64().ok()
}

fn resolve_bool(doc: &Document, obj: &Object) -> Option<bool> {
    resolve_object(doc, obj)?.as_bool().ok()
}

fn resolve_name<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a [u8]> {
    resolve_object(doc, obj)?.as_name().ok()
}

/// Walk `/Parent` manually from a page node to find inline or indirect `/Resources`.
/// (`lopdf::Document::get_page_resources` skips inline inherited `/Resources`.)
fn find_page_resources(doc: &Document, page_id: ObjectId) -> Option<&Dictionary> {
    let mut current = page_id;
    let mut visited = HashSet::new();
    for _ in 0..MAX_PARENT_DEPTH {
        if !visited.insert(current) {
            return None;
        }
        let dict = doc.get_object(current).ok()?.as_dict().ok()?;
        if let Ok(res_obj) = dict.get(b"Resources")
            && let Some(res_dict) = resolve_dict(doc, res_obj)
        {
            return Some(res_dict);
        }
        match dict.get(b"Parent").ok() {
            Some(Object::Reference(parent_id)) => current = *parent_id,
            _ => return None,
        }
    }
    None
}

struct ImageCandidate<'a> {
    area: u64,
    width: u32,
    height: u32,
    stream: &'a Stream,
}

fn collect_image_candidates<'a>(
    doc: &'a Document,
    resources: &'a Dictionary,
    depth: usize,
    visited_forms: &mut HashSet<ObjectId>,
    visited_images: &mut HashSet<ObjectId>,
    output: &mut Vec<ImageCandidate<'a>>,
) {
    if depth >= MAX_FORM_DEPTH {
        return;
    }
    let Ok(xobj_entry) = resources.get(b"XObject") else {
        return;
    };
    let Some(xobjects) = resolve_dict(doc, xobj_entry) else {
        return;
    };
    for (_, value) in xobjects.iter() {
        let Some((resolved_id, Object::Stream(stream))) = resolve_object_with_id(doc, value) else {
            continue;
        };
        let Some(subtype) = stream
            .dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| resolve_name(doc, o))
        else {
            continue;
        };
        match subtype {
            b"Image" => {
                if let Some(id) = resolved_id
                    && !visited_images.insert(id)
                {
                    continue;
                }
                let is_mask = stream
                    .dict
                    .get(b"ImageMask")
                    .ok()
                    .and_then(|o| resolve_bool(doc, o))
                    .unwrap_or(false);
                if is_mask {
                    continue;
                }
                let Some(width) = stream
                    .dict
                    .get(b"Width")
                    .ok()
                    .and_then(|o| resolve_int(doc, o))
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|&v| v > 0)
                else {
                    continue;
                };
                let Some(height) = stream
                    .dict
                    .get(b"Height")
                    .ok()
                    .and_then(|o| resolve_int(doc, o))
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|&v| v > 0)
                else {
                    continue;
                };
                let area = u64::from(width) * u64::from(height);
                if area < MIN_IMAGE_PIXELS {
                    continue;
                }
                if area > MAX_PDF_IMAGE_PIXELS {
                    tracing::warn!(
                        width,
                        height,
                        "skipping PDF image exceeding pixel decode limit"
                    );
                    continue;
                }
                output.push(ImageCandidate {
                    area,
                    width,
                    height,
                    stream,
                });
            }
            b"Form" => {
                // Keep `visited_forms` monotonic for the whole page so DAGs of
                // Form XObjects traverse each form at most once (O(V + E), never exponential).
                if let Some(id) = resolved_id
                    && !visited_forms.insert(id)
                {
                    continue;
                }
                if let Ok(res_obj) = stream.dict.get(b"Resources")
                    && let Some(form_resources) = resolve_dict(doc, res_obj)
                {
                    collect_image_candidates(
                        doc,
                        form_resources,
                        depth + 1,
                        visited_forms,
                        visited_images,
                        output,
                    );
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PdfFilter {
    Flate,
    Dct,
    Lzw,
    Ascii85,
    AsciiHex,
    RunLength,
}

fn parse_filter_name(name: &[u8]) -> Result<PdfFilter, String> {
    match name {
        b"FlateDecode" | b"Fl" => Ok(PdfFilter::Flate),
        b"DCTDecode" | b"DCT" => Ok(PdfFilter::Dct),
        b"LZWDecode" | b"LZW" => Ok(PdfFilter::Lzw),
        b"ASCII85Decode" | b"A85" => Ok(PdfFilter::Ascii85),
        b"ASCIIHexDecode" | b"AHx" => Ok(PdfFilter::AsciiHex),
        b"RunLengthDecode" | b"RL" => Ok(PdfFilter::RunLength),
        other => Err(format!(
            "unsupported PDF image filter: {}",
            String::from_utf8_lossy(other)
        )),
    }
}

fn extract_filter_pipeline<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
) -> Result<Vec<(PdfFilter, Option<&'a Dictionary>)>, String> {
    let filters = match dict.get(b"Filter") {
        Err(_) => Vec::new(),
        Ok(raw_filter) => match resolve_object(doc, raw_filter) {
            None => return Err("unresolved PDF /Filter reference".to_string()),
            Some(Object::Null) => Vec::new(),
            Some(Object::Name(name)) => vec![parse_filter_name(name)?],
            Some(Object::Array(arr)) => {
                if arr.len() > MAX_FILTER_CHAIN {
                    return Err(format!(
                        "PDF /Filter chain length {} exceeds limit {MAX_FILTER_CHAIN}",
                        arr.len()
                    ));
                }
                let mut parsed = Vec::with_capacity(arr.len());
                for item in arr {
                    let name = resolve_name(doc, item)
                        .ok_or_else(|| "invalid entry in PDF /Filter array".to_string())?;
                    parsed.push(parse_filter_name(name)?);
                }
                parsed
            }
            Some(_) => return Err("invalid PDF /Filter value".to_string()),
        },
    };

    let parms: Vec<Option<&'a Dictionary>> = match dict.get(b"DecodeParms") {
        Err(_) => vec![None; filters.len()],
        Ok(raw_parms) => match resolve_object(doc, raw_parms) {
            None => return Err("unresolved PDF /DecodeParms reference".to_string()),
            Some(Object::Null) => vec![None; filters.len()],
            Some(Object::Dictionary(d)) => {
                let mut list = vec![None; filters.len()];
                if let Some(first) = list.first_mut() {
                    *first = Some(d);
                }
                list
            }
            Some(Object::Array(arr)) => {
                let mut list = Vec::with_capacity(filters.len());
                for idx in 0..filters.len() {
                    let entry = match arr.get(idx) {
                        None => None,
                        Some(item) => match resolve_object(doc, item) {
                            None => {
                                return Err("unresolved entry in PDF /DecodeParms array".to_string());
                            }
                            Some(Object::Null) => None,
                            Some(Object::Dictionary(d)) => Some(d),
                            Some(_) => {
                                return Err("invalid entry in PDF /DecodeParms array".to_string());
                            }
                        },
                    };
                    list.push(entry);
                }
                list
            }
            Some(_) => return Err("invalid PDF /DecodeParms value".to_string()),
        },
    };

    Ok(filters.into_iter().zip(parms).collect())
}

#[derive(Debug)]
enum BaseColorSpace {
    Gray,
    Rgb,
    Cmyk,
}

impl BaseColorSpace {
    fn components(&self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }
}

#[derive(Debug)]
enum PdfColorSpace {
    Base(BaseColorSpace),
    Indexed {
        base: BaseColorSpace,
        lookup: Vec<u8>,
    },
}

impl PdfColorSpace {
    fn sample_components(&self) -> usize {
        match self {
            Self::Base(base) => base.components(),
            Self::Indexed { .. } => 1,
        }
    }

    fn output_components(&self) -> usize {
        match self {
            Self::Base(BaseColorSpace::Gray)
            | Self::Indexed {
                base: BaseColorSpace::Gray,
                ..
            } => 1,
            Self::Base(BaseColorSpace::Rgb | BaseColorSpace::Cmyk)
            | Self::Indexed {
                base: BaseColorSpace::Rgb | BaseColorSpace::Cmyk,
                ..
            } => 3,
        }
    }
}

fn resolve_base_color_space(doc: &Document, obj: &Object) -> Result<BaseColorSpace, String> {
    let resolved = resolve_object(doc, obj)
        .ok_or_else(|| "unresolved PDF color space reference".to_string())?;
    match resolved {
        Object::Name(name) => match name.as_slice() {
            b"DeviceGray" | b"G" => Ok(BaseColorSpace::Gray),
            b"DeviceRGB" | b"RGB" => Ok(BaseColorSpace::Rgb),
            b"DeviceCMYK" | b"CMYK" => Ok(BaseColorSpace::Cmyk),
            other => Err(format!(
                "unsupported PDF image color space: {}",
                String::from_utf8_lossy(other)
            )),
        },
        Object::Array(arr) => {
            let Some(first) = arr.first().and_then(|o| resolve_name(doc, o)) else {
                return Err("invalid PDF color space array".to_string());
            };
            match first {
                b"DeviceGray" | b"G" | b"CalGray" => Ok(BaseColorSpace::Gray),
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Ok(BaseColorSpace::Rgb),
                b"DeviceCMYK" | b"CMYK" | b"CalCMYK" => Ok(BaseColorSpace::Cmyk),
                b"ICCBased" => {
                    let Some(Object::Stream(icc)) =
                        arr.get(1).and_then(|o| resolve_object(doc, o))
                    else {
                        return Err("invalid ICCBased PDF color space stream".to_string());
                    };
                    match icc.dict.get(b"N").ok().and_then(|o| resolve_int(doc, o)) {
                        Some(1) => Ok(BaseColorSpace::Gray),
                        Some(3) => Ok(BaseColorSpace::Rgb),
                        Some(4) => Ok(BaseColorSpace::Cmyk),
                        other => Err(format!("unsupported ICCBased component count: {other:?}")),
                    }
                }
                other => Err(format!(
                    "unsupported PDF image color space: {}",
                    String::from_utf8_lossy(other)
                )),
            }
        }
        _ => Err("unsupported PDF image color space object".to_string()),
    }
}

fn resolve_color_space(doc: &Document, dict: &Dictionary) -> Result<PdfColorSpace, String> {
    let Ok(cs_obj) = dict.get(b"ColorSpace") else {
        return Ok(PdfColorSpace::Base(BaseColorSpace::Gray));
    };
    let resolved = resolve_object(doc, cs_obj)
        .ok_or_else(|| "unresolved PDF color space reference".to_string())?;
    if let Object::Array(arr) = resolved
        && let Some(b"Indexed" | b"I") = arr.first().and_then(|o| resolve_name(doc, o))
    {
        let base_obj = arr
            .get(1)
            .ok_or_else(|| "missing base color space in Indexed PDF image".to_string())?;
        let base = resolve_base_color_space(doc, base_obj)?;
        let lookup_obj = arr
            .get(3)
            .and_then(|o| resolve_object(doc, o))
            .ok_or_else(|| "missing lookup table in Indexed PDF image".to_string())?;
        let lookup = match lookup_obj {
            Object::String(bytes, _) => bytes.clone(),
            Object::Stream(stream) => {
                // Palette lookup table has at most 256 entries * 4 components = 1024 bytes.
                const MAX_PALETTE_BYTES: usize = 4096;
                let pipeline = extract_filter_pipeline(doc, &stream.dict)?;
                decode_stream_bounded(doc, &stream.content, &pipeline, MAX_PALETTE_BYTES)?
            }
            _ => return Err("invalid lookup table object in Indexed PDF image".to_string()),
        };
        return Ok(PdfColorSpace::Indexed { base, lookup });
    }
    Ok(PdfColorSpace::Base(resolve_base_color_space(doc, resolved)?))
}

fn encode_image(
    doc: &Document,
    stream: &Stream,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, String), String> {
    let pipeline = extract_filter_pipeline(doc, &stream.dict)?;

    // Short-circuit JPEG streams (including wrapped pipelines such as
    // [/FlateDecode /DCTDecode] or [/ASCII85Decode /DCTDecode]) without decoding pixels.
    if let Some((PdfFilter::Dct, _)) = pipeline.last() {
        let prefix = &pipeline[..pipeline.len() - 1];
        let jpeg_bytes = if prefix.is_empty() {
            if stream.content.len() > MAX_PDF_IMAGE_DECODE_BYTES {
                return Err("PDF JPEG image stream exceeds size limit".to_string());
            }
            stream.content.clone()
        } else {
            decode_stream_bounded(doc, &stream.content, prefix, MAX_PDF_IMAGE_DECODE_BYTES)?
        };
        return Ok((jpeg_bytes, "image/jpeg".to_string()));
    }

    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .ok()
        .and_then(|o| resolve_int(doc, o))
        .unwrap_or(8);
    if bpc != 8 {
        return Err(format!("unsupported {bpc}-bit PDF image"));
    }

    let color_space = resolve_color_space(doc, &stream.dict)?;
    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .ok_or_else(|| "PDF image dimensions overflow".to_string())?;
    let sample_components = color_space.sample_components();
    let expected_bytes = pixel_count
        .checked_mul(sample_components)
        .ok_or_else(|| "PDF image dimensions overflow".to_string())?;
    let output_bytes = pixel_count
        .checked_mul(color_space.output_components())
        .ok_or_else(|| "PDF image output buffer overflow".to_string())?;
    if expected_bytes > MAX_PDF_IMAGE_DECODE_BYTES || output_bytes > MAX_PDF_IMAGE_DECODE_BYTES {
        return Err(format!(
            "PDF image buffer ({expected_bytes} input / {output_bytes} output bytes) exceeds decode cap"
        ));
    }
    // Allow per-row PNG predictor filter byte overhead plus minor stream padding,
    // strictly bounded by MAX_PDF_IMAGE_DECODE_BYTES.
    let decode_cap = expected_bytes
        .saturating_add(height as usize)
        .saturating_add(4096)
        .min(MAX_PDF_IMAGE_DECODE_BYTES);

    let mut samples = decode_stream_bounded(doc, &stream.content, &pipeline, decode_cap)?;
    if samples.len() < expected_bytes {
        return Err(format!(
            "truncated PDF image buffer: expected {expected_bytes} bytes, got {}",
            samples.len()
        ));
    }
    samples.truncate(expected_bytes);

    let dynamic = match color_space {
        PdfColorSpace::Base(BaseColorSpace::Rgb) => DynamicImage::ImageRgb8(
            RgbImage::from_raw(width, height, samples)
                .ok_or_else(|| "invalid RGB PDF image buffer".to_string())?,
        ),
        PdfColorSpace::Base(BaseColorSpace::Gray) => DynamicImage::ImageLuma8(
            GrayImage::from_raw(width, height, samples)
                .ok_or_else(|| "invalid grayscale PDF image buffer".to_string())?,
        ),
        PdfColorSpace::Base(BaseColorSpace::Cmyk) => {
            let rgb = cmyk_to_rgb(&samples);
            DynamicImage::ImageRgb8(
                RgbImage::from_raw(width, height, rgb)
                    .ok_or_else(|| "invalid CMYK PDF image buffer".to_string())?,
            )
        }
        PdfColorSpace::Indexed { base, lookup } => {
            indexed_to_image(width, height, &samples, &base, &lookup)?
        }
    };

    let mut encoded = Cursor::new(Vec::new());
    dynamic
        .write_to(&mut encoded, ImageFormat::Png)
        .map_err(|error| format!("failed to encode PDF image: {error}"))?;
    Ok((encoded.into_inner(), "image/png".to_string()))
}

fn decode_stream_bounded(
    doc: &Document,
    raw: &[u8],
    pipeline: &[(PdfFilter, Option<&Dictionary>)],
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if pipeline.is_empty() {
        if raw.len() > max_bytes {
            return Err("PDF stream exceeds decompression cap".to_string());
        }
        return Ok(raw.to_vec());
    }
    let mut current = raw.to_vec();
    for &(filter, parms) in pipeline {
        current = match filter {
            PdfFilter::Flate => {
                let raw_out = decode_flate_bounded(&current, max_bytes)?;
                apply_predictor(doc, raw_out, parms, max_bytes)?
            }
            PdfFilter::Lzw => {
                let early_change = parms
                    .and_then(|p| p.get(b"EarlyChange").ok())
                    .and_then(|o| resolve_int(doc, o))
                    .map(|v| v != 0)
                    .unwrap_or(true);
                let raw_out = decode_lzw_bounded(&current, early_change, max_bytes)?;
                apply_predictor(doc, raw_out, parms, max_bytes)?
            }
            PdfFilter::Ascii85 => decode_ascii85_bounded(&current, max_bytes)?,
            PdfFilter::AsciiHex => decode_ascii_hex_bounded(&current, max_bytes)?,
            PdfFilter::RunLength => decode_run_length_bounded(&current, max_bytes)?,
            PdfFilter::Dct => {
                return Err("DCTDecode cannot appear before another PDF stream filter".to_string());
            }
        };
    }
    Ok(current)
}

fn read_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    let mut limited = reader.by_ref().take(limit);
    limited
        .read_to_end(&mut out)
        .map_err(|error| format!("PDF stream decompression failed: {error}"))?;
    if out.len() > max_bytes {
        return Err(format!(
            "PDF stream exceeded {max_bytes}-byte decompression cap"
        ));
    }
    Ok(out)
}

fn decode_flate_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    match read_bounded(ZlibDecoder::new(input), max_bytes) {
        Ok(out) => Ok(out),
        Err(err) if err.contains("decompression cap") => Err(err),
        Err(first_err) => {
            // Some PDF writers omit the 2-byte zlib header and emit raw deflate.
            match read_bounded(DeflateDecoder::new(input), max_bytes) {
                Ok(out) => Ok(out),
                Err(second_err) if second_err.contains("decompression cap") => Err(second_err),
                Err(_) => Err(first_err),
            }
        }
    }
}

fn decode_lzw_bounded(
    input: &[u8],
    early_change: bool,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut decoder = if early_change {
        LzwDecoder::with_tiff_size_switch(BitOrder::Msb, 8)
    } else {
        LzwDecoder::new(BitOrder::Msb, 8)
    };
    let mut out = Vec::new();
    let mut scratch = [0u8; 8192];
    let mut pos = 0usize;
    loop {
        let result = decoder.decode_bytes(&input[pos..], &mut scratch);
        if result.consumed_out > 0 {
            if out.len().saturating_add(result.consumed_out) > max_bytes {
                return Err(format!(
                    "PDF LZW stream exceeded {max_bytes}-byte decompression cap"
                ));
            }
            out.extend_from_slice(&scratch[..result.consumed_out]);
        }
        pos += result.consumed_in;
        match result.status {
            Ok(weezl::LzwStatus::Done | weezl::LzwStatus::NoProgress) => break,
            Ok(weezl::LzwStatus::Ok) => {
                if result.consumed_in == 0 && result.consumed_out == 0 {
                    break;
                }
            }
            Err(error) => return Err(format!("PDF LZW decode failed: {error}")),
        }
    }
    Ok(out)
}

fn decode_ascii85_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut count = 0usize;
    let mut iter = input.iter().copied().peekable();
    while let Some(b) = iter.next() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            if iter.peek() == Some(&b'>') {
                break;
            }
            return Err("invalid ASCII85 terminator in PDF stream".to_string());
        }
        if b == b'z' {
            if count != 0 {
                return Err("misplaced 'z' in PDF ASCII85 stream".to_string());
            }
            if out.len().saturating_add(4) > max_bytes {
                return Err(format!(
                    "PDF ASCII85 stream exceeded {max_bytes}-byte decode cap"
                ));
            }
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err("invalid byte in PDF ASCII85 stream".to_string());
        }
        group[count] = b - b'!';
        count += 1;
        if count == 5 {
            let value = group
                .iter()
                .try_fold(0u32, |acc, &d| {
                    acc.checked_mul(85)?.checked_add(u32::from(d))
                })
                .ok_or_else(|| "ASCII85 group overflow in PDF stream".to_string())?;
            if out.len().saturating_add(4) > max_bytes {
                return Err(format!(
                    "PDF ASCII85 stream exceeded {max_bytes}-byte decode cap"
                ));
            }
            out.extend_from_slice(&value.to_be_bytes());
            count = 0;
        }
    }
    if count == 1 {
        return Err("truncated final group in PDF ASCII85 stream".to_string());
    }
    if count > 1 {
        for slot in group.iter_mut().skip(count) {
            *slot = 84;
        }
        let value = group
            .iter()
            .try_fold(0u32, |acc, &d| {
                acc.checked_mul(85)?.checked_add(u32::from(d))
            })
            .ok_or_else(|| "ASCII85 group overflow in PDF stream".to_string())?;
        let emit = count - 1;
        if out.len().saturating_add(emit) > max_bytes {
            return Err(format!(
                "PDF ASCII85 stream exceeded {max_bytes}-byte decode cap"
            ));
        }
        out.extend_from_slice(&value.to_be_bytes()[..emit]);
    }
    Ok(out)
}

fn decode_ascii_hex_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    for &b in input {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'>' {
            break;
        }
        let nibble = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err("invalid byte in PDF ASCIIHex stream".to_string()),
        };
        if let Some(hi) = high.take() {
            if out.len() >= max_bytes {
                return Err(format!(
                    "PDF ASCIIHex stream exceeded {max_bytes}-byte decode cap"
                ));
            }
            out.push((hi << 4) | nibble);
        } else {
            high = Some(nibble);
        }
    }
    if let Some(hi) = high {
        if out.len() >= max_bytes {
            return Err(format!(
                "PDF ASCIIHex stream exceeded {max_bytes}-byte decode cap"
            ));
        }
        out.push(hi << 4);
    }
    Ok(out)
}

fn decode_run_length_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < input.len() {
        let ctrl = input[idx];
        idx += 1;
        match ctrl {
            0..=127 => {
                let count = usize::from(ctrl) + 1;
                let slice = input
                    .get(idx..idx + count)
                    .ok_or_else(|| "truncated PDF RunLength literal run".to_string())?;
                if out.len().saturating_add(count) > max_bytes {
                    return Err(format!(
                        "PDF RunLength stream exceeded {max_bytes}-byte decode cap"
                    ));
                }
                out.extend_from_slice(slice);
                idx += count;
            }
            128 => break,
            129..=255 => {
                let count = 257 - usize::from(ctrl);
                let byte = *input
                    .get(idx)
                    .ok_or_else(|| "truncated PDF RunLength repeat run".to_string())?;
                idx += 1;
                if out.len().saturating_add(count) > max_bytes {
                    return Err(format!(
                        "PDF RunLength stream exceeded {max_bytes}-byte decode cap"
                    ));
                }
                out.resize(out.len() + count, byte);
            }
        }
    }
    Ok(out)
}

fn apply_predictor(
    doc: &Document,
    mut data: Vec<u8>,
    parms: Option<&Dictionary>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let Some(parms) = parms else {
        return Ok(data);
    };
    let predictor = parms
        .get(b"Predictor")
        .ok()
        .and_then(|o| resolve_int(doc, o))
        .unwrap_or(1);
    if predictor <= 1 {
        return Ok(data);
    }
    let colors = parms
        .get(b"Colors")
        .ok()
        .and_then(|o| resolve_int(doc, o))
        .unwrap_or(1);
    let bpc = parms
        .get(b"BitsPerComponent")
        .ok()
        .and_then(|o| resolve_int(doc, o))
        .unwrap_or(8);
    let columns = parms
        .get(b"Columns")
        .ok()
        .and_then(|o| resolve_int(doc, o))
        .unwrap_or(1);
    let colors = usize::try_from(colors)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| "invalid PDF predictor /Colors".to_string())?;
    let bpc = usize::try_from(bpc)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| "invalid PDF predictor /BitsPerComponent".to_string())?;
    let columns = usize::try_from(columns)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| "invalid PDF predictor /Columns".to_string())?;

    if predictor == 2 {
        // TIFF Predictor 2 (horizontal differencing).
        if bpc != 8 {
            return Err(format!("unsupported {bpc}-bit TIFF Predictor 2 PDF image"));
        }
        let row_bytes = columns
            .checked_mul(colors)
            .ok_or_else(|| "TIFF Predictor 2 row width overflow".to_string())?;
        for row in data.chunks_mut(row_bytes) {
            for i in colors..row.len() {
                row[i] = row[i].wrapping_add(row[i - colors]);
            }
        }
        return Ok(data);
    }

    if (10..=15).contains(&predictor) {
        let bpp = colors
            .checked_mul(bpc)
            .map(|bits| bits.div_ceil(8))
            .filter(|&v| v > 0)
            .ok_or_else(|| "PNG predictor bytes-per-pixel overflow".to_string())?;
        let row_bytes = columns
            .checked_mul(colors)
            .and_then(|v| v.checked_mul(bpc))
            .map(|bits| bits.div_ceil(8))
            .filter(|&v| v > 0 && v <= max_bytes)
            .ok_or_else(|| "PNG predictor row width exceeds cap".to_string())?;
        let frame_bytes = row_bytes
            .checked_add(1)
            .ok_or_else(|| "PNG predictor frame width overflow".to_string())?;
        if !data.is_empty() && data.len() < frame_bytes {
            return Err("truncated PNG predictor row in PDF stream".to_string());
        }
        let mut previous = vec![0u8; row_bytes];
        let mut current = vec![0u8; row_bytes];
        let mut decoded = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            if data.len() - pos < frame_bytes {
                return Err("truncated PNG predictor row in PDF stream".to_string());
            }
            let filter = data[pos];
            pos += 1;
            current.copy_from_slice(&data[pos..pos + row_bytes]);
            pos += row_bytes;
            unfilter_png_row(filter, bpp, &previous, &mut current)?;
            if decoded.len().saturating_add(row_bytes) > max_bytes {
                return Err(format!(
                    "PDF PNG predictor output exceeded {max_bytes}-byte cap"
                ));
            }
            decoded.extend_from_slice(&current);
            std::mem::swap(&mut previous, &mut current);
        }
        return Ok(decoded);
    }

    Err(format!("unsupported PDF predictor: {predictor}"))
}

fn paeth_predict(left: u8, above: u8, upper_left: u8) -> u8 {
    let a = i16::from(left);
    let b = i16::from(above);
    let c = i16::from(upper_left);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        above
    } else {
        upper_left
    }
}

fn unfilter_png_row(
    filter: u8,
    bpp: usize,
    previous: &[u8],
    current: &mut [u8],
) -> Result<(), String> {
    let len = current.len();
    let bpp = bpp.min(len);
    match filter {
        0 => Ok(()),
        1 => {
            for i in bpp..len {
                current[i] = current[i].wrapping_add(current[i - bpp]);
            }
            Ok(())
        }
        2 => {
            for i in 0..len {
                current[i] = current[i].wrapping_add(previous[i]);
            }
            Ok(())
        }
        3 => {
            for i in 0..bpp {
                current[i] = current[i].wrapping_add(previous[i] / 2);
            }
            for i in bpp..len {
                let avg = ((u16::from(current[i - bpp]) + u16::from(previous[i])) / 2) as u8;
                current[i] = current[i].wrapping_add(avg);
            }
            Ok(())
        }
        4 => {
            for i in 0..bpp {
                current[i] = current[i].wrapping_add(paeth_predict(0, previous[i], 0));
            }
            for i in bpp..len {
                current[i] = current[i].wrapping_add(paeth_predict(
                    current[i - bpp],
                    previous[i],
                    previous[i - bpp],
                ));
            }
            Ok(())
        }
        other => Err(format!("invalid PNG predictor filter byte: {other}")),
    }
}

fn indexed_to_image(
    width: u32,
    height: u32,
    samples: &[u8],
    base: &BaseColorSpace,
    lookup: &[u8],
) -> Result<DynamicImage, String> {
    let components = base.components();
    let out_components = match base {
        BaseColorSpace::Gray => 1,
        BaseColorSpace::Rgb | BaseColorSpace::Cmyk => 3,
    };
    let output_len = samples
        .len()
        .checked_mul(out_components)
        .ok_or_else(|| "indexed PDF image output buffer overflow".to_string())?;
    let mut pixels = Vec::with_capacity(output_len);
    for &index in samples {
        let start = usize::from(index) * components;
        let color = lookup
            .get(start..start + components)
            .ok_or_else(|| "invalid indexed PDF image lookup table".to_string())?;
        match base {
            BaseColorSpace::Gray | BaseColorSpace::Rgb => pixels.extend_from_slice(color),
            BaseColorSpace::Cmyk => {
                let c = u16::from(color[0]);
                let m = u16::from(color[1]);
                let y = u16::from(color[2]);
                let k = u16::from(color[3]);
                pixels.push((255 - (c + k).min(255)) as u8);
                pixels.push((255 - (m + k).min(255)) as u8);
                pixels.push((255 - (y + k).min(255)) as u8);
            }
        }
    }
    if out_components == 1 {
        Ok(DynamicImage::ImageLuma8(
            GrayImage::from_raw(width, height, pixels)
                .ok_or_else(|| "invalid indexed grayscale buffer".to_string())?,
        ))
    } else {
        Ok(DynamicImage::ImageRgb8(
            RgbImage::from_raw(width, height, pixels)
                .ok_or_else(|| "invalid indexed RGB buffer".to_string())?,
        ))
    }
}

fn cmyk_to_rgb(samples: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(samples.len() / 4 * 3);
    for pixel in samples.chunks_exact(4) {
        let c = u16::from(pixel[0]);
        let m = u16::from(pixel[1]);
        let y = u16::from(pixel[2]);
        let k = u16::from(pixel[3]);
        rgb.push((255 - (c + k).min(255)) as u8);
        rgb.push((255 - (m + k).min(255)) as u8);
        rgb.push((255 - (y + k).min(255)) as u8);
    }
    rgb
}

/// Minimal multi-page text PDF fixture for integration tests.
pub fn make_test_pdf(page_texts: &[&str]) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    let kids = (0..page_texts.len())
        .map(|index| format!("{} 0 R", 3 + index * 3))
        .collect::<Vec<_>>();
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
            kids.join(" "),
            page_texts.len()
        )
        .as_bytes(),
    );
    for (index, text) in page_texts.iter().enumerate() {
        let page_object = 3 + index * 3;
        let content_object = 4 + index * 3;
        let font_object = 5 + index * 3;
        let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{page_object} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_object} 0 R /Resources << /Font << /F1 {font_object} 0 R >> >> >>\nendobj\n").as_bytes());
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "{content_object} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
                stream.len()
            )
            .as_bytes(),
        );
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{font_object} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n").as_bytes());
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            page_texts.len() * 3 + 3
        )
        .as_bytes(),
    );
    pdf
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    fn assemble_pdf(objects: &[&[u8]]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(objects.len());
        for (idx, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn make_scanned_pdf() -> Vec<u8> {
        let image =
            DynamicImage::ImageRgb8(RgbImage::from_pixel(256, 256, image::Rgb([240, 240, 240])));
        let mut jpeg = Cursor::new(Vec::new());
        image.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();

        let mut image_object = format!("<< /Type /XObject /Subtype /Image /Width 256 /Height 256 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", jpeg.len()).into_bytes();
        image_object.extend_from_slice(&jpeg);
        image_object.extend_from_slice(b"\nendstream");

        assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 256 256] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>",
            b"<< /Length 31 >>\nstream\nq 256 0 0 256 0 0 cm /Im0 Do Q\nendstream",
            &image_object,
        ])
    }

    fn make_mixed_pdf() -> Vec<u8> {
        let image =
            DynamicImage::ImageRgb8(RgbImage::from_pixel(256, 256, image::Rgb([220, 220, 220])));
        let mut jpeg = Cursor::new(Vec::new());
        image.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();

        let text_stream =
            b"BT /F1 12 Tf 20 220 Td (native text) Tj 0 -20 Td (more text) Tj 0 -20 Td (final text) Tj ET";
        let mut text_object = format!("<< /Length {} >>\nstream\n", text_stream.len()).into_bytes();
        text_object.extend_from_slice(text_stream);
        text_object.extend_from_slice(b"\nendstream");

        let mut image_object = format!("<< /Type /XObject /Subtype /Image /Width 256 /Height 256 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", jpeg.len()).into_bytes();
        image_object.extend_from_slice(&jpeg);
        image_object.extend_from_slice(b"\nendstream");

        assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 256 256] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
            &text_object,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 256 256] /Resources << /XObject << /Im0 8 0 R >> >> /Contents 7 0 R >>",
            b"<< /Length 31 >>\nstream\nq 256 0 0 256 0 0 cm /Im0 Do Q\nendstream",
            &image_object,
        ])
    }

    #[test]
    fn parses_page_ranges() {
        assert_eq!(parse_page_range("1,3-4,3", 5).unwrap(), vec![0, 2, 3]);
        assert_eq!(parse_page_range("3-", 5).unwrap(), vec![2, 3, 4]);
        assert!(parse_page_range("0", 5).is_err());
    }

    #[test]
    fn text_pdf_uses_markdown_without_images() {
        let pdf = make_test_pdf(&["hello world", "second page"]);
        let result = extract_pdf_inner(pdf, None, false).unwrap();
        assert_eq!(result.page_count, 2);
        assert!(result.markdown.contains("hello world"));
        assert!(result.images.is_empty());
    }

    #[test]
    fn scanned_pdf_extracts_raster_for_vision() {
        let result = extract_pdf_inner(make_scanned_pdf(), None, false).unwrap();
        assert_eq!(result.visual_pages, vec![0]);
        assert_eq!(result.images.len(), 1);
        assert!(result.images[0].mime_type.starts_with("image/"));
        assert!(!result.images[0].data.is_empty());
    }

    #[test]
    fn mixed_pdf_keeps_text_and_extracts_visual_page() {
        let result = extract_pdf_inner(make_mixed_pdf(), None, false).unwrap();
        assert_eq!(result.page_count, 2);
        assert!(
            result.markdown.contains("native text"),
            "markdown was {:?}",
            result.markdown
        );
        assert_eq!(result.visual_pages, vec![1]);
        assert_eq!(result.images.len(), 1);
    }

    #[test]
    fn page_selection_limits_both_text_and_visual_extraction() {
        let text = extract_pdf_inner(make_mixed_pdf(), Some("1"), false).unwrap();
        assert!(text.markdown.contains("native text"));
        assert!(text.visual_pages.is_empty());
        assert!(text.images.is_empty());

        let image = extract_pdf_inner(make_mixed_pdf(), Some("2"), true).unwrap();
        assert!(image.markdown.is_empty());
        assert_eq!(image.visual_pages, vec![1]);
        assert_eq!(image.images.len(), 1);
    }

    #[test]
    fn inherited_inline_resources_and_abbreviated_dct_filter_are_extracted() {
        let image =
            DynamicImage::ImageRgb8(RgbImage::from_pixel(160, 160, image::Rgb([10, 80, 200])));
        let mut jpeg = Cursor::new(Vec::new());
        image.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();

        let mut image_object = format!(
            "<< /Type /XObject /Subtype /Image /Width 160 /Height 160 /ColorSpace /RGB /BitsPerComponent 8 /Filter /DCT /Length {} >>\nstream\n",
            jpeg.len()
        )
        .into_bytes();
        image_object.extend_from_slice(&jpeg);
        image_object.extend_from_slice(b"\nendstream");

        // /Resources is inline on the parent /Pages node (not on the /Page itself).
        let pdf = assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /XObject << /Im0 5 0 R >> >> >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 160] /Contents 4 0 R >>",
            b"<< /Length 31 >>\nstream\nq 160 0 0 160 0 0 cm /Im0 Do Q\nendstream",
            &image_object,
        ]);

        let images = extract_page_images(&pdf, &[0]).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/jpeg");
    }

    #[test]
    fn tiff_predictor_2_with_indirect_decode_parms_decodes_exact_pixels() {
        let width = 128u32;
        let height = 128u32;
        // Build a horizontal RGB gradient and encode with TIFF Predictor 2.
        let mut expected = Vec::with_capacity((width * height * 3) as usize);
        let mut diffed = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            let mut prev = [0u8; 3];
            for x in 0..width {
                let px = [
                    ((x * 2) & 0xFF) as u8,
                    ((y * 2) & 0xFF) as u8,
                    ((x + y) & 0xFF) as u8,
                ];
                expected.extend_from_slice(&px);
                for c in 0..3 {
                    diffed.push(px[c].wrapping_sub(prev[c]));
                }
                prev = px;
            }
        }
        let compressed = zlib_compress(&diffed);

        let mut image_object = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter [/Fl] /DecodeParms [6 0 R] /Length {} >>\nstream\n",
            compressed.len()
        )
        .into_bytes();
        image_object.extend_from_slice(&compressed);
        image_object.extend_from_slice(b"\nendstream");

        let parms_object = format!(
            "<< /Predictor 2 /Colors 3 /BitsPerComponent 8 /Columns {width} >>"
        )
        .into_bytes();

        let pdf = assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 128 128] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>",
            b"<< /Length 31 >>\nstream\nq 128 0 0 128 0 0 cm /Im0 Do Q\nendstream",
            &image_object,
            &parms_object,
        ]);

        let images = extract_page_images(&pdf, &[0]).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        let decoded_png = base64::engine::general_purpose::STANDARD
            .decode(&images[0].data)
            .unwrap();
        let img = image::load_from_memory(&decoded_png).unwrap().to_rgb8();
        assert_eq!(img.as_raw(), &expected);
    }

    #[test]
    fn zlib_decompression_bomb_is_bounded_and_rejected() {
        // 8 MiB of zeros compresses to ~8 KiB, exceeding a 128x128 grayscale image's
        // ~20 KiB decode budget by 400x without allocating more than the cap.
        let bomb = zlib_compress(&vec![0u8; 8 * 1024 * 1024]);
        let mut image_object = format!(
            "<< /Type /XObject /Subtype /Image /Width 128 /Height 128 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
            bomb.len()
        )
        .into_bytes();
        image_object.extend_from_slice(&bomb);
        image_object.extend_from_slice(b"\nendstream");

        let pdf = assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 128 128] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>",
            b"<< /Length 31 >>\nstream\nq 128 0 0 128 0 0 cm /Im0 Do Q\nendstream",
            &image_object,
        ]);

        // Directly verify encode_image rejects the bomb with a cap error.
        let doc = load_lopdf_document(&pdf).unwrap();
        let stream = doc.get_object((5, 0)).unwrap().as_stream().unwrap();
        let err = encode_image(&doc, stream, 128, 128).unwrap_err();
        assert!(err.contains("decompression cap"), "unexpected error: {err}");

        // Page-level extraction skips the bomb cleanly without panicking or OOMing.
        let images = extract_page_images(&pdf, &[0]).unwrap();
        assert!(images.is_empty());
    }

    #[test]
    fn owner_encrypted_empty_user_password_pdf_decrypts_images() {
        let mut doc = Document::load_mem(&make_scanned_pdf()).unwrap();
        doc.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal("0123456789abcdef"),
                Object::string_literal("0123456789abcdef"),
            ]),
        );
        let state = lopdf::encryption::EncryptionState::try_from(
            lopdf::encryption::EncryptionVersion::V2 {
                document: &doc,
                owner_password: "owner-secret-password",
                user_password: "",
                key_length: 128,
                permissions: lopdf::encryption::Permissions::all(),
            },
        )
        .unwrap();
        doc.encrypt(&state).unwrap();
        let mut encrypted_bytes = Vec::new();
        doc.save_to(&mut encrypted_bytes).unwrap();

        let images = extract_page_images(&encrypted_bytes, &[0]).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/jpeg");
    }

    #[test]
    fn user_password_encrypted_pdf_fails_cleanly() {
        let mut doc = Document::load_mem(&make_scanned_pdf()).unwrap();
        doc.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal("0123456789abcdef"),
                Object::string_literal("0123456789abcdef"),
            ]),
        );
        let state = lopdf::encryption::EncryptionState::try_from(
            lopdf::encryption::EncryptionVersion::V2 {
                document: &doc,
                owner_password: "owner-secret-password",
                user_password: "user-secret-password",
                key_length: 128,
                permissions: lopdf::encryption::Permissions::all(),
            },
        )
        .unwrap();
        doc.encrypt(&state).unwrap();
        let mut encrypted_bytes = Vec::new();
        doc.save_to(&mut encrypted_bytes).unwrap();

        let err = extract_page_images(&encrypted_bytes, &[0]).unwrap_err();
        assert!(err.contains("Failed to open PDF images"), "unexpected: {err}");
    }

    #[test]
    fn decode_lzw_large_stream_early_change_1_and_0_and_bomb_cap() {
        // 160x120 grayscale = 19,200 bytes (> 8 KiB scratch buffer) to exercise
        // multi-chunk draining after `pos == input.len()`.
        let mut expected = Vec::with_capacity(160 * 120);
        for i in 0..(160 * 120) {
            expected.push(((i * 37 + (i / 160) * 13) & 0xff) as u8);
        }

        // EarlyChange = 1 (PDF default, TIFF size switch)
        let mut enc_early = weezl::encode::Encoder::with_tiff_size_switch(BitOrder::Msb, 8);
        let compressed_early = enc_early.encode(&expected).unwrap();
        let decoded_early = decode_lzw_bounded(&compressed_early, true, expected.len()).unwrap();
        assert_eq!(decoded_early, expected);

        // EarlyChange = 0 (standard LZW size switch)
        let mut enc_std = weezl::encode::Encoder::new(BitOrder::Msb, 8);
        let compressed_std = enc_std.encode(&expected).unwrap();
        let decoded_std = decode_lzw_bounded(&compressed_std, false, expected.len()).unwrap();
        assert_eq!(decoded_std, expected);

        // LZW decompression bomb: highly compressible zero payload exceeding cap.
        let bomb_raw = vec![0u8; 256 * 1024];
        let mut enc_bomb = weezl::encode::Encoder::with_tiff_size_switch(BitOrder::Msb, 8);
        let compressed_bomb = enc_bomb.encode(&bomb_raw).unwrap();
        let err = decode_lzw_bounded(&compressed_bomb, true, 16 * 1024).unwrap_err();
        assert!(err.contains("decompression cap"), "unexpected error: {err}");
    }

    #[test]
    fn decode_ascii85_asciihex_and_runlength_happy_and_cap() {
        // ASCII85: "Man " -> "9jqo^", plus 'z' zero shortcut and '~>' EOD.
        let a85 = decode_ascii85_bounded(b"9jqo^ z ~>", 16).unwrap();
        assert_eq!(a85, b"Man \0\0\0\0");
        let a85_err = decode_ascii85_bounded(b"zzzz~>", 8).unwrap_err();
        assert!(a85_err.contains("decode cap"), "unexpected: {a85_err}");

        // ASCIIHex: whitespace ignored, odd final digit padded with 0, '>' EOD.
        let ahx = decode_ascii_hex_bounded(b"48 69 5>", 16).unwrap();
        assert_eq!(ahx, vec![0x48, 0x69, 0x50]);
        let ahx_err = decode_ascii_hex_bounded(b"00112233>", 2).unwrap_err();
        assert!(ahx_err.contains("decode cap"), "unexpected: {ahx_err}");

        // RunLength: literal run of 3 bytes ("ABC"), repeat 4x 'Z' (257 - 4 = 253), EOD 128.
        let rl_input = [2u8, b'A', b'B', b'C', 253u8, b'Z', 128u8];
        let rl = decode_run_length_bounded(&rl_input, 16).unwrap();
        assert_eq!(rl, b"ABCZZZZ");
        let rl_err = decode_run_length_bounded(&[129u8, b'X', 128u8], 16).unwrap_err();
        assert!(rl_err.contains("decode cap"), "unexpected: {rl_err}");
    }

    #[test]
    fn png_predictor_filters_0_through_4_unfilter_exact_pixels() {
        // 4 columns x 1 component grayscale (bpp = 1), 5 rows testing PNG filters 0..=4:
        // Row 0 (None):    [10, 20, 30, 40]
        // Row 1 (Sub):     [15, 25, 35, 45] -> encoded [15, 10, 10, 10]
        // Row 2 (Up):      [20, 30, 40, 50] -> encoded [5, 5, 5, 5]
        // Row 3 (Average): [30, 40, 50, 60] -> prev=[20,30,40,50]
        //   c0: 30 - (0+20)/2 = 20
        //   c1: 40 - (30+30)/2 = 10
        //   c2: 50 - (40+40)/2 = 10
        //   c3: 60 - (50+50)/2 = 10
        // Row 4 (Paeth):   [35, 45, 55, 65] -> prev=[30,40,50,60]
        //   c0: paeth(0, 30, 0) = 30 -> 35 - 30 = 5
        //   c1: paeth(35, 40, 30) = 45 -> 45 - 45 = 0 (Wait: p=45, pa=10, pb=5, pc=15 => above=40 => 45-40=5)
        //   c2: paeth(45, 50, 40) = 50 -> 55 - 50 = 5
        //   c3: paeth(55, 60, 50) = 60 -> 65 - 60 = 5
        let filtered: Vec<u8> = vec![
            0, 10, 20, 30, 40, // None
            1, 15, 10, 10, 10, // Sub
            2, 5, 5, 5, 5, // Up
            3, 20, 10, 10, 10, // Average
            4, 5, 5, 5, 5, // Paeth
        ];
        let doc = Document::new();
        let mut parms = Dictionary::new();
        parms.set("Predictor", Object::Integer(15));
        parms.set("Columns", Object::Integer(4));
        parms.set("Colors", Object::Integer(1));
        parms.set("BitsPerComponent", Object::Integer(8));

        let decoded = apply_predictor(&doc, filtered, Some(&parms), 1024).unwrap();
        assert_eq!(
            decoded,
            vec![
                10, 20, 30, 40, //
                15, 25, 35, 45, //
                20, 30, 40, 50, //
                30, 40, 50, 60, //
                35, 45, 55, 65,
            ]
        );

        // Truncated PNG row fails before allocating large row buffers.
        let trunc_err = apply_predictor(&doc, vec![0, 1, 2], Some(&parms), 1024).unwrap_err();
        assert!(trunc_err.contains("truncated PNG predictor row"));
    }

    #[test]
    fn color_spaces_icc_cmyk_and_indexed_stream_lookup_decode_exact_pixels() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write as _;

        // 1. DeviceCMYK (pure cyan: C=255, M=0, Y=0, K=0 -> RGB (0, 255, 255))
        let mut doc = Document::new();
        let mut cmyk_dict = Dictionary::new();
        cmyk_dict.set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
        let cmyk_stream = Stream::new(cmyk_dict, vec![255, 0, 0, 0]);
        let (png_bytes, mime) = encode_image(&doc, &cmyk_stream, 1, 1).unwrap();
        assert_eq!(mime, "image/png");
        let rgb = image::load_from_memory(&png_bytes).unwrap().to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [0, 255, 255]);

        // 2. ICCBased (N=3 RGB)
        let mut icc_dict = Dictionary::new();
        icc_dict.set("N", Object::Integer(3));
        let icc_id = doc.add_object(Object::Stream(Stream::new(icc_dict, vec![0; 16])));
        let mut img_dict = Dictionary::new();
        img_dict.set(
            "ColorSpace",
            Object::Array(vec![
                Object::Name(b"ICCBased".to_vec()),
                Object::Reference(icc_id),
            ]),
        );
        let icc_stream = Stream::new(img_dict, vec![12, 34, 56]);
        let (png_bytes, _) = encode_image(&doc, &icc_stream, 1, 1).unwrap();
        let rgb = image::load_from_memory(&png_bytes).unwrap().to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [12, 34, 56]);

        // 3. Indexed with compressed stream palette lookup (2 entries: red, blue)
        let palette = vec![255u8, 0, 0, 0, 0, 255];
        let mut pal_enc = ZlibEncoder::new(Vec::new(), Compression::default());
        pal_enc.write_all(&palette).unwrap();
        let mut pal_dict = Dictionary::new();
        pal_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        let pal_id = doc.add_object(Object::Stream(Stream::new(
            pal_dict,
            pal_enc.finish().unwrap(),
        )));
        let mut idx_dict = Dictionary::new();
        idx_dict.set(
            "ColorSpace",
            Object::Array(vec![
                Object::Name(b"Indexed".to_vec()),
                Object::Name(b"DeviceRGB".to_vec()),
                Object::Integer(1),
                Object::Reference(pal_id),
            ]),
        );
        let idx_stream = Stream::new(idx_dict.clone(), vec![0, 1]);
        let (png_bytes, _) = encode_image(&doc, &idx_stream, 2, 1).unwrap();
        let rgb = image::load_from_memory(&png_bytes).unwrap().to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [255, 0, 0]);
        assert_eq!(rgb.get_pixel(1, 0).0, [0, 0, 255]);

        // 4. Indexed RGB output-bytes cap: 8192x8192 has 64 MiB samples (<= cap)
        //    but 192 MiB expanded RGB output (> cap), so it must be rejected up front.
        let huge_idx_stream = Stream::new(idx_dict, vec![0]);
        let cap_err = encode_image(&doc, &huge_idx_stream, 8192, 8192).unwrap_err();
        assert!(cap_err.contains("exceeds decode cap"), "unexpected: {cap_err}");
    }

    #[test]
    fn form_xobject_dag_and_cycles_extract_image_once() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(160, 160, image::Rgb([180, 90, 40])));
        let mut jpeg = Cursor::new(Vec::new());
        img.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();
        let mut img_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width 160 /Height 160 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpeg.len()
        )
        .into_bytes();
        img_obj.extend_from_slice(&jpeg);
        img_obj.extend_from_slice(b"\nendstream");

        // Page references FormA (obj 5) twice and FormB (obj 6) once; FormA references FormB
        // twice and cycles back to FormA; FormB references the leaf Image (obj 7) twice.
        let pdf = assemble_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 160] /Resources << /XObject << /F1 5 0 R /F2 5 0 R /F3 6 0 R >> >> /Contents 4 0 R >>",
            b"<< /Length 10 >>\nstream\n/F1 Do\nendstream",
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 160 160] /Resources << /XObject << /B1 6 0 R /B2 6 0 R /Self 5 0 R >> >> /Length 0 >>\nstream\n\nendstream",
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 160 160] /Resources << /XObject << /Im1 7 0 R /Im2 7 0 R >> >> /Length 0 >>\nstream\n\nendstream",
            &img_obj,
        ]);

        let images = extract_page_images(&pdf, &[0]).unwrap();
        assert_eq!(
            images.len(),
            1,
            "DAG/cyclic Form XObject references must deduplicate to a single extracted image"
        );
    }

    #[test]
    fn dangling_filter_and_decode_parms_refs_and_long_chains_are_rejected() {
        let doc = Document::new();

        // Dangling indirect /Filter reference must error, not silently treat as uncompressed.
        let mut bad_filter = Dictionary::new();
        bad_filter.set("Filter", Object::Reference((999, 0)));
        let err = extract_filter_pipeline(&doc, &bad_filter).unwrap_err();
        assert!(err.contains("unresolved PDF /Filter"));

        // Dangling indirect /DecodeParms reference must error, not skip predictor.
        let mut bad_parms = Dictionary::new();
        bad_parms.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        bad_parms.set("DecodeParms", Object::Reference((999, 0)));
        let err = extract_filter_pipeline(&doc, &bad_parms).unwrap_err();
        assert!(err.contains("unresolved PDF /DecodeParms"));

        // Overlong /Filter chain exceeds MAX_FILTER_CHAIN.
        let mut long_chain = Dictionary::new();
        long_chain.set(
            "Filter",
            Object::Array(vec![Object::Name(b"FlateDecode".to_vec()); MAX_FILTER_CHAIN + 1]),
        );
        let err = extract_filter_pipeline(&doc, &long_chain).unwrap_err();
        assert!(err.contains("exceeds limit"));
    }
}
