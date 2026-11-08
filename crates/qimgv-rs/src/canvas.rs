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
            let Some(native) = widget.native() else {
                return;
            };
            let scale = native
                .surface()
                .map(|surface| surface.scale())
                .filter(|scale| scale.is_finite() && *scale > 0.0)
                .unwrap_or(1.0);
            // Physical position of this widget's origin on the surface. At a fractional
            // scale it is usually not a whole pixel, so the image origin is snapped to the
            // surface pixel grid rather than to the widget's own coordinates.
            let (surface_x, surface_y) = native.surface_transform();
            let origin = widget
                .compute_point(&native, &graphene::Point::zero())
                .unwrap_or_else(graphene::Point::zero);
            let origin_x = (f64::from(origin.x()) + surface_x) * scale;
            let origin_y = (f64::from(origin.y()) + surface_y) * scale;
            let rect = PhysicalRect::compute(
                f64::from(widget.width()) * scale,
                f64::from(widget.height()) * scale,
                texture.width() as u32,
                texture.height() as u32,
                *self.fit.borrow(),
            );
            let snapped_x = (origin_x + f64::from(rect.x)).round();
            let snapped_y = (origin_y + f64::from(rect.y)).round();
            let nearest = rect.width == texture.width() && rect.height == texture.height();

            // Draw in physical units: after scale(1/scale) one snapshot unit is one physical
            // pixel, so a texture node of the image's own size maps 1:1 onto the grid.
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                ((snapped_x - origin_x) / scale) as f32,
                ((snapped_y - origin_y) / scale) as f32,
            ));
            snapshot.scale((1.0 / scale) as f32, (1.0 / scale) as f32);
            snapshot.append_scaled_texture(
                &texture,
                if nearest {
                    gsk::ScalingFilter::Nearest
                } else {
                    gsk::ScalingFilter::Linear
                },
                &graphene::Rect::new(0.0, 0.0, rect.width as f32, rect.height as f32),
            );
            snapshot.restore();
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
