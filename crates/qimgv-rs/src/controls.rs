//! GTK event glue: turns key, wheel and mouse events into upstream shortcut tokens, looks
//! them up in the user's shortcut registry and runs the bound action. Viewer-local mouse
//! behavior (pan, right-drag zoom, trackpad scrolling) follows `ImageViewerV2`'s mouse and
//! wheel handlers (`upstream/qimgv/gui/viewers/imageviewerv2.cpp:512-691`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_config::input::{key_token, mouse_token, wheel_token};
use qimgv_config::{Binding, ClickKind, Modifiers, Shortcuts};
use qimgv_core::Action;

use crate::canvas::ImageCanvas;
use crate::view::Fit;
use crate::viewer::ViewerState;

/// `DEFAULT_SCROLL_DISTANCE`, logical pixels.
const SCROLL_DISTANCE: f64 = 240.0;
/// `TRACKPAD_SCROLL_MULTIPLIER`.
const TRACKPAD_MULTIPLIER: f64 = 0.7;
/// `WHEEL_SCROLL_MULTIPLIER` times one 120-unit wheel notch.
const WHEEL_NOTCH_DISTANCE: f64 = 2.0 * 120.0;
/// `zoomThreshold` is `dpr * 4` physical pixels, compared against logical distance / dpr.
const RIGHT_DRAG_THRESHOLD: f64 = 4.0;

/// The widgets and state an action can touch.
pub struct Ui {
    pub window: gtk::ApplicationWindow,
    pub canvas: ImageCanvas,
    pub status: gtk::Label,
    pub state: Rc<RefCell<ViewerState>>,
    pub shortcuts: Shortcuts,
    /// `imageScrolling`: 0 none, 1 trackpad, 2 trackpad and wheel.
    pub image_scrolling: i32,
    pub trackpad_detection: bool,
    pub mouse_scrolling_speed: f64,
    /// Set when a right-button gesture zoomed, so the release does not open the menu.
    pub right_button_consumed: Cell<bool>,
    pub save_overlay: gtk::Box,
    pub crop: crate::crop::CropState,
    pub crop_overlay: gtk::DrawingArea,
    pub default_crop_action: i32,
    pub info: crate::info::InfoWidgets,
    pub info_bar_fullscreen: Cell<bool>,
    pub window_title_extended_info: bool,
    pub zoom_indicator_mode: i32,
    pub cursor_autohiding: bool,
    pub use_preloader: bool,
    pub video: crate::video::VideoWidgets,
    pub movie: crate::movie::Movie,
    pub menu: gtk::Box,
    pub settings: qimgv_config::Settings,
    pub write_config: bool,
    pub config_dir: std::path::PathBuf,
    pub config_read_at: Cell<Option<std::time::SystemTime>>,
    pub theme: crate::theme::ThemeProvider,
    pub theme_watcher: RefCell<Option<notify::RecommendedWatcher>>,
    pub theme_watch_id: Cell<u64>,
    pub scripts: Vec<qimgv_config::scripts::Script>,
    pub transfer: crate::fileops::TransferOverlay,
    pub confirm_trash: bool,
    pub confirm_delete: bool,
    pub stack: gtk::Stack,
    pub paths: gtk::StringList,
    pub folder: crate::folder::ThumbList,
    pub panel: crate::folder::ThumbList,
    pub thumbs: Rc<crate::thumbs::Thumbnails>,
    pub panel_enabled: bool,
    pub panel_fullscreen_only: bool,
    pub folder_end_action: i32,
    pub loop_slideshow: bool,
    pub slideshow_interval_ms: i32,
    pub info_bar_windowed: bool,
    pub slideshow: RefCell<Option<glib::SourceId>>,
    pub watcher: RefCell<Option<notify::RecommendedWatcher>>,
    pub watch_id: Cell<u64>,
    /// Set of paths currently wanted (current file + preloaded neighbors), checked at the
    /// start of GIO decode workers so stale preloads during fast scrolling abort immediately.
    pub wanted_decodes: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>>,
    pub show_save_overlay: bool,
    pub jpeg_quality: u8,
}

pub fn install(ui: &Rc<Ui>) {
    // Capture phase: GTK's own key bindings (focus moves on Space, Enter, arrows) must not
    // see a key before the shortcut registry does.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let key_ui = ui.clone();
    keys.connect_key_pressed(move |_, keyval, keycode, state| {
        if crate::crop::handle_key(&key_ui, keyval, state) {
            return glib::Propagation::Stop;
        }
        if crate::fileops::handle_key(&key_ui, keyval) {
            return glib::Propagation::Stop;
        }
        if crate::menu::is_open(&key_ui) && keyval == gdk::Key::Escape {
            crate::menu::hide(&key_ui);
            return glib::Propagation::Stop;
        }
        // The folder grid handles its own navigation and activation keys, as upstream's
        // FolderGridView does.
        if crate::folder_mode(&key_ui)
            && matches!(
                keyval,
                gdk::Key::Up | gdk::Key::Down | gdk::Key::Left | gdk::Key::Right
                    | gdk::Key::Home | gdk::Key::End | gdk::Key::Page_Up | gdk::Key::Page_Down
                    | gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space
            )
        {
            return glib::Propagation::Proceed;
        }
        let token = key_token(keycode, keyval.to_unicode(), modifiers(state));
        propagation(token.is_some_and(|token| dispatch(&key_ui, &token)))
    });
    ui.window.add_controller(keys);

    install_scroll(ui);
    install_clicks(ui);
    install_canvas_pointer(ui);
}

fn install_scroll(ui: &Rc<Ui>) {
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let scroll_ui = ui.clone();
    scroll.connect_scroll(move |controller, dx, dy| {
        let state = controller.current_event_state();
        let ui = &scroll_ui;
        if ui.video.is_controls_hovered() || crate::folder_mode(ui) {
            return glib::Propagation::Proceed;
        }
        let canvas = &ui.canvas;
        // Wheel with the right button held zooms at the cursor.
        if state.contains(gdk::ModifierType::BUTTON3_MASK) {
            ui.right_button_consumed.set(true);
            if dy != 0.0 {
                canvas.with_view(|view| view.zoom_step(dy < 0.0, true));
            }
            return glib::Propagation::Stop;
        }
        let mods = modifiers(state);
        if mods == Modifiers::NONE {
            let trackpad = ui.trackpad_detection && controller.unit() == gdk::ScrollUnit::Surface;
            if trackpad {
                if ui.image_scrolling != 0 {
                    let k = TRACKPAD_MULTIPLIER * canvas.dpr();
                    canvas.stop_animation();
                    canvas.with_view(|view| view.scroll_by(dx * k, dy * k));
                }
                return glib::Propagation::Stop;
            }
            if ui.image_scrolling == 2 && dy != 0.0 {
                let down = dy > 0.0;
                let scrollable = ui.canvas.read_view(|view| view.can_scroll_vertically(down)).unwrap_or(false);
                if scrollable {
                    let distance = dy.signum()
                        * WHEEL_NOTCH_DISTANCE
                        * ui.mouse_scrolling_speed
                        * canvas.dpr();
                    canvas.scroll_animated(0.0, distance);
                    return glib::Propagation::Stop;
                }
            }
        }
        let token = wheel_token(dx, dy, mods);
        let handled = token.is_some_and(|token| dispatch(ui, &token));
        crate::crop::redraw(ui);
        propagation(handled)
    });
    ui.window.add_controller(scroll);
}

fn point_inside(widget: &impl IsA<gtk::Widget>, window: &gtk::ApplicationWindow, x: f64, y: f64) -> bool {
    widget.is_visible()
        && widget
            .compute_bounds(window)
            .is_some_and(|b| b.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)))
}

fn install_clicks(ui: &Rc<Ui>) {
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let press_ui = ui.clone();
    click.connect_pressed(move |gesture, n_press, x, y| {
        // A click outside the open context menu closes it, as a popup would.
        if crate::menu::is_open(&press_ui) && !point_inside(&press_ui.menu, &press_ui.window, x, y) {
            crate::menu::hide(&press_ui);
            gesture.set_state(gtk::EventSequenceState::Claimed);
            return;
        }
        // Let interactive overlay controls (media bar, save bar, context menu, thumb strip)
        // handle their own clicks without triggering viewer shortcuts or video pause.
        if point_inside(&press_ui.video.controls, &press_ui.window, x, y)
            || point_inside(&press_ui.save_overlay, &press_ui.window, x, y)
            || point_inside(&press_ui.menu, &press_ui.window, x, y)
            || point_inside(&press_ui.panel.scroller, &press_ui.window, x, y)
        {
            return;
        }
        if gesture.current_button() == 3 {
            press_ui.right_button_consumed.set(false);
        }
        // In folder view, left clicks select/activate thumbnails rather than running viewer shortcuts.
        if crate::folder_mode(&press_ui) && gesture.current_button() == 1 {
            return;
        }
        // A single left click on a playing video/audio toggles pause and is consumed; double clicks
        // still reach the shortcut registry (VideoPlayerMpv::mousePressEvent).
        if gesture.current_button() == 1 && n_press == 1 && press_ui.video.is_active() {
            crate::video::click(&press_ui);
            return;
        }
        let kind = if n_press == 2 { ClickKind::DoubleClick } else { ClickKind::Press };
        let token = mouse_token(gesture.current_button(), kind, modifiers(gesture.current_event_state()));
        if token.is_some_and(|token| dispatch(&press_ui, &token)) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }
    });
    let release_ui = ui.clone();
    click.connect_released(move |gesture, _, x, y| {
        if point_inside(&release_ui.video.controls, &release_ui.window, x, y)
            || point_inside(&release_ui.save_overlay, &release_ui.window, x, y)
            || point_inside(&release_ui.menu, &release_ui.window, x, y)
            || point_inside(&release_ui.panel.scroller, &release_ui.window, x, y)
        {
            return;
        }
        let button = gesture.current_button();
        if button == 3 && release_ui.right_button_consumed.replace(false) {
            return;
        }
        let token = mouse_token(button, ClickKind::Release, modifiers(gesture.current_event_state()));
        if let Some(token) = token {
            dispatch(&release_ui, &token);
        }
    });
    ui.window.add_controller(click);
}

/// Pointer tracking, left-drag pan and right-drag zoom on the canvas.
fn install_canvas_pointer(ui: &Rc<Ui>) {
    let canvas = &ui.canvas;

    let motion = gtk::EventControllerMotion::new();
    let motion_canvas = canvas.clone();
    motion.connect_motion(move |_, x, y| {
        let dpr = motion_canvas.dpr();
        // Plain field write: no redraw needed.
        motion_canvas.set_cursor_position(Some((x * dpr, y * dpr)));
    });
    let leave_canvas = canvas.clone();
    motion.connect_leave(move |_| leave_canvas.set_cursor_position(None));
    canvas.add_controller(motion);

    // Left button: pan when the image does not fit (`mousePan`).
    let pan = gtk::GestureDrag::new();
    pan.set_button(1);
    let last = Rc::new(Cell::new((0.0, 0.0)));
    let pan_begin = last.clone();
    pan.connect_drag_begin(move |_, _, _| pan_begin.set((0.0, 0.0)));
    let pan_canvas = canvas.clone();
    pan.connect_drag_update(move |_, ox, oy| {
        let (lx, ly) = last.get();
        last.set((ox, oy));
        if pan_canvas.read_view(|view| view.scaled_image_fits()).unwrap_or(true) {
            return;
        }
        let dpr = pan_canvas.dpr();
        pan_canvas.stop_animation();
        pan_canvas.with_view(|view| view.scroll_by(-(ox - lx) * dpr, -(oy - ly) * dpr));
    });
    canvas.add_controller(pan);

    // Right button: vertical drag zooms around the press point (`mouseMoveZoom`).
    let zoom = gtk::GestureDrag::new();
    zoom.set_button(3);
    let zoom_last = Rc::new(Cell::new(0.0));
    let zooming = Rc::new(Cell::new(false));
    let (begin_last, begin_zooming, begin_canvas) = (zoom_last.clone(), zooming.clone(), canvas.clone());
    zoom.connect_drag_begin(move |_, x, y| {
        begin_last.set(0.0);
        begin_zooming.set(false);
        let dpr = begin_canvas.dpr();
        begin_canvas.update_view_silent(|view| view.set_zoom_anchor((x * dpr, y * dpr)));
    });
    let (zoom_canvas, zoom_ui) = (canvas.clone(), ui.clone());
    zoom.connect_drag_update(move |_, _, oy| {
        if !zooming.get() && oy.abs() <= RIGHT_DRAG_THRESHOLD {
            return;
        }
        zooming.set(true);
        zoom_ui.right_button_consumed.set(true);
        let moved_up = zoom_last.get() - oy;
        zoom_last.set(oy);
        let dpr = zoom_canvas.dpr();
        zoom_canvas.with_view(|view| view.drag_zoom(moved_up, dpr));
    });
    canvas.add_controller(zoom);
}

/// Keeps only Ctrl, Alt and Shift; NumLock, CapsLock and Super bits would break upstream's
/// "Shift only" comparison.
fn modifiers(state: gdk::ModifierType) -> Modifiers {
    Modifiers {
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
    }
}

fn propagation(handled: bool) -> glib::Propagation {
    if handled {
        glib::Propagation::Stop
    } else {
        glib::Propagation::Proceed
    }
}

/// Runs the binding for `token`. Returns whether the token was bound.
fn dispatch(ui: &Rc<Ui>, token: &str) -> bool {
    let Some(binding) = ui.shortcuts.get(token).cloned() else {
        return false;
    };
    if crate::debug_enabled() {
        eprintln!("action {} <- {token}", binding.name());
    }
    match binding {
        Binding::Action(action) => run(ui, action),
        Binding::Script(name) => run_script(ui, &name),
    }
    true
}

/// `ScriptManager::runScript`: the command with `%file%` replaced; always reaps the child
/// process off the main thread so long-running blocking scripts never leave zombies.
pub fn run_script(ui: &Ui, name: &str) {
    let Some(script) = ui.scripts.iter().find(|s| s.name == name).cloned() else {
        return;
    };
    let Some(path) = ui.state.borrow().current_path() else {
        return;
    };
    let args = qimgv_config::scripts::arguments(&script.command, &path.to_string_lossy());
    let Some((program, rest)) = args.split_first() else {
        return;
    };
    match std::process::Command::new(program).args(rest).spawn() {
        Ok(mut child) => {
            if crate::debug_enabled() {
                eprintln!("script {name}: {}", args.join(" "));
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => crate::show_status(&ui.status, &format!("Error: unable to run {program}: {error}")),
    }
}

/// Runs an action from outside the shortcut path (menus), logged like a shortcut.
pub fn run_action(ui: &Rc<Ui>, action: Action) {
    if crate::debug_enabled() {
        eprintln!("action {} <- menu", action.as_str());
    }
    run(ui, action);
}

fn run(ui: &Rc<Ui>, action: Action) {
    let canvas = &ui.canvas;
    match action {
        Action::NextImage => crate::navigation::step(ui, true),
        Action::PrevImage => crate::navigation::step(ui, false),
        Action::JumpToFirst => crate::navigation::jump(ui, false),
        Action::JumpToLast => crate::navigation::jump(ui, true),
        Action::NextDirectory => crate::navigation::directory(ui, true, false),
        Action::PrevDirectory => crate::navigation::directory(ui, false, false),
        Action::ToggleShuffle => crate::navigation::toggle_shuffle(ui),
        Action::ToggleSlideshow => crate::navigation::toggle_slideshow(ui),
        Action::FitWindow => canvas.with_view(|v| v.set_fit_mode(Fit::Window)),
        Action::FitWidth => canvas.with_view(|v| v.set_fit_mode(Fit::Width)),
        Action::FitNormal => canvas.with_view(|v| v.set_fit_mode(Fit::Original)),
        Action::FitWindowStretch => canvas.with_view(|v| v.set_fit_mode(Fit::WindowStretch)),
        Action::ToggleFitMode => canvas.with_view(|v| v.toggle_fit_mode()),
        Action::ZoomIn => canvas.with_view(|v| v.zoom_step(true, false)),
        Action::ZoomOut => canvas.with_view(|v| v.zoom_step(false, false)),
        Action::ZoomInCursor => canvas.with_view(|v| v.zoom_step(true, true)),
        Action::ZoomOutCursor => canvas.with_view(|v| v.zoom_step(false, true)),
        Action::ScrollLeft => canvas.scroll_animated(-SCROLL_DISTANCE * canvas.dpr(), 0.0),
        Action::ScrollRight => canvas.scroll_animated(SCROLL_DISTANCE * canvas.dpr(), 0.0),
        Action::DocumentView => {
            if crate::folder_mode(ui) {
                crate::toggle_folder_view(ui);
            }
        }
        Action::ToggleFolderView => crate::toggle_folder_view(ui),
        Action::SortByName => crate::navigation::toggle_sort(ui, 0),
        Action::SortBySize => crate::navigation::toggle_sort(ui, 2),
        Action::SortByTime => crate::navigation::toggle_sort(ui, 4),
        Action::GoUp => crate::navigation::go_up(ui),
        Action::ToggleScalingFilter => {
            let level = canvas.toggle_scaling_filter(ui.settings.scaling_filter);
            crate::edits::show_message(ui, if level == 0 { "Scaling filter: nearest" } else { "Scaling filter: configured" });
        }
        Action::LockZoom | Action::LockView => {
            let mode = if action == Action::LockZoom { crate::view::Lock::Zoom } else { crate::view::Lock::All };
            canvas.with_view(|v| v.toggle_lock(mode));
            crate::info::update(ui);
        }
        Action::ScrollUp => canvas.scroll_animated(0.0, -SCROLL_DISTANCE * canvas.dpr()),
        Action::ScrollDown => canvas.scroll_animated(0.0, SCROLL_DISTANCE * canvas.dpr()),
        Action::RotateLeft => crate::edits::rotate(ui, -90),
        Action::RotateRight => crate::edits::rotate(ui, 90),
        Action::FlipH => crate::edits::flip(ui, true),
        Action::FlipV => crate::edits::flip(ui, false),
        Action::DiscardEdits => crate::edits::discard(ui),
        Action::Save => crate::edits::save_current(ui, None),
        Action::SaveAs => crate::edits::save_as(ui),
        Action::Resize => crate::edits::resize_dialog(ui),
        Action::Crop => crate::crop::toggle(ui),
        Action::ToggleImageInfo => crate::info::toggle_exif(ui),
        Action::ContextMenu => crate::menu::show(ui),
        Action::Open => crate::open_dialog(ui),
        Action::Print => crate::print::print(ui),
        Action::OpenSettings => crate::settings_ui::open(ui),
        Action::CopyFile => crate::fileops::open_copy(ui),
        Action::MoveFile => crate::fileops::open_move(ui),
        Action::MoveToTrash => crate::fileops::remove(ui, true),
        Action::RemoveFile => crate::fileops::remove(ui, false),
        Action::RenameFile => crate::fileops::rename_dialog(ui),
        Action::CopyFileClipboard => crate::fileops::copy_file(ui),
        Action::CopyPathClipboard => crate::fileops::copy_path(ui),
        Action::PasteFile => crate::fileops::paste(ui),
        Action::ShowInDirectory => crate::fileops::show_in_directory(ui),
        Action::SetWallpaper => crate::fileops::set_wallpaper(ui),
        Action::PauseVideo
        | Action::SeekVideoForward
        | Action::SeekVideoBackward
        | Action::FrameStep
        | Action::FrameStepBack
        | Action::VolumeUp
        | Action::VolumeDown
        | Action::ToggleMute => {
            if !crate::video::action(ui, action) && !crate::movie::action(ui, action) && crate::debug_enabled() {
                eprintln!("action {}: no video or animation playing", action.as_str());
            }
        }
        Action::FolderView => crate::toggle_folder_view(ui),
        Action::ToggleFullscreenInfoBar => crate::info::toggle_info_bar(ui),
        Action::ReloadImage => crate::reload_current(ui),
        Action::ToggleTransparencyGrid => canvas.toggle_transparency_grid(),
        Action::ToggleFullscreen => {
            if ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            } else {
                ui.window.fullscreen();
            }
        }
        Action::CloseFullScreenOrExit => {
            if ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            } else {
                ui.window.close();
            }
        }
        Action::Exit => ui.window.close(),
    }
    crate::crop::redraw(ui);
    crate::info::show_zoom(ui);
    if crate::debug_enabled() {
        let scale = canvas.view_scale();
        eprintln!("view: fit {:?}, scale {scale:.4}", canvas.fit());
    }
}
