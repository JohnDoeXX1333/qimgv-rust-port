//! `print` (`Core::print`, `upstream/qimgv/core.cpp:1164-1181`): GTK's print dialog, which
//! offers printers and PDF output, with the image fitted to the page and centered
//! (`printFitToPage`, upstream's default). Only still images print, as upstream allows.
//! Test hook: `QIMGV_RS_PRINT_TO=<file.pdf>` exports without the dialog.

use std::rc::Rc;

use gtk4 as gtk;
use gtk::cairo;
use gtk::prelude::*;

use crate::controls::Ui;

pub fn print(ui: &Rc<Ui>) {
    if ui.movie.is_active() || ui.video.is_active() {
        crate::show_status(&ui.status, "Can only print static images");
        return;
    }
    let Some(image) = ui.state.borrow().current_image() else {
        return;
    };
    let name = ui
        .state
        .borrow()
        .current_path()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "image".into());
    let operation = gtk::PrintOperation::new();
    operation.set_n_pages(1);
    operation.set_job_name(&name);
    operation.set_use_full_page(false);
    let (w, h) = (image.width() as i32, image.height() as i32);
    if w > h {
        let setup = gtk::PageSetup::new();
        setup.set_orientation(gtk::PageOrientation::Landscape);
        operation.set_default_page_setup(Some(&setup));
    }
    // Cairo wants premultiplied BGRA (native-endian ARGB32).
    let mut data = Vec::with_capacity(image.rgba().len());
    if image.has_alpha() {
        for p in image.rgba().chunks_exact(4) {
            let a = u16::from(p[3]);
            let pre = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
            data.extend_from_slice(&[pre(p[2]), pre(p[1]), pre(p[0]), p[3]]);
        }
    } else {
        for p in image.rgba().chunks_exact(4) {
            data.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
    }
    let stride = w * 4;
    let format = if image.has_alpha() { cairo::Format::ARgb32 } else { cairo::Format::Rgb24 };
    let surface = cairo::ImageSurface::create_for_data(data, format, w, h, stride).ok();
    operation.connect_draw_page(move |_, context, _| {
        let Some(surface) = surface.as_ref() else {
            return;
        };
        let cr = context.cairo_context();
        let (pw, ph) = (context.width(), context.height());
        let scale = (pw / f64::from(w)).min(ph / f64::from(h));
        cr.translate((pw - f64::from(w) * scale) / 2.0, (ph - f64::from(h) * scale) / 2.0);
        cr.scale(scale, scale);
        let _ = cr.set_source_surface(surface, 0.0, 0.0);
        let _ = cr.paint();
    });
    let action = match std::env::var("QIMGV_RS_PRINT_TO") {
        Ok(target) => {
            operation.set_export_filename(&target);
            gtk::PrintOperationAction::Export
        }
        Err(_) => gtk::PrintOperationAction::PrintDialog,
    };
    match operation.run(action, Some(&ui.window)) {
        Ok(result) => eprintln!("print: {result:?}"),
        Err(error) => crate::show_status(&ui.status, &format!("Print failed: {error}")),
    }
}
