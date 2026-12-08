//! Animated image playback (`ImageViewerV2::startAnimation`, `onAnimationTimer`,
//! `nextFrame`, `prevFrame`, `pauseResume`, `upstream/qimgv/gui/viewers/imageviewerv2.cpp:
//! 173-275`): frames swap on their own delays and loop; pause and frame stepping reuse the
//! video actions.
//!
//! Caches `gdk::Texture` objects per frame (bounded by a 128 MiB uncompressed budget) so
//! looping animations perform zero buffer copies and zero GPU re-uploads after loop 1, and
//! uses a drift-compensated monotonic deadline for steady 60-165Hz frame cadence.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;

use qimgv_decode::formats::Frame;

use crate::controls::Ui;

/// Frames with a zero delay play at 100 ms, the usual browser and Qt GIF fallback.
const ZERO_DELAY_MS: u32 = 100;
/// Cap on cached per-frame GPU textures so giant animations stay VRAM-safe.
const MAX_TEXTURE_CACHE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub struct Movie {
    frames: RefCell<Option<Arc<Vec<Frame>>>>,
    textures: RefCell<Vec<Option<gdk::Texture>>>,
    cache_enabled: Cell<bool>,
    index: Cell<usize>,
    paused: Cell<bool>,
    next_deadline: Cell<Option<Instant>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Movie {
    pub fn is_active(&self) -> bool {
        self.frames.borrow().is_some()
    }

    fn cancel_timer(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }
}

pub fn start(ui: &Rc<Ui>, frames: Arc<Vec<Frame>>) {
    stop(ui);
    let total_bytes: usize = frames.iter().map(|f| f.image.byte_len()).sum();
    let cache_enabled = total_bytes <= MAX_TEXTURE_CACHE_BYTES;
    let mut textures = if cache_enabled {
        vec![None; frames.len()]
    } else {
        Vec::new()
    };
    if cache_enabled && !frames.is_empty() {
        textures[0] = Some(crate::canvas::texture_from(&frames[0].image));
    }
    *ui.movie.frames.borrow_mut() = Some(frames);
    *ui.movie.textures.borrow_mut() = textures;
    ui.movie.cache_enabled.set(cache_enabled);
    ui.movie.index.set(0);
    ui.movie.paused.set(false);
    ui.movie.next_deadline.set(Some(Instant::now()));
    ui.canvas.set_animated(true);
    schedule(ui);
}

pub fn stop(ui: &Ui) {
    ui.movie.cancel_timer();
    ui.movie.next_deadline.set(None);
    ui.movie.textures.borrow_mut().clear();
    if ui.movie.frames.take().is_some() {
        ui.canvas.set_animated(false);
    }
}

fn schedule(ui: &Rc<Ui>) {
    let movie = &ui.movie;
    movie.cancel_timer();
    if movie.paused.get() {
        return;
    }
    let delay_ms = {
        let frames = movie.frames.borrow();
        let Some(frames) = frames.as_ref() else {
            return;
        };
        match frames[movie.index.get()].delay_ms {
            0 => ZERO_DELAY_MS,
            d => d,
        }
    };
    let step_dur = Duration::from_millis(u64::from(delay_ms));
    let now = Instant::now();
    // Drift-compensated deadline: if a tick arrived slightly late, shorten the next wait
    // instead of accumulating drift; clamp if the window was suspended for a long time.
    let target = match movie.next_deadline.get() {
        Some(prev) => {
            let next = prev + step_dur;
            if next + step_dur < now {
                now + step_dur
            } else {
                next
            }
        }
        None => now + step_dur,
    };
    movie.next_deadline.set(Some(target));
    let wait = target.saturating_duration_since(now);

    let weak = Rc::downgrade(ui);
    let id = glib::timeout_add_local_once(wait, move || {
        if let Some(ui) = weak.upgrade() {
            ui.movie.timer.take();
            show_frame(&ui, 1);
            schedule(&ui);
        }
    });
    *movie.timer.borrow_mut() = Some(id);
}

/// Moves by `step` frames (wrapping) and shows that frame using the cached `gdk::Texture`
/// when available (zero-copy, zero GPU re-upload).
fn show_frame(ui: &Ui, step: isize) {
    let frames = ui.movie.frames.borrow().clone();
    let Some(frames) = frames else {
        return;
    };
    let len = frames.len() as isize;
    if len == 0 {
        return;
    }
    let index = (ui.movie.index.get() as isize + step).rem_euclid(len) as usize;
    ui.movie.index.set(index);

    let texture = if ui.movie.cache_enabled.get() {
        let mut cache = ui.movie.textures.borrow_mut();
        if let Some(slot) = cache.get_mut(index) {
            slot.get_or_insert_with(|| crate::canvas::texture_from(&frames[index].image)).clone()
        } else {
            crate::canvas::texture_from(&frames[index].image)
        }
    } else {
        crate::canvas::texture_from(&frames[index].image)
    };
    // `DecodedImage::clone()` is an O(1) Arc refcount bump.
    ui.canvas.set_texture_frame(Arc::new(frames[index].image.clone()), texture);
}

/// `pauseVideo`, `frameStep`, `frameStepBack` for animations. Returns whether an
/// animation took the action.
pub fn action(ui: &Rc<Ui>, action: qimgv_core::Action) -> bool {
    use qimgv_core::Action;
    if !ui.movie.is_active() {
        return false;
    }
    match action {
        Action::PauseVideo => {
            let paused = !ui.movie.paused.get();
            ui.movie.paused.set(paused);
            if paused {
                ui.movie.cancel_timer();
                ui.movie.next_deadline.set(None);
            } else {
                ui.movie.next_deadline.set(Some(Instant::now()));
                schedule(ui);
            }
        }
        Action::FrameStep | Action::FrameStepBack => {
            ui.movie.paused.set(true);
            ui.movie.cancel_timer();
            ui.movie.next_deadline.set(None);
            show_frame(ui, if action == Action::FrameStep { 1 } else { -1 });
        }
        _ => return false,
    }
    true
}
