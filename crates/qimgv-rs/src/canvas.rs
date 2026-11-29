//! Image canvas: draws the current image through the GSK snapshot pipeline at the zoom and
//! position of [`View`], in physical pixels.
//!
//! The image path does not use `GtkGLArea`: a GLArea's framebuffer is sized with the integer
//! surface scale factor (2 here) and then resampled to the compositor's fractional 1.6, which
//! loses exact pixel mapping. The canvas reads the fractional surface scale, snaps the image
//! origin to the surface pixel grid and draws in physical units.
//!
//! Shrunk images are pre-scaled off the main thread with the user's `scalingFilter`, as
//! upstream's scaler does (`requestScaling`, `upstream/qimgv/gui/viewers/imageviewerv2.cpp:
//! 468-477`); until the result arrives, and for enlargements, GSK scales the original.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::graphene;
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use qimgv_core::DecodedImage;
use qimgv_decode::scale::scale_level;

use crate::view::{Fit, View, ViewSettings};

/// `scaleTimer` interval.
const SCALE_DELAY: Duration = Duration::from_millis(80);
/// `ANIMATION_SPEED`, milliseconds.
const SCROLL_ANIMATION_MS: f64 = 150.0;

struct Scaled {
    texture: gdk::Texture,
    width: i32,
    height: i32,
}

struct ScrollAnimation {
    start_us: i64,
    total: (f64, f64),
    applied: (f64, f64),
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ImageCanvas {
        pub view: RefCell<Option<View>>,
        pub source: RefCell<Option<Arc<DecodedImage>>>,
        pub texture: RefCell<Option<gdk::Texture>>,
        pub(super) scaled: RefCell<Option<Scaled>>,
        pub scaling_filter: Cell<i32>,
        pub smooth_upscaling: Cell<bool>,
        pub draw_grid: Cell<bool>,
        /// Showing animation frames: no pre-scaling, `smoothAnimatedImages` filtering.
        pub animated: Cell<bool>,
        pub smooth_animated: Cell<bool>,
        pub has_alpha: Cell<bool>,
        pub generation: Cell<u64>,
        /// Size of the pre-scale job in flight, if any.
        pub pending: Cell<Option<(u32, u32)>>,
        pub scale_timer: RefCell<Option<glib::SourceId>>,
        pub(super) animation: RefCell<Option<ScrollAnimation>>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ImageCanvas {
        const NAME: &'static str = "QimgvImageCanvas";
        type Type = super::ImageCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ImageCanvas {}

    impl WidgetImpl for ImageCanvas {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            self.obj().sync_viewport();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let Some(native) = widget.native() else {
                return;
            };
            let Some(texture) = self.texture.borrow().clone() else {
                return;
            };
            let view = self.view.borrow();
            let Some(view) = view.as_ref() else {
                return;
            };
            let scale = surface_scale(&*widget);
            // Physical position of this widget's origin on the surface. At a fractional scale
            // it is usually not a whole pixel, so drawing snaps to the surface pixel grid.
            let (surface_x, surface_y) = native.surface_transform();
            let origin = widget
                .compute_point(&native, &graphene::Point::zero())
                .unwrap_or_else(graphene::Point::zero);
            let origin_x = (f64::from(origin.x()) + surface_x) * scale;
            let origin_y = (f64::from(origin.y()) + surface_y) * scale;
            let (pos_x, pos_y) = view.pos();
            let (width, height) = view.scaled_size();
            let snapped_x = (origin_x + pos_x).round();
            let snapped_y = (origin_y + pos_y).round();

            let scaled = self.scaled.borrow();
            let (draw, filter) = match scaled.as_ref() {
                Some(s) if f64::from(s.width) == width && f64::from(s.height) == height => {
                    (s.texture.clone(), gsk::ScalingFilter::Nearest)
                }
                _ => (texture.clone(), self.live_filter(view.scale())),
            };

            // One snapshot unit is one physical pixel after scale(1/scale).
            snapshot.save();
            snapshot.push_clip(&graphene::Rect::new(
                0.0,
                0.0,
                widget.width() as f32,
                widget.height() as f32,
            ));
            snapshot.translate(&graphene::Point::new(
                ((snapped_x - origin_x) / scale) as f32,
                ((snapped_y - origin_y) / scale) as f32,
            ));
            snapshot.scale((1.0 / scale) as f32, (1.0 / scale) as f32);
            if self.draw_grid.get() && self.has_alpha.get() {
                append_checkerboard(snapshot, width as f32, height as f32, scale as f32);
            }
            snapshot.append_scaled_texture(
                &draw,
                filter,
                &graphene::Rect::new(0.0, 0.0, width as f32, height as f32),
            );
            snapshot.pop();
            snapshot.restore();
        }
    }

    impl ImageCanvas {
        /// `selectTransformationMode` for the live (not pre-scaled) image.
        fn live_filter(&self, scale: f32) -> gsk::ScalingFilter {
            if self.animated.get() {
                let smooth = self.smooth_animated.get() && (scale <= 1.0 || self.smooth_upscaling.get());
                return if smooth { gsk::ScalingFilter::Linear } else { gsk::ScalingFilter::Nearest };
            }
            let nearest = self.scaling_filter.get() == 0
                || (scale > 1.0 && !self.smooth_upscaling.get())
                || (scale - 1.0).abs() < f32::EPSILON;
            if nearest {
                gsk::ScalingFilter::Nearest
            } else {
                gsk::ScalingFilter::Linear
            }
        }
    }
}

glib::wrapper! {
    /// A widget that draws one image at physical-pixel geometry.
    pub struct ImageCanvas(ObjectSubclass<imp::ImageCanvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn surface_scale(widget: &impl IsA<gtk::Widget>) -> f64 {
    widget
        .native()
        .and_then(|native| native.surface())
        .map(|surface| surface.scale())
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0)
}

impl ImageCanvas {
    pub fn new(
        settings: ViewSettings,
        scaling_filter: i32,
        smooth_upscaling: bool,
        draw_grid: bool,
    ) -> Self {
        let canvas: Self = glib::Object::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_focusable(true);
        let imp = canvas.imp();
        *imp.view.borrow_mut() = Some(View::new(settings));
        imp.scaling_filter.set(scaling_filter);
        imp.smooth_upscaling.set(smooth_upscaling);
        imp.draw_grid.set(draw_grid);
        canvas
    }

    /// The device pixel ratio of the window, fractional.
    pub fn dpr(&self) -> f64 {
        surface_scale(self)
    }

    /// Re-reads the widget size and surface scale into the view.
    pub fn sync_viewport(&self) {
        let dpr = self.dpr();
        let (w, h) = (f64::from(self.width()) * dpr, f64::from(self.height()) * dpr);
        self.with_view(|view| view.set_viewport(w.round(), h.round()));
    }

    /// Runs `f` on the view, then redraws and schedules a pre-scale.
    pub fn with_view<R>(&self, f: impl FnOnce(&mut View) -> R) -> R {
        let result = {
            let mut view = self.imp().view.borrow_mut();
            f(view.as_mut().expect("view exists"))
        };
        self.queue_draw();
        self.schedule_scaling();
        result
    }

    /// Draws the canvas into `snapshot` directly, bypassing GTK's cached render node (which
    /// stays stale while the compositor sends no frame callbacks). Used by the capture hook.
    pub fn render_into(&self, snapshot: &gtk::Snapshot) {
        self.imp().snapshot(snapshot);
    }

    pub fn set_animated(&self, animated: bool) {
        self.imp().animated.set(animated);
        self.queue_draw();
    }

    pub fn set_smooth_animated(&self, smooth: bool) {
        self.imp().smooth_animated.set(smooth);
    }

    /// Replaces the image with another frame of the same animation, keeping zoom and
    /// position.
    pub fn set_frame(&self, image: Arc<DecodedImage>) {
        let imp = self.imp();
        *imp.texture.borrow_mut() = Some(texture_from(&image));
        *imp.scaled.borrow_mut() = None;
        *imp.source.borrow_mut() = Some(image);
        self.queue_draw();
    }

    /// `toggleScalingFilter`: switch between `configured` and nearest. Returns the new level.
    pub fn toggle_scaling_filter(&self, configured: i32) -> i32 {
        let imp = self.imp();
        let next = if imp.scaling_filter.get() == configured && configured != 0 { 0 } else { configured };
        imp.scaling_filter.set(next);
        *imp.scaled.borrow_mut() = None;
        imp.pending.set(None);
        imp.generation.set(imp.generation.get() + 1);
        self.queue_draw();
        self.request_scaling();
        next
    }

    /// `toggleTransparencyGrid`: until restart, as upstream.
    pub fn toggle_transparency_grid(&self) {
        let grid = &self.imp().draw_grid;
        grid.set(!grid.get());
        self.queue_draw();
    }

    /// Reads the view without redrawing.
    pub fn read_view<R>(&self, f: impl FnOnce(&View) -> R) -> Option<R> {
        self.imp().view.borrow().as_ref().map(f)
    }

    /// Pointer position in physical viewport pixels, `None` outside. No redraw.
    pub fn set_cursor_position(&self, position: Option<(f64, f64)>) {
        if let Some(view) = self.imp().view.borrow_mut().as_mut() {
            view.cursor = position;
        }
    }

    pub fn view_scale(&self) -> f32 {
        self.imp().view.borrow().as_ref().map_or(1.0, View::scale)
    }

    pub fn fit(&self) -> Fit {
        self.imp().view.borrow().as_ref().map_or(Fit::Window, View::fit)
    }

    pub fn show_image(&self, image: Arc<DecodedImage>) {
        let imp = self.imp();
        self.stop_animation();
        *imp.texture.borrow_mut() = Some(texture_from(&image));
        imp.has_alpha.set(image.rgba().chunks_exact(4).any(|p| p[3] != 255));
        *imp.scaled.borrow_mut() = None;
        imp.pending.set(None);
        imp.generation.set(imp.generation.get() + 1);
        let (w, h) = (image.width(), image.height());
        *imp.source.borrow_mut() = Some(image);
        self.sync_viewport();
        self.with_view(|view| view.show_image(w, h));
        // The first pre-scale for a new image runs without the debounce delay.
        self.request_scaling();
    }

    /// Clears the displayed image (e.g. when switching to audio/video playback or an empty folder).
    pub fn clear(&self) {
        let imp = self.imp();
        self.stop_animation();
        *imp.texture.borrow_mut() = None;
        *imp.scaled.borrow_mut() = None;
        *imp.source.borrow_mut() = None;
        imp.pending.set(None);
        imp.generation.set(imp.generation.get() + 1);
        if let Some(view) = imp.view.borrow_mut().as_mut() {
            view.close_image();
        }
        self.queue_draw();
    }

    /// Debounced `requestScaling` (`scaleTimer`, 80 ms).
    fn schedule_scaling(&self) {
        let imp = self.imp();
        if let Some(id) = imp.scale_timer.take() {
            id.remove();
        }
        let canvas = self.downgrade();
        let id = glib::timeout_add_local_once(SCALE_DELAY, move || {
            if let Some(canvas) = canvas.upgrade() {
                canvas.imp().scale_timer.take();
                canvas.request_scaling();
            }
        });
        *imp.scale_timer.borrow_mut() = Some(id);
    }

    /// Pre-scales the source with the user's filter when the view shrinks it. Results for an
    /// outdated size or image are dropped, like upstream's single-slot scaler.
    fn request_scaling(&self) {
        let imp = self.imp();
        // Before the first allocation the view fits a 1x1 viewport; nothing useful to scale.
        if self.width() <= 1 || self.height() <= 1 {
            return;
        }
        let Some(source) = imp.source.borrow().clone() else {
            return;
        };
        let (scale, (w, h)) = {
            let view = imp.view.borrow();
            let view = view.as_ref().expect("view exists");
            (view.scale(), view.scaled_size())
        };
        if scale >= 1.0 || w < 1.0 || h < 1.0 || imp.animated.get() {
            return;
        }
        if imp
            .scaled
            .borrow()
            .as_ref()
            .is_some_and(|s| f64::from(s.width) == w && f64::from(s.height) == h)
        {
            return;
        }
        let (w, h) = (w as u32, h as u32);
        if imp.pending.get() == Some((w, h)) {
            return;
        }
        imp.pending.set(Some((w, h)));
        let generation = imp.generation.get() + 1;
        imp.generation.set(generation);
        let level = imp.scaling_filter.get();
        let canvas = self.downgrade();
        glib::spawn_future_local(async move {
            let job = gio::spawn_blocking(move || {
                let started = std::time::Instant::now();
                let scaled = scale_level(&source, w, h, level);
                (scaled, started.elapsed())
            });
            let Ok((scaled, took)) = job.await else {
                return;
            };
            eprintln!("prescaled to {w}x{h} with filter {level} in {} ms", took.as_millis());
            let Some(canvas) = canvas.upgrade() else {
                return;
            };
            let imp = canvas.imp();
            if imp.generation.get() != generation {
                return;
            }
            imp.pending.set(None);
            *imp.scaled.borrow_mut() = Some(Scaled {
                texture: texture_from(&scaled),
                width: scaled.width() as i32,
                height: scaled.height() as i32,
            });
            canvas.queue_draw();
        });
    }

    /// `scrollSmooth`: animate a viewport move of (dx, dy) physical pixels over 150 ms with
    /// an out-sine curve. A new request while running extends the remaining distance.
    pub fn scroll_animated(&self, dx: f64, dy: f64) {
        let imp = self.imp();
        let now = self.frame_clock().map_or(0, |clock| clock.frame_time());
        let mut animation = imp.animation.borrow_mut();
        let (rest_x, rest_y) = animation
            .as_ref()
            .map_or((0.0, 0.0), |a| (a.total.0 - a.applied.0, a.total.1 - a.applied.1));
        *animation = Some(ScrollAnimation {
            start_us: now,
            total: (dx + rest_x, dy + rest_y),
            applied: (0.0, 0.0),
        });
        drop(animation);
        if imp.tick.borrow().is_none() {
            let id = self.add_tick_callback(|canvas, clock| {
                let finished = canvas.animation_step(clock.frame_time());
                if finished {
                    canvas.imp().tick.take();
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
            *imp.tick.borrow_mut() = Some(id);
        }
    }

    fn animation_step(&self, now_us: i64) -> bool {
        let imp = self.imp();
        let step = {
            let mut animation = imp.animation.borrow_mut();
            let Some(a) = animation.as_mut() else {
                return true;
            };
            let t = ((now_us - a.start_us) as f64 / 1000.0 / SCROLL_ANIMATION_MS).clamp(0.0, 1.0);
            let eased = (t * std::f64::consts::FRAC_PI_2).sin();
            let target = (a.total.0 * eased, a.total.1 * eased);
            let delta = (target.0 - a.applied.0, target.1 - a.applied.1);
            a.applied = target;
            let done = t >= 1.0;
            if done {
                *animation = None;
            }
            (delta, done)
        };
        let ((dx, dy), done) = step;
        self.with_view(|view| view.scroll_by(dx, dy));
        done
    }

    pub fn stop_animation(&self) {
        let imp = self.imp();
        imp.animation.take();
        if let Some(id) = imp.tick.take() {
            id.remove();
        }
    }
}

/// `drawBackground` checkerboard under transparent images: 8 logical px squares.
fn append_checkerboard(snapshot: &gtk::Snapshot, width: f32, height: f32, scale: f32) {
    let cell = (8.0 * scale).round().max(1.0);
    let bounds = graphene::Rect::new(0.0, 0.0, width, height);
    snapshot.push_repeat(&bounds, Some(&graphene::Rect::new(0.0, 0.0, cell * 2.0, cell * 2.0)));
    let light = gdk::RGBA::new(0.8, 0.8, 0.8, 1.0);
    let dark = gdk::RGBA::new(0.6, 0.6, 0.6, 1.0);
    snapshot.append_color(&light, &graphene::Rect::new(0.0, 0.0, cell * 2.0, cell * 2.0));
    snapshot.append_color(&dark, &graphene::Rect::new(cell, 0.0, cell, cell));
    snapshot.append_color(&dark, &graphene::Rect::new(0.0, cell, cell, cell));
    snapshot.pop();
}

pub fn texture_from(image: &DecodedImage) -> gdk::Texture {
    let bytes = glib::Bytes::from(image.rgba());
    gdk::MemoryTexture::new(
        image.width() as i32,
        image.height() as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        image.width() as usize * 4,
    )
    .upcast()
}
