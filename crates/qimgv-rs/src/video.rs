//! Video in the viewer: a `GtkGLArea` covering the image canvas while a video file is
//! current, libmpv rendering into the GLArea's framebuffer (`MpvWidget::paintGL`), the
//! video actions, and a small controls line (`VideoControls`: play state, position and
//! duration). Playback starts unmuted when `playVideoSounds` is set, at volume `volume`
//! from `savedState.conf`; volume changes are kept for the session (the config is read-only).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_video::{Player, PlayerEvent};

use crate::controls::Ui;

const POLL: Duration = Duration::from_millis(100);
/// `seekForward` / `seekBackward`.
const SEEK_SECONDS: i64 = 10;
/// `volumeUp` / `volumeDown`.
const VOLUME_STEP: i64 = 5;

pub struct VideoWidgets {
    pub area: gtk::GLArea,
    pub controls: gtk::Label,
    player: RefCell<Option<Player>>,
    /// File to load once the render context exists: mpv opens its video output at load
    /// time and does not retry, so loading earlier would play audio only.
    pending: RefCell<Option<std::path::PathBuf>>,
    renderer: RefCell<Option<crate::gl::Renderer>>,
    active: Cell<bool>,
    position: Cell<f64>,
    duration: Cell<f64>,
    paused: Cell<bool>,
    muted: bool,
    volume: i64,
}

impl VideoWidgets {
    pub fn new(muted: bool, volume: i64) -> Self {
        let area = gtk::GLArea::new();
        // See main.rs: desktop GL is forced through GDK_DEBUG=gl-prefer-gl.
        area.set_allowed_apis(gdk::GLAPI::GL);
        area.set_has_depth_buffer(false);
        area.set_auto_render(false);
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_visible(false);
        area.set_can_target(false);
        let controls = gtk::Label::new(None);
        controls.add_css_class("video-controls");
        controls.set_halign(gtk::Align::Center);
        controls.set_valign(gtk::Align::End);
        controls.set_margin_bottom(16);
        controls.set_visible(false);
        Self {
            area,
            controls,
            player: RefCell::new(None),
            pending: RefCell::new(None),
            renderer: RefCell::new(None),
            active: Cell::new(false),
            position: Cell::new(0.0),
            duration: Cell::new(0.0),
            paused: Cell::new(false),
            muted,
            volume,
        }
    }

    pub fn add_to(&self, overlay: &gtk::Overlay) {
        overlay.add_overlay(&self.area);
        overlay.add_overlay(&self.controls);
    }
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    fn with_player<R>(&self, f: impl FnOnce(&Player) -> R) -> Option<R> {
        self.player.borrow().as_ref().map(f)
    }
}

/// Connects rendering. The player and its GL render context are created on the first
/// render, when the GLArea's context is current (`MpvWidget::initializeGL`).
pub fn connect(ui: &Rc<Ui>) {
    let weak = Rc::downgrade(ui);
    ui.video.area.connect_render(move |area, _| {
        let Some(ui) = weak.upgrade() else {
            return glib::Propagation::Stop;
        };
        let video = &ui.video;
        if let Some(error) = area.error() {
            eprintln!("video GLArea: {error}");
            return glib::Propagation::Stop;
        }
        if video.renderer.borrow().is_none() {
            match crate::gl::Renderer::new() {
                Ok(renderer) => {
                    eprintln!("video GL: {}", renderer.diagnostics());
                    *video.renderer.borrow_mut() = Some(renderer);
                }
                Err(error) => {
                    eprintln!("video GL: {error}");
                    return glib::Propagation::Stop;
                }
            }
        }
        if let Some(player) = video.player.borrow_mut().as_mut() {
            if !player.has_gl() {
                let target = glib::thread_guard::ThreadGuard::new(area.downgrade());
                let target = std::sync::Arc::new(std::sync::Mutex::new(target));
                let result = player.init_gl(crate::gl::proc_address, move || {
                    let target = target.clone();
                    glib::MainContext::default().invoke(move || {
                        let guard = target.lock().expect("render target");
                        if let Some(area) = guard.get_ref().upgrade() {
                            area.queue_render();
                        }
                    });
                });
                if let Err(error) = result {
                    eprintln!("{error}");
                }
            }
            if player.has_gl() {
                if let Some(path) = video.pending.take() {
                    if let Err(error) = player.load(&path) {
                        eprintln!("{error}");
                    }
                }
            }
        }
        let renderer = video.renderer.borrow();
        let Some(renderer) = renderer.as_ref() else {
            return glib::Propagation::Stop;
        };
        let (w, h) = renderer.framebuffer_size();
        let fbo = renderer.bound_framebuffer();
        video.with_player(|p| p.render(fbo, w, h));
        glib::Propagation::Stop
    });
}

/// Shows `path` in the video surface, creating the player on first use.
pub fn play(ui: &Rc<Ui>, path: &Path) {
    let video = &ui.video;
    if video.player.borrow().is_none() {
        match Player::new(video.muted, video.volume, &ui.config_dir.join("mpv")) {
            Ok(player) => *video.player.borrow_mut() = Some(player),
            Err(error) => {
                crate::show_status(&ui.status, &format!("video unavailable: {error}"));
                return;
            }
        }
    }
    let ready = video.with_player(Player::has_gl).unwrap_or(false);
    if ready {
        let loaded = video.with_player(|p| p.load(path)).unwrap_or(Ok(()));
        if let Err(error) = loaded {
            crate::show_status(&ui.status, &error);
            return;
        }
    } else {
        *video.pending.borrow_mut() = Some(path.to_path_buf());
    }
    eprintln!("video {}", path.display());
    video.position.set(0.0);
    video.duration.set(0.0);
    video.area.set_visible(true);
    video.area.queue_render();
    if !video.active.replace(true) {
        poll(ui);
    }
}

/// Leaves video mode (an image became current).
pub fn stop(ui: &Ui) {
    let video = &ui.video;
    if video.active.replace(false) {
        video.with_player(Player::stop);
        video.area.set_visible(false);
        video.controls.set_visible(false);
    }
}

fn poll(ui: &Rc<Ui>) {
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local(POLL, move || {
        let Some(ui) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let video = &ui.video;
        if !video.active.get() {
            return glib::ControlFlow::Break;
        }
        for event in video.with_player(Player::poll_events).unwrap_or_default() {
            match event {
                PlayerEvent::Position(t) => video.position.set(t),
                PlayerEvent::Duration(d) => video.duration.set(d),
                PlayerEvent::Paused(p) => {
                    video.paused.set(p);
                    eprintln!("video paused {p}");
                }
                PlayerEvent::Finished => {}
            }
        }
        update_controls(video);
        glib::ControlFlow::Continue
    });
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn update_controls(video: &VideoWidgets) {
    let state = if video.paused.get() { "paused" } else { "playing" };
    video.controls.set_text(&format!(
        "{state}  {} / {}",
        clock(video.position.get()),
        clock(video.duration.get())
    ));
    video.controls.set_visible(true);
}

/// `VideoPlayerMpv::mousePressEvent`: a single left click toggles pause.
pub fn click(ui: &Ui) {
    ui.video.with_player(Player::toggle_pause);
}

/// Video actions. Returns false when no video is current, so the caller can ignore them.
pub fn action(ui: &Ui, action: qimgv_core::Action) -> bool {
    use qimgv_core::Action;
    let video = &ui.video;
    if !video.active.get() {
        return false;
    }
    video.with_player(|p| match action {
        Action::PauseVideo => p.toggle_pause(),
        Action::SeekVideoForward => p.seek_relative(SEEK_SECONDS),
        Action::SeekVideoBackward => p.seek_relative(-SEEK_SECONDS),
        Action::FrameStep => p.frame_step(false),
        Action::FrameStepBack => p.frame_step(true),
        Action::VolumeUp => {
            let v = p.change_volume(VOLUME_STEP);
            eprintln!("volume {v}");
        }
        Action::VolumeDown => {
            let v = p.change_volume(-VOLUME_STEP);
            eprintln!("volume {v}");
        }
        Action::ToggleMute => {
            p.toggle_mute();
            eprintln!("muted {}", p.muted());
        }
        _ => {}
    });
    true
}
