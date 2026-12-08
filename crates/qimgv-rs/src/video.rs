//! Video and audio in the viewer:
//! - Video files render via libmpv into a `GtkGLArea` covering the image canvas.
//! - Audio files (mp3, flac, ogg, opus, m4a, wav) play through the same libmpv handle with
//!   video output disabled and a clean centered cover-art view.
//! - Both share an interactive floating control bar with play/pause, seek scrubber, clock,
//!   mute toggle and volume slider (matching the user's patched C++ qimgv).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use qimgv_video::{Player, PlayerEvent};

use crate::controls::Ui;

const POLL_PLAYING: Duration = Duration::from_millis(100);
const POLL_PAUSED: Duration = Duration::from_millis(350);
const CONTROLS_HIDE_DELAY: Duration = Duration::from_millis(2500);
/// `seekForward` / `seekBackward`.
const SEEK_SECONDS: i64 = 10;
/// `volumeUp` / `volumeDown`.
const VOLUME_STEP: i64 = 5;

static NEXT_GL_AREA_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Main-thread registry of live `GLArea` weak refs keyed by `u64` ID.
    /// Passing only the `u64` + `Arc<AtomicBool>` into mpv's background update callback
    /// guarantees no GTK object is ever dropped on mpv's thread and coalesces redundant
    /// frame notifications.
    static GL_AREAS: RefCell<HashMap<u64, glib::WeakRef<gtk::GLArea>>> = RefCell::default();
}

fn register_gl_area(area: &gtk::GLArea) -> u64 {
    let id = NEXT_GL_AREA_ID.fetch_add(1, Ordering::Relaxed);
    GL_AREAS.with(|map| {
        map.borrow_mut().insert(id, area.downgrade());
    });
    id
}

fn unregister_gl_area(id: u64) {
    if id != 0 {
        GL_AREAS.with(|map| {
            map.borrow_mut().remove(&id);
        });
    }
}

fn queue_gl_area(id: u64, queued_flag: &AtomicBool) {
    queued_flag.store(false, Ordering::Release);
    GL_AREAS.with(|map| {
        if let Some(area) = map.borrow().get(&id).and_then(glib::WeakRef::upgrade) {
            if area.is_visible() {
                area.queue_render();
            }
        }
    });
}

pub struct VideoWidgets {
    pub area: gtk::GLArea,
    pub controls: gtk::Box,
    pub audio_view: gtk::Box,
    play_button: gtk::Button,
    pos_label: gtk::Label,
    seek_scale: gtk::Scale,
    dur_label: gtk::Label,
    mute_button: gtk::Button,
    volume_scale: gtk::Scale,
    audio_stack: gtk::Stack,
    audio_picture: gtk::Picture,
    audio_title: gtk::Label,
    audio_subtitle: gtk::Label,
    audio_ext: RefCell<String>,
    audio_generation: Cell<u64>,
    gl_area_id: Cell<u64>,
    render_queued: Arc<AtomicBool>,
    player: RefCell<Option<Player>>,
    /// File to load once the render context exists: mpv opens its video output at load
    /// time and does not retry, so loading earlier would play audio only.
    pending: RefCell<Option<PathBuf>>,
    renderer: RefCell<Option<crate::gl::Renderer>>,
    active: Cell<bool>,
    audio_mode: Cell<bool>,
    controls_hovered: Cell<bool>,
    hide_timer: RefCell<Option<glib::SourceId>>,
    poll_timer: RefCell<Option<glib::SourceId>>,
    poll_paused_rate: Cell<bool>,
    position: Cell<f64>,
    duration: Cell<f64>,
    last_pos_sec: Cell<u64>,
    last_dur_sec: Cell<u64>,
    paused: Cell<bool>,
    muted: Cell<bool>,
    volume: Cell<i64>,
    /// True once the user adjusts volume/mute in-session so VRAM teardown preserves it
    /// even if `mpv.conf` sets `volume` or `mute`.
    user_changed_audio: Cell<bool>,
    /// Live-reloaded letterbox background color, re-applied when recreating `Player`.
    theme_bg: RefCell<Option<String>>,
}

impl VideoWidgets {
    pub fn new(muted: bool, volume: i64) -> Self {
        let volume = volume.clamp(0, 100);
        let area = gtk::GLArea::new();
        // See main.rs: desktop GL is forced through GDK_DEBUG=gl-prefer-gl.
        area.set_allowed_apis(gdk::GLAPI::GL);
        area.set_has_depth_buffer(false);
        area.set_auto_render(false);
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_visible(false);
        area.set_can_target(false);

        // Interactive floating transport bar.
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.add_css_class("video-controls");
        controls.set_halign(gtk::Align::Center);
        controls.set_valign(gtk::Align::End);
        controls.set_margin_bottom(18);
        controls.set_visible(false);

        let play_button = gtk::Button::from_icon_name("media-playback-pause-symbolic");
        play_button.add_css_class("media-btn");
        play_button.set_focusable(false);
        play_button.set_tooltip_text(Some("Play / Pause"));

        let pos_label = gtk::Label::new(Some("0:00"));
        pos_label.add_css_class("media-time");
        pos_label.set_xalign(1.0);

        let seek_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.5);
        seek_scale.add_css_class("media-seek");
        seek_scale.set_draw_value(false);
        seek_scale.set_focusable(false);
        seek_scale.set_size_request(220, -1);
        seek_scale.set_sensitive(false);

        let dur_label = gtk::Label::new(Some("0:00"));
        dur_label.add_css_class("media-time");
        dur_label.set_xalign(0.0);

        let mute_button = gtk::Button::from_icon_name(volume_icon(muted, volume));
        mute_button.add_css_class("media-btn");
        mute_button.set_focusable(false);
        mute_button.set_tooltip_text(Some("Mute"));

        let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
        volume_scale.add_css_class("media-volume");
        volume_scale.set_draw_value(false);
        volume_scale.set_focusable(false);
        volume_scale.set_size_request(76, -1);
        volume_scale.set_value(volume as f64);
        volume_scale.set_tooltip_text(Some("Volume"));

        controls.append(&play_button);
        controls.append(&pos_label);
        controls.append(&seek_scale);
        controls.append(&dur_label);
        controls.append(&mute_button);
        controls.append(&volume_scale);

        // Centered cover-art view for audio files.
        let audio_view = gtk::Box::new(gtk::Orientation::Vertical, 12);
        audio_view.add_css_class("audio-view");
        audio_view.set_halign(gtk::Align::Center);
        audio_view.set_valign(gtk::Align::Center);
        audio_view.set_margin_bottom(56);
        audio_view.set_visible(false);
        audio_view.set_can_target(false);

        let cover_frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        cover_frame.add_css_class("audio-cover-frame");
        cover_frame.set_halign(gtk::Align::Center);
        cover_frame.set_size_request(300, 300);
        cover_frame.set_overflow(gtk::Overflow::Hidden);

        let audio_stack = gtk::Stack::new();
        audio_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        audio_stack.set_transition_duration(180);
        audio_stack.set_hexpand(true);
        audio_stack.set_vexpand(true);

        let placeholder_icon = gtk::Image::from_icon_name("audio-x-generic-symbolic");
        placeholder_icon.add_css_class("audio-placeholder-icon");
        placeholder_icon.set_pixel_size(96);
        placeholder_icon.set_halign(gtk::Align::Center);
        placeholder_icon.set_valign(gtk::Align::Center);
        placeholder_icon.set_hexpand(true);
        placeholder_icon.set_vexpand(true);

        let audio_picture = gtk::Picture::new();
        audio_picture.set_content_fit(gtk::ContentFit::Cover);
        audio_picture.set_can_shrink(true);
        audio_picture.set_hexpand(true);
        audio_picture.set_vexpand(true);

        audio_stack.add_named(&placeholder_icon, Some("placeholder"));
        audio_stack.add_named(&audio_picture, Some("cover"));
        audio_stack.set_visible_child_name("placeholder");
        cover_frame.append(&audio_stack);

        let audio_title = gtk::Label::new(None);
        audio_title.add_css_class("audio-title");
        audio_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        audio_title.set_max_width_chars(44);
        audio_title.set_halign(gtk::Align::Center);

        let audio_subtitle = gtk::Label::new(None);
        audio_subtitle.add_css_class("audio-subtitle");
        audio_subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        audio_subtitle.set_max_width_chars(44);
        audio_subtitle.set_halign(gtk::Align::Center);

        audio_view.append(&cover_frame);
        audio_view.append(&audio_title);
        audio_view.append(&audio_subtitle);

        Self {
            area,
            controls,
            audio_view,
            play_button,
            pos_label,
            seek_scale,
            dur_label,
            mute_button,
            volume_scale,
            audio_stack,
            audio_picture,
            audio_title,
            audio_subtitle,
            audio_ext: RefCell::new(String::new()),
            audio_generation: Cell::new(0),
            gl_area_id: Cell::new(0),
            render_queued: Arc::new(AtomicBool::new(false)),
            player: RefCell::new(None),
            pending: RefCell::new(None),
            renderer: RefCell::new(None),
            active: Cell::new(false),
            audio_mode: Cell::new(false),
            controls_hovered: Cell::new(false),
            hide_timer: RefCell::new(None),
            poll_timer: RefCell::new(None),
            poll_paused_rate: Cell::new(false),
            position: Cell::new(0.0),
            duration: Cell::new(0.0),
            last_pos_sec: Cell::new(u64::MAX),
            last_dur_sec: Cell::new(u64::MAX),
            paused: Cell::new(false),
            muted: Cell::new(muted),
            volume: Cell::new(volume),
            user_changed_audio: Cell::new(false),
            theme_bg: RefCell::new(None),
        }
    }

    pub fn add_to(&self, overlay: &gtk::Overlay) {
        overlay.add_overlay(&self.area);
        overlay.add_overlay(&self.audio_view);
        overlay.add_overlay(&self.controls);
    }

    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    pub fn is_controls_hovered(&self) -> bool {
        self.controls_hovered.get()
    }

    fn with_player<R>(&self, f: impl FnOnce(&Player) -> R) -> Option<R> {
        self.player.borrow().as_ref().map(f)
    }

    fn cancel_hide_timer(&self) {
        if let Some(id) = self.hide_timer.take() {
            id.remove();
        }
    }

    fn cancel_poll_timer(&self) {
        if let Some(id) = self.poll_timer.take() {
            id.remove();
        }
    }
}

fn volume_icon(muted: bool, volume: i64) -> &'static str {
    if muted || volume <= 0 {
        "audio-volume-muted-symbolic"
    } else if volume < 35 {
        "audio-volume-low-symbolic"
    } else if volume < 70 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    }
}

/// Connects GL rendering, transport buttons/sliders, and auto-hide hover behavior.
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
                    if crate::debug_enabled() {
                        eprintln!("video GL: {}", renderer.diagnostics());
                    }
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
                if video.gl_area_id.get() == 0 {
                    video.gl_area_id.set(register_gl_area(area));
                }
                let id = video.gl_area_id.get();
                let queued = Arc::clone(&video.render_queued);
                let result = player.init_gl(crate::gl::proc_address, move || {
                    if !queued.swap(true, Ordering::AcqRel) {
                        let flag = Arc::clone(&queued);
                        glib::MainContext::default().invoke(move || queue_gl_area(id, &flag));
                    }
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

    // Release mpv's GL render context while the GLArea context is still valid.
    let unrealize_ui = Rc::downgrade(ui);
    ui.video.area.connect_unrealize(move |_| {
        if let Some(ui) = unrealize_ui.upgrade() {
            destroy_player(&ui.video);
            unregister_gl_area(ui.video.gl_area_id.replace(0));
        }
    });

    // Play / pause button
    let play_ui = Rc::downgrade(ui);
    ui.video.play_button.connect_clicked(move |_| {
        if let Some(ui) = play_ui.upgrade() {
            ui.video.with_player(Player::toggle_pause);
            reveal_controls(&ui);
        }
    });

    // Interactive seek bar (`change-value` fires only on user interaction, never `set_value`).
    let seek_ui = Rc::downgrade(ui);
    ui.video.seek_scale.connect_change_value(move |_, _, value| {
        if let Some(ui) = seek_ui.upgrade() {
            let dur = ui.video.duration.get();
            if dur > 0.0 {
                let target = value.clamp(0.0, dur);
                ui.video.position.set(target);
                ui.video.last_pos_sec.set(target.max(0.0) as u64);
                ui.video.pos_label.set_text(&clock(target));
                ui.video.with_player(|p| p.seek_absolute(target));
            }
            reveal_controls(&ui);
        }
        glib::Propagation::Proceed
    });

    // Mute button
    let mute_ui = Rc::downgrade(ui);
    ui.video.mute_button.connect_clicked(move |_| {
        if let Some(ui) = mute_ui.upgrade() {
            if let Some(muted) = ui.video.with_player(|p| {
                p.toggle_mute();
                p.muted()
            }) {
                ui.video.user_changed_audio.set(true);
                ui.video.muted.set(muted);
                sync_volume_widgets(&ui.video);
            }
            reveal_controls(&ui);
        }
    });

    // Volume slider
    let vol_ui = Rc::downgrade(ui);
    ui.video.volume_scale.connect_change_value(move |_, _, value| {
        if let Some(ui) = vol_ui.upgrade() {
            let vol = value.round().clamp(0.0, 100.0) as i64;
            if let Some((actual, muted)) = ui.video.with_player(|p| {
                let v = p.set_volume(vol);
                (v, p.muted())
            }) {
                ui.video.user_changed_audio.set(true);
                ui.video.volume.set(actual);
                ui.video.muted.set(muted);
                sync_volume_widgets(&ui.video);
            }
            reveal_controls(&ui);
        }
        glib::Propagation::Proceed
    });

    // Keep controls visible while hovered; reveal on pointer movement in video mode.
    let hover = gtk::EventControllerMotion::new();
    let enter_ui = Rc::downgrade(ui);
    hover.connect_enter(move |_, _, _| {
        if let Some(ui) = enter_ui.upgrade() {
            ui.video.controls_hovered.set(true);
            ui.video.cancel_hide_timer();
        }
    });
    let leave_ui = Rc::downgrade(ui);
    hover.connect_leave(move |_| {
        if let Some(ui) = leave_ui.upgrade() {
            ui.video.controls_hovered.set(false);
            schedule_controls_hide(&ui);
        }
    });
    ui.video.controls.add_controller(hover);

    let win_motion = gtk::EventControllerMotion::new();
    let last_pos = Rc::new(Cell::new((f64::NAN, f64::NAN)));
    let move_ui = Rc::downgrade(ui);
    win_motion.connect_motion(move |_, x, y| {
        if last_pos.replace((x, y)) == (x, y) {
            return;
        }
        if let Some(ui) = move_ui.upgrade() {
            if ui.video.active.get() {
                reveal_controls(&ui);
            }
        }
    });
    ui.canvas.add_controller(win_motion);
}

fn ensure_player(ui: &Ui) -> bool {
    let video = &ui.video;
    if video.player.borrow().is_none() {
        let mpv_dir = ui.config_dir.join("mpv");
        let respect_conf_audio = !video.user_changed_audio.get();
        match Player::new_with_options(video.muted.get(), video.volume.get(), &mpv_dir, respect_conf_audio) {
            Ok(player) => {
                // Sync actual initial mute/volume (in case mpv.conf overrode defaults on first init).
                video.muted.set(player.muted());
                video.volume.set(player.volume());
                sync_volume_widgets(video);
                // Re-apply live-reloaded theme background color if mpv.conf does not specify one.
                if qimgv_video::background_color_from_conf(&mpv_dir).is_none() {
                    if let Some(bg) = video.theme_bg.borrow().as_deref() {
                        player.set_background_color(bg);
                    }
                }
                *video.player.borrow_mut() = Some(player);
            }
            Err(error) => {
                crate::show_status(&ui.status, &format!("video unavailable: {error}"));
                return false;
            }
        }
    }
    true
}

/// Shows `path` in the video surface or audio cover-art view, creating the player on first use.
pub fn play(ui: &Rc<Ui>, path: &Path) {
    if !ensure_player(ui) {
        return;
    }
    let video = &ui.video;
    let is_audio = qimgv_core::is_audio_path(path);
    video.audio_mode.set(is_audio);
    video.position.set(0.0);
    video.duration.set(0.0);
    video.last_pos_sec.set(0);
    video.last_dur_sec.set(0);
    video.paused.set(false);
    video.pos_label.set_text("0:00");
    video.dur_label.set_text("0:00");
    video.seek_scale.set_range(0.0, 1.0);
    video.seek_scale.set_value(0.0);
    video.seek_scale.set_sensitive(false);
    video.play_button.set_icon_name("media-playback-pause-symbolic");

    if is_audio {
        video.pending.take();
        // If we were just playing a video, release mpv's GL render context so audio mode
        // does not keep video FBOs/shaders pinned in VRAM.
        free_gl_resources(video);
        video.area.set_visible(false);
        video.audio_view.set_visible(true);
        setup_audio_view(ui, path);
        let loaded = video.with_player(|p| p.load_audio(path)).unwrap_or(Ok(()));
        if let Err(error) = loaded {
            stop(ui);
            crate::show_status(&ui.status, &error);
            return;
        }
    } else {
        video.audio_generation.set(video.audio_generation.get() + 1);
        video.audio_view.set_visible(false);
        let ready = video.with_player(Player::has_gl).unwrap_or(false);
        if ready {
            let loaded = video.with_player(|p| p.load(path)).unwrap_or(Ok(()));
            if let Err(error) = loaded {
                stop(ui);
                crate::show_status(&ui.status, &error);
                return;
            }
        } else {
            *video.pending.borrow_mut() = Some(path.to_path_buf());
        }
        video.area.set_visible(true);
        video.area.queue_render();
    }

    reveal_controls(ui);
    video.active.set(true);
    ensure_poll(ui, false);
}

fn setup_audio_view(ui: &Rc<Ui>, path: &Path) {
    let video = &ui.video;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| "AUDIO".to_owned());
    *video.audio_ext.borrow_mut() = ext.clone();
    video.audio_title.set_text(&stem);
    video.audio_subtitle.set_text(&ext);
    video.audio_picture.set_paintable(None::<&gdk::Paintable>);
    video.audio_stack.set_visible_child_name("placeholder");

    let generation = video.audio_generation.get() + 1;
    video.audio_generation.set(generation);
    let Some(mpv_bin) = ui.settings.mpv_binary() else {
        return;
    };
    let track = path.to_path_buf();
    let weak = Rc::downgrade(ui);
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || qimgv_decode::thumbnail::audio_cover_art(&mpv_bin, &track)).await;
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if ui.video.audio_generation.get() != generation || !ui.video.audio_mode.get() {
            return;
        }
        if let Ok(Ok(cover)) = result {
            let texture = crate::canvas::texture_from(&cover);
            ui.video.audio_picture.set_paintable(Some(&texture));
            ui.video.audio_stack.set_visible_child_name("cover");
        }
    });
}

/// Frees mpv's OpenGL render context while the GLArea context is current.
fn free_gl_resources(video: &VideoWidgets) {
    let has_gl = video.player.borrow().as_ref().is_some_and(Player::has_gl);
    if has_gl {
        if video.area.is_realized() {
            video.area.make_current();
        }
        if let Some(player) = video.player.borrow_mut().as_mut() {
            player.free_gl();
        }
    }
    video.render_queued.store(false, Ordering::Release);
    video.renderer.borrow_mut().take();
}

/// Tears down mpv's GL render context and destroys the `Mpv` handle completely so leaving
/// video/audio mode returns VRAM to the image-viewer baseline.
fn destroy_player(video: &VideoWidgets) {
    video.with_player(Player::stop);
    free_gl_resources(video);
    video.player.borrow_mut().take();
}

/// Leaves video/audio mode (an image became current or window closed) and releases mpv VRAM.
pub fn stop(ui: &Ui) {
    let video = &ui.video;
    video.cancel_hide_timer();
    video.cancel_poll_timer();
    video.audio_generation.set(video.audio_generation.get() + 1);
    video.audio_mode.set(false);
    video.pending.take();
    video.last_pos_sec.set(u64::MAX);
    video.last_dur_sec.set(u64::MAX);
    video.active.set(false);
    // Always hide media widgets even if `play()` failed before setting `active = true`.
    video.area.set_visible(false);
    video.audio_view.set_visible(false);
    video.controls.set_visible(false);
    if video.player.borrow().is_some() {
        destroy_player(video);
    }
}

/// Updates mpv's letterbox background color live when the theme reloads, and remembers it
/// for any freshly recreated `Player` after VRAM teardown.
pub fn set_background_color(ui: &Ui, color: &str) {
    *ui.video.theme_bg.borrow_mut() = Some(color.to_owned());
    ui.video.with_player(|p| p.set_background_color(color));
    if ui.video.active.get() && !ui.video.audio_mode.get() {
        ui.video.area.queue_render();
    }
}

fn reveal_controls(ui: &Rc<Ui>) {
    ui.video.controls.set_visible(true);
    schedule_controls_hide(ui);
}

fn schedule_controls_hide(ui: &Rc<Ui>) {
    let video = &ui.video;
    video.cancel_hide_timer();
    if video.audio_mode.get() || video.paused.get() || video.controls_hovered.get() {
        return;
    }
    let weak = Rc::downgrade(ui);
    let id = glib::timeout_add_local_once(CONTROLS_HIDE_DELAY, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        ui.video.hide_timer.take();
        let v = &ui.video;
        if v.active.get() && !v.audio_mode.get() && !v.paused.get() && !v.controls_hovered.get() {
            v.controls.set_visible(false);
        }
    });
    *video.hide_timer.borrow_mut() = Some(id);
}

/// Ensures at most one poll timer runs while media is active, slowing down when paused.
fn ensure_poll(ui: &Rc<Ui>, paused_rate: bool) {
    let video = &ui.video;
    if video.poll_timer.borrow().is_some() && video.poll_paused_rate.get() == paused_rate {
        return;
    }
    video.cancel_poll_timer();
    video.poll_paused_rate.set(paused_rate);
    let interval = if paused_rate { POLL_PAUSED } else { POLL_PLAYING };
    let weak = Rc::downgrade(ui);
    let id = glib::timeout_add_local(interval, move || {
        let Some(ui) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let video = &ui.video;
        if !video.active.get() {
            video.poll_timer.take();
            return glib::ControlFlow::Break;
        }
        let mut pause_changed = None;
        for event in video.with_player(Player::poll_events).unwrap_or_default() {
            match event {
                PlayerEvent::Position(t) => video.position.set(t),
                PlayerEvent::Duration(d) => {
                    video.duration.set(d);
                    if d > 0.0 {
                        video.seek_scale.set_range(0.0, d);
                        video.seek_scale.set_sensitive(true);
                    }
                }
                PlayerEvent::Paused(p) => {
                    video.paused.set(p);
                    pause_changed = Some(p);
                    video.play_button.set_icon_name(if p {
                        "media-playback-start-symbolic"
                    } else {
                        "media-playback-pause-symbolic"
                    });
                    if p {
                        video.cancel_hide_timer();
                        video.controls.set_visible(true);
                    } else {
                        schedule_controls_hide(&ui);
                    }
                }
                PlayerEvent::Muted(m) => {
                    video.muted.set(m);
                    sync_volume_widgets(video);
                }
                PlayerEvent::Volume(v) => {
                    video.volume.set(v.clamp(0, 100));
                    sync_volume_widgets(video);
                }
                PlayerEvent::Title(_) => {
                    if video.audio_mode.get() {
                        // Use real ID3/Vorbis title tag (never mangle titles containing `/`
                        // or overwrite clean file stems with raw filenames).
                        if let Some(tag_title) = video.with_player(Player::title).flatten() {
                            video.audio_title.set_text(&tag_title);
                        }
                        let ext = video.audio_ext.borrow().clone();
                        let artist = video.with_player(Player::artist).flatten();
                        let sub = match artist {
                            Some(artist) => format!("{artist}  ·  {ext}"),
                            None => ext,
                        };
                        video.audio_subtitle.set_text(&sub);
                    }
                }
                PlayerEvent::Finished => {}
            }
        }
        update_time_widgets(video);
        if let Some(p) = pause_changed {
            if p != video.poll_paused_rate.get() {
                video.poll_timer.take();
                ensure_poll(&ui, p);
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });
    *video.poll_timer.borrow_mut() = Some(id);
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn update_time_widgets(video: &VideoWidgets) {
    let pos = video.position.get();
    let dur = video.duration.get();
    let pos_sec = pos.max(0.0) as u64;
    let dur_sec = dur.max(0.0) as u64;
    if video.last_pos_sec.replace(pos_sec) != pos_sec {
        video.pos_label.set_text(&clock(pos));
    }
    if video.last_dur_sec.replace(dur_sec) != dur_sec {
        video.dur_label.set_text(&clock(dur));
    }
    if dur > 0.0 && !video.seek_scale.state_flags().contains(gtk::StateFlags::ACTIVE) {
        let target = pos.clamp(0.0, dur);
        if (video.seek_scale.value() - target).abs() >= 0.25 {
            video.seek_scale.set_value(target);
        }
    }
}

fn sync_volume_widgets(video: &VideoWidgets) {
    let muted = video.muted.get();
    let vol = video.volume.get();
    video.mute_button.set_icon_name(volume_icon(muted, vol));
    if !video.volume_scale.state_flags().contains(gtk::StateFlags::ACTIVE) {
        video.volume_scale.set_value(vol as f64);
    }
}

/// `VideoPlayerMpv::mousePressEvent`: a single left click toggles pause.
pub fn click(ui: &Rc<Ui>) {
    ui.video.with_player(Player::toggle_pause);
    reveal_controls(ui);
}

/// Video/audio actions. Returns false when no media is current, so the caller can ignore them.
pub fn action(ui: &Rc<Ui>, action: qimgv_core::Action) -> bool {
    use qimgv_core::Action;
    let video = &ui.video;
    if !video.active.get() {
        return false;
    }
    video.with_player(|p| match action {
        Action::PauseVideo => p.toggle_pause(),
        Action::SeekVideoForward => p.seek_relative(SEEK_SECONDS),
        Action::SeekVideoBackward => p.seek_relative(-SEEK_SECONDS),
        Action::FrameStep if !video.audio_mode.get() => p.frame_step(false),
        Action::FrameStepBack if !video.audio_mode.get() => p.frame_step(true),
        Action::VolumeUp => {
            let v = p.change_volume(VOLUME_STEP);
            video.user_changed_audio.set(true);
            video.volume.set(v);
            sync_volume_widgets(video);
        }
        Action::VolumeDown => {
            let v = p.change_volume(-VOLUME_STEP);
            video.user_changed_audio.set(true);
            video.volume.set(v);
            sync_volume_widgets(video);
        }
        Action::ToggleMute => {
            p.toggle_mute();
            video.user_changed_audio.set(true);
            video.muted.set(p.muted());
            sync_volume_widgets(video);
        }
        _ => {}
    });
    reveal_controls(ui);
    true
}
