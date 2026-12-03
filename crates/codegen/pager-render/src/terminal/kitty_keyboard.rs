//! Which Kitty keyboard enhancement flags the pager negotiates at startup, and
//! the process-global record of the set it actually pushed.
//!
//! "Flags pushed" is not "releases arrive", and conflating them is the bug this
//! module exists to prevent: Alacritty ≤ 0.14.x is pushed
//! `DISAMBIGUATE_ESCAPE_CODES` without `REPORT_EVENT_TYPES`, so the protocol is
//! live — `Shift+Enter` works, teardown owes a pop — yet no release ever comes,
//! and a hold-to-talk started there could only end on Esc.
//!
//! The gate reads the reported version rather than watching behaviour because
//! there is nothing to watch: a conforming terminal reports no release for these
//! keys either (kitty spec), so healthy and broken differ by one byte per
//! keystroke, gone by the time events are decoded. An earlier design died on it.
//!
//! Deliberately uncovered: [`super::da2`] is skipped under CSI-intercepting
//! multiplexers but [`super::TerminalContext::kitty_skip_reason`] is not, so an
//! affected Alacritty inside tmux ≥ 3.3 answers nothing, keeps
//! `REPORT_EVENT_TYPES` and still double-submits Enter. Downgrading everything
//! that answers nothing would cost far more healthy sessions than that slice.
//!
//! What losing `REPORT_EVENT_TYPES` costs an affected session:
//!
//! - Voice hold-to-talk degrades to a tap toggle (`voice_chord_action`; the
//!   `voice_capture_mode` setting hides its `hold` choice).
//! - `is_link_modifier_for_key`'s non-macOS Ctrl-release case (`pager`
//!   `src/app/agent_view/mod.rs`) never fires, so link-hover clears on the next
//!   non-Ctrl key instead of when Ctrl lifts.
//! - `KeyEventKind::Repeat` disappears: held keys arrive as repeated `Press`, as
//!   on every non-KKP terminal — but `is_pasteable_key_event` (`pager`
//!   `src/app/event_loop.rs`) excludes `Repeat` on purpose, so auto-repeat
//!   counts toward paste coalescing again.

use std::sync::atomic::{AtomicU8, Ordering};
#[cfg(unix)]
use std::time::Duration;

use crossterm::event::KeyboardEnhancementFlags;

/// Bounded wait for the startup KKP + DA1 probe (`CSI ? u` + `CSI c`).
/// Replaces `crossterm::terminal::supports_keyboard_enhancement()`, which
/// hardcodes a 2,000 ms blocking poll on silent terminals/PTYs.
#[cfg(unix)]
const KKP_PROBE_TIMEOUT: Duration = Duration::from_millis(200);

#[cfg(unix)]
const KKP_DA1_QUERY: &[u8] = b"\x1b[?u\x1b[c";

/// True when `buf` ends with a Primary Device Attributes reply (`ESC [ ? <digits/;> c`).
#[cfg(any(unix, test))]
fn is_da1_reply_end(buf: &[u8], last_byte: u8) -> bool {
    if last_byte != b'c' || buf.len() < 4 {
        return false;
    }
    let mut i = buf.len() - 1;
    while i > 0 {
        i -= 1;
        let b = buf[i];
        if b.is_ascii_digit() || b == b';' {
            continue;
        }
        return b == b'?' && i >= 2 && buf[i - 2] == 0x1b && buf[i - 1] == b'[';
    }
    false
}

/// True when `buf` contains a Kitty keyboard progressive-enhancement reply (`ESC [ ? <digits> u`).
#[cfg(any(unix, test))]
fn parse_keyboard_enhancement_reply(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut j = i + 3;
            let digits_start = j;
            while j < buf.len() && buf[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start && j < buf.len() && buf[j] == b'u' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Query Kitty keyboard enhancement support under a bounded 200 ms deadline on Unix.
///
/// Must run after `enable_raw_mode()` and before crossterm's `EventStream` exists,
/// matching [`super::da2::probe_at_startup`]. Terminals that answer DA1 return in
/// < 1 ms; silent terminals time out after 200 ms instead of crossterm's 2,000 ms,
/// and in-flight ESC replies are drained by [`super::probe::read_tty_reply`].
#[cfg(unix)]
pub fn probe_keyboard_enhancement_support() -> bool {
    use std::io::IsTerminal;

    if !std::io::stdin().is_terminal() || !super::probe::write_query(KKP_DA1_QUERY) {
        return false;
    }
    let Some(reply) = super::probe::read_tty_reply(KKP_PROBE_TIMEOUT, is_da1_reply_end) else {
        return false;
    };
    parse_keyboard_enhancement_reply(&reply)
}

#[cfg(not(unix))]
pub fn probe_keyboard_enhancement_support() -> bool {
    crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
}

/// Highest packed `alacritty_terminal` version that mis-encodes
/// `REPORT_EVENT_TYPES`: the *release* of Backspace, Tab, Enter and Escape comes
/// back as a duplicate legacy byte, which carries no event type, so crossterm
/// reads it as a second `Press` and one keypress acts twice — Enter submits
/// twice. (Upstream's CHANGELOG omits Escape; its `key_release` arm does not.)
///
/// DA2 reports the **library** version, not the Alacritty release: 0.14.0 ships
/// 0.24.1 → `2401`, 0.15.0 ships 0.24.2 → `2402`. Fixed by `7bda13b8aa`
/// (2025-01-04); CHANGELOG **v0.15.0 → Fixed**: *"Report of Enter/Tab/Backspace
/// in kitty keyboard's report event types mode."* There is no `v0.14.1`, so
/// 0.14.0 is the whole affected *release* population — this threshold never
/// moves, it only gets retired.
///
/// Git builds escape it: master carried `0.24.2-dev` from 2024-10-18 to
/// 2025-01-09 and the suffix is stripped before packing, so a pre-fix build from
/// that window reports `2402`.
pub const ALACRITTY_BROKEN_EVENT_TYPES_MAX_PACKED: u32 = 2401;

/// The flags to push at startup; empty means push nothing.
///
/// An unknown version never downgrades: DA2 is skipped under multiplexers and
/// off unix, so `None` is common and the downgrade costs the features listed in
/// the module docs. Only a positively identified affected version gets it.
///
/// The missing brand check is load-bearing: [`super::da2`]'s probe gate admits
/// Alacritty alone, so a version in hand already implies the brand, and widening
/// that gate silently widens this one.
pub fn negotiated_kitty_flags(
    skip_reason: Option<&str>,
    da2_packed: Option<u32>,
) -> KeyboardEnhancementFlags {
    if skip_reason.is_some() {
        return KeyboardEnhancementFlags::empty();
    }
    let mut flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    let mis_encodes_releases =
        da2_packed.is_some_and(|packed| packed <= ALACRITTY_BROKEN_EVENT_TYPES_MAX_PACKED);
    if !mis_encodes_releases {
        flags |= KeyboardEnhancementFlags::REPORT_EVENT_TYPES;
    }
    flags
}

/// Bits of the [`KeyboardEnhancementFlags`] `init_terminal` pushed; `0` is
/// `empty()`. Storing the set actually sent, rather than a classification of it,
/// is what keeps the predicates below from drifting apart.
///
/// `Relaxed`: the cell publishes no other memory, and readers are already
/// ordered after `init_terminal` by the task creation between them.
static PUSHED_KITTY_FLAGS: AtomicU8 = AtomicU8::new(0);

fn pushed_kitty_flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::from_bits_truncate(PUSHED_KITTY_FLAGS.load(Ordering::Relaxed))
}

pub fn set_pushed_kitty_flags(flags: KeyboardEnhancementFlags) {
    PUSHED_KITTY_FLAGS.store(flags.bits(), Ordering::Relaxed);
}

/// Whether Kitty keyboard enhancement flags were actually pushed during
/// `init_terminal` — i.e. the brand wasn't in the skip list *and* the
/// runtime probe (`supports_keyboard_enhancement`) succeeded. False means
/// modified keys (Shift+Enter, Ctrl+.) arrive as legacy bytes.
///
/// This is **not** "key releases arrive" — use [`kitty_releases_reported`].
pub fn kitty_flags_pushed() -> bool {
    !pushed_kitty_flags().is_empty()
}

/// Whether the terminal reports key *release* events. Every feature that waits
/// for a release (hold-to-talk, modifier-lift tracking) must gate on this, not
/// on [`kitty_flags_pushed`]: the two differ on Alacritty ≤ 0.14.x.
pub fn kitty_releases_reported() -> bool {
    pushed_kitty_flags().contains(KeyboardEnhancementFlags::REPORT_EVENT_TYPES)
}

/// Whether the version workaround engaged: pushed, but without
/// `REPORT_EVENT_TYPES`. Not `!kitty_releases_reported()`, which is also true
/// when nothing was pushed at all.
pub fn kitty_event_types_withheld() -> bool {
    let flags = pushed_kitty_flags();
    !flags.is_empty() && !flags.contains(KeyboardEnhancementFlags::REPORT_EVENT_TYPES)
}

/// Clears the record as it reads, so concurrent teardown paths cannot both pop.
pub fn take_kitty_flags_pushed() -> bool {
    PUSHED_KITTY_FLAGS.swap(0, Ordering::Relaxed) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISAMBIGUATE: KeyboardEnhancementFlags =
        KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    const EVENT_TYPES: KeyboardEnhancementFlags = KeyboardEnhancementFlags::REPORT_EVENT_TYPES;

    /// The exact boundary a careless `<`/`<=` edit breaks: `alacritty_terminal`
    /// 0.24.1 is Alacritty 0.14.0 (broken), 0.24.2 is 0.15.0 (fixed).
    #[test]
    fn downgrade_boundary_is_the_last_broken_library_version() {
        // Non-empty either side: a downgrade is still a push, teardown owes a pop.
        assert_eq!(negotiated_kitty_flags(None, Some(2401)), DISAMBIGUATE);
        assert_eq!(
            negotiated_kitty_flags(None, Some(2402)),
            DISAMBIGUATE | EVENT_TYPES
        );
    }

    /// DA2 is skipped under multiplexers and off unix, so "no answer" is the
    /// common case and must not cost a healthy terminal its release events.
    #[test]
    fn absent_version_does_not_downgrade() {
        assert_eq!(
            negotiated_kitty_flags(None, None),
            DISAMBIGUATE | EVENT_TYPES
        );
    }

    /// A skip reason outranks any version, so teardown owes no pop.
    #[test]
    fn a_skip_reason_pushes_nothing() {
        for packed in [None, Some(2401), Some(2402)] {
            assert_eq!(
                negotiated_kitty_flags(Some("vscode"), packed),
                KeyboardEnhancementFlags::empty(),
                "da2_packed={packed:?}"
            );
        }
    }

    #[test]
    fn kkp_probe_parses_supported_and_da1_only_replies() {
        let supported = b"\x1b[?0u\x1b[?62;22c";
        assert!(is_da1_reply_end(supported, b'c'));
        assert!(parse_keyboard_enhancement_reply(supported));

        let supported_flags = b"\x1b[?31u\x1b[?1;2c";
        assert!(is_da1_reply_end(supported_flags, b'c'));
        assert!(parse_keyboard_enhancement_reply(supported_flags));

        let da1_only = b"\x1b[?62;22c";
        assert!(is_da1_reply_end(da1_only, b'c'));
        assert!(!parse_keyboard_enhancement_reply(da1_only));

        // Plain typed text containing 'c' must not terminate DA1 wait prematurely.
        assert!(!is_da1_reply_end(b"abc", b'c'));
        assert!(!parse_keyboard_enhancement_reply(b"\x1b[?u"));
    }
}
