//! Lane D, milestone M5: video playback through libmpv's OpenGL render API.
//!
//! Ports `MpvWidget` and `VideoPlayerMpv` (`upstream/plugins/player_mpv/src/`): mpv runs with
//! `vo=libmpv`, `hwdec=auto` and `loop-file=inf`, renders into the caller's GL framebuffer,
//! seeks by 10 seconds, steps frames and changes volume in steps of 5.

use std::ffi::c_void;
use std::path::Path;

use libmpv2::events::{Event, PropertyData};
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType};
use libmpv2::{Format, Mpv};

pub use qimgv_core::{is_video_path, VIDEO_EXTENSIONS};

/// Resolves GL entry points for mpv (GDK4 has no public `get_proc_address`).
pub type ProcAddress = fn(&str) -> *mut c_void;

fn get_proc_address(loader: &ProcAddress, name: &str) -> *mut c_void {
    loader(name)
}

/// What changed in the player since the last poll.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    Position(f64),
    Duration(f64),
    Paused(bool),
    /// `duration` became unavailable: the file ended or was stopped.
    Finished,
}

pub struct Player {
    mpv: &'static Mpv,
    render: Option<RenderContext<'static>>,
}

impl Player {
    /// `MpvWidget::MpvWidget`. The handle lives for the rest of the process, as upstream's
    /// single player does; the render context borrows it.
    ///
    /// `mpv_config_dir` is `<config>/mpv`. As in the user's qimgv patch, mpv reads that
    /// directory (`mpv.conf`, `scripts/`, `script-opts/`) only when it holds an `mpv.conf`.
    pub fn new(muted: bool, volume: i64, mpv_config_dir: &Path) -> Result<Self, String> {
        // libmpv refuses to create a handle unless LC_NUMERIC is "C" (client.h), and GTK
        // has set the locale from the environment by now.
        unsafe {
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
        let mpv = Mpv::with_initializer(|init| {
            init.set_property("vo", "libmpv")?;
            if mpv_config_dir.join("mpv.conf").is_file() {
                init.set_property("config-dir", mpv_config_dir.to_string_lossy().as_ref())?;
                init.set_property("config", "yes")?;
            }
            Ok(())
        })
        .map_err(|e| format!("mpv init: {e}"))?;
        let mpv: &'static Mpv = Box::leak(Box::new(mpv));
        let set = |name: &str, value: &str| {
            mpv.set_property(name, value).map_err(|e| format!("mpv {name}: {e}"))
        };
        set("hwdec", &std::env::var("QIMGV_RS_DEBUG_HWDEC").unwrap_or_else(|_| "auto".into()))?;
        if std::env::var_os("QIMGV_RS_DEBUG_MPV").is_some() {
            set("terminal", "yes")?;
            set("msg-level", "all=v")?;
        }
        set("loop-file", "inf")?;
        set("keep-open", "no")?;
        mpv.set_property("mute", muted).map_err(|e| format!("mpv mute: {e}"))?;
        mpv.set_property("volume", volume.clamp(0, 100) as f64).map_err(|e| format!("mpv volume: {e}"))?;
        for (id, (name, format)) in [
            ("duration", Format::Double),
            ("time-pos", Format::Double),
            ("pause", Format::Flag),
        ]
        .into_iter()
        .enumerate()
        {
            mpv.observe_property(name, format, id as u64)
                .map_err(|e| format!("mpv observe {name}: {e}"))?;
        }
        Ok(Self { mpv, render: None })
    }

    /// `MpvWidget::initializeGL`: must run with the target GL context current.
    /// `on_update` is called from mpv's thread when a new frame should be drawn.
    pub fn init_gl(&mut self, loader: ProcAddress, on_update: impl Fn() + Send + 'static) -> Result<(), String> {
        if self.render.is_some() {
            return Ok(());
        }
        let mut render = self
            .mpv
            .create_render_context([
                RenderParam::ApiType(RenderParamApiType::OpenGl),
                RenderParam::InitParams(OpenGLInitParams { get_proc_address, ctx: loader }),
            ])
            .map_err(|e| format!("mpv render context: {e}"))?;
        render.set_update_callback(on_update);
        self.render = Some(render);
        Ok(())
    }

    pub fn has_gl(&self) -> bool {
        self.render.is_some()
    }

    /// `MpvWidget::paintGL`: draws the current frame into framebuffer `fbo`.
    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        if std::env::var_os("QIMGV_RS_DEBUG_MPV").is_some() {
            eprintln!("render fbo {fbo} {width}x{height}");
        }
        if let Some(render) = &self.render {
            if let Err(error) = render.render::<ProcAddress>(fbo, width, height, true) {
                eprintln!("mpv render: {error}");
            }
        }
    }

    pub fn load(&self, path: &Path) -> Result<(), String> {
        let path = path.to_string_lossy();
        self.mpv.command("loadfile", &[&path]).map_err(|e| format!("mpv loadfile: {e}"))?;
        self.set_paused(false);
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.mpv.command("stop", &[]);
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.mpv.set_property("pause", paused);
    }

    pub fn paused(&self) -> bool {
        self.mpv.get_property::<bool>("pause").unwrap_or(false)
    }

    /// `pauseResume`.
    pub fn toggle_pause(&self) {
        self.set_paused(!self.paused());
    }

    /// `seekRelative(seconds)`.
    pub fn seek_relative(&self, seconds: i64) {
        let _ = self.mpv.command("seek", &[&seconds.to_string(), "relative"]);
    }

    pub fn seek_absolute(&self, seconds: f64) {
        let _ = self.mpv.command("seek", &[&format!("{seconds:.3}"), "absolute"]);
    }

    pub fn frame_step(&self, back: bool) {
        let _ = self.mpv.command(if back { "frame-back-step" } else { "frame-step" }, &[]);
    }

    pub fn muted(&self) -> bool {
        self.mpv.get_property::<bool>("mute").unwrap_or(false)
    }

    pub fn toggle_mute(&self) {
        let _ = self.mpv.set_property("mute", !self.muted());
    }

    /// mpv's `volume` is a double property.
    pub fn volume(&self) -> i64 {
        self.mpv.get_property::<f64>("volume").map_or(100, |v| v.round() as i64)
    }

    /// `volumeUp` / `volumeDown`: steps of 5, clamped to 0..=100.
    pub fn change_volume(&self, delta: i64) -> i64 {
        let volume = (self.volume() + delta).clamp(0, 100);
        let _ = self.mpv.set_property("volume", volume as f64);
        volume
    }

    /// Drains mpv's event queue without blocking (`on_mpv_events`).
    pub fn poll_events(&self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        while let Some(event) = self.mpv.wait_event(0.0) {
            let Ok(Event::PropertyChange { name, change, .. }) = event else {
                continue;
            };
            match (name, change) {
                ("time-pos", PropertyData::Double(t)) => out.push(PlayerEvent::Position(t)),
                ("duration", PropertyData::Double(d)) => out.push(PlayerEvent::Duration(d)),
                ("duration", _) => out.push(PlayerEvent::Finished),
                ("pause", PropertyData::Flag(p)) => out.push(PlayerEvent::Paused(p)),
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_extensions() {
        assert!(is_video_path(Path::new("/a/clip.MP4")));
        assert!(is_video_path(Path::new("x.webm")));
        assert!(is_video_path(Path::new("/music/song.MP3")));
        assert!(!is_video_path(Path::new("x.png")));
        assert!(!is_video_path(Path::new("mp4")));
    }
}
