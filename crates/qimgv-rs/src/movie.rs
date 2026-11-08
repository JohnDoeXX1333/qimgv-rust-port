//! Animated image playback (`ImageViewerV2::startAnimation`, `onAnimationTimer`,
//! `nextFrame`, `prevFrame`, `pauseResume`, `upstream/qimgv/gui/viewers/imageviewerv2.cpp:
//! 173-275`): frames swap on their own delays and loop; pause and frame stepping reuse the
//! video actions. Frames are drawn without pre-scaling, as upstream skips the scaler for
//! movies; `smoothAnimatedImages` picks linear or nearest filtering.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;

use qimgv_decode::formats::Frame;

use crate::controls::Ui;

/// Frames with a zero delay play at 100 ms, the usual browser and Qt GIF fallback.
const ZERO_DELAY_MS: u32 = 100;

#[derive(Default)]
pub struct Movie {
    frames: RefCell<Option<Arc<Vec<Frame>>>>,
    index: Cell<usize>,
    paused: Cell<bool>,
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
    eprintln!("animation: {} frames", frames.len());
    *ui.movie.frames.borrow_mut() = Some(frames);
    ui.movie.index.set(0);
    ui.movie.paused.set(false);
    ui.canvas.set_animated(true);
    schedule(ui);
}

pub fn stop(ui: &Ui) {
    ui.movie.cancel_timer();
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
    let delay = {
        let frames = movie.frames.borrow();
        let Some(frames) = frames.as_ref() else {
            return;
        };
        match frames[movie.index.get()].delay_ms {
            0 => ZERO_DELAY_MS,
            d => d,
        }
    };
    let weak = Rc::downgrade(ui);
    let id = glib::timeout_add_local_once(Duration::from_millis(u64::from(delay)), move || {
        if let Some(ui) = weak.upgrade() {
            ui.movie.timer.take();
            show_frame(&ui, 1);
            schedule(&ui);
        }
    });
    *movie.timer.borrow_mut() = Some(id);
}

/// Moves by `step` frames (wrapping) and shows that frame.
fn show_frame(ui: &Ui, step: isize) {
    let frames = ui.movie.frames.borrow().clone();
    let Some(frames) = frames else {
        return;
    };
    let len = frames.len() as isize;
    let index = (ui.movie.index.get() as isize + step).rem_euclid(len) as usize;
    ui.movie.index.set(index);
    ui.canvas.set_frame(Arc::new(frames[index].image.clone()));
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
            eprintln!("animation paused {paused}");
            if paused {
                ui.movie.cancel_timer();
            } else {
                schedule(ui);
            }
        }
        Action::FrameStep | Action::FrameStepBack => {
            ui.movie.paused.set(true);
            ui.movie.cancel_timer();
            show_frame(ui, if action == Action::FrameStep { 1 } else { -1 });
            eprintln!("animation frame {}", ui.movie.index.get());
        }
        _ => return false,
    }
    true
}
