//! Shortcut registry: `[Controls] shortcuts` of `qimgv.conf`, keyed by input token.
//!
//! Mirrors `Settings::readShortcuts` (`upstream/qimgv/settings.cpp:639-653`) and
//! `ActionManager` validation and defaults (`upstream/qimgv/components/actionmanager/
//! actionmanager.cpp:20-98,103-107,240-262`). The version-upgrade remapping
//! (`adjustFromVersion`) is not ported: it only runs when `lastVer*` is older than the
//! running build, and it writes the config.

use std::collections::BTreeMap;

use qimgv_core::Action;

use crate::ini::IniFile;

/// What a token runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Action(Action),
    /// `s:<name>` with a script of that name present in `[Scripts]`.
    Script(String),
}

impl Binding {
    pub fn name(&self) -> String {
        match self {
            Self::Action(action) => action.as_str().to_owned(),
            Self::Script(name) => format!("s:{name}"),
        }
    }
}

/// Token to binding. A token is the string upstream's `ShortcutBuilder` produces, such as
/// `Ctrl+Shift+C`, `WheelUp` or `LMB_DoubleClick`; a binding for `=` is stored as `=`
/// (upstream writes it as `eq`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shortcuts {
    map: BTreeMap<String, Binding>,
}

impl Shortcuts {
    /// Reads `Controls/shortcuts`; falls back to upstream defaults when no valid entry
    /// remains, as `ActionManager::initShortcuts` does.
    pub fn from_ini(ini: &IniFile) -> Self {
        let scripts = script_names(ini);
        let mut map = BTreeMap::new();
        for entry in ini.string_list("Controls/shortcuts") {
            let parts: Vec<&str> = entry.split('=').collect();
            // Upstream indexes pair[1] unchecked; an entry without '=' would be out of
            // bounds there, so it is skipped here.
            let [name, keys, ..] = parts[..] else {
                continue;
            };
            if name.is_empty() || keys.is_empty() {
                continue;
            }
            let keys = match keys.strip_suffix("eq") {
                Some(prefix) => format!("{prefix}="),
                None => keys.to_owned(),
            };
            if let Some(binding) = validate(name, &scripts) {
                map.insert(keys, binding);
            }
        }
        if map.is_empty() {
            return Self::defaults();
        }
        Self { map }
    }

    /// `ActionManager::initDefaults` for Linux.
    pub fn defaults() -> Self {
        let map = DEFAULTS
            .iter()
            .filter_map(|(keys, name)| {
                Some(((*keys).to_owned(), Binding::Action(Action::from_name(name)?)))
            })
            .collect();
        Self { map }
    }

    pub fn get(&self, token: &str) -> Option<&Binding> {
        self.map.get(token)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Binding)> {
        self.map.iter().map(|(keys, binding)| (keys.as_str(), binding))
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// `ActionManager::validateAction`.
fn validate(name: &str, scripts: &[String]) -> Option<Binding> {
    if let Some(action) = Action::from_name(name) {
        return Some(Binding::Action(action));
    }
    let script = name.strip_prefix("s:")?;
    scripts
        .iter()
        .any(|s| s == script)
        .then(|| Binding::Script(script.to_owned()))
}

/// Script names from the `[Scripts]` array (`script/size`, `script/N/name`), as
/// `Settings::readScripts` reads them.
pub fn script_names(ini: &IniFile) -> Vec<String> {
    let size = ini.int_or("Scripts/script/size", 0).max(0);
    (1..=size)
        .filter_map(|i| ini.string(&format!("Scripts/script/{i}/name")))
        .filter(|name| !name.is_empty())
        .collect()
}

const DEFAULTS: &[(&str, &str)] = &[
    ("Right", "nextImage"),
    ("Left", "prevImage"),
    ("XButton2", "nextImage"),
    ("XButton1", "prevImage"),
    ("WheelDown", "nextImage"),
    ("WheelUp", "prevImage"),
    ("F", "toggleFullscreen"),
    ("F11", "toggleFullscreen"),
    ("LMB_DoubleClick", "toggleFullscreen"),
    ("MiddleButton", "exit"),
    ("Space", "toggleFitMode"),
    ("1", "fitWindow"),
    ("2", "fitWidth"),
    ("3", "fitNormal"),
    ("4", "fitWindowStretch"),
    ("R", "resize"),
    ("H", "flipH"),
    ("V", "flipV"),
    ("Ctrl+R", "rotateRight"),
    ("Ctrl+L", "rotateLeft"),
    ("Ctrl+WheelUp", "zoomInCursor"),
    ("Ctrl+WheelDown", "zoomOutCursor"),
    ("=", "zoomIn"),
    ("Ctrl+=", "zoomIn"),
    ("+", "zoomIn"),
    ("Ctrl++", "zoomIn"),
    ("-", "zoomOut"),
    ("Ctrl+-", "zoomOut"),
    ("Ctrl+Down", "zoomOut"),
    ("Ctrl+Up", "zoomIn"),
    ("Up", "scrollUp"),
    ("Down", "scrollDown"),
    ("Ctrl+O", "open"),
    ("Ctrl+S", "save"),
    ("Ctrl+Shift+S", "saveAs"),
    ("Ctrl+W", "setWallpaper"),
    ("X", "crop"),
    ("Ctrl+P", "print"),
    ("Alt+X", "exit"),
    ("Ctrl+Q", "exit"),
    ("Esc", "closeFullScreenOrExit"),
    ("Del", "moveToTrash"),
    ("Shift+Del", "removeFile"),
    ("C", "copyFile"),
    ("M", "moveFile"),
    ("Home", "jumpToFirst"),
    ("End", "jumpToLast"),
    ("Ctrl+Right", "seekVideoForward"),
    ("Ctrl+Left", "seekVideoBackward"),
    (",", "frameStepBack"),
    (".", "frameStep"),
    ("Enter", "folderView"),
    ("Backspace", "folderView"),
    ("F5", "reloadImage"),
    ("Ctrl+C", "copyFileClipboard"),
    ("Ctrl+Shift+C", "copyPathClipboard"),
    ("F2", "renameFile"),
    ("RMB", "contextMenu"),
    ("Menu", "contextMenu"),
    ("I", "toggleImageInfo"),
    ("Ctrl+`", "toggleShuffle"),
    ("Ctrl+D", "showInDirectory"),
    ("`", "toggleSlideshow"),
    ("Ctrl+Z", "discardEdits"),
    ("Shift+Right", "nextDirectory"),
    ("Shift+Left", "prevDirectory"),
    ("Shift+F", "toggleFullscreenInfoBar"),
    ("Ctrl+V", "pasteFile"),
    ("P", "openSettings"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcuts(controls: &str) -> Shortcuts {
        Shortcuts::from_ini(&IniFile::parse(format!("[Controls]\nshortcuts={controls}\n").as_bytes()))
    }

    fn action(s: &Shortcuts, token: &str) -> Option<String> {
        s.get(token).map(Binding::name)
    }

    #[test]
    fn eq_suffix_means_equals_sign() {
        let s = shortcuts(r#""zoomIn=eq", "zoomIn=Ctrl+eq""#);
        assert_eq!(action(&s, "=").as_deref(), Some("zoomIn"));
        assert_eq!(action(&s, "Ctrl+=").as_deref(), Some("zoomIn"));
    }

    #[test]
    fn last_duplicate_key_wins() {
        let s = shortcuts(r#""nextImage=Right", "prevImage=Right""#);
        assert_eq!(action(&s, "Right").as_deref(), Some("prevImage"));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn unknown_actions_and_missing_scripts_are_dropped() {
        let s = shortcuts(r#""bogus=A", "s:none=B", "exit=Ctrl+Q""#);
        assert_eq!(s.len(), 1);
        assert_eq!(action(&s, "Ctrl+Q").as_deref(), Some("exit"));
    }

    #[test]
    fn scripts_present_in_config_are_valid() {
        let ini = IniFile::parse(
            b"[Controls]\nshortcuts=\"s:edit=E\"\n[Scripts]\nscript\\1\\name=edit\nscript\\size=1\n",
        );
        let s = Shortcuts::from_ini(&ini);
        assert_eq!(s.get("E"), Some(&Binding::Script("edit".into())));
    }

    #[test]
    fn punctuation_keys_survive_list_parsing() {
        let s = shortcuts(r#""frameStepBack=,", "frameStep=.", "zoomIn=Ctrl++", "toggleShuffle=Ctrl+`""#);
        assert_eq!(action(&s, ",").as_deref(), Some("frameStepBack"));
        assert_eq!(action(&s, ".").as_deref(), Some("frameStep"));
        assert_eq!(action(&s, "Ctrl++").as_deref(), Some("zoomIn"));
        assert_eq!(action(&s, "Ctrl+`").as_deref(), Some("toggleShuffle"));
    }

    #[test]
    fn empty_or_all_invalid_list_uses_defaults() {
        let d = Shortcuts::defaults();
        assert_eq!(shortcuts(r#""bogus=A""#), d);
        assert_eq!(Shortcuts::from_ini(&IniFile::default()), d);
        assert_eq!(action(&d, "P").as_deref(), Some("openSettings"));
        assert_eq!(d.len(), DEFAULTS.len());
    }
}
