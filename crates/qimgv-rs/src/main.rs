//! qimgv-rs: the GTK4 viewer binary.
//!
//! Opens a file or a directory, draws one image through the GSK snapshot pipeline at
//! physical-pixel geometry and runs actions through the user's qimgv shortcut config (read
//! only by default; opt-in saving via `--write-config`).

mod canvas;
mod controls;
mod crop;
mod edits;
mod fileops;
mod folder;
mod gl;
mod info;
mod menu;
mod movie;
mod navigation;
mod print;
mod settings_ui;
mod theme;
mod thumbs;
mod video;
mod view;
mod viewer;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use gtk4 as gtk;
use gtk::gdk::prelude::*;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use canvas::ImageCanvas;
use controls::Ui;
use qimgv_config::{Config, Shortcuts};
use qimgv_core::Action;
use view::ViewSettings;
use viewer::ViewerState;

const WINDOW_WIDTH: i32 = 800;
const WINDOW_HEIGHT: i32 = 600;

static DEBUG_LOG: OnceLock<bool> = OnceLock::new();

#[inline]
pub(crate) fn debug_enabled() -> bool {
    *DEBUG_LOG.get_or_init(|| std::env::var_os("QIMGV_RS_DEBUG").is_some())
}

const USAGE: &str = "\
qimgv-rs - minimal GTK4 image viewer

Usage: qimgv-rs [--config-dir DIR] [--write-config] [PATH]

PATH is an image file or a directory. With a directory the first image is opened.
Shortcuts come from DIR/qimgv.conf (default ~/.config/qimgv), which is only read unless
--write-config lets the settings window save changed keys (with a backup).

Test interface:
  --list-actions          print every action name and exit
  --test-shortcut TOKEN   print the action bound to TOKEN (e.g. Ctrl+Q) and exit
";

thread_local! {
    /// `--write-config`: the settings window may save into qimgv.conf.
    static WRITE_CONFIG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

enum Command {
    View(Option<PathBuf>),
    ListActions,
    TestShortcut(String),
}

fn main() -> glib::ExitCode {
    let (command, config_dir) = match parse_args() {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    };
    let config = load_config(config_dir.as_deref());
    let path = match command {
        Command::ListActions => {
            for action in Action::ALL {
                println!("{action}");
            }
            return glib::ExitCode::SUCCESS;
        }
        Command::TestShortcut(token) => {
            let shortcuts = Shortcuts::from_ini(&config.settings_ini);
            return match shortcuts.get(&token) {
                Some(binding) => {
                    println!("{token} -> {}", binding.name());
                    glib::ExitCode::SUCCESS
                }
                None => {
                    println!("{token} -> unbound");
                    glib::ExitCode::FAILURE
                }
            };
        }
        Command::View(path) => path,
    };
    prefer_desktop_gl();
    let app_id = std::env::var("QIMGV_RS_APP_ID").unwrap_or_else(|_| "io.github.qimgv_rs.QimgvRs".into());
    // NON_UNIQUE: every launch is its own process with its own window, as in upstream qimgv.
    let app = gtk::Application::builder()
        .application_id(app_id)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| build_window(app, path.clone(), &config));
    app.run_with_args::<&str>(&[])
}

/// Reads the qimgv config directory. A missing or unreadable directory falls back to
/// upstream defaults with a warning; the files are never written.
fn load_config(dir: Option<&Path>) -> Config {
    let dir = dir.map(Path::to_path_buf).or_else(Config::default_dir).unwrap_or_default();
    Config::load(&dir).unwrap_or_else(|error| {
        eprintln!("cannot read config in {}: {error}; using defaults", dir.display());
        Config::load(Path::new("/nonexistent")).expect("missing files read as defaults")
    })
}

/// On NVIDIA EGL, GDK prepares the display's shared GL context as GLES first, after which a
/// GLArea cannot get a desktop GL context. `GDK_DEBUG=gl-prefer-gl` makes GSK and the GLArea
/// share desktop GL. Must run before GTK initializes, while the process is still single-threaded.
fn prefer_desktop_gl() {
    const FLAG: &str = "gl-prefer-gl";
    let value = match std::env::var("GDK_DEBUG") {
        Ok(existing) if existing.split([',', ':', ' ']).any(|flag| flag == FLAG) => return,
        Ok(existing) if !existing.is_empty() => format!("{existing},{FLAG}"),
        _ => FLAG.to_owned(),
    };
    std::env::set_var("GDK_DEBUG", value);
}

fn parse_args() -> Result<(Command, Option<PathBuf>), String> {
    let mut positional = Vec::new();
    WRITE_CONFIG.with(|w| w.set(false));
    let mut config_dir = None;
    let mut command = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        let mut value_of = |name: &str| args.next().ok_or(format!("{name} needs a value\n\n{USAGE}"));
        match argument.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--config-dir" => config_dir = Some(PathBuf::from(value_of("--config-dir")?)),
            "--write-config" => WRITE_CONFIG.with(|w| w.set(true)),
            "--list-actions" => command = Some(Command::ListActions),
            "--test-shortcut" => command = Some(Command::TestShortcut(value_of("--test-shortcut")?)),
            value if value.starts_with('-') => {
                return Err(format!("unknown option: {value}\n\n{USAGE}"));
            }
            value => positional.push(PathBuf::from(value)),
        }
    }
    if positional.len() > 1 {
        return Err(format!("expected at most one path\n\n{USAGE}"));
    }
    Ok((command.unwrap_or(Command::View(positional.pop())), config_dir))
}

fn build_window(app: &gtk::Application, path: Option<PathBuf>, config: &Config) {
    let settings = &config.settings;
    let theme_provider = theme::ThemeProvider::install(
        &config.theme,
        theme::ThemeOptions {
            use_system: settings.use_system_color_scheme,
            background_opacity: settings.background_opacity,
            blur_background: settings.blur_background,
        },
    );

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("qimgv-rs")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .build();
    window.add_css_class("qimgv");

    let canvas = ImageCanvas::new(
        ViewSettings::from_settings(settings),
        settings.scaling_filter,
        settings.smooth_upscaling,
        settings.draw_transparency_grid,
    );
    canvas.set_smooth_animated(settings.smooth_animated_images);

    let status = gtk::Label::new(None);
    status.add_css_class("status");
    status.set_halign(gtk::Align::Center);
    status.set_valign(gtk::Align::Center);
    status.set_wrap(true);
    status.set_visible(false);

    let save_overlay = edits::build_save_overlay();
    let crop_overlay = crop::build_overlay();

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&canvas));
    let video_widgets = video::VideoWidgets::new(
        !settings.play_video_sounds,
        i64::from(config.state.volume),
    );
    video_widgets.add_to(&overlay);
    overlay.add_overlay(&crop_overlay);
    overlay.add_overlay(&status);
    overlay.add_overlay(&save_overlay);
    let transfer = fileops::TransferOverlay::new(&config.state.saved_paths);
    overlay.add_overlay(&transfer.panel);
    let info_widgets = info::InfoWidgets::new();
    info_widgets.add_to(&overlay);
    let paths = gtk::StringList::new(&[]);
    let cache = settings.thumbnail_cache.then(|| {
        let dir = std::env::var_os("QIMGV_RS_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| qimgv_decode::thumbnail::ThumbnailCache::default_dir(settings.cache_dir.as_deref()));
        dir.map(qimgv_decode::thumbnail::ThumbnailCache::new)
    }).flatten();
    if debug_enabled() {
        if let Some(cache) = &cache {
            eprintln!("thumbnail cache {}", cache.dir().display());
        }
    }
    let thumbs = thumbs::Thumbnails::new(
        usize::try_from(settings.thumbnailer_threads).unwrap_or(4),
        cache,
        u64::try_from(settings.memory_allocation_limit_mib).unwrap_or(1024) * 1024 * 1024,
        settings.mpv_binary(),
    );
    let folder_list = folder::build(&thumbs, folder::ListStyle {
        size: settings.folder_view_icon_size,
        crop: settings.square_thumbnails,
        show_name: true,
        grid: true,
        horizontal: false,
    });
    let horizontal_panel = matches!(
        settings.panel_position,
        qimgv_config::PanelPosition::Top | qimgv_config::PanelPosition::Bottom
    );
    let panel_list = folder::build(&thumbs, folder::ListStyle {
        size: settings.panel_previews_size,
        crop: settings.square_thumbnails,
        show_name: settings.thumb_panel_style == 1,
        grid: false,
        horizontal: horizontal_panel,
    });
    panel_list.scroller.add_css_class("thumb-panel");
    let document = gtk::Box::new(
        if horizontal_panel { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal },
        0,
    );
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    let panel_first = matches!(
        settings.panel_position,
        qimgv_config::PanelPosition::Top | qimgv_config::PanelPosition::Left
    );
    if panel_first {
        document.append(&panel_list.scroller);
        document.append(&overlay);
    } else {
        document.append(&overlay);
        document.append(&panel_list.scroller);
    }
    let stack = gtk::Stack::new();
    // A homogeneous stack measures the hidden folder grid, which binds every item.
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.add_named(&document, Some("document"));
    folder_list.scroller.add_css_class("folder-view");
    stack.add_named(&folder_list.scroller, Some("folder"));
    stack.set_visible_child_name("document");
    window.set_child(Some(&stack));

    let limit_mib = u64::try_from(config.settings.memory_allocation_limit_mib).unwrap_or(1024);
    let ui = Rc::new(Ui {
        window: window.clone(),
        canvas: canvas.clone(),
        status: status.clone(),
        state: Rc::new(RefCell::new({
            let mut state = ViewerState::new(limit_mib);
            state.jxl_animation = settings.jxl_animation;
            state.options = qimgv_dirmodel::ListOptions {
                sorting_mode: settings.sorting_mode,
                sort_folders: settings.sort_folders,
                show_hidden: settings.show_hidden_files,
                video: settings.video_playback,
            };
            state
        })),
        shortcuts: Shortcuts::from_ini(&config.settings_ini),
        image_scrolling: settings.image_scrolling,
        trackpad_detection: settings.trackpad_detection,
        mouse_scrolling_speed: f64::from(settings.mouse_scrolling_speed),
        right_button_consumed: std::cell::Cell::new(false),
        save_overlay,
        crop: crop::CropState::default(),
        crop_overlay,
        default_crop_action: settings.default_crop_action,
        info: info_widgets,
        info_bar_fullscreen: std::cell::Cell::new(settings.info_bar_fullscreen),
        window_title_extended_info: settings.window_title_extended_info,
        zoom_indicator_mode: settings.zoom_indicator_mode,
        cursor_autohiding: settings.cursor_autohiding,
        use_preloader: settings.use_preloader,
        video: video_widgets,
        movie: movie::Movie::default(),
        menu: gtk::Box::new(gtk::Orientation::Vertical, 0),
        transfer,
        confirm_trash: settings.confirm_trash,
        confirm_delete: settings.confirm_delete,
        stack,
        paths,
        folder: folder_list,
        panel: panel_list,
        thumbs,
        panel_enabled: settings.panel_enabled,
        panel_fullscreen_only: settings.panel_fullscreen_only,
        settings: settings.clone(),
        write_config: WRITE_CONFIG.with(|w| w.get()),
        config_dir: config.dir.clone(),
        config_read_at: std::cell::Cell::new(config.read_at),
        theme: theme_provider,
        theme_watcher: RefCell::new(None),
        theme_watch_id: std::cell::Cell::new(0),
        scripts: qimgv_config::scripts::scripts(&config.settings_ini),
        folder_end_action: settings.folder_end_action,
        loop_slideshow: settings.loop_slideshow,
        slideshow_interval_ms: settings.slideshow_interval_ms,
        info_bar_windowed: settings.info_bar_windowed,
        slideshow: RefCell::new(None),
        watcher: RefCell::new(None),
        watch_id: std::cell::Cell::new(0),
        wanted_decodes: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        show_save_overlay: settings.show_save_overlay,
        jpeg_quality: u8::try_from(settings.jpeg_save_quality).unwrap_or(95),
    });
    edits::connect_save_overlay(&ui);
    crop::connect(&ui);
    video::connect(&ui);
    theme::watch(&ui);
    menu::build(&ui);
    overlay.add_overlay(&ui.menu);
    let activate_ui = Rc::downgrade(&ui);
    ui.folder.connect_activate(move |index| {
        if let Some(ui) = activate_ui.upgrade() {
            open_index(&ui, index, true);
        }
    });
    let panel_ui = Rc::downgrade(&ui);
    ui.panel.connect_activate(move |index| {
        if let Some(ui) = panel_ui.upgrade() {
            open_index(&ui, index, false);
        }
    });
    sync_panel(&ui);
    info::install_cursor_autohide(&ui);
    let fullscreen_ui = Rc::downgrade(&ui);
    window.connect_fullscreened_notify(move |_| {
        if let Some(ui) = fullscreen_ui.upgrade() {
            info::sync_info_bar(&ui);
            sync_panel(&ui);
        }
    });
    if debug_enabled() {
        eprintln!(
            "config {}: {} shortcuts, memory limit {limit_mib} MiB",
            config.dir.display(),
            ui.shortcuts.len()
        );
    }

    if let Some(path) = path.as_deref() {
        let opened = ui.state.borrow_mut().open(path);
        match opened {
            Ok(()) => {
                sync_paths(&ui);
                let is_media = ui
                    .state
                    .borrow()
                    .current_path()
                    .is_some_and(|p| qimgv_core::is_media_path(&p));
                if is_media {
                    load_current(&ui);
                } else if ui.state.borrow().current_path().is_some() {
                    load_current_sync(&ui);
                    preload_neighbors(&ui);
                } else {
                    clear_viewer(&ui, Some("the directory contains no supported images"));
                }
                navigation::watch(&ui);
            }
            Err(error) => show_status(&status, &error),
        }
    } else {
        show_status(&status, "No image open. Pass a file or directory path.");
    }

    controls::install(&ui);

    let close_ui = Rc::downgrade(&ui);
    window.connect_close_request(move |_| {
        if let Some(ui) = close_ui.upgrade() {
            video::stop(&ui);
            movie::stop(&ui);
            theme::unregister_watcher(ui.theme_watch_id.replace(0));
            navigation::unregister_watcher(ui.watch_id.replace(0));
            *ui.theme_watcher.borrow_mut() = None;
            *ui.watcher.borrow_mut() = None;
        }
        glib::Propagation::Proceed
    });

    let focus_canvas = canvas.clone();
    window.connect_map(move |window| {
        focus_canvas.grab_focus();
        if let Some(surface) = window.surface() {
            if debug_enabled() {
                eprintln!(
                    "surface scale {}, integer scale factor {}",
                    surface.scale(),
                    surface.scale_factor()
                );
            }
            let canvas = focus_canvas.clone();
            surface.connect_scale_notify(move |surface| {
                if debug_enabled() {
                    eprintln!("surface scale changed to {}", surface.scale());
                }
                canvas.sync_viewport();
            });
        }
    });

    if let Some(path) = std::env::var_os("QIMGV_RS_CAPTURE") {
        let (capture_window, capture_canvas) = (window.clone(), canvas.clone());
        glib::timeout_add_local_once(std::time::Duration::from_millis(2500), move || {
            match capture(&capture_window, &capture_canvas, Path::new(&path)) {
                Ok(size) => eprintln!("captured {size} to {}", Path::new(&path).display()),
                Err(error) => eprintln!("capture failed: {error}"),
            }
        });
    }

    window.present();
}

/// Test hook (`QIMGV_RS_CAPTURE=PATH`): renders the image canvas with the window's own GSK
/// renderer at the fractional surface scale.
fn capture(window: &gtk::ApplicationWindow, canvas: &ImageCanvas, path: &Path) -> Result<String, String> {
    let scale = window.surface().ok_or("no surface")?.scale();
    let origin = canvas
        .compute_point(window, &gtk::graphene::Point::zero())
        .ok_or("canvas not in window")?;
    let (w, h) = (f64::from(window.width()), f64::from(window.height()));
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(scale as f32, scale as f32);
    snapshot.translate(&origin);
    canvas.render_into(&snapshot);
    let node = snapshot.to_node().ok_or("nothing drawn")?;
    let renderer = window.renderer().ok_or("no renderer")?;
    let (pw, ph) = ((w * scale).round() as f32, (h * scale).round() as f32);
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, pw, ph);
    let texture = renderer.render_texture(&node, Some(&viewport));
    texture.save_to_png(path).map_err(|e| e.to_string())?;
    Ok(format!("{pw}x{ph} at scale {scale}"))
}

/// Resets the viewer to an empty state (used when opening/entering an empty directory,
/// deleting the last file, or failing to decode the current file).
pub(crate) fn clear_viewer(ui: &Ui, message: Option<&str>) {
    video::stop(ui);
    movie::stop(ui);
    crop::leave(ui);
    menu::hide(ui);
    ui.save_overlay.set_visible(false);
    ui.state.borrow_mut().clear_current_image();
    ui.canvas.clear();
    info::update(ui);
    info::show_zoom(ui);
    if let Some(msg) = message {
        show_status(&ui.status, msg);
    }
}

/// `open`: a file chooser; the chosen file or folder opens like a command-line path.
pub(crate) fn open_dialog(ui: &Rc<Ui>) {
    let dialog = gtk::FileDialog::builder().title("Open image").modal(true).build();
    if let Some(dir) = ui.state.borrow().model.as_ref().map(|m| m.directory().to_path_buf()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
    }
    let ui = ui.clone();
    dialog.open(Some(&ui.window.clone()), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|f| f.path()) {
            open_path(&ui, &path);
        }
    });
}

/// Opens a file or directory as if passed on the command line.
pub(crate) fn open_path(ui: &Rc<Ui>, path: &Path) {
    crop::leave(ui);
    menu::hide(ui);
    let opened = ui.state.borrow_mut().open(path);
    match opened {
        Ok(()) => {
            navigation::reset_shuffle(ui);
            ui.thumbs.clear();
            info::invalidate_cache(ui);
            sync_paths(ui);
            if ui.state.borrow().current_path().is_some() {
                load_current(ui);
            } else {
                clear_viewer(ui, Some("the directory contains no supported images"));
            }
            navigation::watch(ui);
        }
        Err(error) => show_status(&ui.status, &error),
    }
}

/// Whether the folder grid is showing.
pub(crate) fn folder_mode(ui: &Ui) -> bool {
    ui.stack.visible_child_name().as_deref() == Some("folder")
}

/// `folderView` action: switch between the image and the folder grid.
pub(crate) fn toggle_folder_view(ui: &Ui) {
    crop::leave(ui);
    menu::hide(ui);
    if folder_mode(ui) {
        ui.stack.set_visible_child_name("document");
        ui.folder.detach();
        ui.canvas.grab_focus();
    } else {
        ui.stack.set_visible_child_name("folder");
        let index = ui.state.borrow().model.as_ref().and_then(|m| m.index()).map(|i| i as u32);
        ui.folder.attach(&ui.paths, index);
        ui.folder.grab_focus();
    }
    sync_panel(ui);
}

/// Thumbnail panel visibility: `panelEnabled`, and with `panelFullscreenOnly` only in
/// fullscreen; never over the folder grid.
pub(crate) fn sync_panel(ui: &Ui) {
    let visible = ui.panel_enabled
        && (!ui.panel_fullscreen_only || ui.window.is_fullscreen())
        && !folder_mode(ui);
    ui.panel.scroller.set_visible(visible);
    if visible && !ui.panel.is_attached() {
        let index = ui.state.borrow().model.as_ref().and_then(|m| m.index()).map(|i| i as u32);
        ui.panel.attach(&ui.paths, index);
    } else if !visible {
        ui.panel.detach();
    }
}

/// Refills the folder grid and panel from the directory model.
pub(crate) fn sync_paths(ui: &Ui) {
    let paths: Vec<PathBuf> = ui
        .state
        .borrow()
        .model
        .as_ref()
        .map(|m| m.entries().iter().map(|e| e.path().to_path_buf()).collect())
        .unwrap_or_default();
    folder::set_paths(&ui.paths, &paths);
}

fn open_index(ui: &Rc<Ui>, index: u32, from_folder: bool) {
    let selected = ui
        .state
        .borrow_mut()
        .model
        .as_mut()
        .is_some_and(|m| m.select_index(index as usize));
    if !selected {
        return;
    }
    if from_folder {
        ui.stack.set_visible_child_name("document");
        ui.folder.detach();
        ui.canvas.grab_focus();
        sync_panel(ui);
    }
    load_current(ui);
}

/// Shows the current file synchronously (startup, as upstream's first load).
pub(crate) fn load_current_sync(ui: &Rc<Ui>) {
    let result = ui.state.borrow_mut().reload_current();
    match result {
        Ok(image) => display(ui, image),
        Err(error) => clear_viewer(ui, Some(&error)),
    }
}

/// `Core::loadFileIndex(index, async=true, preload=usePreloader)`: show the current file
/// from the cache or decode it on a worker, preload its neighbors, unload the rest.
pub(crate) fn load_current(ui: &Rc<Ui>) {
    crop::leave(ui);
    let (path, cached) = {
        let state = ui.state.borrow();
        let path = state.current_path();
        let cached = path.as_ref().and_then(|p| state.cache.get(p).cloned());
        (path, cached)
    };
    let Some(path) = path else {
        clear_viewer(ui, Some("the directory contains no supported images"));
        return;
    };
    if qimgv_core::is_media_path(&path) {
        ui.state.borrow_mut().clear_current_image();
        ui.save_overlay.set_visible(false);
        movie::stop(ui);
        ui.canvas.clear();
        video::play(ui, &path);
        info::update(ui);
        info::show_zoom(ui);
        if let Some(index) = ui.state.borrow().model.as_ref().and_then(|m| m.index()) {
            if ui.panel.is_attached() {
                ui.panel.select(index as u32);
            }
        }
        preload_neighbors(ui);
        return;
    }
    video::stop(ui);
    match cached {
        Some(image) => {
            let shown = {
                let state = ui.state.borrow();
                state.image_path.as_deref() == Some(path.as_path())
                    && state.original.as_ref().is_some_and(|o| Arc::ptr_eq(o, &image))
            };
            if !shown {
                ui.state.borrow_mut().set_current_image(path, image.clone());
                display(ui, image);
            }
        }
        None => {
            // Clear stale previous image metadata immediately so Save/Edit/Print can never
            // operate on the previous file's pixels while the new file decodes.
            ui.state.borrow_mut().clear_current_image();
            movie::stop(ui);
            ui.save_overlay.set_visible(false);
            info::update(ui);
            info::show_zoom(ui);
            sync_wanted_decodes(ui);
            decode_async(ui, path);
        }
    }
    preload_neighbors(ui);
}

/// Updates the shared `wanted_decodes` set so any queued GIO worker whose path is no longer
/// current or an adjacent neighbor aborts before touching the filesystem or allocating RAM.
fn sync_wanted_decodes(ui: &Ui) {
    let state = ui.state.borrow();
    if let Ok(mut wanted) = ui.wanted_decodes.lock() {
        wanted.clear();
        if let Some(cur) = state.current_path() {
            wanted.insert(cur);
        }
        if ui.use_preloader {
            wanted.extend(state.neighbors());
        }
    }
}

/// `usePreloader`: decode next and previous (video and audio excluded), unload the rest.
fn preload_neighbors(ui: &Rc<Ui>) {
    sync_wanted_decodes(ui);
    if ui.use_preloader {
        let neighbors = ui.state.borrow().neighbors();
        for neighbor in neighbors.into_iter().filter(|p| !qimgv_core::is_media_path(p)) {
            decode_async(ui, neighbor);
        }
    }
    ui.state.borrow_mut().retain_resident(ui.use_preloader);
    if debug_enabled() {
        let state = ui.state.borrow();
        let mut resident: Vec<String> = state
            .cache
            .keys()
            .chain(state.loading.iter())
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        resident.sort();
        resident.dedup();
        eprintln!("resident: {}", resident.join(" "));
    }
}

/// Decodes `path` on the GIO worker pool; skips obsolete jobs before decoding and displays
/// the result only if it is still current.
fn decode_async(ui: &Rc<Ui>, path: PathBuf) {
    let (limit, jxl_animation) = {
        let mut state = ui.state.borrow_mut();
        if state.cache.contains_key(&path) || !state.loading.insert(path.clone()) {
            return;
        }
        (state.limit_bytes(), state.jxl_animation)
    };
    let wanted = Arc::clone(&ui.wanted_decodes);
    let weak = Rc::downgrade(ui);
    glib::spawn_future_local(async move {
        let job_path = path.clone();
        let result = gio::spawn_blocking(move || {
            let still_wanted = wanted.lock().is_ok_and(|set| set.contains(&job_path));
            if !still_wanted {
                return Ok(None);
            }
            viewer::decode_file(&job_path, limit, jxl_animation).map(Some)
        })
        .await;
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let is_current = {
            let mut state = ui.state.borrow_mut();
            state.loading.remove(&path);
            state.current_path().as_deref() == Some(path.as_path())
        };
        match result {
            Ok(Ok(Some(loaded))) => {
                let image = Arc::new(loaded.image);
                let keep = {
                    let state = ui.state.borrow();
                    is_current || state.neighbors().contains(&path)
                };
                if keep {
                    let mut state = ui.state.borrow_mut();
                    state.cache.insert(path.clone(), image.clone());
                    if let Some(frames) = loaded.frames {
                        state.frames.insert(path.clone(), Arc::new(frames));
                    } else {
                        state.frames.remove(&path);
                    }
                }
                if is_current {
                    ui.state.borrow_mut().set_current_image(path, image.clone());
                    display(&ui, image);
                }
            }
            Ok(Ok(None)) => {
                // Skipped because navigation moved past it before the worker started;
                // if the user navigated back to it in the meantime, re-trigger now.
                if is_current {
                    load_current(&ui);
                }
            }
            Ok(Err(error)) if is_current => clear_viewer(&ui, Some(&error)),
            _ => {}
        }
    });
}

fn display(ui: &Rc<Ui>, image: Arc<qimgv_core::DecodedImage>) {
    if let Some(index) = ui.state.borrow().model.as_ref().and_then(|m| m.index()) {
        if ui.panel.is_attached() {
            ui.panel.select(index as u32);
        }
    }
    movie::stop(ui);
    ui.canvas.show_image(image);
    let frames = {
        let state = ui.state.borrow();
        state.current_path().and_then(|p| state.frames.get(&p).cloned())
    };
    if let Some(frames) = frames {
        movie::start(ui, frames);
    }
    ui.status.set_visible(false);
    ui.save_overlay.set_visible(false);
    info::update(ui);
    info::show_zoom(ui);
}

/// `reloadImage` and external modification: drop the cached decode, animation frames, and
/// thumbnail, then load again.
pub(crate) fn reload_current(ui: &Rc<Ui>) {
    let path = ui.state.borrow().current_path();
    if let Some(path) = path {
        {
            let mut state = ui.state.borrow_mut();
            state.cache.remove(&path);
            state.frames.remove(&path);
            state.clear_current_image();
        }
        ui.thumbs.invalidate(&path);
        info::invalidate_cache(ui);
    }
    load_current(ui);
}

pub(crate) fn show_status(status: &gtk::Label, message: &str) {
    if debug_enabled() {
        eprintln!("{message}");
    }
    status.set_text(message);
    status.set_visible(true);
}
