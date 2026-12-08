//! Application CSS from `theme.conf` `[Colors]` (`Settings::readTheme`, used when
//! `useSystemColorScheme` is off): window and fullscreen background (with `backgroundOpacity`
//! and compositor blur support), overlays, media controls, audio cover-art card, text,
//! accent and folder view colors. Also watches `theme.conf` and `mpv/mpv.conf` via
//! event-driven inotify delivery (0 Hz idle wakeups) for live wallpaper theme reloads.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use notify::{EventKind, RecursiveMode, Watcher};

use qimgv_config::{IniFile, Theme};

use crate::controls::Ui;

/// Short debounce after a filesystem write event so multi-write matugen updates coalesce.
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(60);

static NEXT_THEME_WATCH_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static THEME_WATCH_UIS: RefCell<HashMap<u64, Weak<Ui>>> = RefCell::default();
}

pub fn unregister_watcher(id: u64) {
    if id != 0 {
        THEME_WATCH_UIS.with(|m| {
            m.borrow_mut().remove(&id);
        });
    }
}

/// Visual options from `[General]` that affect the stylesheet.
#[derive(Debug, Clone, Copy)]
pub struct ThemeOptions {
    pub use_system: bool,
    pub background_opacity: f64,
    pub blur_background: bool,
}

/// Live CSS provider installed on the default display so theme updates swap in place.
pub struct ThemeProvider {
    provider: gtk::CssProvider,
    options: ThemeOptions,
}

impl ThemeProvider {
    pub fn install(theme: &Theme, options: ThemeOptions) -> Self {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css(theme, options));
        if let Some(display) = gdk::Display::default() {
            let priority = if options.use_system {
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION
            } else {
                gtk::STYLE_PROVIDER_PRIORITY_USER + 1
            };
            gtk::style_context_add_provider_for_display(&display, &provider, priority);
        }
        Self { provider, options }
    }

    pub fn reload(&self, theme: &Theme) {
        self.provider.load_from_string(&css(theme, self.options));
    }

    pub fn use_system(&self) -> bool {
        self.options.use_system
    }
}

/// `#rrggbb` checked, so a malformed theme value cannot break the stylesheet.
fn color(value: &str, fallback: &str) -> String {
    let ok = value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|c| c.is_ascii_hexdigit());
    if ok { value.to_owned() } else { fallback.to_owned() }
}

/// Structural layout CSS shared by both themed and system-color-scheme modes.
const LAYOUT_CSS: &str = r#"
box.save-overlay, grid.info-overlay, label.zoom-indicator,
box.transfer-overlay, label.status, box.qimgv-menu {
    border-radius: 8px;
}
box.save-overlay { padding: 6px 10px; }
grid.info-overlay { padding: 10px 14px; }
label.zoom-indicator { padding: 4px 10px; }
box.transfer-overlay { padding: 12px 18px; }
label.status { padding: 8px 14px; font-size: 14px; }
label.infobar { padding: 4px 12px; }
box.qimgv-menu { padding: 4px 0; }
box.qimgv-menu button { background: none; border: none; box-shadow: none; padding: 4px 12px; }
box.qimgv-menu label.shortcut { opacity: 0.6; }
box.thumb-cell { padding: 4px; }

/* Floating media transport bar (video + audio) */
box.video-controls {
    padding: 6px 12px;
    border-radius: 12px;
    transition: opacity 150ms ease;
}
box.video-controls button.media-btn {
    min-width: 28px;
    min-height: 28px;
    padding: 4px;
    border-radius: 8px;
    border: none;
    background: none;
    box-shadow: none;
    transition: background-color 120ms ease;
}
box.video-controls label.media-time {
    font-family: monospace;
    font-size: 12px;
    min-width: 38px;
}
box.video-controls scale.media-seek,
box.video-controls scale.media-volume {
    padding: 4px 2px;
}
box.video-controls scale.media-seek trough,
box.video-controls scale.media-volume trough {
    min-height: 4px;
    border-radius: 999px;
}
box.video-controls scale.media-seek highlight,
box.video-controls scale.media-volume highlight {
    min-height: 4px;
    border-radius: 999px;
}
box.video-controls scale.media-seek slider,
box.video-controls scale.media-volume slider {
    min-width: 12px;
    min-height: 12px;
    margin: -4px 0;
    border-radius: 999px;
    border: none;
    box-shadow: 0 1px 3px alpha(#000000, 0.45);
}

/* Audio cover-art presentation */
box.audio-view {
    padding: 24px;
}
box.audio-cover-frame {
    border-radius: 14px;
    box-shadow: 0 14px 36px alpha(#000000, 0.50);
}
label.audio-title {
    font-size: 16px;
    font-weight: 600;
}
label.audio-subtitle {
    font-size: 12px;
    opacity: 0.72;
}
"#;

pub fn css(theme: &Theme, options: ThemeOptions) -> String {
    if options.use_system {
        return LAYOUT_CSS.to_owned();
    }
    let bg = color(&theme.background, "#1a1a1a");
    let bg_full = color(&theme.background_fullscreen, "#1a1a1a");
    let text = color(&theme.text, "#b6b6b6");
    let overlay = color(&theme.overlay, "#1a1a1a");
    let overlay_text = color(&theme.overlay_text, "#d2d2d2");
    let accent = color(&theme.accent, "#8c9b81");
    let folder = color(&theme.folderview, "#242424");
    let topbar = color(&theme.folderview_topbar, "#383838");
    let widget = color(&theme.widget, "#252525");
    let border = color(&theme.widget_border, "#2c2c2c");

    let opacity = options.background_opacity.clamp(0.0, 1.0);
    let translucent = opacity < 0.999;
    let bg_windowed = if translucent {
        format!("alpha({bg}, {opacity:.3})")
    } else {
        bg.clone()
    };
    let folder_bg = if translucent && options.blur_background {
        format!("alpha({folder}, {opacity:.3})")
    } else {
        folder.clone()
    };
    let topbar_bg = if translucent && options.blur_background {
        format!("alpha({topbar}, {opacity:.3})")
    } else {
        topbar.clone()
    };
    let overlay_alpha = if options.blur_background { "0.86" } else { "0.94" };

    format!(
        r#"{LAYOUT_CSS}
window.qimgv {{ background-color: {bg_windowed}; color: {text}; }}
window.qimgv.fullscreen {{ background-color: {bg_full}; }}
window.qimgv-dialog {{ background-color: {widget}; color: {text}; }}
window.qimgv-dialog entry, window.qimgv-dialog spinbutton {{
    background-color: {bg};
    color: {text};
    border: 1px solid {border};
}}
box.save-overlay, grid.info-overlay, label.zoom-indicator,
box.transfer-overlay, label.status, box.qimgv-menu {{
    color: {overlay_text};
    background-color: alpha({overlay}, {overlay_alpha});
    border: 1px solid alpha({border}, 0.70);
    box-shadow: 0 6px 20px alpha(#000000, 0.40);
}}
label.infobar {{
    color: {overlay_text};
    background-color: alpha({overlay}, 0.85);
}}
box.qimgv-menu button {{ color: {overlay_text}; }}
box.qimgv-menu button:hover {{ background-color: alpha({accent}, 0.35); }}
scrolledwindow.thumb-panel, scrolledwindow.thumb-panel listview {{
    background-color: {topbar_bg};
    color: {text};
}}
scrolledwindow.folder-view, scrolledwindow.folder-view gridview {{
    background-color: {folder_bg};
    color: {text};
}}
gridview > child, listview > row {{ border-radius: 8px; }}
gridview > child:selected, listview > row:selected {{ background-color: alpha({accent}, 0.55); }}

box.video-controls {{
    color: {overlay_text};
    background-color: alpha({overlay}, {overlay_alpha});
    border: 1px solid alpha({border}, 0.75);
    box-shadow: 0 8px 24px alpha(#000000, 0.45);
}}
box.video-controls button.media-btn {{
    color: {overlay_text};
}}
box.video-controls button.media-btn:hover {{
    background-color: alpha({accent}, 0.25);
}}
box.video-controls button.media-btn:active {{
    background-color: alpha({accent}, 0.40);
}}
box.video-controls scale.media-seek trough,
box.video-controls scale.media-volume trough {{
    background-color: alpha({overlay_text}, 0.22);
}}
box.video-controls scale.media-seek highlight,
box.video-controls scale.media-volume highlight {{
    background-color: {accent};
}}
box.video-controls scale.media-seek slider,
box.video-controls scale.media-volume slider {{
    background-color: {overlay_text};
}}
box.video-controls scale.media-seek slider:hover,
box.video-controls scale.media-volume slider:hover {{
    background-color: {accent};
}}

box.audio-cover-frame {{
    background-color: alpha({overlay}, 0.90);
    border: 1px solid alpha({border}, 0.75);
}}
image.audio-placeholder-icon {{
    color: alpha({accent}, 0.85);
}}
label.audio-title {{ color: {overlay_text}; }}
label.audio-subtitle {{ color: {text}; }}
"#
    )
}

/// Event-driven watcher on `<config_dir>/theme.conf` and `<config_dir>/mpv/mpv.conf`
/// (0 Hz idle wakeups). Updates CSS and mpv's letterbox color live on wallpaper changes.
pub fn watch(ui: &Rc<Ui>) {
    if ui.theme.use_system() {
        return;
    }
    let config_dir = ui.config_dir.clone();
    if !config_dir.is_dir() {
        return;
    }
    let mpv_dir = config_dir.join("mpv");
    let theme_path = config_dir.join("theme.conf");
    let mpv_conf_path = mpv_dir.join("mpv.conf");

    let watch_id = NEXT_THEME_WATCH_ID.fetch_add(1, Ordering::Relaxed);
    unregister_watcher(ui.theme_watch_id.replace(watch_id));
    THEME_WATCH_UIS.with(|m| {
        m.borrow_mut().insert(watch_id, Rc::downgrade(ui));
    });

    let scheduled = Arc::new(AtomicBool::new(false));
    let cb_scheduled = Arc::clone(&scheduled);
    let cb_theme = theme_path.clone();
    let cb_mpv_conf = mpv_conf_path.clone();
    let cb_mpv_dir = mpv_dir.clone();

    let Ok(mut watcher) = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else {
            return;
        };
        if !is_write_event(&event.kind) {
            return;
        }
        let relevant = event.paths.iter().any(|p| *p == cb_theme || *p == cb_mpv_conf);
        if !relevant {
            return;
        }
        if !cb_scheduled.swap(true, Ordering::AcqRel) {
            let flag = Arc::clone(&cb_scheduled);
            let tp = cb_theme.clone();
            let md = cb_mpv_dir.clone();
            glib::MainContext::default().invoke(move || {
                glib::timeout_add_local_once(RELOAD_DEBOUNCE, move || {
                    flag.store(false, Ordering::Release);
                    THEME_WATCH_UIS.with(|m| {
                        if let Some(ui) = m.borrow().get(&watch_id).and_then(Weak::upgrade) {
                            reload_from_disk(&ui, &tp, &md);
                        }
                    });
                });
            });
        }
    }) else {
        unregister_watcher(ui.theme_watch_id.replace(0));
        return;
    };
    if watcher.watch(&config_dir, RecursiveMode::NonRecursive).is_err() {
        unregister_watcher(ui.theme_watch_id.replace(0));
        return;
    }
    if mpv_dir.is_dir() {
        let _ = watcher.watch(&mpv_dir, RecursiveMode::NonRecursive);
    }
    *ui.theme_watcher.borrow_mut() = Some(watcher);
}

fn is_write_event(kind: &EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, ModifyKind};
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

fn reload_from_disk(ui: &Ui, theme_path: &Path, mpv_dir: &Path) {
    let theme = std::fs::read(theme_path)
        .map(|bytes| Theme::from_ini(&IniFile::parse(&bytes)))
        .ok();
    if let Some(theme) = &theme {
        ui.theme.reload(theme);
    }
    let mpv_bg = qimgv_video::background_color_from_conf(mpv_dir)
        .or_else(|| theme.as_ref().map(|t| color(&t.background, "#1a1a1a")));
    if let Some(bg) = mpv_bg {
        crate::video::set_background_color(ui, &bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_colors_reach_the_stylesheet() {
        let mut theme = Theme::from_ini(&qimgv_config::IniFile::default());
        theme.background = "#150b0e".into();
        theme.accent = "#ffb1c8".into();
        theme.text = "not a color".into();
        let out = css(&theme, ThemeOptions { use_system: false, background_opacity: 1.0, blur_background: true });
        assert!(out.contains("window.qimgv { background-color: #150b0e; color: #b6b6b6; }"));
        assert!(out.contains("alpha(#ffb1c8, 0.55)"));
    }

    #[test]
    fn window_opacity_applies_alpha_in_windowed_only() {
        let mut theme = Theme::from_ini(&qimgv_config::IniFile::default());
        theme.background = "#110c02".into();
        theme.background_fullscreen = "#110c02".into();
        let out = css(&theme, ThemeOptions { use_system: false, background_opacity: 0.85, blur_background: true });
        assert!(out.contains("window.qimgv { background-color: alpha(#110c02, 0.850);"));
        assert!(out.contains("window.qimgv.fullscreen { background-color: #110c02; }"));
    }

    #[test]
    fn use_system_color_scheme_does_not_override_window_colors() {
        let theme = Theme::from_ini(&qimgv_config::IniFile::default());
        let out = css(&theme, ThemeOptions { use_system: true, background_opacity: 1.0, blur_background: true });
        assert!(!out.contains("window.qimgv {"));
        assert!(out.contains("box.video-controls"));
    }
}
