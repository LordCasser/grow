//! Reconciles delivered key events with physical input state for
//! terminal/OS pairs that drop modifier bits the application needs.
//! [`KeyboardNormalizer`] pairs an OS-level [`ModifierProbe`] with a
//! [`ModifierDelivery`] classification and rewrites incoming
//! `KeyEvent`s in place so every downstream surface sees the canonical
//! form.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use crate::terminal::ModifierDelivery;

/// Snapshot of physically-held modifier keys at a single point in time.
/// Future probes can populate more bits; consumers should only read what
/// they need.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct ModifierState {
    pub command: bool,
    pub option: bool,
    pub shift: bool,
    pub control: bool,
}

/// OS-level probe of physical modifier state. One snapshot per call.
pub trait ModifierProbe {
    fn snapshot(&self) -> ModifierState;
}

/// Production probe: macOS reads CoreGraphics, other OSes return all-false.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsModifierProbe;

impl ModifierProbe for OsModifierProbe {
    #[cfg(target_os = "macos")]
    fn snapshot(&self) -> ModifierState {
        super::macos_modifiers::snapshot()
    }

    #[cfg(not(target_os = "macos"))]
    fn snapshot(&self) -> ModifierState {
        ModifierState::default()
    }
}

/// Reusable normalizer that upgrades incoming key events with modifiers
/// the terminal failed to encode.
///
/// One instance lives on [`crate::app::AppView`] and is invoked at the
/// top of `handle_input`, so every downstream surface sees the rescued
/// event. Construct with [`KeyboardNormalizer::from_terminal_context`].
#[derive(Debug, Clone, Copy)]
pub struct KeyboardNormalizer<P: ModifierProbe = OsModifierProbe> {
    probe: P,
    delivery: ModifierDelivery,
    /// When `true` (local macOS VS Code family), `Ctrl+4` is explicitly bound
    /// to `ToggleQueue` and must not be remapped to `Ctrl+\`.
    reserve_ctrl_4: bool,
}

impl<P: ModifierProbe> KeyboardNormalizer<P> {
    #[cfg(test)]
    pub(crate) fn new(probe: P, delivery: ModifierDelivery) -> Self {
        Self {
            probe,
            delivery,
            reserve_ctrl_4: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_reserve_ctrl_4(mut self, reserve_ctrl_4: bool) -> Self {
        self.reserve_ctrl_4 = reserve_ctrl_4;
        self
    }

    /// Upgrade a [`KeyEvent`] when a modifier is held but absent from the
    /// event, or canonicalize terminal-specific control encodings into their
    /// logical key chords. Returns `Some` only if the delivered event changed.
    pub fn rescue_key(&self, key: KeyEvent) -> Option<KeyEvent> {
        if key.code == KeyCode::Char('\u{0002}') && key.modifiers.is_empty() {
            let mut out = key;
            out.code = KeyCode::Char('b');
            out.modifiers = KeyModifiers::CONTROL;
            return Some(out);
        }
        // Raw C0 FS (0x1C) / GS (0x1D) arriving without CONTROL modifier.
        if key.modifiers.is_empty() {
            if key.code == KeyCode::Char('\u{001c}') {
                let mut out = key;
                out.code = KeyCode::Char('\\');
                out.modifiers = KeyModifiers::CONTROL;
                return Some(out);
            }
            if key.code == KeyCode::Char('\u{001d}') {
                let mut out = key;
                out.code = KeyCode::Char(']');
                out.modifiers = KeyModifiers::CONTROL;
                return Some(out);
            }
        }
        // Crossterm's Unix legacy parser maps 0x1C (Ctrl+\) -> Ctrl+4 and
        // 0x1D (Ctrl+]) -> Ctrl+5 whenever KKP is not active (default iTerm2,
        // Apple Terminal, tmux without extended-keys, VTE, JetBrains, SSH).
        // Under macOS Chinese IME with KKP active, physical Ctrl+\ / Ctrl+[ /
        // Ctrl+] also arrive with localized punctuation (`、`, `【`, `】`).
        if key.modifiers == KeyModifiers::CONTROL {
            match key.code {
                KeyCode::Char('4') if !self.reserve_ctrl_4 => {
                    let mut out = key;
                    out.code = KeyCode::Char('\\');
                    return Some(out);
                }
                KeyCode::Char('、') => {
                    let mut out = key;
                    out.code = KeyCode::Char('\\');
                    return Some(out);
                }
                KeyCode::Char('5') | KeyCode::Char('】') => {
                    let mut out = key;
                    out.code = KeyCode::Char(']');
                    return Some(out);
                }
                KeyCode::Char('【') => {
                    let mut out = key;
                    out.code = KeyCode::Char('[');
                    return Some(out);
                }
                _ => {}
            }
        }
        if !self.delivery.benefits_from_rescue() {
            return None;
        }
        if !key.modifiers.is_empty() {
            return None;
        }
        if !matches!(key.code, KeyCode::Backspace | KeyCode::Delete) {
            return None;
        }
        let state = self.probe.snapshot();
        // Cmd wins per macOS convention: Cmd+Backspace (line-kill) is the
        // stronger action; almost no one holds Cmd+Opt simultaneously.
        let added = match (
            state.command && self.delivery.cmd.benefits_from_rescue(),
            state.option && self.delivery.opt.benefits_from_rescue(),
        ) {
            (true, _) => KeyModifiers::SUPER,
            (false, true) => KeyModifiers::ALT,
            _ => return None,
        };
        tracing::debug!(
            key.code = ?key.code,
            added.modifier = ?added,
            "key event rescued via OS modifier probe"
        );
        let mut out = key;
        out.modifiers |= added;
        Some(out)
    }

    /// Upgrade an [`Event`] in place, owning a fresh `Event::Key` only
    /// when a rescue actually fires.
    pub fn rescue<'a>(&self, ev: &'a Event) -> std::borrow::Cow<'a, Event> {
        if let Event::Key(k) = ev
            && let Some(upgraded) = self.rescue_key(*k)
        {
            return std::borrow::Cow::Owned(Event::Key(upgraded));
        }
        std::borrow::Cow::Borrowed(ev)
    }
}

impl KeyboardNormalizer<OsModifierProbe> {
    pub fn from_terminal_context() -> Self {
        let ctx = crate::terminal::terminal_context();
        Self {
            probe: OsModifierProbe,
            delivery: ctx.keyboard_capabilities().modifier_delivery,
            reserve_ctrl_4: ctx.brand.is_vscode_family() && !ctx.is_ssh && cfg!(target_os = "macos"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::ModifierFate;

    #[derive(Debug, Default, Clone, Copy)]
    struct MockProbe(ModifierState);

    impl ModifierProbe for MockProbe {
        fn snapshot(&self) -> ModifierState {
            self.0
        }
    }

    fn drops_both() -> ModifierDelivery {
        ModifierDelivery::new_for_test(ModifierFate::Dropped, ModifierFate::Dropped)
    }

    fn make(state: ModifierState, delivery: ModifierDelivery) -> KeyboardNormalizer<MockProbe> {
        KeyboardNormalizer::new(MockProbe(state), delivery)
    }

    fn bare(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn raw_ctrl_b_canonicalizes_without_modifier_probe() {
        let native = ModifierDelivery::new_for_test(ModifierFate::Native, ModifierFate::Native);
        let n = make(ModifierState::default(), native);
        let raw = KeyEvent::new(KeyCode::Char('\u{0002}'), KeyModifiers::NONE);
        let out = n.rescue_key(raw).expect("raw Ctrl+B must canonicalize");
        assert_eq!(out.code, KeyCode::Char('b'));
        assert_eq!(out.modifiers, KeyModifiers::CONTROL);
        assert!(!crate::input::key::is_text_input_key(&out));
        assert!(crate::key!('b', CONTROL).matches(&out));
    }

    #[test]
    fn cmd_backspace_upgrades_to_super() {
        let n = make(
            ModifierState {
                command: true,
                ..Default::default()
            },
            drops_both(),
        );
        let out = n.rescue_key(bare(KeyCode::Backspace)).unwrap();
        assert_eq!(out.modifiers, KeyModifiers::SUPER);
        assert_eq!(out.code, KeyCode::Backspace);
    }

    #[test]
    fn opt_backspace_upgrades_to_alt() {
        let n = make(
            ModifierState {
                option: true,
                ..Default::default()
            },
            drops_both(),
        );
        let out = n.rescue_key(bare(KeyCode::Backspace)).unwrap();
        assert_eq!(out.modifiers, KeyModifiers::ALT);
    }

    #[test]
    fn cmd_delete_upgrades_to_super() {
        let n = make(
            ModifierState {
                command: true,
                ..Default::default()
            },
            drops_both(),
        );
        let out = n.rescue_key(bare(KeyCode::Delete)).unwrap();
        assert_eq!(out.modifiers, KeyModifiers::SUPER);
    }

    #[test]
    fn cmd_takes_precedence_over_opt_when_both_held() {
        let n = make(
            ModifierState {
                command: true,
                option: true,
                ..Default::default()
            },
            drops_both(),
        );
        let out = n.rescue_key(bare(KeyCode::Backspace)).unwrap();
        assert_eq!(out.modifiers, KeyModifiers::SUPER);
    }

    #[test]
    fn no_modifier_held_skips_rescue() {
        let n = make(ModifierState::default(), drops_both());
        assert!(n.rescue_key(bare(KeyCode::Backspace)).is_none());
    }

    #[test]
    fn already_modified_event_skips_rescue() {
        let n = make(
            ModifierState {
                command: true,
                option: true,
                ..Default::default()
            },
            drops_both(),
        );
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::SHIFT);
        assert!(n.rescue_key(key).is_none());
    }

    #[test]
    fn non_deletion_keys_skip_rescue() {
        let n = make(
            ModifierState {
                command: true,
                option: true,
                ..Default::default()
            },
            drops_both(),
        );
        for code in [
            KeyCode::Char('a'),
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::Up,
            KeyCode::Char('v'),
        ] {
            assert!(
                n.rescue_key(bare(code)).is_none(),
                "rescue should not fire for {code:?}"
            );
        }
    }

    #[test]
    fn rescue_only_adds_modifier_for_dropped_axis() {
        // Cmd is Native, only Opt is Dropped → bare Backspace + Cmd held
        // must NOT be rescued (we'd be claiming a modifier the terminal
        // would have delivered).
        let opt_only = ModifierDelivery::new_for_test(ModifierFate::Native, ModifierFate::Dropped);
        let n = make(
            ModifierState {
                command: true,
                ..Default::default()
            },
            opt_only,
        );
        assert!(n.rescue_key(bare(KeyCode::Backspace)).is_none());
        // But Opt held should still rescue.
        let n = make(
            ModifierState {
                option: true,
                ..Default::default()
            },
            opt_only,
        );
        assert_eq!(
            n.rescue_key(bare(KeyCode::Backspace)).unwrap().modifiers,
            KeyModifiers::ALT
        );
    }

    #[test]
    fn legacy_ctrl_backslash_and_bracket_encodings_canonicalize() {
        let native = ModifierDelivery::new_for_test(ModifierFate::Native, ModifierFate::Native);
        let n = make(ModifierState::default(), native);

        // Crossterm legacy Unix parse of 0x1C (Ctrl+\) -> Ctrl+4.
        let legacy_bslash = n
            .rescue_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL))
            .expect("legacy 0x1C (Ctrl+4) must canonicalize to Ctrl+\\");
        assert!(crate::key!('\\', CONTROL).matches(&legacy_bslash));

        // Raw C0 0x1C without CONTROL modifier.
        let raw_fs = n
            .rescue_key(bare(KeyCode::Char('\u{001c}')))
            .expect("raw FS must canonicalize to Ctrl+\\");
        assert!(crate::key!('\\', CONTROL).matches(&raw_fs));

        // Chinese Pinyin IME under KKP (`、` key with Ctrl).
        let ime_bslash = n
            .rescue_key(KeyEvent::new(KeyCode::Char('、'), KeyModifiers::CONTROL))
            .expect("Ctrl+、 must canonicalize to Ctrl+\\");
        assert!(crate::key!('\\', CONTROL).matches(&ime_bslash));

        // Crossterm legacy Unix parse of 0x1D (Ctrl+]) -> Ctrl+5, raw GS, and IME brackets.
        let legacy_rbracket = n
            .rescue_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL))
            .expect("legacy 0x1D (Ctrl+5) must canonicalize to Ctrl+]");
        assert!(crate::key!(']', CONTROL).matches(&legacy_rbracket));

        let raw_gs = n
            .rescue_key(bare(KeyCode::Char('\u{001d}')))
            .expect("raw GS must canonicalize to Ctrl+]");
        assert!(crate::key!(']', CONTROL).matches(&raw_gs));

        let ime_lbracket = n
            .rescue_key(KeyEvent::new(KeyCode::Char('【'), KeyModifiers::CONTROL))
            .expect("Ctrl+【 must canonicalize to Ctrl+[");
        assert!(crate::key!('[', CONTROL).matches(&ime_lbracket));

        let ime_rbracket = n
            .rescue_key(KeyEvent::new(KeyCode::Char('】'), KeyModifiers::CONTROL))
            .expect("Ctrl+】 must canonicalize to Ctrl+]");
        assert!(crate::key!(']', CONTROL).matches(&ime_rbracket));
    }

    #[test]
    fn reserved_ctrl_4_stays_untouched_for_local_macos_vscode() {
        let native = ModifierDelivery::new_for_test(ModifierFate::Native, ModifierFate::Native);
        let n = make(ModifierState::default(), native).with_reserve_ctrl_4(true);
        assert!(
            n.rescue_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL))
                .is_none(),
            "Ctrl+4 must stay reserved for ToggleQueue on local macOS VS Code"
        );
        // Raw FS and Chinese IME Ctrl+、 still canonicalize to Ctrl+\.
        let raw_fs = n.rescue_key(bare(KeyCode::Char('\u{001c}'))).unwrap();
        assert!(crate::key!('\\', CONTROL).matches(&raw_fs));
    }
}
