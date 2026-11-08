//! Typed view of qimgv's three config files with upstream's defaults and clamps.
//!
//! Every getter mirrors `upstream/qimgv/settings.cpp` at 3127a2d for the installed build
//! (Linux, `USE_OPENCV` and `USE_KDE_BLUR` defined). Files are opened read-only.

use std::io;
use std::path::{Path, PathBuf};

use crate::ini::IniFile;

/// `[General]` of `qimgv.conf`. Enum-like settings keep upstream's integer encoding; the
/// consuming milestone gives them named types.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub cache_dir: Option<String>,
    /// Raw `mpvBinary`; resolve with [`Settings::mpv_binary`].
    pub mpv_binary: String,
    pub video_playback: bool,
    pub use_system_color_scheme: bool,
    pub last_version: (i32, i32, i32),
    pub show_changelogs: bool,
    pub background_opacity: f64,
    pub blur_background: bool,
    /// 0 name, 1 name desc, 2 size, 3 size desc, 4 time, 5 time desc.
    pub sorting_mode: i32,
    pub play_video_sounds: bool,
    pub folder_view_mode: i32,
    pub thumb_panel_style: i32,
    pub panel_previews_size: i32,
    pub use_preloader: bool,
    pub keep_fit_mode: bool,
    pub open_in_fullscreen: bool,
    pub panel_enabled: bool,
    pub panel_fullscreen_only: bool,
    pub panel_position: PanelPosition,
    pub panel_pinned: bool,
    /// 0 fit window, 1 fit width, 2 1:1, 3 fit window stretch.
    pub default_fit_mode: i32,
    pub loop_slideshow: bool,
    pub square_thumbnails: bool,
    pub draw_transparency_grid: bool,
    pub enable_smooth_scroll: bool,
    pub thumbnail_cache: bool,
    pub slideshow_interval_ms: i32,
    pub thumbnailer_threads: i32,
    pub smooth_upscaling: bool,
    pub folder_view_icon_size: i32,
    pub expand_image: bool,
    pub expand_limit: i32,
    pub jpeg_save_quality: i32,
    /// 0 nearest, 1 bilinear, 2 Qt smooth, 3 OpenCV cubic, 4 OpenCV cubic sharpen.
    pub scaling_filter: i32,
    pub smooth_animated_images: bool,
    pub info_bar_fullscreen: bool,
    pub info_bar_windowed: bool,
    pub window_title_extended_info: bool,
    pub cursor_autohiding: bool,
    pub first_run: bool,
    pub show_save_overlay: bool,
    pub confirm_delete: bool,
    pub confirm_trash: bool,
    pub unload_thumbs: bool,
    pub zoom_step: f32,
    pub mouse_scrolling_speed: f32,
    pub zoom_indicator_mode: i32,
    pub focus_point_in_1to1_mode: i32,
    pub default_crop_action: i32,
    pub image_scrolling: i32,
    pub default_view_mode: i32,
    pub folder_end_action: i32,
    pub jxl_animation: bool,
    pub auto_resize_window: bool,
    pub auto_resize_limit: i32,
    pub memory_allocation_limit_mib: i32,
    pub panel_center_selection: bool,
    pub language: String,
    pub use_fixed_zoom_levels: bool,
    /// Raw comma-separated list; parsed by the viewer as upstream does.
    pub fixed_zoom_levels: String,
    pub unlock_min_zoom: bool,
    pub sort_folders: bool,
    pub trackpad_detection: bool,
    pub clickable_edges: bool,
    pub clickable_edges_visible: bool,
    pub show_hidden_files: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPosition {
    Top,
    Bottom,
    Left,
    Right,
}

/// `savedState.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedState {
    pub volume: i32,
    pub maximized_window: bool,
    pub last_display: i32,
    pub window_geometry: Option<[i32; 4]>,
    pub saved_paths: Vec<String>,
    pub bookmarks: Vec<String>,
    pub places_panel: bool,
    pub places_panel_bookmarks_expanded: bool,
    pub places_panel_tree_expanded: bool,
    pub places_panel_width: i32,
    pub print_landscape: bool,
    pub print_pdf_default: bool,
    pub print_color: bool,
    pub print_fit_to_page: bool,
    pub last_printer: String,
}

/// `[Colors]` of `theme.conf`, as `#rrggbb` strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub background: String,
    pub background_fullscreen: String,
    pub text: String,
    pub icons: String,
    pub widget: String,
    pub widget_border: String,
    pub accent: String,
    pub folderview: String,
    pub folderview_topbar: String,
    pub scrollbar: String,
    pub overlay_text: String,
    pub overlay: String,
    pub tid: i32,
}

/// Everything read from one config directory.
#[derive(Debug, Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub settings: Settings,
    pub state: SavedState,
    pub theme: Theme,
    /// The `[Controls]` and `[Scripts]` groups are read from here.
    pub settings_ini: IniFile,
    /// `qimgv.conf` modification time when read; the opt-in writer refuses to save if it
    /// changed since.
    pub read_at: Option<std::time::SystemTime>,
}

impl Config {
    /// `$XDG_CONFIG_HOME/qimgv`, falling back to `~/.config/qimgv`, as QSettings'
    /// native format does on Linux for organization and application `qimgv`.
    pub fn default_dir() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
        Some(base.join("qimgv"))
    }

    /// Reads `qimgv.conf`, `savedState.conf` and `theme.conf`. Missing files read as
    /// empty, so every value takes its upstream default. Nothing is ever written.
    pub fn load(dir: &Path) -> io::Result<Self> {
        let read = |name: &str| -> io::Result<IniFile> {
            match std::fs::read(dir.join(name)) {
                Ok(bytes) => Ok(IniFile::parse(&bytes)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(IniFile::default()),
                Err(error) => Err(error),
            }
        };
        let read_at = crate::writer::modified(&dir.join("qimgv.conf"));
        let settings_ini = read("qimgv.conf")?;
        let state_ini = read("savedState.conf")?;
        let theme_ini = read("theme.conf")?;
        Ok(Self {
            dir: dir.to_path_buf(),
            settings: Settings::from_ini(&settings_ini),
            state: SavedState::from_ini(&state_ini),
            theme: Theme::from_ini(&theme_ini),
            settings_ini,
            read_at,
        })
    }
}

/// Values outside `[lo, hi]` fall back to `default`, as most upstream enum getters do.
fn in_range_or(value: i32, lo: i32, hi: i32, default: i32) -> i32 {
    if (lo..=hi).contains(&value) {
        value
    } else {
        default
    }
}

impl Settings {
    pub fn from_ini(ini: &IniFile) -> Self {
        let background_opacity = match ini.float("backgroundOpacity", 1.0) {
            (_, false) => 0.0,
            (value, true) => value.clamp(0.0, 1.0),
        };
        let panel_previews_size = match ini.int("panelPreviewsSize", 140) {
            (_, false) => 140,
            (value, true) => value,
        }
        .clamp(100, 250);
        let zoom_step = match ini.float("zoomStep", 0.2) {
            (_, false) => 0.2,
            (value, true) => (value as f32).clamp(0.01, 0.5),
        };
        let mouse_scrolling_speed = match ini.float("mouseScrollingSpeed", 1.0) {
            (_, false) => 1.0,
            (value, true) => (value as f32).clamp(0.5, 2.0),
        };
        let slideshow_interval_ms = match ini.int_or("slideshowInterval", 3000) {
            value if value <= 0 => 3000,
            value => value,
        };
        let thumbnailer_threads = match ini.int_or("thumbnailerThreads", 4) {
            value if value < 1 => 4,
            value => value,
        };
        let panel_position = match ini.string_or("panelPosition", "top").as_str() {
            "top" => PanelPosition::Top,
            "bottom" => PanelPosition::Bottom,
            "left" => PanelPosition::Left,
            _ => PanelPosition::Right,
        };
        Self {
            cache_dir: ini.string("cacheDir"),
            mpv_binary: ini.string_or("mpvBinary", ""),
            video_playback: ini.bool_or("videoPlayback", true),
            use_system_color_scheme: ini.bool_or("useSystemColorScheme", false),
            last_version: (
                ini.int_or("lastVerMajor", 0),
                ini.int_or("lastVerMinor", 0),
                ini.int_or("lastVerMicro", 0),
            ),
            show_changelogs: ini.bool_or("showChangelogs", true),
            background_opacity,
            blur_background: ini.bool_or("blurBackground", true),
            sorting_mode: in_range_or(ini.int_or("sortingMode", 0), 0, 5, 0),
            play_video_sounds: ini.bool_or("playVideoSounds", false),
            folder_view_mode: in_range_or(ini.int_or("folderViewMode", 2), 0, 2, 2),
            thumb_panel_style: in_range_or(ini.int_or("thumbPanelStyle", 1), 0, 1, 1),
            panel_previews_size,
            use_preloader: ini.bool_or("usePreloader", true),
            keep_fit_mode: ini.bool_or("keepFitMode", false),
            open_in_fullscreen: ini.bool_or("openInFullscreen", false),
            panel_enabled: ini.bool_or("panelEnabled", true),
            panel_fullscreen_only: ini.bool_or("panelFullscreenOnly", true),
            panel_position,
            panel_pinned: ini.bool_or("panelPinned", false),
            default_fit_mode: in_range_or(ini.int_or("defaultFitMode", 0), 0, 3, 0),
            loop_slideshow: ini.bool_or("loopSlideshow", false),
            square_thumbnails: ini.bool_or("squareThumbnails", false),
            draw_transparency_grid: ini.bool_or("drawTransparencyGrid", false),
            enable_smooth_scroll: ini.bool_or("enableSmoothScroll", true),
            thumbnail_cache: ini.bool_or("thumbnailCache", true),
            slideshow_interval_ms,
            thumbnailer_threads,
            smooth_upscaling: ini.bool_or("smoothUpscaling", true),
            folder_view_icon_size: ini.int_or("folderViewIconSize", 120),
            expand_image: ini.bool_or("expandImage", false),
            expand_limit: ini.int_or("expandLimit", 2),
            jpeg_save_quality: ini.int_or("JPEGSaveQuality", 95).clamp(0, 100),
            scaling_filter: in_range_or(ini.int_or("scalingFilter", 3), 0, 4, 1),
            smooth_animated_images: ini.bool_or("smoothAnimatedImages", true),
            info_bar_fullscreen: ini.bool_or("infoBarFullscreen", true),
            info_bar_windowed: ini.bool_or("infoBarWindowed", false),
            window_title_extended_info: ini.bool_or("windowTitleExtendedInfo", true),
            cursor_autohiding: ini.bool_or("cursorAutohiding", true),
            first_run: ini.bool_or("firstRun", true),
            show_save_overlay: ini.bool_or("showSaveOverlay", true),
            confirm_delete: ini.bool_or("confirmDelete", true),
            confirm_trash: ini.bool_or("confirmTrash", true),
            unload_thumbs: ini.bool_or("unloadThumbs", true),
            zoom_step,
            mouse_scrolling_speed,
            zoom_indicator_mode: in_range_or(ini.int_or("zoomIndicatorMode", 0), 0, 2, 0),
            focus_point_in_1to1_mode: in_range_or(ini.int_or("focusPointIn1to1Mode", 1), 0, 2, 1),
            default_crop_action: in_range_or(ini.int_or("defaultCropAction", 0), 0, 1, 0),
            image_scrolling: in_range_or(ini.int_or("imageScrolling", 1), 0, 2, 1),
            default_view_mode: in_range_or(ini.int_or("defaultViewMode", 0), 0, 1, 0),
            folder_end_action: in_range_or(ini.int_or("folderEndAction", 0), 0, 2, 0),
            jxl_animation: ini.bool_or("jxlAnimation", false),
            auto_resize_window: ini.bool_or("autoResizeWindow", false),
            auto_resize_limit: in_range_or(ini.int_or("autoResizeLimit", 90), 30, 100, 90),
            memory_allocation_limit_mib: ini.int_or("memoryAllocationLimit", 1024).clamp(512, 8192),
            panel_center_selection: ini.bool_or("panelCenterSelection", false),
            language: ini.string_or("language", "en_US"),
            use_fixed_zoom_levels: ini.bool_or("useFixedZoomLevels", false),
            fixed_zoom_levels: ini.string_or(
                "fixedZoomLevels",
                "0.05,0.1,0.125,0.166,0.25,0.333,0.5,0.66,1,1.5,2,3,4,5,6,7,8",
            ),
            unlock_min_zoom: ini.bool_or("unlockMinZoom", true),
            sort_folders: ini.bool_or("sortFolders", true),
            trackpad_detection: ini.bool_or("trackpadDetection", true),
            clickable_edges: ini.bool_or("clickableEdges", false),
            clickable_edges_visible: ini.bool_or("clickableEdgesVisible", true),
            show_hidden_files: ini.bool_or("showHiddenFiles", false),
        }
    }

    /// `Settings::mpvBinary`: the configured path if it exists, else `/usr/bin/mpv` if it
    /// exists, else none.
    pub fn mpv_binary(&self) -> Option<PathBuf> {
        [Path::new(&self.mpv_binary), Path::new("/usr/bin/mpv")]
            .into_iter()
            .find(|path| !path.as_os_str().is_empty() && path.exists())
            .map(Path::to_path_buf)
    }
}

impl SavedState {
    pub fn from_ini(ini: &IniFile) -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        Self {
            volume: ini.int_or("volume", 100),
            maximized_window: ini.bool_or("maximizedWindow", false),
            last_display: ini.int_or("lastDisplay", 0),
            window_geometry: ini.rect("windowGeometry"),
            saved_paths: if ini.contains("savedPaths") {
                ini.string_list("savedPaths")
            } else {
                vec![home]
            },
            bookmarks: ini.string_list("bookmarks"),
            places_panel: ini.bool_or("placesPanel", true),
            places_panel_bookmarks_expanded: ini.bool_or("placesPanelBookmarksExpanded", true),
            places_panel_tree_expanded: ini.bool_or("placesPanelTreeExpanded", true),
            places_panel_width: ini.int_or("placesPanelWidth", 260),
            print_landscape: ini.bool_or("printLandscape", false),
            print_pdf_default: ini.bool_or("printPdfDefault", false),
            print_color: ini.bool_or("printColor", false),
            print_fit_to_page: ini.bool_or("printFitToPage", true),
            last_printer: ini.string_or("lastPrinter", ""),
        }
    }
}

impl Theme {
    pub fn from_ini(ini: &IniFile) -> Self {
        let color = |key: &str, default: &str| ini.string_or(&format!("Colors/{key}"), default);
        Self {
            background: color("background", "#1a1a1a"),
            background_fullscreen: color("background_fullscreen", "#1a1a1a"),
            text: color("text", "#b6b6b6"),
            icons: color("icons", "#a4a4a4"),
            widget: color("widget", "#252525"),
            widget_border: color("widget_border", "#2c2c2c"),
            accent: color("accent", "#8c9b81"),
            folderview: color("folderview", "#242424"),
            folderview_topbar: color("folderview_topbar", "#383838"),
            scrollbar: color("scrollbar", "#5a5a5a"),
            overlay_text: color("overlay_text", "#d2d2d2"),
            overlay: color("overlay", "#1a1a1a"),
            tid: ini.int_or("Colors/tid", -1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Defaults and clamps come from upstream/qimgv/settings.cpp getters.

    #[test]
    fn empty_file_gives_upstream_defaults() {
        let s = Settings::from_ini(&IniFile::default());
        assert_eq!(s.scaling_filter, 3);
        assert_eq!(s.slideshow_interval_ms, 3000);
        assert_eq!(s.memory_allocation_limit_mib, 1024);
        assert_eq!(s.panel_previews_size, 140);
        assert_eq!(s.auto_resize_limit, 90);
        assert_eq!(s.folder_view_mode, 2);
        assert_eq!(s.zoom_step, 0.2);
        assert_eq!(s.panel_position, PanelPosition::Top);
        assert!(s.blur_background);
        assert!(!s.loop_slideshow);
    }

    #[test]
    fn out_of_range_values_follow_upstream_fallbacks() {
        let ini = IniFile::parse(
            b"scalingFilter=9\nmemoryAllocationLimit=100\npanelPreviewsSize=999\n\
              autoResizeLimit=10\nzoomStep=3\nslideshowInterval=-5\nthumbnailerThreads=0\n\
              backgroundOpacity=abc\nJPEGSaveQuality=150\npanelPosition=diagonal\nsortingMode=6\n",
        );
        let s = Settings::from_ini(&ini);
        assert_eq!(s.scaling_filter, 1);
        assert_eq!(s.memory_allocation_limit_mib, 512);
        assert_eq!(s.panel_previews_size, 250);
        assert_eq!(s.auto_resize_limit, 90);
        assert_eq!(s.zoom_step, 0.5);
        assert_eq!(s.slideshow_interval_ms, 3000);
        assert_eq!(s.thumbnailer_threads, 4);
        assert_eq!(s.background_opacity, 0.0);
        assert_eq!(s.jpeg_save_quality, 100);
        assert_eq!(s.panel_position, PanelPosition::Right);
        assert_eq!(s.sorting_mode, 0);
    }

    #[test]
    fn theme_and_state_defaults() {
        let theme = Theme::from_ini(&IniFile::default());
        assert_eq!(theme.accent, "#8c9b81");
        assert_eq!(theme.tid, -1);
        let state = SavedState::from_ini(&IniFile::parse(b"windowGeometry=@Rect(0 0 776 938)\n"));
        assert_eq!(state.window_geometry, Some([0, 0, 776, 938]));
        assert_eq!(state.volume, 100);
        assert!(state.print_fit_to_page);
    }
}
