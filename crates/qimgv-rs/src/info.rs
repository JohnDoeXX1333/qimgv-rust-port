//! Window title, fullscreen info bar, image info (EXIF) overlay, zoom indicator and cursor
//! autohiding. Formats follow `MW::onInfoUpdated` (`upstream/qimgv/gui/mainwindow.cpp:
//! 798-850`), `ViewerWidget::onScaleChanged` and `hideCursorTimed`
//! (`upstream/qimgv/gui/viewers/viewerwidget.cpp:143-155,377-410`).
//!
//! Caches file-size stat and EXIF overlay contents per path so toggling lock/shuffle/slideshow
//! performs zero filesystem I/O and zero widget rebuilds.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_decode::exif_info::exif_tags;

use crate::controls::Ui;

/// `CURSOR_HIDE_TIMEOUT_MS`.
const CURSOR_HIDE_TIMEOUT: Duration = Duration::from_millis(1000);
/// `zoomIndicator->show(1500)` in auto mode.
const ZOOM_INDICATOR_AUTO: Duration = Duration::from_millis(1500);

/// Widgets created here and owned by [`Ui`].
pub struct InfoWidgets {
    pub info_bar: gtk::Label,
    pub exif: gtk::Grid,
    pub zoom: gtk::Label,
    cached_size: RefCell<Option<(PathBuf, String)>>,
    cached_exif_path: RefCell<Option<Option<PathBuf>>>,
}

impl InfoWidgets {
    pub fn new() -> Self {
        let info_bar = gtk::Label::new(None);
        info_bar.add_css_class("infobar");
        info_bar.set_halign(gtk::Align::Fill);
        info_bar.set_valign(gtk::Align::Start);
        info_bar.set_visible(false);

        let exif = gtk::Grid::builder().row_spacing(2).column_spacing(12).build();
        exif.add_css_class("info-overlay");
        exif.set_halign(gtk::Align::End);
        exif.set_valign(gtk::Align::Start);
        exif.set_margin_top(32);
        exif.set_margin_end(16);
        exif.set_visible(false);

        let zoom = gtk::Label::new(None);
        zoom.add_css_class("zoom-indicator");
        zoom.set_halign(gtk::Align::End);
        zoom.set_valign(gtk::Align::End);
        zoom.set_margin_end(16);
        zoom.set_margin_bottom(16);
        zoom.set_visible(false);
        Self {
            info_bar,
            exif,
            zoom,
            cached_size: RefCell::new(None),
            cached_exif_path: RefCell::new(None),
        }
    }

    pub fn add_to(&self, overlay: &gtk::Overlay) {
        overlay.add_overlay(&self.info_bar);
        overlay.add_overlay(&self.exif);
        overlay.add_overlay(&self.zoom);
    }
}

/// Drops cached file-size and EXIF overlay state (called on save, reload, or external writes).
pub fn invalidate_cache(ui: &Ui) {
    ui.info.cached_size.borrow_mut().take();
    ui.info.cached_exif_path.borrow_mut().take();
}

/// en_US digit grouping of a non-negative integer: 1023 -> "1,023".
fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `QLocale::formattedDataSize(bytes, 1)` with the default IEC format, en_US.
pub fn format_data_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{} bytes", group(bytes));
    }
    let units = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let tenths = (value * 10.0).round() as u64;
    format!("{}.{} {}", group(tenths / 10), tenths % 10, units[unit])
}

fn file_size_text(ui: &Ui, path: Option<&std::path::Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };
    if let Some((cached_path, text)) = ui.info.cached_size.borrow().as_ref() {
        if cached_path == path {
            return text.clone();
        }
    }
    let text = std::fs::metadata(path)
        .ok()
        .map_or(String::new(), |m| format_data_size(m.len()));
    *ui.info.cached_size.borrow_mut() = Some((path.to_path_buf(), text.clone()));
    text
}

/// `onInfoUpdated`: title, info bar and EXIF overlay contents.
pub fn update(ui: &Ui) {
    let state = ui.state.borrow();
    let model = state.model.as_ref();
    let (index, count) = model.map_or((None, 0), |m| (m.index(), m.entries().len()));
    let name = model.and_then(|m| m.current()).map(|e| e.name().to_owned());
    let path = state.current_path();
    let image = state.current_image();
    let edited = state.edited.is_some() && image.is_some();
    drop(state);

    let Some(name) = name else {
        ui.window.set_title(Some("qimgv-rs"));
        ui.info.info_bar.set_text("No file opened.");
        if ui.info.exif.is_visible() {
            fill_exif(ui, None);
        }
        return;
    };
    let pos = match (index, count) {
        (Some(i), n) if n > 0 => format!("[ {}/{} ]", i + 1, n),
        _ => String::new(),
    };
    let res = image.as_ref().map_or(String::new(), |i| format!("{} x {}", i.width(), i.height()));
    let size = file_size_text(ui, path.as_deref());

    let mut title = name.clone();
    if ui.window_title_extended_info {
        title = format!("{pos}  {title}");
        if !res.is_empty() {
            title.push_str(&format!("  -  {res}"));
        }
        if !size.is_empty() {
            title.push_str(&format!("  -  {size}"));
        }
    }
    let mut states = String::new();
    if crate::navigation::slideshow_active(ui) {
        states.push_str(" [slideshow]");
    }
    if ui.state.borrow().randomizer.is_some() {
        states.push_str(" [shuffle]");
    }
    match ui.canvas.read_view(crate::view::View::lock) {
        Some(crate::view::Lock::Zoom) => states.push_str(" [zoom lock]"),
        Some(crate::view::Lock::All) => states.push_str(" [view lock]"),
        _ => {}
    }
    if !ui.info_bar_windowed && !states.is_empty() {
        title.push_str(&format!(" -{states}"));
    }
    if edited {
        title = format!("* {title}");
    }
    ui.window.set_title(Some(&title));
    let marker = if edited { "  *" } else { "" };
    ui.info.info_bar.set_text(&format!("{pos}    {name}{marker}    {res}  {size}"));

    if ui.info.exif.is_visible() {
        fill_exif(ui, path.as_deref());
    }
}

fn fill_exif(ui: &Ui, path: Option<&std::path::Path>) {
    let key = path.map(PathBuf::from);
    if ui.info.cached_exif_path.borrow().as_ref() == Some(&key) {
        return;
    }
    *ui.info.cached_exif_path.borrow_mut() = Some(key);
    let grid = &ui.info.exif;
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }
    let tags = path.map(exif_tags).unwrap_or_default();
    if tags.is_empty() {
        grid.attach(&gtk::Label::new(Some("No metadata")), 0, 0, 2, 1);
        return;
    }
    for (row, (key, value)) in tags.iter().enumerate() {
        let key = gtk::Label::new(Some(key));
        key.set_xalign(0.0);
        key.add_css_class("dim-label");
        let value = gtk::Label::new(Some(value));
        value.set_xalign(0.0);
        grid.attach(&key, 0, row as i32, 1, 1);
        grid.attach(&value, 1, row as i32, 1, 1);
    }
}

/// `toggleImageInfoOverlay`.
pub fn toggle_exif(ui: &Ui) {
    let visible = !ui.info.exif.is_visible();
    ui.info.exif.set_visible(visible);
    if visible {
        let path = ui.state.borrow().current_path();
        fill_exif(ui, path.as_deref());
    }
}

/// Fullscreen info bar visibility: fullscreen and `infoBarFullscreen` (toggled with
/// `toggleFullscreenInfoBar`).
pub fn sync_info_bar(ui: &Ui) {
    ui.info
        .info_bar
        .set_visible(ui.window.is_fullscreen() && ui.info_bar_fullscreen.get());
}

pub fn toggle_info_bar(ui: &Ui) {
    ui.info_bar_fullscreen.set(!ui.info_bar_fullscreen.get());
    sync_info_bar(ui);
}

/// `onScaleChanged`: the indicator shows the zoom when an image is open and zoom != 100%.
pub fn show_zoom(ui: &Ui) {
    let label = &ui.info.zoom;
    if ui.state.borrow().current_image().is_none() || ui.video.is_active() {
        label.set_visible(false);
        return;
    }
    let scale = ui.canvas.view_scale();
    if ui.zoom_indicator_mode == 0 || (scale - 1.0).abs() < f32::EPSILON {
        label.set_visible(false);
        return;
    }
    let text = format!("{}%", (scale * 100.0).round());
    label.set_text(&text);
    label.set_visible(true);
    if ui.zoom_indicator_mode == 2 {
        let label = label.clone();
        glib::timeout_add_local_once(ZOOM_INDICATOR_AUTO, move || {
            if label.text() == text {
                label.set_visible(false);
            }
        });
    }
}

/// Hide the pointer over the image or playing video after a second without motion.
pub fn install_cursor_autohide(ui: &Rc<Ui>) {
    if !ui.cursor_autohiding {
        return;
    }
    let motion = gtk::EventControllerMotion::new();
    let timer: Rc<std::cell::RefCell<Option<glib::SourceId>>> = Rc::default();
    let last = Rc::new(std::cell::Cell::new((f64::NAN, f64::NAN)));
    let motion_ui = Rc::downgrade(ui);
    motion.connect_motion(move |_, x, y| {
        // Wayland may repeat motion events at the same position; ignore those.
        if last.replace((x, y)) == (x, y) {
            return;
        }
        let Some(ui) = motion_ui.upgrade() else {
            return;
        };
        ui.canvas.set_cursor_from_name(None);
        if let Some(id) = timer.take() {
            id.remove();
        }
        let weak = Rc::downgrade(&ui);
        let slot = timer.clone();
        let id = glib::timeout_add_local_once(CURSOR_HIDE_TIMEOUT, move || {
            slot.take();
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let displaying = ui.state.borrow().current_image().is_some()
                || (ui.video.is_active() && !ui.video.is_controls_hovered());
            if displaying && ui.window.is_active() && !ui.crop.active.get() {
                ui.canvas.set_cursor_from_name(Some("none"));
            }
        });
        *timer.borrow_mut() = Some(id);
    });
    ui.canvas.add_controller(motion);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qlocale_data_sizes() {
        // QLocale("en_US").formattedDataSize(n, 1) printed by Qt 6.12 on 2026-11-08.
        assert_eq!(format_data_size(0), "0 bytes");
        assert_eq!(format_data_size(1023), "1,023 bytes");
        assert_eq!(format_data_size(1024), "1.0 KiB");
        assert_eq!(format_data_size(655_565), "640.2 KiB");
        assert_eq!(format_data_size(3 * 1024 * 1024 + 512 * 1024), "3.5 MiB");
    }
}
