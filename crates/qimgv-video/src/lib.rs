//! Lane D, milestone M5: video playback through libmpv's OpenGL render API.
//!
//! Ports `MpvWidget` and `VideoPlayerMpv` (`upstream/plugins/player_mpv/src/`): mpv runs with
//! `vo=libmpv`, `loop-file=inf`, and low-VRAM defaults (`hwdec=no` to avoid a ~400–700 MiB
//! NVIDIA CUDA/NVDEC context, `fbo-format=rgba8`, bilinear scalers, no PBO pool — all
//! overridable via `<config>/mpv/mpv.conf` or `QIMGV_RS_DEBUG_HWDEC`). Renders into the
//! caller's GL framebuffer, seeks by 10 seconds, steps frames, and changes volume in steps of 5.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;

use libmpv2::events::{Event, PropertyData};
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType};
use libmpv2::{Format, Mpv};

pub use qimgv_core::{AUDIO_EXTENSIONS, VIDEO_EXTENSIONS, is_audio_path, is_media_path, is_video_path};

static DEBUG_MPV: OnceLock<bool> = OnceLock::new();

#[inline]
fn debug_mpv() -> bool {
    *DEBUG_MPV.get_or_init(|| std::env::var_os("QIMGV_RS_DEBUG_MPV").is_some())
}

/// Resolves GL entry points for mpv (GDK4 has no public `get_proc_address`).
pub type ProcAddress = fn(&str) -> *mut c_void;

fn get_proc_address(loader: &ProcAddress, name: &str) -> *mut c_void {
    loader(name)
}

/// Parses global (top-level, before any `[profile]`) key-value options from `mpv.conf`.
fn parse_mpv_conf(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return map;
    };
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            break;
        }
        // Strip inline `# ...` comments only when `#` follows whitespace, so `#rrggbb`
        // hex color values like `background-color=#110c02` stay intact.
        let line = strip_inline_comment(line);
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().trim_start_matches("--");
            let val = v.trim().trim_matches('"').trim_matches('\'');
            if !key.is_empty() {
                map.insert(key.to_owned(), val.to_owned());
            }
        } else if let Some(negated) = line.strip_prefix("no-") {
            map.insert(negated.trim().to_owned(), "no".to_owned());
        } else if !line.is_empty() {
            map.insert(line.trim_start_matches("--").to_owned(), "yes".to_owned());
        }
    }
    map
}

/// Strips a `#` comment only when preceded by whitespace (preserving `#rrggbb` values).
fn strip_inline_comment(line: &str) -> &str {
    let mut prev_ws = false;
    for (i, ch) in line.char_indices() {
        if ch == '#' && prev_ws {
            return line[..i].trim_end();
        }
        prev_ws = ch.is_whitespace();
    }
    line
}

/// Reads `background-color` from `<mpv_config_dir>/mpv.conf` if present.
pub fn background_color_from_conf(mpv_config_dir: &Path) -> Option<String> {
    parse_mpv_conf(&mpv_config_dir.join("mpv.conf"))
        .remove("background-color")
        .filter(|s| !s.is_empty())
}

/// What changed in the player since the last poll.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    Position(f64),
    Duration(f64),
    Paused(bool),
    Muted(bool),
    Volume(i64),
    Title(String),
    /// `duration` became unavailable: the file ended or was stopped.
    Finished,
}

pub struct Player {
    // Dropped before `mpv` (explicitly in `free_gl` and `Drop`) so `RenderContext<'static>`
    // never outlives the heap-allocated `Mpv` it borrows from.
    render: Option<RenderContext<'static>>,
    mpv: *mut Mpv,
}

impl Player {
    /// `MpvWidget::MpvWidget`. Owns both the `Mpv` handle and its OpenGL `RenderContext`
    /// and destroys them cleanly on [`Self::free_gl`] / [`Drop`] (no leaked process handle).
    ///
    /// `mpv_config_dir` is `<config>/mpv`. As in the user's qimgv patch, mpv reads that
    /// directory (`mpv.conf`, `scripts/`, `script-opts/`) only when it holds an `mpv.conf`.
    /// Options explicitly set in `mpv.conf` take precedence over qimgv's defaults.
    pub fn new(muted: bool, volume: i64, mpv_config_dir: &Path) -> Result<Self, String> {
        Self::new_with_options(muted, volume, mpv_config_dir, true)
    }

    /// Like [`Self::new`], with `respect_conf_audio` controlling whether `mpv.conf`'s
    /// `mute`/`volume` keys override the caller's values (true on first player creation,
    /// false after the user has adjusted volume/mute in-session so VRAM teardown preserves
    /// their setting).
    pub fn new_with_options(
        muted: bool,
        volume: i64,
        mpv_config_dir: &Path,
        respect_conf_audio: bool,
    ) -> Result<Self, String> {
        // libmpv refuses to create a handle unless LC_NUMERIC is "C" (client.h), and GTK
        // has set the locale from the environment by now.
        unsafe {
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
        let conf_path = mpv_config_dir.join("mpv.conf");
        let has_conf = conf_path.is_file();
        let conf_opts = if has_conf { parse_mpv_conf(&conf_path) } else { HashMap::new() };
        let mpv = Mpv::with_initializer(|init| {
            init.set_property("vo", "libmpv")?;
            if has_conf {
                init.set_property("config-dir", mpv_config_dir.to_string_lossy().as_ref())?;
                init.set_property("config", "yes")?;
            }
            Ok(())
        })
        .map_err(|e| format!("mpv init: {e}"))?;
        let mpv_ptr = Box::into_raw(Box::new(mpv));
        let mut player = Self { render: None, mpv: mpv_ptr };
        if let Err(err) = player.configure(muted, volume, &conf_opts, respect_conf_audio) {
            drop(player);
            return Err(err);
        }
        Ok(player)
    }

    fn mpv(&self) -> &Mpv {
        debug_assert!(!self.mpv.is_null());
        unsafe { &*self.mpv }
    }

    fn configure(
        &mut self,
        muted: bool,
        volume: i64,
        conf_opts: &HashMap<String, String>,
        respect_conf_audio: bool,
    ) -> Result<(), String> {
        let mpv = self.mpv();
        let set = |name: &str, value: &str| {
            mpv.set_property(name, value).map_err(|e| format!("mpv {name}: {e}"))
        };
        // Default to CPU decoding (`hwdec=no`): on NVIDIA Linux drivers, `hwdec=auto`
        // initializes a CUDA/NVDEC context that alone consumes ~400-700 MiB of VRAM on 4K
        // VP9/HEVC clips. Users can still opt in via `hwdec=auto` in `mpv.conf` or
        // `QIMGV_RS_DEBUG_HWDEC=auto`.
        if let Ok(debug_hwdec) = std::env::var("QIMGV_RS_DEBUG_HWDEC") {
            set("hwdec", &debug_hwdec)?;
        } else if !conf_opts.contains_key("hwdec") {
            set("hwdec", "no")?;
        }
        // Low-VRAM OpenGL/cache defaults (best-effort so future mpv option renames never
        // break startup; always overridable in `mpv.conf`).
        for (key, value) in [
            ("fbo-format", "rgba8"),
            ("scale", "bilinear"),
            ("dscale", "bilinear"),
            ("cscale", "bilinear"),
            ("opengl-pbo", "no"),
            ("vd-lavc-dr", "no"),
            ("demuxer-max-bytes", "32MiB"),
            ("demuxer-max-back-bytes", "16MiB"),
        ] {
            if !conf_opts.contains_key(key) {
                let _ = mpv.set_property(key, value);
            }
        }
        if debug_mpv() {
            set("terminal", "yes")?;
            set("msg-level", "all=v")?;
        }
        if !conf_opts.contains_key("loop-file") {
            set("loop-file", "inf")?;
        }
        if !conf_opts.contains_key("keep-open") {
            set("keep-open", "no")?;
        }
        if !respect_conf_audio || !conf_opts.contains_key("mute") {
            mpv.set_property("mute", muted).map_err(|e| format!("mpv mute: {e}"))?;
        }
        if !respect_conf_audio || !conf_opts.contains_key("volume") {
            mpv.set_property("volume", volume.clamp(0, 100) as f64)
                .map_err(|e| format!("mpv volume: {e}"))?;
        }
        for (id, (name, format)) in [
            ("duration", Format::Double),
            ("time-pos", Format::Double),
            ("pause", Format::Flag),
            ("mute", Format::Flag),
            ("volume", Format::Double),
            ("media-title", Format::String),
        ]
        .into_iter()
        .enumerate()
        {
            mpv.observe_property(name, format, id as u64)
                .map_err(|e| format!("mpv observe {name}: {e}"))?;
        }
        Ok(())
    }

    /// `MpvWidget::initializeGL`: must run with the target GL context current.
    /// `on_update` is called from mpv's thread when a new frame should be drawn.
    pub fn init_gl(&mut self, loader: ProcAddress, on_update: impl Fn() + Send + 'static) -> Result<(), String> {
        if self.render.is_some() {
            return Ok(());
        }
        // Safety: `self.mpv` is heap-allocated at a stable address and `self.render` is
        // always dropped before `self.mpv` in `free_gl` and `Drop`.
        let mpv_ref: &'static Mpv = unsafe { &*self.mpv };
        let mut render = mpv_ref
            .create_render_context([
                RenderParam::ApiType(RenderParamApiType::OpenGl),
                RenderParam::InitParams(OpenGLInitParams { get_proc_address, ctx: loader }),
            ])
            .map_err(|e| format!("mpv render context: {e}"))?;
        render.set_update_callback(on_update);
        self.render = Some(render);
        Ok(())
    }

    /// Destroys the OpenGL render context and releases all mpv GL FBOs/textures.
    /// Must be called with the target GL context current.
    pub fn free_gl(&mut self) {
        if let Some(mut render) = self.render.take() {
            // Replace with a no-op before dropping: libmpv2's `Drop` frees the closure
            // right before calling `mpv_render_context_free`.
            render.set_update_callback(|| {});
            drop(render);
        }
    }

    pub fn has_gl(&self) -> bool {
        self.render.is_some()
    }

    /// `MpvWidget::paintGL`: draws the current frame into framebuffer `fbo`.
    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        if debug_mpv() {
            eprintln!("render fbo {fbo} {width}x{height}");
        }
        if let Some(render) = &self.render {
            if let Err(error) = render.render::<ProcAddress>(fbo, width, height, true) {
                eprintln!("mpv render: {error}");
            }
        }
    }

    pub fn load(&self, path: &Path) -> Result<(), String> {
        let _ = self.mpv().set_property("vid", "auto");
        let path = path.to_string_lossy();
        self.mpv().command("loadfile", &[&path]).map_err(|e| format!("mpv loadfile: {e}"))?;
        self.set_paused(false);
        Ok(())
    }

    /// Loads an audio file with video output disabled (`vid=no`), so playback starts
    /// immediately without needing an OpenGL render context while the viewer draws cover art.
    pub fn load_audio(&self, path: &Path) -> Result<(), String> {
        let _ = self.mpv().set_property("vid", "no");
        let path = path.to_string_lossy();
        self.mpv().command("loadfile", &[&path]).map_err(|e| format!("mpv loadfile: {e}"))?;
        self.set_paused(false);
        Ok(())
    }

    /// Updates mpv's letterbox background color live (e.g. when `theme.conf`/`mpv.conf` reloads).
    pub fn set_background_color(&self, color: &str) {
        let _ = self.mpv().set_property("background", "color");
        let _ = self.mpv().set_property("background-color", color);
    }

    pub fn stop(&self) {
        let _ = self.mpv().command("stop", &[]);
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.mpv().set_property("pause", paused);
    }

    pub fn paused(&self) -> bool {
        self.mpv().get_property::<bool>("pause").unwrap_or(false)
    }

    /// `pauseResume`.
    pub fn toggle_pause(&self) {
        self.set_paused(!self.paused());
    }

    /// `seekRelative(seconds)`.
    pub fn seek_relative(&self, seconds: i64) {
        let _ = self.mpv().command("seek", &[&seconds.to_string(), "relative"]);
    }

    pub fn seek_absolute(&self, seconds: f64) {
        let _ = self.mpv().command("seek", &[&format!("{seconds:.3}"), "absolute"]);
    }

    pub fn frame_step(&self, back: bool) {
        let _ = self.mpv().command(if back { "frame-back-step" } else { "frame-step" }, &[]);
    }

    pub fn muted(&self) -> bool {
        self.mpv().get_property::<bool>("mute").unwrap_or(false)
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.mpv().set_property("mute", muted);
    }

    pub fn toggle_mute(&self) {
        self.set_muted(!self.muted());
    }

    /// mpv's `volume` is a double property.
    pub fn volume(&self) -> i64 {
        self.mpv().get_property::<f64>("volume").map_or(100, |v| v.round() as i64)
    }

    /// Sets volume (clamped to `0..=100`); unmutes when raised above 0.
    pub fn set_volume(&self, volume: i64) -> i64 {
        let volume = volume.clamp(0, 100);
        let _ = self.mpv().set_property("volume", volume as f64);
        if volume > 0 && self.muted() {
            self.set_muted(false);
        }
        volume
    }

    /// `volumeUp` / `volumeDown`: steps of 5, clamped to 0..=100.
    pub fn change_volume(&self, delta: i64) -> i64 {
        let volume = (self.volume() + delta).clamp(0, 100);
        let _ = self.mpv().set_property("volume", volume as f64);
        volume
    }

    /// Returns the track's artist metadata tag if mpv read one.
    pub fn artist(&self) -> Option<String> {
        self.mpv()
            .get_property::<String>("metadata/by-key/artist")
            .ok()
            .or_else(|| self.mpv().get_property::<String>("metadata/by-key/ARTIST").ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// Returns the track's title metadata tag if mpv read one (never falls back to filename).
    pub fn title(&self) -> Option<String> {
        self.mpv()
            .get_property::<String>("metadata/by-key/title")
            .ok()
            .or_else(|| self.mpv().get_property::<String>("metadata/by-key/TITLE").ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// Drains mpv's event queue without blocking (`on_mpv_events`).
    pub fn poll_events(&self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        while let Some(event) = self.mpv().wait_event(0.0) {
            let Ok(Event::PropertyChange { name, change, .. }) = event else {
                continue;
            };
            match (name, change) {
                ("time-pos", PropertyData::Double(t)) => out.push(PlayerEvent::Position(t)),
                ("duration", PropertyData::Double(d)) => out.push(PlayerEvent::Duration(d)),
                ("duration", _) => out.push(PlayerEvent::Finished),
                ("pause", PropertyData::Flag(p)) => out.push(PlayerEvent::Paused(p)),
                ("mute", PropertyData::Flag(m)) => out.push(PlayerEvent::Muted(m)),
                ("volume", PropertyData::Double(v)) => out.push(PlayerEvent::Volume(v.round() as i64)),
                ("media-title", PropertyData::Str(t)) => out.push(PlayerEvent::Title(t.to_owned())),
                _ => {}
            }
        }
        out
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.free_gl();
        if !self.mpv.is_null() {
            unsafe {
                drop(Box::from_raw(self.mpv));
            }
            self.mpv = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_extensions_split_video_and_audio() {
        assert!(is_video_path(Path::new("/a/clip.MP4")));
        assert!(is_video_path(Path::new("x.webm")));
        assert!(!is_video_path(Path::new("/music/song.MP3")));
        assert!(is_audio_path(Path::new("/music/song.MP3")));
        assert!(is_audio_path(Path::new("/music/track.flac")));
        assert!(is_media_path(Path::new("/a/clip.MP4")));
        assert!(is_media_path(Path::new("/music/song.MP3")));
        assert!(!is_media_path(Path::new("x.png")));
        assert!(!is_media_path(Path::new("mp4")));
    }

    #[test]
    fn mpv_conf_parser_reads_global_keys_and_ignores_profiles() {
        let dir = std::env::temp_dir().join(format!("qimgv-mpvconf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mpv.conf"),
            "# comment\nbackground=color\nbackground-color=#110c02\nloop-file=no # inline\nno-mute\n[profile]\nhwdec=vaapi\n",
        )
        .unwrap();
        let opts = parse_mpv_conf(&dir.join("mpv.conf"));
        assert_eq!(opts.get("background-color").map(String::as_str), Some("#110c02"));
        assert_eq!(opts.get("loop-file").map(String::as_str), Some("no"));
        assert_eq!(opts.get("mute").map(String::as_str), Some("no"));
        assert!(!opts.contains_key("hwdec"));
        assert_eq!(background_color_from_conf(&dir).as_deref(), Some("#110c02"));
    }

    #[test]
    fn mpv_conf_overrides_defaults() {
        let dir = std::env::temp_dir().join(format!("qimgv-mpvinit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mpv.conf"), "loop-file=no\nvolume=33\n").unwrap();
        let player = Player::new(true, 80, &dir).unwrap();
        assert_eq!(player.volume(), 33);
        assert!(player.muted());
        assert_eq!(player.mpv().get_property::<String>("hwdec").unwrap(), "no");
        assert_eq!(player.mpv().get_property::<String>("fbo-format").unwrap(), "rgba8");
        drop(player);
        // Verify repeated create + drop succeeds without leaking or crashing.
        let player2 = Player::new(false, 50, &dir).unwrap();
        assert_eq!(player2.volume(), 33);
        drop(player2);
        // After an in-session user change, `respect_conf_audio = false` preserves user volume/mute.
        let player3 = Player::new_with_options(true, 65, &dir, false).unwrap();
        assert_eq!(player3.volume(), 65);
        assert!(player3.muted());
    }
}
