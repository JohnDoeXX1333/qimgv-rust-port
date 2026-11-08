//! Action registry shared by every lane.
//!
//! The names and their spelling are taken verbatim from the upstream registry in
//! `qimgv/utils/actions.cpp` at commit 3127a2d. Config parsing (M2) and the shortcut
//! registry key on these exact strings, so a rename here is a compatibility break.

use std::fmt;
use std::str::FromStr;

macro_rules! actions {
    ($( $variant:ident => $name:literal ),* $(,)?) => {
        /// Every action name accepted by upstream's registry.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Action {
            $( $variant, )*
        }

        impl Action {
            /// All actions in upstream registration order.
            pub const ALL: &'static [Action] = &[ $( Action::$variant, )* ];

            /// The exact name used in `qimgv.conf` and in the action registry.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Action::$variant => $name, )*
                }
            }

            /// Parses an upstream action name. Unknown names, including the `s:<script>`
            /// form, are rejected; script actions are not part of the registry.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $( $name => Some(Action::$variant), )*
                    _ => None,
                }
            }
        }
    };
}

actions! {
    NextImage => "nextImage",
    PrevImage => "prevImage",
    ToggleFullscreen => "toggleFullscreen",
    FitWindow => "fitWindow",
    FitWidth => "fitWidth",
    FitNormal => "fitNormal",
    FitWindowStretch => "fitWindowStretch",
    ToggleFitMode => "toggleFitMode",
    Resize => "resize",
    RotateRight => "rotateRight",
    RotateLeft => "rotateLeft",
    ScrollUp => "scrollUp",
    ScrollDown => "scrollDown",
    ScrollLeft => "scrollLeft",
    ScrollRight => "scrollRight",
    ZoomIn => "zoomIn",
    ZoomOut => "zoomOut",
    ZoomInCursor => "zoomInCursor",
    ZoomOutCursor => "zoomOutCursor",
    Open => "open",
    Save => "save",
    SaveAs => "saveAs",
    SetWallpaper => "setWallpaper",
    Crop => "crop",
    RemoveFile => "removeFile",
    CopyFile => "copyFile",
    MoveFile => "moveFile",
    JumpToFirst => "jumpToFirst",
    JumpToLast => "jumpToLast",
    OpenSettings => "openSettings",
    CloseFullScreenOrExit => "closeFullScreenOrExit",
    Exit => "exit",
    FlipH => "flipH",
    FlipV => "flipV",
    FolderView => "folderView",
    PauseVideo => "pauseVideo",
    FrameStep => "frameStep",
    FrameStepBack => "frameStepBack",
    DocumentView => "documentView",
    ToggleFolderView => "toggleFolderView",
    MoveToTrash => "moveToTrash",
    ReloadImage => "reloadImage",
    CopyFileClipboard => "copyFileClipboard",
    CopyPathClipboard => "copyPathClipboard",
    RenameFile => "renameFile",
    ContextMenu => "contextMenu",
    ToggleTransparencyGrid => "toggleTransparencyGrid",
    SortByName => "sortByName",
    SortByTime => "sortByTime",
    SortBySize => "sortBySize",
    ToggleImageInfo => "toggleImageInfo",
    ToggleShuffle => "toggleShuffle",
    ToggleScalingFilter => "toggleScalingFilter",
    ToggleMute => "toggleMute",
    VolumeUp => "volumeUp",
    VolumeDown => "volumeDown",
    ToggleSlideshow => "toggleSlideshow",
    ShowInDirectory => "showInDirectory",
    GoUp => "goUp",
    DiscardEdits => "discardEdits",
    NextDirectory => "nextDirectory",
    PrevDirectory => "prevDirectory",
    SeekVideoForward => "seekVideoForward",
    SeekVideoBackward => "seekVideoBackward",
    LockZoom => "lockZoom",
    LockView => "lockView",
    Print => "print",
    ToggleFullscreenInfoBar => "toggleFullscreenInfoBar",
    PasteFile => "pasteFile",
}

/// Returned when a string is not an upstream action name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownAction(pub String);

impl fmt::Display for UnknownAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown action: {}", self.0)
    }
}

impl std::error::Error for UnknownAction {}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Action {
    type Err = UnknownAction;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Action::from_name(s).ok_or_else(|| UnknownAction(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upstream registry at `qimgv/utils/actions.cpp:24-104`, deduplicated in
    /// registration order (`folderView` is inserted twice upstream).
    const UPSTREAM_NAMES: &[&str] = &[
        "nextImage",
        "prevImage",
        "toggleFullscreen",
        "fitWindow",
        "fitWidth",
        "fitNormal",
        "fitWindowStretch",
        "toggleFitMode",
        "resize",
        "rotateRight",
        "rotateLeft",
        "scrollUp",
        "scrollDown",
        "scrollLeft",
        "scrollRight",
        "zoomIn",
        "zoomOut",
        "zoomInCursor",
        "zoomOutCursor",
        "open",
        "save",
        "saveAs",
        "setWallpaper",
        "crop",
        "removeFile",
        "copyFile",
        "moveFile",
        "jumpToFirst",
        "jumpToLast",
        "openSettings",
        "closeFullScreenOrExit",
        "exit",
        "flipH",
        "flipV",
        "folderView",
        "pauseVideo",
        "frameStep",
        "frameStepBack",
        "documentView",
        "toggleFolderView",
        "moveToTrash",
        "reloadImage",
        "copyFileClipboard",
        "copyPathClipboard",
        "renameFile",
        "contextMenu",
        "toggleTransparencyGrid",
        "sortByName",
        "sortByTime",
        "sortBySize",
        "toggleImageInfo",
        "toggleShuffle",
        "toggleScalingFilter",
        "toggleMute",
        "volumeUp",
        "volumeDown",
        "toggleSlideshow",
        "showInDirectory",
        "goUp",
        "discardEdits",
        "nextDirectory",
        "prevDirectory",
        "seekVideoForward",
        "seekVideoBackward",
        "lockZoom",
        "lockView",
        "print",
        "toggleFullscreenInfoBar",
        "pasteFile",
    ];

    #[test]
    fn registry_matches_upstream_order_and_spelling() {
        let actual: Vec<&str> = Action::ALL.iter().map(|a| a.as_str()).collect();
        assert_eq!(actual, UPSTREAM_NAMES);
    }

    #[test]
    fn names_round_trip() {
        for &name in UPSTREAM_NAMES {
            let action = Action::from_name(name).expect("upstream name must parse");
            assert_eq!(action.as_str(), name);
            assert_eq!(name.parse::<Action>().unwrap(), action);
            assert_eq!(action.to_string(), name);
        }
    }

    #[test]
    fn unknown_and_script_names_are_rejected() {
        assert_eq!(Action::from_name("noSuchAction"), None);
        assert_eq!(Action::from_name("s:myscript"), None);
        assert_eq!(Action::from_name(""), None);
        assert_eq!(
            "s:myscript".parse::<Action>(),
            Err(UnknownAction("s:myscript".to_owned()))
        );
    }
}
