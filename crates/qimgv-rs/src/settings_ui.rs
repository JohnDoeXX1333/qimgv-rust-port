//! Settings window (`openSettings`, `SettingsDialog`): the commonly changed `[General]`
//! keys on upstream's pages, plus the shortcut list. Saving writes only changed keys and
//! only with `--write-config` (PLAN.md 7.4: the user's config is read-only by default);
//! changes apply on the next start.

use std::rc::Rc;

use gtk4 as gtk;
use gtk::prelude::*;

use qimgv_config::writer::{self, Value};
use qimgv_config::{PanelPosition, Settings};

use crate::controls::Ui;

enum Kind {
    Bool(bool),
    Choice(&'static [&'static str], i32),
    Int(i32, i32, i32),
    Float(f64, f64, f64, f64),
    Text(String),
}

struct Field {
    key: &'static str,
    label: &'static str,
    kind: Kind,
}

fn f(key: &'static str, label: &'static str, kind: Kind) -> Field {
    Field { key, label, kind }
}

fn pages(s: &Settings) -> Vec<(&'static str, Vec<Field>)> {
    let panel = match s.panel_position {
        PanelPosition::Top => 0,
        PanelPosition::Bottom => 1,
        PanelPosition::Left => 2,
        PanelPosition::Right => 3,
    };
    vec![
        ("General", vec![
            f("sortingMode", "Sort files by", Kind::Choice(&["Name", "Name (descending)", "Size", "Size (descending)", "Date", "Date (descending)"], s.sorting_mode)),
            f("sortFolders", "Sort folders the same way", Kind::Bool(s.sort_folders)),
            f("showHiddenFiles", "Show hidden files", Kind::Bool(s.show_hidden_files)),
            f("folderEndAction", "At the end of a folder", Kind::Choice(&["Do nothing", "Loop", "Go to the next folder"], s.folder_end_action)),
            f("usePreloader", "Preload adjacent images", Kind::Bool(s.use_preloader)),
            f("confirmTrash", "Confirm moving to trash", Kind::Bool(s.confirm_trash)),
            f("confirmDelete", "Confirm permanent deletion", Kind::Bool(s.confirm_delete)),
            f("slideshowInterval", "Slideshow interval (ms)", Kind::Int(s.slideshow_interval_ms, 100, 600_000)),
            f("loopSlideshow", "Loop slideshow", Kind::Bool(s.loop_slideshow)),
        ]),
        ("View", vec![
            f("defaultFitMode", "Default fit mode", Kind::Choice(&["Fit window", "Fit width", "1:1", "Fit window (stretch)"], s.default_fit_mode)),
            f("scalingFilter", "Scaling filter", Kind::Choice(&["Nearest", "Bilinear", "Bilinear (OpenCV)", "Bicubic", "Bicubic + sharpen"], s.scaling_filter)),
            f("smoothUpscaling", "Smooth upscaling", Kind::Bool(s.smooth_upscaling)),
            f("expandImage", "Enlarge small images to fit", Kind::Bool(s.expand_image)),
            f("expandLimit", "Enlarge limit", Kind::Int(s.expand_limit, 0, 8)),
            f("zoomStep", "Zoom step", Kind::Float(f64::from(s.zoom_step), 0.01, 0.5, 0.01)),
            f("focusPointIn1to1Mode", "1:1 focus point", Kind::Choice(&["Top", "Center", "Cursor"], s.focus_point_in_1to1_mode)),
            f("imageScrolling", "Scroll image with", Kind::Choice(&["Nothing", "Trackpad", "Trackpad and wheel"], s.image_scrolling)),
            f("drawTransparencyGrid", "Transparency grid", Kind::Bool(s.draw_transparency_grid)),
            f("backgroundOpacity", "Window background opacity", Kind::Float(s.background_opacity, 0.1, 1.0, 0.05)),
            f("blurBackground", "Blur window background", Kind::Bool(s.blur_background)),
            f("cursorAutohiding", "Hide the cursor when idle", Kind::Bool(s.cursor_autohiding)),
            f("zoomIndicatorMode", "Zoom indicator", Kind::Choice(&["Off", "On", "Auto"], s.zoom_indicator_mode)),
            f("infoBarFullscreen", "Info bar in fullscreen", Kind::Bool(s.info_bar_fullscreen)),
            f("windowTitleExtendedInfo", "Extended window title", Kind::Bool(s.window_title_extended_info)),
            f("smoothAnimatedImages", "Smooth animated images", Kind::Bool(s.smooth_animated_images)),
        ]),
        ("Thumbnails", vec![
            f("panelEnabled", "Thumbnail panel", Kind::Bool(s.panel_enabled)),
            f("panelFullscreenOnly", "Panel only in fullscreen", Kind::Bool(s.panel_fullscreen_only)),
            f("panelPosition", "Panel position", Kind::Choice(&["Top", "Bottom", "Left", "Right"], panel)),
            f("panelPreviewsSize", "Panel thumbnail size", Kind::Int(s.panel_previews_size, 100, 250)),
            f("folderViewIconSize", "Folder view thumbnail size", Kind::Int(s.folder_view_icon_size, 40, 400)),
            f("squareThumbnails", "Square thumbnails", Kind::Bool(s.square_thumbnails)),
            f("thumbnailCache", "Thumbnail disk cache", Kind::Bool(s.thumbnail_cache)),
            f("thumbnailerThreads", "Thumbnailer threads", Kind::Int(s.thumbnailer_threads, 1, 64)),
        ]),
        ("Video", vec![
            f("videoPlayback", "Play videos", Kind::Bool(s.video_playback)),
            f("playVideoSounds", "Play sound", Kind::Bool(s.play_video_sounds)),
            f("mpvBinary", "mpv binary", Kind::Text(s.mpv_binary.clone())),
        ]),
        ("Advanced", vec![
            f("memoryAllocationLimit", "Memory limit per image (MiB)", Kind::Int(s.memory_allocation_limit_mib, 512, 8192)),
            f("JPEGSaveQuality", "JPEG save quality", Kind::Int(s.jpeg_save_quality, 0, 100)),
            f("jxlAnimation", "Animated JPEG XL", Kind::Bool(s.jxl_animation)),
        ]),
    ]
}

/// A built widget and how to read its value back.
struct Control {
    key: &'static str,
    initial: Value,
    read: Box<dyn Fn() -> Value>,
}

fn control(field: Field) -> (gtk::Widget, Control) {
    let key = field.key;
    match field.kind {
        Kind::Bool(v) => {
            let w = gtk::Switch::new();
            w.set_active(v);
            w.set_halign(gtk::Align::End);
            let r = w.clone();
            (w.upcast(), Control { key, initial: Value::Bool(v), read: Box::new(move || Value::Bool(r.is_active())) })
        }
        Kind::Choice(options, v) => {
            let w = gtk::DropDown::from_strings(options);
            w.set_selected(v.max(0) as u32);
            let r = w.clone();
            let value = move |i: u32| {
                if key == "panelPosition" {
                    Value::Str(["top", "bottom", "left", "right"][i as usize].to_owned())
                } else {
                    Value::Int(i64::from(i))
                }
            };
            let initial = value(v.max(0) as u32);
            (w.upcast(), Control { key, initial, read: Box::new(move || value(r.selected())) })
        }
        Kind::Int(v, lo, hi) => {
            let w = gtk::SpinButton::with_range(f64::from(lo), f64::from(hi), 1.0);
            w.set_value(f64::from(v));
            // Read initial back from the clamped widget so out-of-range keys are not silently
            // overwritten on Save when untouched.
            let initial = Value::Int(w.value() as i64);
            let r = w.clone();
            (w.upcast(), Control { key, initial, read: Box::new(move || Value::Int(r.value() as i64)) })
        }
        Kind::Float(v, lo, hi, step) => {
            let w = gtk::SpinButton::with_range(lo, hi, step);
            w.set_digits(2);
            w.set_value(v);
            let initial = Value::Float((w.value() * 100.0).round() / 100.0);
            let r = w.clone();
            (w.upcast(), Control { key, initial, read: Box::new(move || Value::Float((r.value() * 100.0).round() / 100.0)) })
        }
        Kind::Text(v) => {
            let w = gtk::Entry::new();
            w.set_text(&v);
            w.set_width_chars(24);
            let r = w.clone();
            (w.upcast(), Control { key, initial: Value::Str(v), read: Box::new(move || Value::Str(r.text().to_string())) })
        }
    }
}

pub fn open(ui: &Rc<Ui>) {
    let window = gtk::Window::builder()
        .title("Settings")
        .modal(true)
        .transient_for(&ui.window)
        .application(&ui.window.application().expect("window has an application"))
        .default_width(560)
        .default_height(560)
        .css_classes(["qimgv-dialog"])
        .build();
    let notebook = gtk::Notebook::new();
    let mut controls = Vec::new();
    let current_settings = match qimgv_config::Config::load(&ui.config_dir) {
        Ok(c) => {
            ui.config_read_at.set(c.read_at);
            c.settings
        }
        Err(_) => ui.settings.clone(),
    };
    for (title, fields) in pages(&current_settings) {
        let grid = gtk::Grid::builder().row_spacing(8).column_spacing(24).margin_top(12).margin_bottom(12).margin_start(16).margin_end(16).build();
        for (row, field) in fields.into_iter().enumerate() {
            let label = gtk::Label::new(Some(field.label));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            let (widget, ctl) = control(field);
            grid.attach(&label, 0, row as i32, 1, 1);
            grid.attach(&widget, 1, row as i32, 1, 1);
            controls.push(ctl);
        }
        let scroller = gtk::ScrolledWindow::builder().child(&grid).vexpand(true).build();
        notebook.append_page(&scroller, Some(&gtk::Label::new(Some(title))));
    }
    // Controls page: the shortcut registry, read-only.
    let list = gtk::Grid::builder().row_spacing(2).column_spacing(24).margin_top(12).margin_start(16).margin_end(16).build();
    let mut bindings: Vec<(String, String)> = ui.shortcuts.iter().map(|(k, b)| (b.name(), k.to_owned())).collect();
    bindings.sort();
    for (row, (action, keys)) in bindings.iter().enumerate() {
        let a = gtk::Label::new(Some(action));
        a.set_xalign(0.0);
        let k = gtk::Label::new(Some(keys));
        k.set_xalign(0.0);
        list.attach(&a, 0, row as i32, 1, 1);
        list.attach(&k, 1, row as i32, 1, 1);
    }
    notebook.append_page(
        &gtk::ScrolledWindow::builder().child(&list).vexpand(true).build(),
        Some(&gtk::Label::new(Some("Controls"))),
    );

    let note = gtk::Label::new(Some(if ui.write_config {
        "Changes apply on the next start."
    } else {
        "Read-only: start with --write-config to save into qimgv.conf."
    }));
    note.set_xalign(0.0);
    note.set_hexpand(true);
    let save = gtk::Button::with_label("Save");
    save.set_sensitive(ui.write_config);
    let close = gtk::Button::with_label("Close");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_margin_top(8);
    buttons.set_margin_bottom(12);
    buttons.set_margin_start(16);
    buttons.set_margin_end(16);
    buttons.append(&note);
    buttons.append(&save);
    buttons.append(&close);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&notebook);
    column.append(&buttons);
    window.set_child(Some(&column));

    let w = window.clone();
    close.connect_clicked(move |_| w.close());
    let esc = gtk::EventControllerKey::new();
    let esc_w = window.clone();
    esc.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            esc_w.close();
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    window.add_controller(esc);
    let (ui_save, w) = (ui.clone(), window.clone());
    save.connect_clicked(move |_| {
        let changes: Vec<(&str, Value)> = controls
            .iter()
            .map(|c| (c.key, (c.read)(), &c.initial))
            .filter(|(_, now, initial)| now != *initial)
            .map(|(k, now, _)| (k, now))
            .collect();
        if changes.is_empty() {
            w.close();
            return;
        }
        let path = ui_save.config_dir.join("qimgv.conf");
        match writer::write_general(&path, &changes, ui_save.config_read_at.get()) {
            Ok(new_mtime) => {
                ui_save.config_read_at.set(new_mtime);
                eprintln!("settings saved: {}", changes.iter().map(|(k, v)| format!("{k}={}", v.to_ini())).collect::<Vec<_>>().join(" "));
                crate::edits::show_message(&ui_save, "Settings saved; restart to apply");
                w.close();
            }
            Err(error) => crate::show_status(&ui_save.status, &format!("Settings not saved: {error}")),
        }
    });
    window.present();
}
