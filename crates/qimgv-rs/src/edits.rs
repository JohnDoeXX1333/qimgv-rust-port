//! Image edits and saving: `Core::edit_template`, `rotateByDegrees`, `flipH/V`, `resize`,
//! `discardEdits`, `saveCurrentFile(As)` (`upstream/qimgv/core.cpp:982-1075`) and the save
//! overlay that `showSaveOverlay` enables.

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
    // edit_template works on static images only.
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
    let result = Arc::new(result);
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

/// `saveCurrentFileAs`: writes the current (edited or original) image to `dest`, or over
/// the open file when `dest` is `None`.
pub fn save_current(ui: &Ui, dest: Option<PathBuf>) {
    let (image, path) = {
        let state = ui.state.borrow();
        (state.current_image(), dest.or_else(|| state.current_path()))
    };
    let (Some(image), Some(path)) = (image, path) else {
        return;
    };
    match save::save(&image, &path, ui.jpeg_quality) {
        Ok(()) => {
            {
                let mut state = ui.state.borrow_mut();
                if state.current_path().as_deref() == Some(path.as_path()) {
                    // ImageStatic::save swaps the edited image in as the new original.
                    state.original = Some(image);
                    state.edited = None;
                }
            }
            ui.save_overlay.set_visible(false);
            crate::info::update(ui);
            show_message(ui, &format!("File saved: {}", path.display()));
        }
        Err(error) => crate::show_status(&ui.status, &format!("Could not save file: {error}")),
    }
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

/// Resize dialog: width and height with an optional fixed aspect ratio (a subset of
/// upstream's ResizeDialog), scaled with level 1 as `Core::resize` does.
pub fn resize_dialog(ui: &Rc<Ui>) {
    let Some(current) = ui.state.borrow().current_image() else {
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
    let (ui, close) = (ui.clone(), dialog.clone());
    ok.connect_clicked(move |_| {
        let (w, h) = (width.value() as u32, height.value() as u32);
        close.close();
        if (w, h) != (w0, h0) {
            apply(&ui, |image| Some(scale::scale_level(image, w, h, 1)));
            eprintln!("resized to {w}x{h}");
        }
    });
    dialog.present();
}

/// `showMessageSuccess`: the status label for 1.5 s.
pub fn show_message(ui: &Ui, message: &str) {
    eprintln!("{message}");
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
