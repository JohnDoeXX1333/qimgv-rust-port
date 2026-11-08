//! Image canvas rendered through the GSK snapshot pipeline.
//!
//! The image path does not use `GtkGLArea`: a GLArea's framebuffer is sized with the integer
//! surface scale factor (2 here) and is then resampled to the compositor's fractional 1.6
//! scale, which loses exact pixel mapping. A `GdkTexture` appended to a snapshot is drawn by
//! GSK at the fractional scale with pixel-grid snapping, so a texture node sized in physical
//! pixels maps 1:1 after dividing by the surface scale.

use std::cell::RefCell;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::graphene;
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::viewer::{FitMode, PhysicalRect};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ImageCanvas {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub fit: RefCell<FitMode>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ImageCanvas {
        const NAME: &'static str = "QimgvImageCanvas";
        type Type = super::ImageCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ImageCanvas {}

    impl WidgetImpl for ImageCanvas {
        fn measure(
            &self,
            _orientation: gtk::Orientation,
            _for_size: i32,
        ) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let Some(texture) = self.texture.borrow().clone() else {
                return;
            };
            let scale = widget
                .native()
                .and_then(|native| native.surface())
                .map(|surface| surface.scale())
                .filter(|scale| scale.is_finite() && *scale > 0.0)
                .unwrap_or(1.0);
            let physical_width = f64::from(widget.width()) * scale;
            let physical_height = f64::from(widget.height()) * scale;
            let rect = PhysicalRect::compute(
                physical_width,
                physical_height,
                texture.width() as u32,
                texture.height() as u32,
                *self.fit.borrow(),
            );
            let nearest = rect.width == texture.width() && rect.height == texture.height();
            let bounds = graphene::Rect::new(
                (f64::from(rect.x) / scale) as f32,
                (f64::from(rect.y) / scale) as f32,
                (f64::from(rect.width) / scale) as f32,
                (f64::from(rect.height) / scale) as f32,
            );
            snapshot.append_scaled_texture(
                &texture,
                if nearest {
                    gsk::ScalingFilter::Nearest
                } else {
                    gsk::ScalingFilter::Linear
                },
                &bounds,
            );
        }
    }
}

glib::wrapper! {
    /// A widget that draws one image at physical-pixel geometry.
    pub struct ImageCanvas(ObjectSubclass<imp::ImageCanvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ImageCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageCanvas {
    pub fn new() -> Self {
        let canvas: Self = glib::Object::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_focusable(true);
        canvas
    }

    pub fn set_texture(&self, texture: Option<gdk::Texture>) {
        *self.imp().texture.borrow_mut() = texture;
        self.queue_draw();
    }

    pub fn set_fit_mode(&self, fit: FitMode) {
        *self.imp().fit.borrow_mut() = fit;
        self.queue_draw();
    }

    pub fn fit_mode(&self) -> FitMode {
        *self.imp().fit.borrow()
    }
}
