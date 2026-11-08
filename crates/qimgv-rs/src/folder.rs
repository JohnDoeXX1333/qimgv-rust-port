//! Folder view grid (`FolderGridView`) and thumbnail panel (`MainPanel` thumbnail strip).
//! Both are virtualized GTK list widgets over one `StringList` of paths; only visible
//! items exist as widgets, and thumbnails are requested when an item is bound.

use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::thumbs::Thumbnails;

/// A thumbnail list: the folder grid or the panel strip.
pub struct ThumbList {
    pub scroller: gtk::ScrolledWindow,
    pub view: gtk::Widget,
    pub selection: gtk::SingleSelection,
}

/// What one list displays and how big.
#[derive(Clone, Copy)]
pub struct ListStyle {
    /// Thumbnail edge in logical pixels.
    pub size: i32,
    pub crop: bool,
    pub show_name: bool,
    /// Folder grid (true) or a single-row/column strip (false).
    pub grid: bool,
    /// Strip orientation.
    pub horizontal: bool,
}

pub fn build(thumbs: &Rc<Thumbnails>, style: ListStyle) -> ThumbList {
    // The model is attached only while the list is shown and allocated (see `attach`):
    // a list given 1000 items before it has a size creates and maps a widget for each.
    let selection = gtk::SingleSelection::new(None::<gio::ListModel>);
    selection.set_autoselect(false);
    let factory = gtk::SignalListItemFactory::new();
    let setup_thumbs = thumbs.clone();
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
        cell.add_css_class("thumb-cell");
        let picture = gtk::Picture::new();
        picture.set_size_request(style.size, style.size);
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Contain);
        cell.append(&picture);
        if style.show_name {
            let name = gtk::Label::new(None);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            name.set_max_width_chars(1);
            name.set_width_request(style.size);
            cell.append(&name);
            let info = gtk::Label::new(None);
            info.add_css_class("dim-label");
            cell.append(&info);
        }
        // GTK binds list items that never reach the screen, and a GridView maps up to ~2000
        // cells for an instant while it lays out (measured on GTK 4.24.1). Thumbnails are
        // requested only for pictures still mapped 40 ms after mapping.
        let thumbs = setup_thumbs.clone();
        picture.connect_map(move |picture| request_soon(&thumbs, picture, style));
        item.set_child(Some(&cell));
    });
    let bind_thumbs = thumbs.clone();
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
        let Some(path) = item.item().and_downcast::<gtk::StringObject>().map(|s| s.string()) else {
            return;
        };
        let Some(cell) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let picture = cell.first_child().and_downcast::<gtk::Picture>().expect("picture");
        picture.set_widget_name(&path);
        picture.set_paintable(None::<&gtk::gdk::Paintable>);
        if let Some(name) = picture.next_sibling().and_downcast::<gtk::Label>() {
            let file = std::path::Path::new(path.as_str()).file_name();
            name.set_text(&file.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            if let Some(info) = name.next_sibling().and_downcast::<gtk::Label>() {
                info.set_widget_name(&path);
                info.set_text("");
            }
        }
        if picture.is_mapped() {
            request_soon(&bind_thumbs, &picture, style);
        }
    });

    let view: gtk::Widget = if style.grid {
        let grid = gtk::GridView::new(Some(selection.clone()), Some(factory));
        grid.set_max_columns(64);
        grid.set_min_columns(1);
        grid.upcast()
    } else {
        let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
        list.set_orientation(if style.horizontal {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        });
        list.set_single_click_activate(true);
        list.upcast()
    };
    let scroller = gtk::ScrolledWindow::new();
    if style.grid {
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_vexpand(true);
    } else {
        // A strip with no model has no natural size, and the model is attached only once
        // the strip is allocated, so its thickness is fixed: thumbnail plus labels.
        let thickness = style.size + if style.show_name { 48 } else { 12 };
        if style.horizontal {
            scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
            scroller.set_size_request(-1, thickness);
        } else {
            scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            scroller.set_size_request(thickness, -1);
        }
    }
    scroller.set_child(Some(&view));
    ThumbList { scroller, view, selection }
}

impl ThumbList {
    /// Gives the list `model` once it has a real allocation, then selects `index`.
    pub fn attach(&self, model: &gtk::StringList, index: Option<u32>) {
        let (selection, model, this_view) = (self.selection.clone(), model.clone(), self.view.clone());
        let list = ThumbList { scroller: self.scroller.clone(), view: self.view.clone(), selection: self.selection.clone() };
        this_view.add_tick_callback(move |view, _| {
            if view.width() <= 1 || view.height() <= 1 {
                return glib::ControlFlow::Continue;
            }
            selection.set_model(Some(&model));
            if let Some(index) = index {
                list.select(index);
            }
            glib::ControlFlow::Break
        });
    }

    /// Drops the model so hidden lists hold no item widgets.
    pub fn detach(&self) {
        self.selection.set_model(None::<&gio::ListModel>);
    }

    pub fn is_attached(&self) -> bool {
        self.selection.model().is_some()
    }

    /// Selects and scrolls to `index` without emitting activation.
    pub fn select(&self, index: u32) {
        if index >= self.selection.n_items() {
            return;
        }
        self.selection.set_selected(index);
        if let Some(grid) = self.view.downcast_ref::<gtk::GridView>() {
            grid.scroll_to(index, gtk::ListScrollFlags::FOCUS, None);
        } else if let Some(list) = self.view.downcast_ref::<gtk::ListView>() {
            list.scroll_to(index, gtk::ListScrollFlags::NONE, None);
        }
    }

    pub fn connect_activate(&self, f: impl Fn(u32) + 'static) {
        if let Some(grid) = self.view.downcast_ref::<gtk::GridView>() {
            grid.connect_activate(move |_, index| f(index));
        } else if let Some(list) = self.view.downcast_ref::<gtk::ListView>() {
            list.connect_activate(move |_, index| f(index));
        }
    }

    pub fn grab_focus(&self) {
        self.view.grab_focus();
    }
}

fn request_soon(thumbs: &Rc<Thumbnails>, picture: &gtk::Picture, style: ListStyle) {
    let (thumbs, weak, tag) = (thumbs.clone(), picture.downgrade(), picture.widget_name());
    glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
        if let Some(picture) = weak.upgrade() {
            if picture.is_mapped() && picture.widget_name() == tag {
                request(&thumbs, &picture, style);
            }
        }
    });
}

/// Asks the thumbnail service for the path tagged on `picture`.
fn request(thumbs: &Rc<Thumbnails>, picture: &gtk::Picture, style: ListStyle) {
    let path = picture.widget_name();
    if path.is_empty() || path.as_str() == "GtkPicture" {
        return;
    }
    let info = picture
        .next_sibling()
        .and_then(|name| name.next_sibling())
        .and_downcast::<gtk::Label>();
    // Device pixels at the integer scale, the size qimgv uses for its cache keys
    // (140 * 2 = 280 on this display).
    let size = (style.size * picture.scale_factor().max(1)) as u32;
    thumbs.bind(PathBuf::from(path.as_str()), size, style.crop, picture, info.as_ref());
}

/// Replaces the list contents with `paths`.
pub fn set_paths(model: &gtk::StringList, paths: &[PathBuf]) {
    let strings: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
    model.splice(0, model.n_items(), &refs);
}
