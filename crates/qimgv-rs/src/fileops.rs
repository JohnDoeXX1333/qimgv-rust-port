//! File actions in the viewer: copy and move overlays over `savedPaths`
//! (`CopyOverlay`), trash and permanent removal with `confirmTrash` / `confirmDelete`,
//! rename (`RenameOverlay`), clipboard copy, paste (`openFromClipboard`), show in
//! directory and set wallpaper (`upstream/qimgv/core.cpp:349-480,655-760,1134`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk4 as gtk;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use qimgv_fileops as ops;

use crate::controls::Ui;

static CLIPBOARD_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Copy,
    Move,
}

/// The copy/move destination overlay: `savedPaths` numbered 1 to 9, 0 browses.
pub struct TransferOverlay {
    pub panel: gtk::Box,
    title: gtk::Label,
    mode: Cell<Option<Transfer>>,
    paths: RefCell<Vec<PathBuf>>,
}

impl TransferOverlay {
    pub fn new(saved_paths: &[String]) -> Self {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 4);
        panel.add_css_class("transfer-overlay");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_visible(false);
        let title = gtk::Label::new(None);
        title.add_css_class("heading");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        panel.append(&title);
        panel.append(&list);
        let paths: Vec<PathBuf> = saved_paths.iter().filter(|p| !p.is_empty()).map(PathBuf::from).collect();
        for (i, path) in paths.iter().take(9).enumerate() {
            let row = gtk::Label::new(Some(&format!("{}   {}", i + 1, path.display())));
            row.set_xalign(0.0);
            list.append(&row);
        }
        let browse = gtk::Label::new(Some("0   Browse..."));
        browse.set_xalign(0.0);
        list.append(&browse);
        Self { panel, title, mode: Cell::new(None), paths: RefCell::new(paths) }
    }

    fn open(&self, mode: Transfer) {
        self.title.set_text(match mode {
            Transfer::Copy => "Copy to",
            Transfer::Move => "Move to",
        });
        self.mode.set(Some(mode));
        self.panel.set_visible(true);
    }

    fn close(&self) {
        self.mode.set(None);
        self.panel.set_visible(false);
    }
}

/// Keys while the transfer overlay is open. Returns whether the key was used.
pub fn handle_key(ui: &Rc<Ui>, keyval: gdk::Key) -> bool {
    let overlay = &ui.transfer;
    let Some(mode) = overlay.mode.get() else {
        return false;
    };
    if keyval == gdk::Key::Escape {
        overlay.close();
        return true;
    }
    let digit = keyval.to_unicode().and_then(|c| c.to_digit(10)).or(match keyval {
        gdk::Key::KP_0 => Some(0),
        gdk::Key::KP_1 => Some(1),
        gdk::Key::KP_2 => Some(2),
        gdk::Key::KP_3 => Some(3),
        gdk::Key::KP_4 => Some(4),
        gdk::Key::KP_5 => Some(5),
        gdk::Key::KP_6 => Some(6),
        gdk::Key::KP_7 => Some(7),
        gdk::Key::KP_8 => Some(8),
        gdk::Key::KP_9 => Some(9),
        _ => None,
    });
    let Some(digit) = digit else {
        return true;
    };
    overlay.close();
    if digit == 0 {
        browse(ui, mode);
    } else if let Some(dest) = overlay.paths.borrow().get(digit as usize - 1).cloned() {
        transfer(ui, mode, &dest);
    }
    true
}

pub fn open_copy(ui: &Ui) {
    if ui.state.borrow().current_path().is_some() {
        ui.transfer.open(Transfer::Copy);
    }
}

pub fn open_move(ui: &Ui) {
    if ui.state.borrow().current_path().is_some() {
        ui.transfer.open(Transfer::Move);
    }
}

fn browse(ui: &Rc<Ui>, mode: Transfer) {
    let dialog = gtk::FileDialog::builder().title("Select destination").modal(true).build();
    let ui = ui.clone();
    dialog.select_folder(Some(&ui.window.clone()), None::<&gio::Cancellable>, move |result| {
        if let Some(dest) = result.ok().and_then(|f| f.path()) {
            transfer(&ui, mode, &dest);
        }
    });
}

/// `doInteractiveCopy` / `doInteractiveMove` for one file: an existing destination asks
/// before replacing.
fn transfer(ui: &Rc<Ui>, mode: Transfer, dest: &Path) {
    let Some(src) = ui.state.borrow().current_path() else {
        return;
    };
    let run = |force: bool| match mode {
        Transfer::Copy => ops::copy_file_to(&src, dest, force),
        Transfer::Move => ops::move_file_to(&src, dest, force),
    };
    match run(false) {
        Ok(path) => done(ui, mode, &path),
        Err(ops::FileOpError::DestinationFileExists) => {
            let (ui, dest, src) = (ui.clone(), dest.to_path_buf(), src.clone());
            let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            confirm(&ui.clone(), "Replace file?", &format!("{name} already exists in {}.", dest.display()), "Replace", move || {
                let result = match mode {
                    Transfer::Copy => ops::copy_file_to(&src, &dest, true),
                    Transfer::Move => ops::move_file_to(&src, &dest, true),
                };
                match result {
                    Ok(path) => done(&ui, mode, &path),
                    Err(error) => crate::show_status(&ui.status, &error.to_string()),
                }
            });
        }
        Err(error) => crate::show_status(&ui.status, &error.to_string()),
    }
}

fn done(ui: &Rc<Ui>, mode: Transfer, path: &Path) {
    let verb = if mode == Transfer::Copy { "Copied" } else { "Moved" };
    crate::edits::show_message(ui, &format!("{verb} to {}", path.parent().unwrap_or(path).display()));
    if mode == Transfer::Move {
        crate::navigation::refresh_now(ui);
    }
}

/// A modal yes/no question; `on_yes` runs only on the confirming button.
fn confirm(ui: &Rc<Ui>, title: &str, detail: &str, yes: &str, on_yes: impl FnOnce() + 'static) {
    let dialog = gtk::AlertDialog::builder()
        .message(title)
        .detail(detail)
        .buttons(["Cancel", yes])
        .cancel_button(0)
        .default_button(1)
        .modal(true)
        .build();
    dialog.choose(Some(&ui.window), None::<&gio::Cancellable>, move |result| {
        if result == Ok(1) {
            on_yes();
        }
    });
}

/// `moveToTrash` (`confirmTrash`) and `removePermanent` (`confirmDelete`).
pub fn remove(ui: &Rc<Ui>, trash: bool) {
    let Some(path) = ui.state.borrow().current_path() else {
        return;
    };
    let run = {
        let ui = ui.clone();
        let path = path.clone();
        move || {
            if qimgv_core::is_media_path(&path) {
                crate::video::stop(&ui);
            }
            let result = if trash { ops::move_to_trash(&path) } else { ops::remove_file(&path) };
            match result {
                Ok(()) => {
                    crate::edits::show_message(&ui, if trash { "Moved to trash" } else { "File removed" });
                    crate::navigation::refresh_now(&ui);
                }
                Err(error) => crate::show_status(&ui.status, &error.to_string()),
            }
        }
    };
    let ask = if trash { ui.confirm_trash } else { ui.confirm_delete };
    if ask {
        let (title, yes) = if trash {
            ("Move to trash", "Move to trash")
        } else {
            ("Delete permanently", "Delete")
        };
        let detail = if trash { "Move item to trash?" } else { "Delete item permanently?" };
        confirm(ui, title, detail, yes, run);
    } else {
        run();
    }
}

/// `showRenameDialog`.
pub fn rename_dialog(ui: &Rc<Ui>) {
    let Some(path) = ui.state.borrow().current_path() else {
        return;
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dialog = gtk::Window::builder()
        .title("Rename")
        .modal(true)
        .transient_for(&ui.window)
        .application(&ui.window.application().expect("window has an application"))
        .resizable(false)
        .css_classes(["qimgv-dialog"])
        .build();
    let entry = gtk::Entry::new();
    entry.set_text(&name);
    entry.set_width_chars(40);
    entry.set_margin_top(12);
    entry.set_margin_bottom(12);
    entry.set_margin_start(12);
    entry.set_margin_end(12);
    // Select the base name without the extension, as upstream's overlay does. GTK selects
    // all text when the entry takes focus, so the selection is applied after showing.
    let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().chars().count()).unwrap_or(0);
    dialog.set_child(Some(&entry));
    let select = entry.clone();
    dialog.connect_map(move |_| {
        let entry = select.clone();
        glib::idle_add_local_once(move || {
            entry.grab_focus_without_selecting();
            entry.select_region(0, stem as i32);
        });
    });
    let esc = gtk::EventControllerKey::new();
    let esc_close = dialog.clone();
    esc.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            esc_close.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    dialog.add_controller(esc);
    let (ui, close) = (ui.clone(), dialog.clone());
    entry.connect_activate(move |entry| {
        let new_name = entry.text().to_string();
        close.close();
        if new_name == name {
            return;
        }
        match ops::rename_file(&path, &new_name) {
            Ok(_dest) => {
                {
                    let mut state = ui.state.borrow_mut();
                    state.cache.remove(&path);
                    state.frames.remove(&path);
                    if let Some(model) = state.model.as_mut() {
                        let _ = model.refresh();
                        model.select_name(&new_name);
                    }
                }
                ui.thumbs.invalidate(&path);
                crate::navigation::reset_shuffle(&ui);
                crate::sync_paths(&ui);
                crate::reload_current(&ui);
            }
            Err(error) => crate::show_status(&ui.status, &error.to_string()),
        }
    });
    dialog.present();
}

/// `copyFileClipboard`: the file as a URI list (plus the GNOME and KDE copy formats file
/// managers paste from) and the image itself.
pub fn copy_file(ui: &Ui) {
    let Some(path) = ui.state.borrow().current_path() else {
        return;
    };
    let uri = gio::File::for_path(&path).uri().to_string();
    let bytes = |s: String| glib::Bytes::from_owned(s.into_bytes());
    let mut providers = vec![
        gdk::ContentProvider::for_bytes("text/uri-list", &bytes(format!("{uri}\r\n"))),
        gdk::ContentProvider::for_bytes("x-special/gnome-copied-files", &bytes(format!("copy\n{uri}"))),
        gdk::ContentProvider::for_bytes("application/x-kde-cutselection", &bytes("0".to_owned())),
        gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &bytes(uri.clone())),
    ];
    if let Some(image) = ui.state.borrow().current_image() {
        let texture = crate::canvas::texture_from(&image);
        providers.push(gdk::ContentProvider::for_value(&texture.to_value()));
    }
    ui.window.clipboard().set_content(Some(&gdk::ContentProvider::new_union(&providers))).ok();
    crate::edits::show_message(ui, "File copied");
}

/// `copyPathClipboard`.
pub fn copy_path(ui: &Ui) {
    if let Some(path) = ui.state.borrow().current_path() {
        ui.window.clipboard().set_text(&path.to_string_lossy());
        crate::edits::show_message(ui, "Path copied");
    }
}

/// `openFromClipboard`: a file URI or path opens that file; an image is saved to a temp
/// file and opened.
pub fn paste(ui: &Rc<Ui>) {
    let clipboard = ui.window.clipboard();
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        // Raw stream read: file managers offer text/uri-list, terminals plain text.
        let mimes = ["text/uri-list", "text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
        if let Ok((stream, _mime)) = clipboard.read_future(&mimes, glib::Priority::DEFAULT).await {
            let mut data = Vec::new();
            loop {
                match stream.read_bytes_future(65536, glib::Priority::DEFAULT).await {
                    Ok(chunk) if !chunk.is_empty() => data.extend_from_slice(&chunk),
                    _ => break,
                }
            }
            let text = String::from_utf8_lossy(&data).into_owned();
            let first = text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#'))
                .unwrap_or("")
                .to_owned();
            let path = if first.starts_with("file://") {
                gio::File::for_uri(&first).path()
            } else {
                Some(PathBuf::from(&first))
            };
            if let Some(path) = path.filter(|p| !first.is_empty() && p.exists()) {
                crate::open_path(&ui, &path);
                return;
            }
        }
        if let Ok(Some(texture)) = clipboard.read_texture_future().await {
            let seq = CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "qimgv-rs-clipboard-{}-{seq}.png",
                std::process::id()
            ));
            if texture.save_to_png(&path).is_ok() {
                ui.state.borrow_mut().cache.remove(&path);
                ui.state.borrow_mut().frames.remove(&path);
                crate::open_path(&ui, &path);
                return;
            }
        }
        crate::edits::show_message(&ui, "Clipboard has no image or file");
    });
}

pub fn show_in_directory(ui: &Ui) {
    if let Some(path) = ui.state.borrow().current_path() {
        match ops::show_in_directory(&path) {
            Ok(command) => eprintln!("ran {command}"),
            Err(error) => crate::show_status(&ui.status, &error),
        }
    }
}

pub fn set_wallpaper(ui: &Ui) {
    let Some(path) = ui.state.borrow().current_path() else {
        return;
    };
    if qimgv_core::is_media_path(&path) {
        crate::edits::show_message(ui, "Set wallpaper: file not supported");
        return;
    }
    match ops::set_wallpaper(&path) {
        Ok(command) => {
            eprintln!("ran {command}");
            crate::edits::show_message(ui, "Wallpaper set");
        }
        Err(error) => crate::show_status(&ui.status, &error),
    }
}
