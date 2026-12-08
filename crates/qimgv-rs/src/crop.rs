//! Crop mode: `Core::toggleCropPanel` and `CropOverlay` (`upstream/qimgv/core.cpp:947`,
//! `upstream/qimgv/gui/overlays/cropoverlay.cpp:594-608`). Drag selects a rectangle; Enter
//! applies `defaultCropAction` (0 crop, 1 crop and save), Shift+Enter crops and saves, Esc
//! leaves crop mode, Ctrl+A selects the whole image. Not ported yet: selection handles,
//! moving the selection, the side panel with numeric fields and aspect presets.

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::gdk;
use gtk::prelude::*;

use qimgv_decode::edit;

use crate::controls::Ui;

#[derive(Default)]
pub struct CropState {
    pub active: Cell<bool>,
    /// Image pixel rectangle `(x, y, width, height)`.
    pub selection: Cell<Option<(u32, u32, u32, u32)>>,
    drag_start: Cell<Option<(f64, f64)>>,
}

pub fn build_overlay() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_visible(false);
    area.set_can_target(true);
    area
}

pub fn connect(ui: &Rc<Ui>) {
    let area = &ui.crop_overlay;
    let draw_ui = Rc::downgrade(ui);
    area.set_draw_func(move |_, cr, width, height| {
        let Some(ui) = draw_ui.upgrade() else {
            return;
        };
        let dpr = ui.canvas.dpr();
        let rect = ui.crop.selection.get().and_then(|(x, y, w, h)| {
            ui.canvas.read_view(|view| {
                let (x0, y0) = view.image_to_viewport((f64::from(x), f64::from(y)));
                let (x1, y1) = view.image_to_viewport((f64::from(x + w), f64::from(y + h)));
                (x0 / dpr, y0 / dpr, (x1 - x0) / dpr, (y1 - y0) / dpr)
            })
        });
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
        cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
        if let Some((x, y, w, h)) = rect {
            cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
            cr.rectangle(x, y, w, h);
        }
        let _ = cr.fill();
        if let Some((x, y, w, h)) = rect {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
            cr.set_line_width(1.0);
            cr.rectangle(x.floor() + 0.5, y.floor() + 0.5, w.round(), h.round());
            let _ = cr.stroke();
        }
    });

    let drag = gtk::GestureDrag::new();
    drag.set_button(1);
    let begin_ui = ui.clone();
    drag.connect_drag_begin(move |_, x, y| {
        let dpr = begin_ui.canvas.dpr();
        begin_ui.crop.drag_start.set(Some((x * dpr, y * dpr)));
    });
    let update_ui = ui.clone();
    drag.connect_drag_update(move |gesture, ox, oy| {
        let ui = &update_ui;
        let (Some(start), Some((sx, sy))) = (ui.crop.drag_start.get(), gesture.start_point()) else {
            return;
        };
        let dpr = ui.canvas.dpr();
        let end = ((sx + ox) * dpr, (sy + oy) * dpr);
        let rect = ui.canvas.read_view(|view| view.image_rect(start, end)).flatten();
        ui.crop.selection.set(rect);
        ui.crop_overlay.queue_draw();
    });
    area.add_controller(drag);
}

pub fn toggle(ui: &Ui) {
    if ui.crop.active.get() {
        leave(ui);
    } else if !ui.movie.is_active()
        && !ui.video.is_active()
        && !crate::folder_mode(ui)
        && ui.state.borrow().current_image().is_some()
    {
        ui.crop.active.set(true);
        ui.crop.selection.set(None);
        ui.crop_overlay.set_visible(true);
        ui.crop_overlay.queue_draw();
    }
}

pub fn leave(ui: &Ui) {
    ui.crop.active.set(false);
    ui.crop.selection.set(None);
    ui.crop_overlay.set_visible(false);
}

/// Crop-mode keys, checked before the shortcut registry. Returns whether the key was used.
pub fn handle_key(ui: &Rc<Ui>, keyval: gdk::Key, state: gdk::ModifierType) -> bool {
    if !ui.crop.active.get() {
        return false;
    }
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    match keyval {
        gdk::Key::Return | gdk::Key::KP_Enter if ui.crop.selection.get().is_some() => {
            let save = shift || ui.default_crop_action == 1;
            apply(ui, save);
            true
        }
        gdk::Key::Escape => {
            leave(ui);
            true
        }
        gdk::Key::a | gdk::Key::A if ctrl => {
            let size = ui.canvas.read_view(|view| view.image_size()).flatten();
            if let Some((w, h)) = size {
                ui.crop.selection.set(Some((0, 0, w, h)));
                ui.crop_overlay.queue_draw();
            }
            true
        }
        _ => false,
    }
}

fn apply(ui: &Rc<Ui>, save: bool) {
    let Some((x, y, w, h)) = ui.crop.selection.get() else {
        return;
    };
    leave(ui);
    crate::edits::apply(ui, |image| edit::cropped(image, x, y, w, h));
    if save {
        crate::edits::save_current(ui, None);
    }
}

/// Keeps the overlay in step with zoom and scroll.
pub fn redraw(ui: &Ui) {
    if ui.crop.active.get() {
        ui.crop_overlay.queue_draw();
    }
}
