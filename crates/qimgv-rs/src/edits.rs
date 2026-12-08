//! Image edits and saving: `Core::edit_template`, `rotateByDegrees`, `flipH/V`, `resize`,
//! `discardEdits`, `saveCurrentFile(As)` (`upstream/qimgv/core.cpp:982-1075`) and the save
//! overlay that `showSaveOverlay` enables.
//!
//! Disk encoding (`save::save`) and large resizes run off the GTK main thread via
//! `gio::spawn_blocking`, validating that the current path has not changed before mutating
//! viewer state.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use qimgv_core::DecodedImage;
use qimgv_decode::{edit, save, scale};

use crate::controls::Ui;

/// Bottom-centered bar with Save, Save as and Discard, shown while the image is edited.
pub fn build_save_overlay() -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("save-overlay");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    bar.set_margin_bottom(24);
    bar.append(&gtk::Label::new(Some("Image edited")));
    for (label, name) in [("Save", "save"), ("Save as", "save-as"), ("Discard", "discard")] {
        let button = gtk::Button::with_label(label);
        button.set_widget_name(name);
        button.set_focusable(false);
        bar.append(&button);
    }
    bar.set_visible(false);
    bar
}

pub fn connect_save_overlay(ui: &Rc<Ui>) {
    let mut child = ui.save_overlay.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        let Ok(button) = widget.downcast::<gtk::Button>() else {
            continue;
        };
        let ui = ui.clone();
        button.connect_clicked(move |button| match button.widget_name().as_str() {
            "save" => save_current(&ui, None),
            "save-as" => save_as(&ui),
            _ => discard(&ui),
        });
    }
}

/// `edit_template` in document view: replace the edited image and show it.
pub fn apply(ui: &Ui, operation: impl FnOnce(&DecodedImage) -> Option<DecodedImage>) {
    if ui.movie.is_active() {
        show_message(ui, "Editing animated images is not supported");
        return;
    }
    let Some(current) = ui.state.borrow().current_image() else {
        return;
    };
    let Some(result) = operation(&current) else {
        return;
    };
    apply_result(ui, Arc::new(result));
}

fn apply_result(ui: &Ui, result: Arc<DecodedImage>) {
    ui.state.borrow_mut().edited = Some(result.clone());
    ui.canvas.show_image(result);
    ui.save_overlay.set_visible(ui.show_save_overlay);
    crate::info::update(ui);
}

pub fn rotate(ui: &Ui, degrees: i32) {
    apply(ui, |image| Some(edit::rotated(image, degrees)));
}

pub fn flip(ui: &Ui, horizontal: bool) {
    apply(ui, |image| {
        Some(if horizontal { edit::flipped_h(image) } else { edit::flipped_v(image) })
    });
}

pub fn discard(ui: &Ui) {
    let original = {
        let mut state = ui.state.borrow_mut();
        if state.edited.take().is_none() {
            None
        } else {
            state.original.clone()
        }
    };
    if let Some(original) = original {
        ui.canvas.show_image(original);
    }
    ui.save_overlay.set_visible(false);
    crate::info::update(ui);
}

/// `saveCurrentFileAs`: encodes and writes the current (edited or original) image off the
/// GTK main thread so large PNG/JPEG saves never freeze the UI.
pub fn save_current(ui: &Rc<Ui>, dest: Option<PathBuf>) {
    let (image, path) = {
        let state = ui.state.borrow();
        (state.current_image(), dest.or_else(|| state.current_path()))
    };
    let (Some(image), Some(path)) = (image, path) else {
        return;
    };
    let quality = ui.jpeg_quality;
    let weak = Rc::downgrade(ui);
    let save_image = Arc::clone(&image);
    let save_path = path.clone();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || save::save(&save_image, &save_path, quality)).await;
        let Some(ui) = weak.upgrade() else {
            return;
        };
        match result {
            Ok(Ok(())) => {
                let mut hide_overlay = false;
                {
                    let mut state = ui.state.borrow_mut();
                    state.frames.remove(&path);
                    if state.cache.contains_key(&path) || state.current_path().as_deref() == Some(path.as_path()) {
                        state.cache.insert(path.clone(), Arc::clone(&image));
                    }
                    if state.current_path().as_deref() == Some(path.as_path()) {
                        // Only clear `edited` if the user hasn't made another edit while saving.
                        let still_same = state
                            .current_image()
                            .is_some_and(|cur| Arc::ptr_eq(&cur, &image));
                        if still_same {
                            state.set_current_image(path.clone(), Arc::clone(&image));
                            hide_overlay = true;
                        }
                    }
                }
                ui.thumbs.invalidate(&path);
                crate::info::invalidate_cache(&ui);
                if hide_overlay {
                    ui.save_overlay.set_visible(false);
                }
                crate::info::update(&ui);
                show_message(&ui, &format!("File saved: {}", path.display()));
            }
            Ok(Err(error)) => crate::show_status(&ui.status, &format!("Could not save file: {error}")),
            Err(_) => crate::show_status(&ui.status, "Could not save file: worker cancelled"),
        }
    });
}

pub fn save_as(ui: &Rc<Ui>) {
    let dialog = gtk::FileDialog::builder().title("Save as").modal(true).build();
    if let Some(path) = ui.state.borrow().current_path() {
        dialog.set_initial_file(Some(&gio::File::for_path(&path)));
    }
    let ui = ui.clone();
    dialog.save(Some(&ui.window.clone()), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            save_current(&ui, Some(path));
        }
    });
}

/// Resize dialog: width and height with an optional fixed aspect ratio, scaled with level 1
/// off the GTK main thread.
pub fn resize_dialog(ui: &Rc<Ui>) {
    if ui.movie.is_active() {
        show_message(ui, "Editing animated images is not supported");
        return;
    }
    let (Some(current), Some(target_path)) = (
        ui.state.borrow().current_image(),
        ui.state.borrow().current_path(),
    ) else {
        return;
    };
    let (w0, h0) = (current.width(), current.height());
    let dialog = gtk::Window::builder()
        .title("Resize")
        .modal(true)
        .transient_for(&ui.window)
        .application(&ui.window.application().expect("window has an application"))
        .resizable(false)
        .css_classes(["qimgv-dialog"])
        .build();
    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let width = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    let height = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    width.set_value(f64::from(w0));
    height.set_value(f64::from(h0));
    let keep = gtk::CheckButton::with_label("Keep aspect ratio");
    keep.set_active(true);
    let cancel = gtk::Button::with_label("Cancel");
    let ok = gtk::Button::with_label("Resize");
    grid.attach(&gtk::Label::new(Some("Width")), 0, 0, 1, 1);
    grid.attach(&width, 1, 0, 1, 1);
    grid.attach(&gtk::Label::new(Some("Height")), 0, 1, 1, 1);
    grid.attach(&height, 1, 1, 1, 1);
    grid.attach(&keep, 0, 2, 2, 1);
    grid.attach(&cancel, 0, 3, 1, 1);
    grid.attach(&ok, 1, 3, 1, 1);
    dialog.set_child(Some(&grid));

    let ratio = f64::from(w0) / f64::from(h0);
    let syncing = Rc::new(std::cell::Cell::new(false));
    {
        let (height, keep, syncing) = (height.clone(), keep.clone(), syncing.clone());
        width.connect_value_changed(move |w| {
            if keep.is_active() && !syncing.replace(true) {
                height.set_value((w.value() / ratio).round().max(1.0));
                syncing.set(false);
            }
        });
    }
    {
        let (width, keep, syncing) = (width.clone(), keep.clone(), syncing.clone());
        height.connect_value_changed(move |h| {
            if keep.is_active() && !syncing.replace(true) {
                width.set_value((h.value() * ratio).round().max(1.0));
                syncing.set(false);
            }
        });
    }
    let close = dialog.clone();
    cancel.connect_clicked(move |_| close.close());
    let esc = gtk::EventControllerKey::new();
    let esc_close = dialog.clone();
    esc.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            esc_close.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    dialog.add_controller(esc);

    let (ui, close) = (ui.clone(), dialog.clone());
    ok.connect_clicked(move |_| {
        let (w, h) = (width.value() as u32, height.value() as u32);
        close.close();
        if (w, h) == (w0, h0) {
            return;
        }
        let img = Arc::clone(&current);
        let orig = Arc::clone(&current);
        let expected_path = target_path.clone();
        let weak = Rc::downgrade(&ui);
        glib::spawn_future_local(async move {
            let job = gio::spawn_blocking(move || scale::scale_level(&img, w, h, 1)).await;
            let (Some(ui), Ok(resized)) = (weak.upgrade(), job) else {
                return;
            };
            let still_same = {
                let state = ui.state.borrow();
                state.current_path().as_deref() == Some(expected_path.as_path())
                    && state.current_image().is_some_and(|cur| Arc::ptr_eq(&cur, &orig))
            };
            if still_same {
                apply_result(&ui, Arc::new(resized));
            }
        });
    });
    dialog.present();
}

/// `showMessageSuccess`: the status label for 1.5 s.
pub fn show_message(ui: &Ui, message: &str) {
    if crate::debug_enabled() {
        eprintln!("{message}");
    }
    ui.status.set_text(message);
    ui.status.set_visible(true);
    let status = ui.status.clone();
    let text = message.to_owned();
    glib::timeout_add_local_once(Duration::from_millis(1500), move || {
        if status.text() == text {
            status.set_visible(false);
        }
    });
}
