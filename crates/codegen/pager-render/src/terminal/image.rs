//! Terminal inline image rendering (Kitty / iTerm2 protocols).
//!
//! Provides escape-sequence helpers for rendering images inside the
//! existing preview overlay. The text-fallback path in
//! [`crate::render::image_overlay`] remains the primary preview; this
//! module adds pixel-level rendering for supported terminals.
//!
//! # Supported protocols
//!
//! - **Kitty graphics protocol**: used by Kitty, Ghostty, WezTerm, Warp
//! - **iTerm2 inline images**: helpers exist but are currently gated off in
//!   [`protocol_for_brand()`] (see there for why); the text fallback is used
//!   for iTerm2 instead.
//!
//! # Usage
//!
//! 1. Call [`detect_graphics_protocol()`] once (cached).
//! 2. During draw, if an image preview is active, call
//!    [`render_kitty_image()`] or [`render_iterm2_image()`] to build the
//!    escape sequence.
//! 3. Write the escape sequence to stderr **after** the ratatui cell
//!    flush but inside the synchronized-output block.
//! 4. Coordinate shared ID-1 ownership through [`super::overlay`].

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{TerminalName, terminal_context};

// -------------------------------------------------------------------------
// Graphics protocol detection
// -------------------------------------------------------------------------

/// Graphics protocol supported by the current terminal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GraphicsProtocol {
    /// Kitty graphics protocol (also used by Ghostty, WezTerm).
    Kitty,
    /// iTerm2 inline images protocol.
    ITerm2,
    /// No graphics protocol available — text fallback only.
    #[default]
    None,
}

/// Maximum serialized bytes in one Grow-owned terminal image escape buffer.
pub const MAX_TERMINAL_IMAGE_ESCAPE_BYTES: usize = 100_000_000;

fn base64_encoded_len(input_len: usize) -> Option<usize> {
    input_len.checked_add(2)?.checked_div(3)?.checked_mul(4)
}

pub fn append_image_escape(output: &mut String, text: &str) -> Option<()> {
    append_image_escape_with_limit(output, text, MAX_TERMINAL_IMAGE_ESCAPE_BYTES)
}

pub fn append_image_escape_with_limit(output: &mut String, text: &str, limit: usize) -> Option<()> {
    append_image_escape_with_limit_inner(output, text, limit)
}

fn append_image_escape_with_limit_inner(
    output: &mut String,
    text: &str,
    limit: usize,
) -> Option<()> {
    let new_len = output.len().checked_add(text.len())?;
    if new_len > limit {
        return None;
    }
    output.try_reserve(text.len()).ok()?;
    output.push_str(text);
    Some(())
}

impl GraphicsProtocol {
    /// Whether this protocol can render pixel images inline.
    pub fn supports_images(self) -> bool {
        !matches!(self, Self::None)
    }
}

static GRAPHICS_PROTOCOL: OnceLock<GraphicsProtocol> = OnceLock::new();

/// When set, scrollback inline-media overlays are forced **off** process-wide,
/// regardless of the terminal's graphics capability. The scrollback-native
/// minimal mode (`grow --minimal`) sets this once at startup: it never runs the
/// interactive draw loop that paints inline images, so committed media blocks
/// must always fall back to the `[Open …]` text affordance — and must not
/// reserve blank image rows. See [`set_inline_overlay_force_off`].
static INLINE_OVERLAY_FORCE_OFF: AtomicBool = AtomicBool::new(false);

/// Force scrollback inline-media overlays off (`off = true`) or restore the
/// capability-based default (`off = false`) process-wide. Called once at
/// startup by the pager when minimal mode is active.
pub fn set_inline_overlay_force_off(off: bool) {
    INLINE_OVERLAY_FORCE_OFF.store(off, Ordering::Relaxed);
}

/// Whether scrollback inline-media overlays are currently forced off — i.e. the
/// process is in minimal/scrollback-native mode, which commits static text and
/// never runs the interactive draw loop. Also used to suppress draw-loop-painted
/// affordances (e.g. the mermaid button row) that would otherwise commit blank.
pub fn scrollback_inline_overlay_forced_off() -> bool {
    INLINE_OVERLAY_FORCE_OFF.load(Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Per-test override so tests don't depend on the host terminal or the
    /// process-wide `GRAPHICS_PROTOCOL` cache.
    static TEST_PROTOCOL_OVERRIDE: std::cell::Cell<Option<GraphicsProtocol>> =
        const { std::cell::Cell::new(None) };
}

/// Detect and cache the graphics protocol for the current terminal.
pub fn detect_graphics_protocol() -> GraphicsProtocol {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(p) = TEST_PROTOCOL_OVERRIDE.with(|c| c.get()) {
        return p;
    }
    *GRAPHICS_PROTOCOL.get_or_init(|| {
        let ctx = terminal_context();
        if ctx.graphics_protocol_skip_reason().is_some() {
            return GraphicsProtocol::None;
        }
        protocol_for_brand(ctx.brand, cfg!(target_os = "windows"))
    })
}

/// Whether the current terminal can safely host scrollback inline-media
/// overlays.
///
/// This is narrower than "supports Kitty graphics": scrollback media uses
/// Kitty image ids, placement ids, z-index, clearing, and source cropping so
/// images scroll with the text grid. Warp accepts some Kitty image escapes but
/// does not reliably support that placement/scrollback model, which leaves
/// stale or corrupted pixels while scrolling.
pub fn scrollback_inline_overlay_active() -> bool {
    // Minimal mode forces this off process-wide: it never paints inline images,
    // so media must always use the text affordance.
    if INLINE_OVERLAY_FORCE_OFF.load(Ordering::Relaxed) {
        return false;
    }
    let protocol = detect_graphics_protocol();
    if test_protocol_override_active() {
        return protocol == GraphicsProtocol::Kitty;
    }
    scrollback_inline_overlay_active_for_brand(protocol, terminal_context().brand)
}

#[cfg(any(test, feature = "test-support"))]
fn test_protocol_override_active() -> bool {
    TEST_PROTOCOL_OVERRIDE.with(|c| c.get().is_some())
}

#[cfg(not(any(test, feature = "test-support")))]
fn test_protocol_override_active() -> bool {
    false
}

/// Pure capability helper for scrollback inline-media overlays.
fn scrollback_inline_overlay_active_for_brand(
    protocol: GraphicsProtocol,
    brand: TerminalName,
) -> bool {
    matches!(
        (protocol, brand),
        (
            GraphicsProtocol::Kitty,
            TerminalName::Kitty | TerminalName::Ghostty | TerminalName::WezTerm
        )
    )
}

/// Set a per-thread protocol override for tests. Returns a guard that
/// clears it on drop.
#[cfg(any(test, feature = "test-support"))]
pub fn set_protocol_for_test(p: GraphicsProtocol) -> TestProtocolGuard {
    TEST_PROTOCOL_OVERRIDE.with(|c| c.set(Some(p)));
    TestProtocolGuard
}

/// RAII guard that clears the test protocol override on drop.
#[cfg(any(test, feature = "test-support"))]
pub struct TestProtocolGuard;

#[cfg(any(test, feature = "test-support"))]
impl Drop for TestProtocolGuard {
    fn drop(&mut self) {
        TEST_PROTOCOL_OVERRIDE.with(|c| c.set(None));
    }
}

/// Map terminal brand to graphics protocol. Returns `None` on Windows
/// because ConPTY strips the Kitty/iTerm2 APC escape sequences before
/// they reach the host terminal.
///
/// Parameterised by `is_windows` so unit tests can exercise both paths
/// on any OS.
pub fn protocol_for_brand(brand: TerminalName, is_windows: bool) -> GraphicsProtocol {
    if is_windows {
        return GraphicsProtocol::None;
    }
    match brand {
        TerminalName::Kitty => GraphicsProtocol::Kitty,
        TerminalName::Ghostty => GraphicsProtocol::Kitty,
        TerminalName::WezTerm => GraphicsProtocol::Kitty,
        TerminalName::WarpTerminal => GraphicsProtocol::Kitty,
        // iTerm2's OSC 1337 inline-image protocol lacks the image-id, z-index,
        // source-crop, and clear primitives the Kitty protocol has, so overlay
        // images don't track the text grid — they paint wrong or never appear
        // (leaving a stuck "Loading…" hint). Disable it; the text/metadata
        // fallback is used instead. Re-enable with `ITerm2` once verified.
        TerminalName::Iterm2 => GraphicsProtocol::None,
        _ => GraphicsProtocol::None,
    }
}

// -------------------------------------------------------------------------
// Kitty graphics protocol
// -------------------------------------------------------------------------

/// Shared placement ID; every renderer must coordinate through [`super::overlay`].
pub(super) const KITTY_PLACEMENT_ID: u32 = 1;

/// Kitty graphics protocol image format identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KittyImageFormat {
    /// PNG image data (`f=100`).
    Png,
}

impl KittyImageFormat {
    fn code(self) -> u16 {
        match self {
            Self::Png => 100,
        }
    }
}

/// Detect the Kitty graphics format code for encoded image bytes.
pub fn kitty_format_from_bytes(image_data: &[u8]) -> Option<KittyImageFormat> {
    match client_support::clipboard::mime_from_bytes(image_data) {
        "image/png" => Some(KittyImageFormat::Png),
        _ => None,
    }
}

/// Whether Kitty can directly render this encoded MIME type in raw-byte mode.
pub fn kitty_mime_is_directly_supported(mime_type: &str) -> bool {
    mime_type == "image/png"
}

/// Prepare encoded image bytes for Kitty's raw-byte overlay path.
///
/// Kitty accepts encoded PNG bytes via `f=100`, but not encoded JPEG/WebP/etc.
/// Convert other decodable images to PNG before handing them to the centered
/// overlay renderer. Callers must keep this out of draw paths.
///
/// On macOS, uses `sips` (Apple CoreGraphics) which handles ICC colour
/// profiles correctly. Falls back to the `image` crate on other platforms.
pub fn prepare_kitty_overlay_image_bytes(image_data: &[u8]) -> Option<Vec<u8>> {
    if kitty_format_from_bytes(image_data).is_some() {
        return Some(image_data.to_vec());
    }
    if !overlay_conversion_within_pixel_budget(image_data) {
        return None;
    }

    // On macOS, convert via `sips` through a temp file. CoreGraphics
    // handles ICC colour profiles correctly, avoiding the artifacts
    // that the `image` crate's JPEG→PNG path can produce.
    if cfg!(target_os = "macos")
        && let Some(png) = convert_via_sips(image_data)
    {
        return Some(png);
    }

    let img = image::ImageReader::new(std::io::Cursor::new(image_data))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;

    encode_rgba_png_bounded(&img.to_rgba8(), MAX_SIPS_OUTPUT_BYTES)
}

struct BoundedPngOutput {
    bytes: Vec<u8>,
    limit: usize,
    // The PNG writer can finish chunks in Drop and discard that write error.
    // Remember every rejected write so an incomplete PNG is never returned.
    failed: bool,
}

impl BoundedPngOutput {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            failed: false,
        }
    }
}

impl std::io::Write for BoundedPngOutput {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.bytes.len().saturating_add(data.len()) > self.limit {
            self.failed = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "PNG conversion output exceeds its byte limit",
            ));
        }
        if let Err(error) = self.bytes.try_reserve_exact(data.len()) {
            self.failed = true;
            return Err(std::io::Error::other(error));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn encode_rgba_png_bounded(rgba: &image::RgbaImage, limit: usize) -> Option<Vec<u8>> {
    use image::ExtendedColorType;
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};

    let mut output = BoundedPngOutput::new(limit);
    let encoder =
        PngEncoder::new_with_quality(&mut output, CompressionType::Fast, FilterType::Adaptive);
    encoder
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .ok()?;
    (!output.failed).then_some(output.bytes)
}

/// Admit source dimensions before either conversion backend allocates pixels.
pub(crate) fn overlay_conversion_within_pixel_budget(image_data: &[u8]) -> bool {
    const MAX_SOURCE_PIXELS: u64 = 16_000_000;
    client_support::image_validate::validate_image_bytes_unrestricted(image_data, false).is_ok_and(
        |(width, height, _)| {
            width != 0 && height != 0 && u64::from(width) * u64::from(height) <= MAX_SOURCE_PIXELS
        },
    )
}

fn sips_temp_directory() -> Option<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("grow-sips-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().ok()
}

/// Convert image bytes to PNG via macOS `sips` using owned temporary files.
fn convert_via_sips(image_data: &[u8]) -> Option<Vec<u8>> {
    convert_via_sips_in(
        image_data,
        sips_temp_directory()?,
        std::process::Command::new("sips"),
    )
}

fn convert_via_sips_in(
    image_data: &[u8],
    directory: tempfile::TempDir,
    mut sips_cmd: std::process::Command,
) -> Option<Vec<u8>> {
    use std::io::Write;
    let src = directory.path().join("source.dat");
    let dst = directory.path().join("output.png");

    // Write source bytes to temp file.
    let mut f = std::fs::File::create(&src).ok()?;
    f.write_all(image_data).ok()?;
    f.sync_all().ok()?;
    drop(f);

    sips_cmd
        .args(["-s", "format", "png"])
        .arg(&src)
        .arg("--out")
        .arg(&dst)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let status = match run_sips_command(
        sips_cmd,
        std::time::Duration::from_secs(10),
        MAX_SIPS_OUTPUT_BYTES as u64,
    ) {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!(%error, "sips conversion process failed");
            return None;
        }
    };

    if !status.success() {
        return None;
    }

    read_sips_output(&dst)
}

pub(crate) const MAX_SIPS_OUTPUT_BYTES: usize = 100_000_000;

fn read_sips_output(path: &std::path::Path) -> Option<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SIPS_OUTPUT_BYTES as u64 {
        return None;
    }
    read_sips_output_bytes(file, MAX_SIPS_OUTPUT_BYTES)
}

fn read_sips_output_bytes(reader: impl std::io::Read, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= limit).then_some(bytes)
}

fn run_sips_command(
    mut command: std::process::Command,
    timeout: std::time::Duration,
    output_limit: u64,
) -> std::io::Result<std::process::ExitStatus> {
    use std::io::{Error, ErrorKind};
    use std::time::{Duration, Instant};
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    tty_utils::detach_std_command(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: getrlimit/setrlimit only access child-local process state
        // and are safe in the post-fork, pre-exec hook. Lower both ceilings so
        // the converter cannot raise its own soft limit while writing output.
        unsafe {
            command.pre_exec(move || {
                let requested =
                    libc::rlim_t::try_from(output_limit).map_err(std::io::Error::other)?;
                let mut limits = std::mem::MaybeUninit::<libc::rlimit>::uninit();
                if libc::getrlimit(libc::RLIMIT_FSIZE, limits.as_mut_ptr()) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut limits = limits.assume_init();
                limits.rlim_cur = limits.rlim_cur.min(requested);
                limits.rlim_max = limits.rlim_max.min(requested);
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limits) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = output_limit;
    #[allow(clippy::disallowed_methods)] // owned, deadline-bound converter
    let mut child = command
        .spawn()
        .map_err(|e| Error::new(e.kind(), format!("sips process startup failed: {e}")))?;
    let group = match tty_utils::ProcessGroup::new().and_then(|mut group| {
        group.attach_std(&child)?;
        Ok(group)
    }) {
        Ok(group) => group,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::new(
                error.kind(),
                format!("sips process-group attachment failed: {error}"),
            ));
        }
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(error) => {
                break Err(Error::new(
                    error.kind(),
                    format!("sips process wait failed: {error}"),
                ));
            }
            Ok(None) if started.elapsed() >= timeout => {
                break Err(Error::new(ErrorKind::TimedOut, "sips conversion timed out"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    let cleanup = group.kill();
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Err(error) = cleanup {
        #[cfg(unix)]
        if error.raw_os_error() == Some(libc::ESRCH) {
            return status;
        }
        return Err(match status {
            Err(primary) => Error::new(
                primary.kind(),
                format!("{primary}; process-group cleanup failed: {error}"),
            ),
            Ok(_) => Error::new(
                error.kind(),
                format!("sips process-group cleanup failed: {error}"),
            ),
        });
    }
    status
}

/// Prepare encoded image bytes for the currently detected overlay protocol.
pub fn prepare_overlay_image_bytes(image_data: &[u8]) -> Option<Vec<u8>> {
    prepare_overlay_image_bytes_for_protocol(image_data, detect_graphics_protocol())
}

/// Prepare encoded image bytes for an explicitly captured overlay protocol.
///
/// Background workers must receive this value from the UI thread instead of
/// re-detecting ambient terminal state. Besides making the worker deterministic,
/// this preserves thread-local test overrides and fixes ownership: terminal
/// capability belongs to the requesting view, not whichever thread decodes the
/// file.
pub fn prepare_overlay_image_bytes_for_protocol(
    image_data: &[u8],
    protocol: GraphicsProtocol,
) -> Option<Vec<u8>> {
    match protocol {
        GraphicsProtocol::Kitty => prepare_kitty_overlay_image_bytes(image_data),
        GraphicsProtocol::ITerm2 => Some(image_data.to_vec()),
        GraphicsProtocol::None => None,
    }
}

/// Build a Kitty graphics protocol escape sequence to display encoded image data.
///
/// The image is transmitted inline as base64-encoded data and scaled by the
/// terminal to fit `cols` columns × `rows` rows. The terminal handles
/// HiDPI/Retina scaling correctly since it knows the actual cell pixel
/// dimensions.
///
/// Uses `a=T` (transmit + display), `f=<format>` (PNG format), `t=d`
/// (direct data transmission), `q=2` (suppress responses), `C=1` (preserve
/// cursor position), and `z=1` (draw above text cells), chunked into 4096-byte
/// pieces.
pub fn render_kitty_image(
    image_data: &[u8],
    format: KittyImageFormat,
    cols: u16,
    rows: u16,
) -> Option<String> {
    render_kitty_image_z(image_data, format, cols, rows, 1)
}

/// Render a Kitty image with a specific z-index.
///
/// `z=1`: above text (modal overlays). `z=-1`: below text, above
/// background (inline scrollback media — dropdowns render on top).
pub fn render_kitty_image_z(
    image_data: &[u8],
    format: KittyImageFormat,
    cols: u16,
    rows: u16,
    z: i32,
) -> Option<String> {
    let header = format!(
        "a=T,f={},t=d,q=2,C=1,z={},i={},p={},c={},r={}",
        format.code(),
        z,
        KITTY_PLACEMENT_ID,
        KITTY_PLACEMENT_ID,
        cols,
        rows,
    );
    kitty_chunked_escape(image_data, &header)
}

/// Transmit image data to the terminal without displaying it (`a=t`).
/// Use `place_kitty_image` to display it at a position.
pub fn transmit_kitty_image(
    image_data: &[u8],
    format: KittyImageFormat,
    image_id: u32,
) -> Option<String> {
    let header = format!("a=t,f={},t=d,q=2,i={}", format.code(), image_id);
    kitty_chunked_escape(image_data, &header)
}

/// Encode image data as chunked Kitty escape sequences.
/// `first_chunk_header` is the metadata for the first chunk (action, format, etc.).
fn kitty_chunked_escape(image_data: &[u8], first_chunk_header: &str) -> Option<String> {
    kitty_chunked_escape_with_limit(
        image_data,
        first_chunk_header,
        MAX_TERMINAL_IMAGE_ESCAPE_BYTES,
    )
}

fn kitty_chunked_escape_with_limit(
    image_data: &[u8],
    first_chunk_header: &str,
    limit: usize,
) -> Option<String> {
    use base64::Engine as _;
    const SOURCE_CHUNK: usize = 3072; // exactly 4096 base64 bytes when full
    const FIRST_FRAME_OVERHEAD: usize = 3 + 5 + 2; // ESC_G + ,m=0; + ST
    const CONTINUATION_FRAME_OVERHEAD: usize = 3 + 8 + 2; // ESC_G + q=2,m=0; + ST

    let encoded_len = base64_encoded_len(image_data.len())?;
    let chunk_count = encoded_len.checked_add(4095)?.checked_div(4096)?;
    if chunk_count == 0 {
        return Some(String::new());
    }
    let framing_len = FIRST_FRAME_OVERHEAD
        .checked_add(first_chunk_header.len())?
        .checked_add(
            chunk_count
                .checked_sub(1)?
                .checked_mul(CONTINUATION_FRAME_OVERHEAD)?,
        )?;
    let output_len = encoded_len.checked_add(framing_len)?;
    if output_len > limit {
        return None;
    }

    let mut out = String::new();
    out.try_reserve_exact(output_len).ok()?;
    let chunk_total = image_data.len().checked_add(SOURCE_CHUNK - 1)? / SOURCE_CHUNK;
    for (index, source_chunk) in image_data.chunks(SOURCE_CHUNK).enumerate() {
        let is_last = index + 1 == chunk_total;
        out.push_str("\x1b_G");
        if index == 0 {
            out.push_str(first_chunk_header);
        } else {
            out.push_str("q=2");
        }
        out.push_str(if is_last { ",m=0;" } else { ",m=1;" });
        base64::engine::general_purpose::STANDARD.encode_string(source_chunk, &mut out);
        out.push_str("\x1b\\");
    }
    debug_assert_eq!(out.len(), output_len);
    Some(out)
}

/// Place an already-transmitted image at the cursor position (`a=p`).
///
/// Tiny escape (~50 bytes) — no image data, just placement metadata.
pub fn place_kitty_image(image_id: u32, cols: u16, rows: u16, z: i32) -> String {
    format!(
        "\x1b_Ga=p,i={},p={},c={},r={},z={},C=1,q=2\x1b\\",
        image_id, image_id, cols, rows, z,
    )
}

/// Place an already-transmitted image with source cropping (`a=p`).
///
/// `src_x, src_y, src_w, src_h`: pixel region of the source image to display.
#[allow(clippy::too_many_arguments)]
pub fn place_kitty_image_cropped(
    image_id: u32,
    cols: u16,
    rows: u16,
    z: i32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
) -> String {
    format!(
        "\x1b_Ga=p,i={},p={},c={},r={},z={},x={},y={},w={},h={},C=1,q=2\x1b\\",
        image_id, image_id, cols, rows, z, src_x, src_y, src_w, src_h,
    )
}

/// Build a Kitty escape sequence to delete a specific image by ID.
pub fn clear_kitty_image(image_id: u32) -> String {
    format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", image_id)
}

// -------------------------------------------------------------------------
// iTerm2 inline images protocol
// -------------------------------------------------------------------------

/// Build an iTerm2 inline image escape sequence.
///
/// Uses `\x1b]1337;File=inline=1;width=Ncells;height=Ncells;preserveAspectRatio=1:BASE64\x07`.
pub fn render_iterm2_image(image_data: &[u8], cols: u16, rows: u16) -> Option<String> {
    render_iterm2_image_with_limit(image_data, cols, rows, MAX_TERMINAL_IMAGE_ESCAPE_BYTES)
}

fn render_iterm2_image_with_limit(
    image_data: &[u8],
    cols: u16,
    rows: u16,
    limit: usize,
) -> Option<String> {
    use base64::Engine as _;
    use std::fmt::Write as _;
    let encoded_len = base64_encoded_len(image_data.len())?;
    const PREFIX: &str = "\x1b]1337;File=inline=1;width=";
    const BETWEEN: &str = "cells;height=";
    const SUFFIX: &str = "cells;preserveAspectRatio=1:";
    let prefix_len = PREFIX
        .len()
        .checked_add(cols.to_string().len())?
        .checked_add(BETWEEN.len())?
        .checked_add(rows.to_string().len())?
        .checked_add(SUFFIX.len())?;
    let output_len = prefix_len.checked_add(encoded_len)?.checked_add(1)?;
    if output_len > limit {
        return None;
    }
    let mut out = String::new();
    out.try_reserve_exact(output_len).ok()?;
    write!(
        out,
        "\x1b]1337;File=inline=1;width={cols}cells;height={rows}cells;preserveAspectRatio=1:"
    )
    .ok()?;
    base64::engine::general_purpose::STANDARD.encode_string(image_data, &mut out);
    out.push('\x07');
    debug_assert_eq!(out.len(), output_len);
    Some(out)
}

// -------------------------------------------------------------------------
// Shared overlay helpers
// -------------------------------------------------------------------------

/// Build the full escape-sequence string to render image data at a cell
/// position using the provided graphics protocol.
///
/// For Kitty: transmits image data once (`a=t`) then places it (`a=p`). Pass
/// `retransmit = false` on subsequent frames to emit only the placement escape
/// (~50 bytes) instead of re-uploading the full image every redraw.
///
/// For iTerm2: always emits the full inline image escape (no separate transmit
/// primitive). Callers should pass `retransmit = false` after the first frame
/// to avoid re-decoding the same image every tick.
///
/// Returns `None` when no graphics protocol is available.
///
/// Pass `retransmit = false` on subsequent frames to skip the data upload
/// (Kitty: place-only; iTerm2: no-op).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_overlay_image_escapes_for_protocol(
    protocol: GraphicsProtocol,
    image_data: &[u8],
    cols: u16,
    rows: u16,
    cell_x: u16,
    cell_y: u16,
    retransmit: bool,
) -> Option<String> {
    if protocol == GraphicsProtocol::None {
        return None;
    }

    let mut esc = String::new();
    // ANSI cursor positioning is 1-based.
    append_image_escape(&mut esc, &format!("\x1b[{};{}H", cell_y + 1, cell_x + 1))?;
    match protocol {
        GraphicsProtocol::Kitty => {
            if retransmit {
                // Transmit once, then place — never use a=T (transmit+display)
                // on every frame; that re-uploads the full image at ~10fps and
                // balloons native GPU surface counts in long-lived sessions.
                // Place-only frames do not need image bytes / format detection.
                let format = kitty_format_from_bytes(image_data)?;
                append_image_escape(
                    &mut esc,
                    &transmit_kitty_image(image_data, format, KITTY_PLACEMENT_ID)?,
                )?;
            }
            append_image_escape(
                &mut esc,
                &place_kitty_image(
                    KITTY_PLACEMENT_ID,
                    cols,
                    rows,
                    1, // above text (modal overlays)
                ),
            )?;
        }
        GraphicsProtocol::ITerm2 => {
            if retransmit {
                append_image_escape(&mut esc, &render_iterm2_image(image_data, cols, rows)?)?;
            }
        }
        GraphicsProtocol::None => unreachable!(),
    }
    Some(esc)
}

/// Transmit inline image data to the terminal GPU.
///
/// Kitty: uploads with the given `image_id`. iTerm2: no-op (data sent per-place).
pub fn transmit_inline_image(image_data: &[u8], image_id: u32) -> Option<String> {
    match detect_graphics_protocol() {
        GraphicsProtocol::Kitty => {
            let format = kitty_format_from_bytes(image_data)?;
            transmit_kitty_image(image_data, format, image_id)
        }
        GraphicsProtocol::ITerm2 => Some(String::new()),
        GraphicsProtocol::None => None,
    }
}

/// Place an inline image at a position, optionally cropping.
///
/// For Kitty: ~80 bytes (no image data, just placement with crop).
/// For iTerm2: sends full image data only when `emit_iterm_data` is true
/// (no crop support). Pass `false` after the first placement to avoid
/// re-decoding the same image on every TUI frame.
#[allow(clippy::too_many_arguments)]
pub fn place_inline_image(
    image_data: &[u8],
    img_w: u32,
    img_h: u32,
    area: ratatui::layout::Rect,
    full_rows: u16,
    top_crop_rows: u16,
    image_id: u32,
    emit_iterm_data: bool,
) -> Option<String> {
    let protocol = detect_graphics_protocol();
    if protocol == GraphicsProtocol::None {
        return None;
    }

    // Compute fit dimensions as if the full image were visible.
    let (fit_cols, fit_rows) = fit_image_to_cells(img_w, img_h, area.width, full_rows);
    let pad_x = area.width.saturating_sub(fit_cols) / 2;
    let img_x = area.x + pad_x;
    let img_y = area.y;

    let mut esc = String::new();
    append_image_escape(&mut esc, &format!("\x1b[{};{}H", img_y + 1, img_x + 1))?;
    match protocol {
        GraphicsProtocol::Kitty => {
            let visible_rows = area.height.min(fit_rows);
            if top_crop_rows > 0 || visible_rows < fit_rows {
                let src_y = if fit_rows > 0 {
                    (top_crop_rows as u32 * img_h) / fit_rows as u32
                } else {
                    0
                };
                let src_h = if fit_rows > 0 {
                    (visible_rows as u32 * img_h) / fit_rows as u32
                } else {
                    img_h
                };
                append_image_escape(
                    &mut esc,
                    &place_kitty_image_cropped(
                        image_id,
                        fit_cols,
                        visible_rows,
                        -1,
                        0,
                        src_y,
                        img_w,
                        src_h.max(1),
                    ),
                )?;
            } else {
                append_image_escape(
                    &mut esc,
                    &place_kitty_image(image_id, fit_cols, fit_rows, -1),
                )?;
            }
        }
        GraphicsProtocol::ITerm2 => {
            if emit_iterm_data {
                append_image_escape(
                    &mut esc,
                    &render_iterm2_image(image_data, fit_cols, area.height)?,
                )?;
            }
        }
        GraphicsProtocol::None => unreachable!(),
    }
    Some(esc)
}

/// Compute the cell dimensions (`cols`, `rows`) to display an image at
/// its correct aspect ratio within a bounding box of `max_cols × max_rows`.
///
/// Terminal cells are not square — they're roughly twice as tall as wide
/// (typical monospace cell ~8px wide × ~16px tall, ratio ≈ 0.5). This
/// function accounts for that so a 1:1 image appears visually square
/// and a 16:9 screenshot looks like a 16:9 rectangle.
pub fn fit_image_to_cells(img_w: u32, img_h: u32, max_cols: u16, max_rows: u16) -> (u16, u16) {
    if img_w == 0 || img_h == 0 || max_cols == 0 || max_rows == 0 {
        return (max_cols.max(1), max_rows.max(1));
    }

    // Cell aspect ratio: width / height. Typical monospace cell is ~0.5
    // (half as wide as tall). This converts between pixel-space and
    // cell-space so the image doesn't appear stretched.
    let cell_aspect: f64 = 0.5;

    // Image aspect ratio in pixel space.
    let img_aspect = img_w as f64 / img_h as f64;

    // Convert image aspect to cell-space: how many columns per row the
    // image needs to look correct. A cell is `cell_aspect` times as wide
    // as it is tall, so we divide by cell_aspect.
    //   cols_per_row = img_aspect / cell_aspect
    let cols_per_row = img_aspect / cell_aspect;

    // Try fitting by width first.
    let cols_by_width = max_cols;
    let rows_by_width = (cols_by_width as f64 / cols_per_row).round() as u16;

    // Try fitting by height.
    let rows_by_height = max_rows;
    let cols_by_height = (rows_by_height as f64 * cols_per_row).round() as u16;

    // Pick whichever fit stays within bounds.
    if rows_by_width <= max_rows {
        (cols_by_width, rows_by_width.max(1))
    } else {
        (cols_by_height.min(max_cols).max(1), rows_by_height)
    }
}

// =========================================================================
// Tests
// =========================================================================

#[cfg(test)]
mod tests;
