// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! What a key press sends to the shell: the bytes a terminal writes for it (xterm's), in the
//! cursor mode the program in it asked for.

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

/// The xterm modifier parameter (`1 + shift + 2·alt + 4·ctrl`), when any of them is held.
fn modifier_param(keystroke: &Keystroke) -> Option<u8> {
    let m = &keystroke.modifiers;
    let value = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    (value > 1).then_some(value)
}

/// `CSI <n> ~` keys (Insert, Delete, Page Up/Down, F5–F12), with their modifiers.
fn tilde(n: u8, keystroke: &Keystroke) -> Vec<u8> {
    match modifier_param(keystroke) {
        Some(m) => format!("\x1b[{n};{m}~").into_bytes(),
        None => format!("\x1b[{n}~").into_bytes(),
    }
}

/// Cursor keys and Home/End: `CSI 1;<m> <c>` with modifiers, else `SS3 <c>` in the application
/// cursor mode or `CSI <c>`.
fn cursor(c: char, keystroke: &Keystroke, mode: TermMode) -> Vec<u8> {
    match modifier_param(keystroke) {
        Some(m) => format!("\x1b[1;{m}{c}").into_bytes(),
        None if mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{c}").into_bytes(),
        None => format!("\x1b[{c}").into_bytes(),
    }
}

/// The bytes for `keystroke`, or `None` for a key that sends nothing (a modifier alone).
pub(crate) fn bytes(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    let key = keystroke.key.as_str();
    let alt_prefix = |mut bytes: Vec<u8>| {
        if m.alt && !m.control {
            bytes.insert(0, 0x1b);
        }
        bytes
    };
    let named = match key {
        "enter" => Some(alt_prefix(b"\r".to_vec())),
        "backspace" if m.control => Some(alt_prefix(vec![0x08])),
        "backspace" => Some(alt_prefix(vec![0x7f])),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(vec![0x1b]),
        "up" => Some(cursor('A', keystroke, mode)),
        "down" => Some(cursor('B', keystroke, mode)),
        "right" => Some(cursor('C', keystroke, mode)),
        "left" => Some(cursor('D', keystroke, mode)),
        "home" => Some(cursor('H', keystroke, mode)),
        "end" => Some(cursor('F', keystroke, mode)),
        "insert" => Some(tilde(2, keystroke)),
        "delete" => Some(tilde(3, keystroke)),
        "pageup" => Some(tilde(5, keystroke)),
        "pagedown" => Some(tilde(6, keystroke)),
        "f1" | "f2" | "f3" | "f4" => {
            let c = (b'P' + (key.as_bytes()[1] - b'1')) as char;
            Some(match modifier_param(keystroke) {
                Some(p) => format!("\x1b[1;{p}{c}").into_bytes(),
                None => format!("\x1bO{c}").into_bytes(),
            })
        }
        "f5" => Some(tilde(15, keystroke)),
        "f6" => Some(tilde(17, keystroke)),
        "f7" => Some(tilde(18, keystroke)),
        "f8" => Some(tilde(19, keystroke)),
        "f9" => Some(tilde(20, keystroke)),
        "f10" => Some(tilde(21, keystroke)),
        "f11" => Some(tilde(23, keystroke)),
        "f12" => Some(tilde(24, keystroke)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    // Ctrl with a letter or one of @[\]^_ and space: the C0 control character. Ctrl+Alt is AltGr
    // on Windows keyboards, which types a character instead (below).
    if m.control && !m.alt {
        let ch = if key == "space" {
            ' '
        } else {
            key.chars().next()?
        };
        let control = match ch.to_ascii_lowercase() {
            c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
            ' ' | '@' | '2' => Some(0),
            '[' | '3' => Some(0x1b),
            '\\' | '4' => Some(0x1c),
            ']' | '5' => Some(0x1d),
            '^' | '6' => Some(0x1e),
            '_' | '-' | '7' => Some(0x1f),
            _ => None,
        };
        if key.chars().count() == 1 || key == "space" {
            return control.map(|c| vec![c]);
        }
    }
    let text = keystroke
        .key_char
        .clone()
        .or_else(|| (key == "space").then(|| " ".to_owned()))?;
    Some(alt_prefix(text.into_bytes()))
}

/// Pasted text as the shell reads it: line ends as Enter, inside bracketed-paste marks when the
/// program asked for them (so it doesn't run each line as it arrives).
pub(crate) fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // A paste must not end the bracket itself.
        let text = text.replace("\x1b[201~", "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn key(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char: key_char.map(str::to_owned),
        }
    }
    const NONE: Modifiers = Modifiers {
        control: false,
        alt: false,
        shift: false,
        platform: false,
        function: false,
    };
    const CTRL: Modifiers = Modifiers {
        control: true,
        ..NONE
    };
    const ALT: Modifiers = Modifiers { alt: true, ..NONE };

    #[test]
    fn typed_characters_and_named_keys() {
        let normal = TermMode::empty();
        assert_eq!(
            bytes(&key("a", Some("a"), NONE), normal),
            Some(b"a".to_vec())
        );
        assert_eq!(
            bytes(&key("é", Some("é"), NONE), normal),
            Some("é".as_bytes().to_vec())
        );
        assert_eq!(
            bytes(&key("enter", None, NONE), normal),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            bytes(&key("backspace", None, NONE), normal),
            Some(vec![0x7f])
        );
        assert_eq!(
            bytes(&key("up", None, NONE), normal),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            bytes(&key("up", None, NONE), TermMode::APP_CURSOR),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            bytes(&key("left", None, CTRL), normal),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            bytes(&key("delete", None, NONE), normal),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            bytes(&key("f1", None, NONE), normal),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            bytes(&key("f5", None, NONE), normal),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(bytes(&key("shift", None, NONE), normal), None);
    }

    #[test]
    fn control_alt_and_altgr() {
        let normal = TermMode::empty();
        assert_eq!(bytes(&key("c", None, CTRL), normal), Some(vec![3]));
        assert_eq!(bytes(&key("[", None, CTRL), normal), Some(vec![0x1b]));
        assert_eq!(bytes(&key("space", None, CTRL), normal), Some(vec![0]));
        assert_eq!(
            bytes(&key("b", Some("b"), ALT), normal),
            Some(b"\x1bb".to_vec())
        );
        // AltGr+Q on a German keyboard types @.
        let altgr = Modifiers {
            control: true,
            alt: true,
            ..NONE
        };
        assert_eq!(
            bytes(&key("q", Some("@"), altgr), normal),
            Some(b"@".to_vec())
        );
    }

    #[test]
    fn pastes_end_lines_with_enter_and_bracket_when_asked() {
        assert_eq!(paste("a\r\nb\n", TermMode::empty()), b"a\rb\r".to_vec());
        assert_eq!(
            paste("x\x1b[201~y", TermMode::BRACKETED_PASTE),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }
}
