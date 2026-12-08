//! Context menu (`ContextMenu`, `upstream/qimgv/gui/contextmenu.cpp:17-125`): the same
//! entries as upstream, each running its action, with the user's shortcut shown beside it.

use std::rc::Rc;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_core::Action;

use crate::controls::Ui;

const SECTIONS: &[&[(&str, Action)]] = &[
    &[
        ("Zoom in", Action::ZoomIn),
        ("Zoom out", Action::ZoomOut),
        ("Original size", Action::FitNormal),
        ("Fit width", Action::FitWidth),
        ("Fit window", Action::FitWindow),
        ("Fit window (stretch)", Action::FitWindowStretch),
    ],
    &[
        ("Rotate left", Action::RotateLeft),
        ("Rotate right", Action::RotateRight),
        ("Flip horizontal", Action::FlipH),
        ("Flip vertical", Action::FlipV),
        ("Crop", Action::Crop),
        ("Resize", Action::Resize),
    ],
    &[
        ("Print", Action::Print),
        ("Quick copy", Action::CopyFile),
        ("Quick move", Action::MoveFile),
        ("Move to trash", Action::MoveToTrash),
    ],
    &[
        ("Open", Action::Open),
        ("Folder View", Action::FolderView),
        ("Settings", Action::OpenSettings),
        ("Show in folder", Action::ShowInDirectory),
    ],
];

/// The first key bound to `action`, for the hint column.
fn shortcut_for(ui: &Ui, action: Action) -> String {
    let name = action.as_str();
    ui.shortcuts
        .iter()
        .filter(|(_, binding)| binding.name() == name)
        .map(|(token, _)| token.to_owned())
        .min_by_key(|token| (token.len(), token.clone()))
        .unwrap_or_default()
}

/// The menu panel: built once, lives in the window overlay (upstream's menu is a widget
/// inside the window too), so it needs no popup grab from the compositor.
pub fn build(ui: &Rc<Ui>) {
    let panel = &ui.menu;
    panel.add_css_class("qimgv-menu");
    panel.set_halign(gtk::Align::Start);
    panel.set_valign(gtk::Align::Start);
    panel.set_visible(false);
    for (i, section) in SECTIONS.iter().enumerate() {
        if i > 0 {
            panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        for &(label, action) in *section {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 24);
            let name = gtk::Label::new(Some(label));
            name.set_xalign(0.0);
            name.set_hexpand(true);
            let hint = gtk::Label::new(Some(&shortcut_for(ui, action)));
            hint.add_css_class("shortcut");
            row.append(&name);
            row.append(&hint);
            let button = gtk::Button::new();
            button.set_child(Some(&row));
            button.set_focusable(false);
            let weak = Rc::downgrade(ui);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    hide(&ui);
                    crate::controls::run_action(&ui, action);
                }
            });
            panel.append(&button);
        }
    }
    // "Open with...": the user's scripts.
    if !ui.scripts.is_empty() {
        panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for script in &ui.scripts {
            let label = gtk::Label::new(Some(&format!("Open with {}", script.name)));
            label.set_xalign(0.0);
            let button = gtk::Button::new();
            button.set_child(Some(&label));
            button.set_focusable(false);
            let (weak, name) = (Rc::downgrade(ui), script.name.clone());
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    hide(&ui);
                    crate::controls::run_script(&ui, &name);
                }
            });
            panel.append(&button);
        }
    }
}

pub fn is_open(ui: &Ui) -> bool {
    ui.menu.is_visible()
}

pub fn hide(ui: &Ui) {
    ui.menu.set_visible(false);
}

/// `contextMenu`: show the menu at the pointer (or the view center), kept inside the
/// window; a second press closes it.
pub fn show(ui: &Rc<Ui>) {
    if crate::folder_mode(ui) {
        return;
    }
    if is_open(ui) {
        hide(ui);
        return;
    }
    let dpr = ui.canvas.dpr();
    let (w, h) = (f64::from(ui.canvas.width()), f64::from(ui.canvas.height()));
    let (x, y) = ui
        .canvas
        .read_view(|v| v.cursor)
        .flatten()
        .map_or((w / 2.0, h / 2.0), |(x, y)| (x / dpr, y / dpr));
    let (_, natural, _, _) = ui.menu.measure(gtk::Orientation::Horizontal, -1);
    let (_, natural_h, _, _) = ui.menu.measure(gtk::Orientation::Vertical, natural);
    let left = x.min(w - f64::from(natural)).max(0.0);
    let top = y.min(h - f64::from(natural_h)).max(0.0);
    ui.menu.set_margin_start(left as i32);
    ui.menu.set_margin_top(top as i32);
    ui.menu.set_visible(true);
    // The real size is known after the first layout; keep the menu inside the window.
    let menu = ui.menu.clone();
    menu.add_tick_callback(move |menu, _| {
        if !menu.is_visible() {
            return glib::ControlFlow::Break;
        }
        let (mw, mh) = (f64::from(menu.width()), f64::from(menu.height()));
        if mh <= 1.0 {
            return glib::ControlFlow::Continue;
        }
        menu.set_margin_start(x.min(w - mw).max(0.0) as i32);
        menu.set_margin_top(y.min(h - mh).max(0.0) as i32);
        glib::ControlFlow::Break
    });
}
