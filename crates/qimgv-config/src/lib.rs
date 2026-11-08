//! Lane A, milestone M2: QSettings reader, typed settings and the shortcut registry.
//!
//! Compatibility default (reversible): the user's existing `~/.config/qimgv` files are read
//! and never written.

pub mod ini;
pub mod input;
pub mod scripts;
pub mod settings;
pub mod shortcuts;
pub mod writer;

pub use ini::IniFile;
pub use input::{ClickKind, Modifiers};
pub use settings::{Config, PanelPosition, SavedState, Settings, Theme};
pub use shortcuts::{Binding, Shortcuts};

#[cfg(test)]
mod live_bindings {
    //! Every binding of a snapshot of the user's `[Controls]` line (2026-11-08) is fed
    //! through the event translator as a synthetic event and must dispatch the action
    //! named in the raw config text.

    use super::input::{key_name, key_token, mouse_token, wheel_token};
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/qimgv.conf");

    /// The raw `"action=keys"` entries, split independently of the INI reader.
    fn raw_entries() -> Vec<(String, String)> {
        let line = FIXTURE.lines().find(|l| l.starts_with("shortcuts=")).unwrap();
        line["shortcuts=".len()..]
            .trim_matches('"')
            .split("\", \"")
            .map(|entry| {
                let (action, keys) = entry.split_once('=').unwrap();
                let keys = keys.strip_suffix("eq").map_or(keys.to_owned(), |p| format!("{p}="));
                (action.to_owned(), keys)
            })
            .collect()
    }

    fn split_modifiers(token: &str) -> (Modifiers, &str) {
        let mut mods = Modifiers::NONE;
        let mut rest = token;
        for (prefix, flag) in [("Alt+", 0), ("Ctrl+", 1), ("Shift+", 2)] {
            if rest.len() > prefix.len() && rest.starts_with(prefix) {
                rest = &rest[prefix.len()..];
                match flag {
                    0 => mods.alt = true,
                    1 => mods.ctrl = true,
                    _ => mods.shift = true,
                }
            }
        }
        (mods, rest)
    }

    /// Builds the event a user would produce for `token` and translates it back.
    fn translate(token: &str) -> Option<String> {
        let (mods, key) = split_modifiers(token);
        match key {
            "WheelUp" => return wheel_token(0.0, -1.0, mods),
            "WheelDown" => return wheel_token(0.0, 1.0, mods),
            _ => {}
        }
        let (button_name, double) = match key.strip_suffix("_DoubleClick") {
            Some(name) => (name, true),
            None => (key, false),
        };
        let button = match button_name {
            "LMB" => Some(1),
            "MiddleButton" => Some(2),
            "RMB" => Some(3),
            "XButton1" => Some(8),
            "XButton2" => Some(9),
            _ => None,
        };
        if let Some(button) = button {
            let kind = match (double, button) {
                (true, _) => ClickKind::DoubleClick,
                (false, 3) => ClickKind::Release,
                (false, _) => ClickKind::Press,
            };
            return mouse_token(button, kind, mods);
        }
        let keycode = (8..256).find(|code| key_name(*code) == Some(key))?;
        let text = (key.chars().count() == 1).then(|| key.chars().next().unwrap());
        key_token(keycode, text, mods)
    }

    #[test]
    fn every_live_binding_dispatches_its_action() {
        let ini = IniFile::parse(FIXTURE.as_bytes());
        let shortcuts = Shortcuts::from_ini(&ini);
        let entries = raw_entries();
        assert_eq!(entries.len(), 72, "snapshot size");
        let mut checked = 0;
        for (index, (action, keys)) in entries.iter().enumerate() {
            // A later entry with the same keys overrides this one.
            if entries[index + 1..].iter().any(|(_, later)| later == keys) {
                continue;
            }
            let token = translate(keys).unwrap_or_else(|| panic!("no event produces {keys:?}"));
            assert_eq!(&token, keys, "translator round trip");
            let binding = shortcuts.get(&token).unwrap_or_else(|| panic!("{token} unbound"));
            assert_eq!(&binding.name(), action, "{token}");
            checked += 1;
        }
        assert_eq!(checked, shortcuts.len());
    }
}
