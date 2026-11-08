//! Input event to shortcut token, the vocabulary of `[Controls]`.
//!
//! Ported from `upstream/qimgv/shortcutbuilder.cpp` (`fromEventNativeScanCode`,
//! `processWheelEvent`, `processMouseEvent`, `modifierKeys`) and the Linux table in
//! `upstream/qimgv/utils/inputmap.cpp:146-262`. Toolkit-free so it can be tested without a
//! display; the GTK glue lives in the binary.

/// Ctrl, Alt and Shift only. Callers must drop every other modifier bit (NumLock, CapsLock,
/// Super) first: upstream's alternate-character rule compares modifiers for equality.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Self = Self { ctrl: false, alt: false, shift: false };

    /// Upstream iterates a `QMap<QString, modifier>`, so names come out sorted:
    /// `Alt+`, `Ctrl+`, `Shift+`.
    fn prefix(self) -> String {
        let mut out = String::new();
        if self.alt {
            out.push_str("Alt+");
        }
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out
    }
}

/// Key name for an X11/xkb keycode (evdev code + 8), as `InputMap::keys()` on Linux.
pub fn key_name(keycode: u32) -> Option<&'static str> {
    KEYMAP.iter().find(|(code, _)| *code == keycode).map(|(_, name)| *name)
}

/// `fromEventNativeScanCode`. `text` is the character the key produced with the current
/// modifiers (GTK: `keyval_to_unicode` of the event keyval), `None` when it produced none.
pub fn key_token(keycode: u32, text: Option<char>, mods: Modifiers) -> Option<String> {
    let name = key_name(keycode)?;
    let shift_only = mods == Modifiers { shift: true, ..Modifiers::NONE };
    if shift_only {
        if let Some(c) = text {
            let printable = !c.is_control();
            if printable && !c.is_alphabetic() && !c.is_whitespace() {
                return Some(c.to_string());
            }
        }
    }
    Some(format!("{}{name}", mods.prefix()))
}

/// `processWheelEvent`. Deltas use GTK's sign convention (positive `dy` scrolls down);
/// only the sign matters. A nonzero horizontal delta overrides the vertical one.
pub fn wheel_token(dx: f64, dy: f64, mods: Modifiers) -> Option<String> {
    let direction = |delta: f64| {
        if delta > 0.0 {
            Some("WheelDown")
        } else if delta < 0.0 {
            Some("WheelUp")
        } else {
            None
        }
    };
    let name = direction(dx).or_else(|| direction(dy))?;
    Some(format!("{}{name}", mods.prefix()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickKind {
    Press,
    Release,
    DoubleClick,
}

/// `processMouseEvent`. `button` uses X11/GDK numbering: 1 left, 2 middle, 3 right,
/// 8 back, 9 forward. Right fires on release, every other button on press.
pub fn mouse_token(button: u32, kind: ClickKind, mods: Modifiers) -> Option<String> {
    let name = match button {
        1 => "LMB",
        3 => "RMB",
        2 => "MiddleButton",
        8 => "XButton1",
        9 => "XButton2",
        _ => return None,
    };
    let token = format!("{}{name}", mods.prefix());
    match kind {
        ClickKind::DoubleClick => Some(format!("{token}_DoubleClick")),
        ClickKind::Press if button != 3 => Some(token),
        ClickKind::Release if button == 3 => Some(token),
        _ => None,
    }
}

const KEYMAP: &[(u32, &str)] = &[
    // row 1
    (9, "Esc"),
    (67, "F1"),
    (68, "F2"),
    (69, "F3"),
    (70, "F4"),
    (71, "F5"),
    (72, "F6"),
    (73, "F7"),
    (74, "F8"),
    (75, "F9"),
    (76, "F10"),
    (95, "F11"),
    (96, "F12"),
    (107, "Print"),
    (78, "ScrollLock"),
    (127, "Pause"),
    // row 2
    (49, "`"),
    (10, "1"),
    (11, "2"),
    (12, "3"),
    (13, "4"),
    (14, "5"),
    (15, "6"),
    (16, "7"),
    (17, "8"),
    (18, "9"),
    (19, "0"),
    (20, "-"),
    (21, "="),
    (22, "Backspace"),
    (118, "Ins"),
    (110, "Home"),
    (112, "PgUp"),
    // row 3
    (23, "Tab"),
    (24, "Q"),
    (25, "W"),
    (26, "E"),
    (27, "R"),
    (28, "T"),
    (29, "Y"),
    (30, "U"),
    (31, "I"),
    (32, "O"),
    (33, "P"),
    (34, "["),
    (35, "]"),
    (36, "Enter"),
    (119, "Del"),
    (115, "End"),
    (117, "PgDown"),
    // row 4
    (66, "CapsLock"),
    (38, "A"),
    (39, "S"),
    (40, "D"),
    (41, "F"),
    (42, "G"),
    (43, "H"),
    (44, "J"),
    (45, "K"),
    (46, "L"),
    (47, ";"),
    (48, "'"),
    (51, "\\"),
    // row 5
    (52, "Z"),
    (53, "X"),
    (54, "C"),
    (55, "V"),
    (56, "B"),
    (57, "N"),
    (58, "M"),
    (59, ","),
    (60, "."),
    (61, "/"),
    (111, "Up"),
    // row 6
    (65, "Space"),
    (135, "Menu"),
    (113, "Left"),
    (116, "Down"),
    (114, "Right"),
    // numpad
    (77, "NumLock"),
    (106, "/"),
    (63, "*"),
    (82, "-"),
    (79, "7"),
    (80, "8"),
    (81, "9"),
    (86, "+"),
    (83, "4"),
    (84, "5"),
    (85, "6"),
    (87, "1"),
    (88, "2"),
    (89, "3"),
    (104, "Enter"),
    (90, "0"),
    (91, "."),
    // special
    (151, "Wake Up"),
    (94, "<"),
    (166, "PgBack"),
    (167, "PgForward"),
];

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: Modifiers = Modifiers { ctrl: false, alt: false, shift: true };
    const CTRL: Modifiers = Modifiers { ctrl: true, alt: false, shift: false };

    // Keycodes and texts below were observed from GTK4 key events on Hyprland 0.56.2 for
    // keys injected with `hyprctl dispatch sendshortcut` (2026-11-08); expected tokens
    // follow upstream's ShortcutBuilder rules.

    #[test]
    fn plain_keys() {
        assert_eq!(key_token(12, Some('3'), Modifiers::NONE).as_deref(), Some("3"));
        assert_eq!(key_token(114, None, Modifiers::NONE).as_deref(), Some("Right"));
        assert_eq!(key_token(68, None, Modifiers::NONE).as_deref(), Some("F2"));
        assert_eq!(key_token(49, Some('`'), Modifiers::NONE).as_deref(), Some("`"));
        assert_eq!(key_token(119, Some('\u{7f}'), Modifiers::NONE).as_deref(), Some("Del"));
        assert_eq!(key_token(9, Some('\u{1b}'), Modifiers::NONE).as_deref(), Some("Esc"));
        assert_eq!(key_token(135, None, Modifiers::NONE).as_deref(), Some("Menu"));
        assert_eq!(key_token(36, Some('\r'), Modifiers::NONE).as_deref(), Some("Enter"));
        assert_eq!(key_token(65, Some(' '), Modifiers::NONE).as_deref(), Some("Space"));
        assert_eq!(key_token(86, Some('+'), Modifiers::NONE).as_deref(), Some("+"));
    }

    #[test]
    fn shift_with_punctuation_uses_the_typed_character() {
        assert_eq!(key_token(21, Some('+'), SHIFT).as_deref(), Some("+"));
        assert_eq!(key_token(10, Some('!'), SHIFT).as_deref(), Some("!"));
    }

    #[test]
    fn shift_with_letters_space_or_nonprintables_keeps_the_prefix() {
        assert_eq!(key_token(41, Some('F'), SHIFT).as_deref(), Some("Shift+F"));
        assert_eq!(key_token(111, None, SHIFT).as_deref(), Some("Shift+Up"));
        assert_eq!(key_token(119, Some('\u{7f}'), SHIFT).as_deref(), Some("Shift+Del"));
        assert_eq!(key_token(65, Some(' '), SHIFT).as_deref(), Some("Shift+Space"));
    }

    #[test]
    fn modifier_order_is_alphabetical() {
        let all = Modifiers { ctrl: true, alt: true, shift: true };
        assert_eq!(key_token(54, Some('C'), all).as_deref(), Some("Alt+Ctrl+Shift+C"));
        let ctrl_shift = Modifiers { ctrl: true, alt: false, shift: true };
        assert_eq!(key_token(54, Some('C'), ctrl_shift).as_deref(), Some("Ctrl+Shift+C"));
        assert_eq!(key_token(21, Some('='), CTRL).as_deref(), Some("Ctrl+="));
        assert_eq!(key_token(21, Some('+'), ctrl_shift).as_deref(), Some("Ctrl+Shift+="));
    }

    #[test]
    fn modifier_and_unknown_keys_produce_nothing() {
        for code in [37, 50, 62, 64, 105, 108, 133, 134, 250] {
            assert_eq!(key_token(code, None, Modifiers::NONE), None, "keycode {code}");
        }
    }

    #[test]
    fn wheel_tokens() {
        assert_eq!(wheel_token(0.0, 1.0, Modifiers::NONE).as_deref(), Some("WheelDown"));
        assert_eq!(wheel_token(0.0, -0.25, Modifiers::NONE).as_deref(), Some("WheelUp"));
        assert_eq!(wheel_token(0.0, -1.0, CTRL).as_deref(), Some("Ctrl+WheelUp"));
        assert_eq!(wheel_token(0.0, 0.0, Modifiers::NONE), None);
        assert_eq!(wheel_token(-1.0, 1.0, Modifiers::NONE).as_deref(), Some("WheelUp"));
    }

    #[test]
    fn mouse_tokens() {
        assert_eq!(mouse_token(1, ClickKind::Press, Modifiers::NONE).as_deref(), Some("LMB"));
        assert_eq!(mouse_token(1, ClickKind::Release, Modifiers::NONE), None);
        assert_eq!(mouse_token(3, ClickKind::Press, Modifiers::NONE), None);
        assert_eq!(mouse_token(3, ClickKind::Release, Modifiers::NONE).as_deref(), Some("RMB"));
        assert_eq!(
            mouse_token(1, ClickKind::DoubleClick, Modifiers::NONE).as_deref(),
            Some("LMB_DoubleClick")
        );
        assert_eq!(mouse_token(2, ClickKind::Press, Modifiers::NONE).as_deref(), Some("MiddleButton"));
        assert_eq!(mouse_token(8, ClickKind::Press, Modifiers::NONE).as_deref(), Some("XButton1"));
        assert_eq!(mouse_token(9, ClickKind::Press, CTRL).as_deref(), Some("Ctrl+XButton2"));
        assert_eq!(mouse_token(4, ClickKind::Press, Modifiers::NONE), None);
    }
}
