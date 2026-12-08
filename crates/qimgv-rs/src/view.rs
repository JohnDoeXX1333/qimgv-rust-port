//! Zoom and position model of the image viewer.
//!
//! Ported from `upstream/qimgv/gui/viewers/imageviewerv2.cpp` (fit modes 743-931, zoom
//! 1063-1160, centering and snapping 1222-1267). Everything is in physical pixels of the
//! viewport: `scale` 1.0 is one image pixel per physical pixel, as upstream's
//! `viewport * dpr / pixmap` fit scales are. `pos` is the image's top-left corner relative
//! to the viewport's top-left.

use qimgv_config::Settings;

const MAX_SCALE: f32 = 500.0;

/// `ImageFitMode` plus upstream's internal `FIT_FREE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Window,
    Width,
    Original,
    WindowStretch,
    Free,
}

impl Fit {
    /// `defaultFitMode`: 0 window, 1 width, 2 original, 3 window stretch.
    pub fn from_setting(value: i32) -> Self {
        match value {
            1 => Self::Width,
            2 => Self::Original,
            3 => Self::WindowStretch,
            _ => Self::Window,
        }
    }
}

/// `focusPointIn1to1Mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Top,
    Center,
    Cursor,
}

/// The settings `ImageViewerV2::readSettings` copies.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewSettings {
    pub expand_image: bool,
    pub expand_limit: f32,
    pub keep_fit_mode: bool,
    pub default_fit: Fit,
    pub zoom_step: f32,
    pub focus_1to1: Focus,
    pub unlock_min_zoom: bool,
    /// Sorted, when `useFixedZoomLevels` is on.
    pub zoom_levels: Option<Vec<f32>>,
}

impl ViewSettings {
    pub fn from_settings(s: &Settings) -> Self {
        let expand_limit = s.expand_limit as f32;
        let zoom_levels = s.use_fixed_zoom_levels.then(|| {
            // QString::toFloat yields 0 for unparsable items; upstream keeps them.
            let mut levels: Vec<f32> = s
                .fixed_zoom_levels
                .split(',')
                .map(|item| item.trim().parse().unwrap_or(0.0))
                .collect();
            levels.sort_by(f32::total_cmp);
            levels
        });
        Self {
            expand_image: s.expand_image,
            expand_limit: if expand_limit < 1.0 { MAX_SCALE } else { expand_limit },
            keep_fit_mode: s.keep_fit_mode,
            default_fit: Fit::from_setting(s.default_fit_mode),
            zoom_step: s.zoom_step,
            focus_1to1: match s.focus_point_in_1to1_mode {
                0 => Focus::Top,
                2 => Focus::Cursor,
                _ => Focus::Center,
            },
            unlock_min_zoom: s.unlock_min_zoom,
            zoom_levels: zoom_levels.filter(|levels| !levels.is_empty()),
        }
    }
}

/// `ViewLockMode`: keep the zoom (and with `All` the viewport position) across images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    None,
    Zoom,
    All,
}

#[derive(Debug, Clone)]
pub struct View {
    pub settings: ViewSettings,
    image: Option<(f64, f64)>,
    viewport: (f64, f64),
    scale: f32,
    pos: (f64, f64),
    fit: Fit,
    fit_window_scale: f32,
    fit_stretch_scale: f32,
    min_scale: f32,
    /// Image point (unscaled image pixels) and the viewport point it must stay under.
    anchor: ((f64, f64), (f64, f64)),
    /// Where the pointer is, physical viewport pixels; `None` when outside.
    pub cursor: Option<(f64, f64)>,
    lock: Lock,
    locked_scale: f32,
    /// Viewport center on the image, 0..1 per axis (`savedViewportPos`).
    saved_pos: (f64, f64),
}

impl View {
    pub fn new(settings: ViewSettings) -> Self {
        let fit = settings.default_fit;
        Self {
            settings,
            image: None,
            viewport: (1.0, 1.0),
            scale: 1.0,
            pos: (0.0, 0.0),
            fit,
            fit_window_scale: 0.125,
            fit_stretch_scale: 0.125,
            min_scale: 1.0,
            anchor: ((0.0, 0.0), (0.0, 0.0)),
            cursor: None,
            lock: Lock::None,
            locked_scale: 1.0,
            saved_pos: (0.5, 0.5),
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn fit(&self) -> Fit {
        self.fit
    }

    /// Image top-left in physical viewport pixels.
    pub fn pos(&self) -> (f64, f64) {
        self.pos
    }

    /// Scaled image size in physical pixels, rounded as drawn.
    pub fn scaled_size(&self) -> (f64, f64) {
        let Some((w, h)) = self.image else {
            return (0.0, 0.0);
        };
        let s = f64::from(self.scale);
        ((w * s).round(), (h * s).round())
    }

    /// `showImage`: new image, keep or reset the fit mode, apply it.
    pub fn show_image(&mut self, width: u32, height: u32) {
        self.image = Some((f64::from(width.max(1)), f64::from(height.max(1))));
        self.scale = 1.0;
        self.pos = (0.0, 0.0);
        self.update_min_scale();
        if !self.settings.keep_fit_mode || self.fit == Fit::Free {
            self.fit = self.settings.default_fit;
        }
        if self.lock == Lock::None {
            self.apply_fit_mode();
        } else {
            self.fit = Fit::Free;
            self.fit_free(self.locked_scale);
            if self.lock == Lock::All {
                self.apply_saved_pos();
            }
        }
    }

    pub fn lock(&self) -> Lock {
        self.lock
    }

    /// `toggleLockZoom` / `toggleLockView`.
    pub fn toggle_lock(&mut self, mode: Lock) {
        if self.image.is_none() {
            return;
        }
        if self.lock == mode {
            self.lock = Lock::None;
        } else {
            self.lock = mode;
            self.locked_scale = self.scale;
            self.fit = Fit::Free;
            self.save_pos();
        }
    }

    /// `saveViewportPos`, used with `Lock::All`.
    pub fn save_pos(&mut self) {
        let (sw, sh) = self.scaled_size();
        if sw <= 0.0 || sh <= 0.0 {
            return;
        }
        let (cx, cy) = (self.viewport.0 / 2.0, self.viewport.1 / 2.0);
        self.saved_pos = (
            ((cx - self.pos.0) / sw).clamp(0.0, 1.0),
            ((cy - self.pos.1) / sh).clamp(0.0, 1.0),
        );
    }

    fn apply_saved_pos(&mut self) {
        let (sw, sh) = self.scaled_size();
        let (cx, cy) = (self.viewport.0 / 2.0, self.viewport.1 / 2.0);
        self.pos = ((cx - sw * self.saved_pos.0).round(), (cy - sh * self.saved_pos.1).round());
        self.center_if_necessary();
        self.snap_to_edges();
    }

    pub fn close_image(&mut self) {
        self.image = None;
        if self.lock == Lock::None {
            self.scale = 1.0;
        }
    }

    /// `resizeEvent`. Sizes are physical pixels.
    pub fn set_viewport(&mut self, width: f64, height: f64) {
        if (width, height) == self.viewport {
            return;
        }
        self.viewport = (width.max(1.0), height.max(1.0));
        if self.image.is_none() {
            return;
        }
        self.update_min_scale();
        if matches!(self.fit, Fit::Free | Fit::Original) {
            self.center_if_necessary();
            self.snap_to_edges();
        } else {
            self.apply_fit_mode();
        }
    }

    pub fn set_fit_mode(&mut self, fit: Fit) {
        self.fit = fit;
        self.apply_fit_mode();
    }

    /// `MW::switchFitMode`.
    pub fn toggle_fit_mode(&mut self) {
        let next = if self.fit == Fit::Window { Fit::Original } else { Fit::Window };
        self.set_fit_mode(next);
    }

    fn image_fits(&self) -> bool {
        self.image
            .map_or(true, |(w, h)| w <= self.viewport.0 && h <= self.viewport.1)
    }

    pub fn scaled_image_fits(&self) -> bool {
        let (w, h) = self.scaled_size();
        w <= self.viewport.0 && h <= self.viewport.1
    }

    fn update_min_scale(&mut self) {
        let Some((w, h)) = self.image else {
            return;
        };
        let (vw, vh) = self.viewport;
        let limit = self.settings.expand_limit;
        let expand = self.settings.expand_image;
        self.fit_window_scale = ((vw / w) as f32).min((vh / h) as f32);
        if expand && self.fit_window_scale > limit {
            self.fit_window_scale = limit;
        }
        self.fit_stretch_scale = (vh / h) as f32;
        if expand && self.fit_stretch_scale > limit {
            self.fit_stretch_scale = limit;
        }
        self.min_scale = if self.settings.unlock_min_zoom {
            (10.0 / w).max(10.0 / h) as f32
        } else if self.image_fits() {
            1.0
        } else {
            self.fit_window_scale
        };
    }

    fn apply_fit_mode(&mut self) {
        match self.fit {
            Fit::Original => self.fit_free(1.0),
            Fit::Width => self.fit_width(),
            Fit::Window => self.fit_window(),
            Fit::WindowStretch => self.fit_window_stretch(),
            Fit::Free => {}
        }
    }

    fn fit_window(&mut self) {
        if self.image.is_none() {
            return;
        }
        if self.image_fits() && !self.settings.expand_image {
            self.fit_free(1.0);
        } else {
            self.do_zoom(self.fit_window_scale);
            self.center_on_image();
        }
    }

    fn fit_window_stretch(&mut self) {
        if self.image.is_none() {
            return;
        }
        self.do_zoom(self.fit_stretch_scale);
        self.center_on_image();
    }

    fn fit_width(&mut self) {
        let Some((w, _)) = self.image else {
            return;
        };
        let mut scale = (self.viewport.0 / w) as f32;
        if !self.settings.expand_image && scale > 1.0 {
            scale = 1.0;
        }
        if scale > self.settings.expand_limit {
            scale = self.settings.expand_limit;
        }
        self.do_zoom(scale);
        self.center_if_necessary();
        if self.scaled_size().1 > self.viewport.1 {
            self.pos.1 = 0.0;
        }
        self.snap_to_edges();
    }

    fn fit_free(&mut self, scale: f32) {
        if self.image.is_none() {
            return;
        }
        match self.settings.focus_1to1 {
            Focus::Top => {
                self.do_zoom(scale);
                self.center_if_necessary();
                let (sw, sh) = self.scaled_size();
                if sh > self.viewport.1 {
                    self.pos = (((self.viewport.0 - sw) / 2.0).trunc(), 0.0);
                }
            }
            focus => {
                let point = match (focus, self.cursor) {
                    (Focus::Cursor, Some(cursor)) => cursor,
                    _ => self.viewport_center(),
                };
                self.set_zoom_anchor(point);
                self.zoom_anchored(scale);
                self.center_if_necessary();
            }
        }
        self.snap_to_edges();
    }

    fn viewport_center(&self) -> (f64, f64) {
        ((self.viewport.0 / 2.0).trunc(), (self.viewport.1 / 2.0).trunc())
    }

    /// `setZoomAnchor`: remember which image point sits under `point`.
    pub fn set_zoom_anchor(&mut self, point: (f64, f64)) {
        let s = f64::from(self.scale);
        self.anchor = (((point.0 - self.pos.0) / s, (point.1 - self.pos.1) / s), point);
    }

    fn zoom_anchored(&mut self, scale: f32) {
        if self.scale == scale {
            return;
        }
        self.do_zoom(scale);
        let s = f64::from(self.scale);
        let ((ix, iy), (vx, vy)) = self.anchor;
        self.pos = ((vx - ix * s).round(), (vy - iy * s).round());
    }

    fn do_zoom(&mut self, scale: f32) {
        if self.image.is_none() {
            return;
        }
        self.scale = scale.clamp(self.min_scale, MAX_SCALE);
    }

    fn center_on_image(&mut self) {
        let (sw, sh) = self.scaled_size();
        self.pos = (
            ((self.viewport.0 - sw) / 2.0).trunc(),
            ((self.viewport.1 - sh) / 2.0).trunc(),
        );
    }

    fn center_if_necessary(&mut self) {
        let (sw, sh) = self.scaled_size();
        if sw <= self.viewport.0 {
            self.pos.0 = ((self.viewport.0 - sw) / 2.0).trunc();
        }
        if sh <= self.viewport.1 {
            self.pos.1 = ((self.viewport.1 - sh) / 2.0).trunc();
        }
    }

    fn snap_to_edges(&mut self) {
        let (sw, sh) = self.scaled_size();
        let (vw, vh) = self.viewport;
        if sw > vw {
            if self.pos.0 > 0.0 {
                self.pos.0 = 0.0;
            } else if self.pos.0 + sw < vw {
                self.pos.0 = vw - sw;
            }
        }
        if sh > vh {
            if self.pos.1 > 0.0 {
                self.pos.1 = 0.0;
            } else if self.pos.1 + sh < vh {
                self.pos.1 = vh - sh;
            }
        }
    }

    /// `doZoomIn` / `doZoomOut`. `at_cursor` anchors on the pointer when it is inside.
    pub fn zoom_step(&mut self, zoom_in: bool, at_cursor: bool) {
        if self.image.is_none() {
            return;
        }
        let point = match (at_cursor, self.cursor) {
            (true, Some(cursor)) => cursor,
            _ => self.viewport_center(),
        };
        self.set_zoom_anchor(point);
        let current = self.scale;
        let step = self.settings.zoom_step;
        let mut next = if zoom_in { current * (1.0 + step) } else { current * (1.0 - step) };
        if let Some(levels) = &self.settings.zoom_levels {
            let (first, last) = (levels[0], levels[levels.len() - 1]);
            next = if zoom_in {
                if current < first {
                    (current * (1.0 + step)).min(first)
                } else if current >= last {
                    current * (1.0 + step)
                } else {
                    levels.iter().copied().find(|level| current < *level).unwrap_or(next)
                }
            } else if current > last {
                last.max(current * (1.0 - step))
            } else if current <= first {
                current * (1.0 - step)
            } else {
                levels.iter().rev().copied().find(|level| current > *level).unwrap_or(next)
            };
        }
        self.zoom_anchored(next);
        self.after_free_zoom();
    }

    /// Right-button drag zoom (`mouseMoveZoom`): `moved_up` is in logical pixels.
    pub fn drag_zoom(&mut self, moved_up: f64, dpr: f64) {
        let next = self.scale * (1.0 + 0.003 * (moved_up * dpr) as f32);
        self.fit = Fit::Free;
        self.zoom_anchored(next);
        self.after_free_zoom();
    }

    fn after_free_zoom(&mut self) {
        self.center_if_necessary();
        self.snap_to_edges();
        self.fit = if self.scale == self.fit_window_scale {
            Fit::Window
        } else if self.scale == self.fit_stretch_scale {
            Fit::WindowStretch
        } else {
            Fit::Free
        };
    }

    /// `scrollPrecise`: move the viewport by (dx, dy) physical pixels.
    pub fn scroll_by(&mut self, dx: f64, dy: f64) {
        self.pos = (self.pos.0 - dx, self.pos.1 - dy);
        self.center_if_necessary();
        self.snap_to_edges();
        if self.lock == Lock::All {
            self.save_pos();
        }
    }

    /// Physical viewport point to image pixel coordinates (unclamped).
    pub fn to_image(&self, point: (f64, f64)) -> (f64, f64) {
        let s = f64::from(self.scale);
        ((point.0 - self.pos.0) / s, (point.1 - self.pos.1) / s)
    }

    /// Image pixel coordinates to a physical viewport point.
    pub fn image_to_viewport(&self, point: (f64, f64)) -> (f64, f64) {
        let s = f64::from(self.scale);
        (self.pos.0 + point.0 * s, self.pos.1 + point.1 * s)
    }

    /// The image rectangle spanned by two viewport points, clamped to the image and
    /// rounded to whole pixels: `(x, y, width, height)`.
    pub fn image_rect(&self, a: (f64, f64), b: (f64, f64)) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = self.image?;
        let (ax, ay) = self.to_image(a);
        let (bx, by) = self.to_image(b);
        let x0 = ax.min(bx).round().clamp(0.0, w);
        let y0 = ay.min(by).round().clamp(0.0, h);
        let x1 = ax.max(bx).round().clamp(0.0, w);
        let y1 = ay.max(by).round().clamp(0.0, h);
        (x1 > x0 && y1 > y0).then_some((x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.image.map(|(w, h)| (w as u32, h as u32))
    }

    /// Whether a wheel step in direction `down` can scroll the image (`wheelEvent` mode 2).
    pub fn can_scroll_vertically(&self, down: bool) -> bool {
        let (_, sh) = self.scaled_size();
        if down {
            self.pos.1 + sh > self.viewport.1 + 2.0
        } else {
            self.pos.1 < -2.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values are worked out by hand from the upstream formulas cited above.

    fn settings() -> ViewSettings {
        ViewSettings {
            expand_image: false,
            expand_limit: 2.0,
            keep_fit_mode: false,
            default_fit: Fit::Window,
            zoom_step: 0.2,
            focus_1to1: Focus::Center,
            unlock_min_zoom: true,
            zoom_levels: None,
        }
    }

    fn view(settings: ViewSettings, vw: f64, vh: f64, iw: u32, ih: u32) -> View {
        let mut v = View::new(settings);
        v.set_viewport(vw, vh);
        v.show_image(iw, ih);
        v
    }

    #[test]
    fn fit_window_shrinks_and_centers() {
        let v = view(settings(), 1000.0, 800.0, 4000, 2000);
        assert_eq!(v.scale(), 0.25);
        assert_eq!(v.scaled_size(), (1000.0, 500.0));
        assert_eq!(v.pos(), (0.0, 150.0));
    }

    #[test]
    fn small_image_without_expand_is_one_to_one_centered() {
        let v = view(settings(), 1000.0, 800.0, 100, 100);
        assert_eq!(v.scale(), 1.0);
        assert_eq!(v.pos(), (450.0, 350.0));
    }

    #[test]
    fn expand_image_upscales_to_the_limit() {
        let s = ViewSettings { expand_image: true, ..settings() };
        let v = view(s, 1000.0, 800.0, 100, 100);
        assert_eq!(v.scale(), 2.0);
        assert_eq!(v.pos(), (400.0, 300.0));
    }

    #[test]
    fn fit_width_aligns_tall_images_to_the_top() {
        let s = ViewSettings { default_fit: Fit::Width, ..settings() };
        let v = view(s, 1000.0, 800.0, 2000, 4000);
        assert_eq!(v.scale(), 0.5);
        assert_eq!(v.pos(), (0.0, 0.0));
    }

    #[test]
    fn stretch_uses_height_only() {
        let s = ViewSettings { default_fit: Fit::WindowStretch, ..settings() };
        let v = view(s, 1000.0, 800.0, 4000, 400);
        assert_eq!(v.scale(), 2.0);
    }

    #[test]
    fn zoom_steps_multiply_and_switch_to_free() {
        let mut v = view(settings(), 1000.0, 800.0, 4000, 2000);
        v.zoom_step(true, false);
        assert!((v.scale() - 0.3).abs() < 1e-6);
        assert_eq!(v.fit(), Fit::Free);
        v.zoom_step(false, false);
        assert!((v.scale() - 0.24).abs() < 1e-6);
    }

    #[test]
    fn fixed_zoom_levels_step_through_the_list() {
        let s = ViewSettings { zoom_levels: Some(vec![0.25, 0.5, 1.0, 2.0]), ..settings() };
        let mut v = view(s, 1000.0, 800.0, 4000, 2000);
        assert_eq!(v.scale(), 0.25);
        v.zoom_step(true, false);
        assert_eq!(v.scale(), 0.5);
        v.zoom_step(true, false);
        assert_eq!(v.scale(), 1.0);
        v.zoom_step(false, false);
        assert_eq!(v.scale(), 0.5);
    }

    #[test]
    fn anchored_zoom_keeps_the_cursor_point_fixed() {
        let mut v = view(settings(), 1000.0, 800.0, 4000, 2000);
        v.cursor = Some((100.0, 400.0));
        // Image point under the cursor before: ((100-0)/0.25, (400-150)/0.25) = (400, 1000).
        v.zoom_step(true, true);
        let (x, y) = v.pos();
        let s = f64::from(v.scale());
        assert!((x + 400.0 * s - 100.0).abs() <= 0.5);
        assert!((y + 1000.0 * s - 400.0).abs() <= 0.5);
    }

    #[test]
    fn scrolling_snaps_to_edges() {
        let s = ViewSettings { default_fit: Fit::Original, ..settings() };
        let mut v = view(s, 1000.0, 800.0, 3000, 3000);
        // showImage resets with the image's top-left at the viewport center, the 1:1 zoom
        // is a no-op, and snapToEdges pulls the top-left corner to (0, 0).
        assert_eq!(v.pos(), (0.0, 0.0));
        v.scroll_by(0.0, -5000.0);
        assert_eq!(v.pos().1, 0.0);
        v.scroll_by(0.0, 9000.0);
        assert_eq!(v.pos().1, 800.0 - 3000.0);
    }

    #[test]
    fn toggle_fit_mode_switches_window_and_original() {
        let mut v = view(settings(), 1000.0, 800.0, 4000, 2000);
        v.toggle_fit_mode();
        assert_eq!((v.fit(), v.scale()), (Fit::Original, 1.0));
        v.toggle_fit_mode();
        assert_eq!((v.fit(), v.scale()), (Fit::Window, 0.25));
    }

    #[test]
    fn image_rect_maps_and_clamps() {
        // 4000x2000 at 0.25 in 1000x800: pos (0, 150).
        let v = view(settings(), 1000.0, 800.0, 4000, 2000);
        assert_eq!(v.image_rect((100.0, 200.0), (300.0, 250.0)), Some((400, 200, 800, 200)));
        // Dragging past the image edges clamps to the image.
        assert_eq!(v.image_rect((-50.0, 100.0), (2000.0, 900.0)), Some((0, 0, 4000, 2000)));
        assert_eq!(v.image_rect((10.0, 10.0), (10.0, 10.0)), None);
    }

    #[test]
    fn locked_zoom_survives_image_changes() {
        let mut v = view(settings(), 1000.0, 800.0, 4000, 2000);
        v.zoom_step(true, false);
        let locked = v.scale();
        v.toggle_lock(Lock::Zoom);
        v.show_image(3000, 3000);
        assert_eq!((v.scale(), v.fit()), (locked, Fit::Free));
        v.toggle_lock(Lock::Zoom);
        v.show_image(4000, 2000);
        assert_eq!(v.scale(), 0.25);
    }

    #[test]
    fn min_scale_with_unlocked_zoom_is_ten_pixels() {
        let mut v = view(settings(), 1000.0, 800.0, 1000, 500);
        for _ in 0..200 {
            v.zoom_step(false, false);
        }
        assert!((v.scale() - 0.02).abs() < 1e-6, "{}", v.scale());
    }
}
