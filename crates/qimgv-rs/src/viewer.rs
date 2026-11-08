//! Viewer state and physical-pixel destination geometry.
//!
//! Geometry is computed in physical pixels from the surface's fractional scale
//! (`GdkSurface::scale`, 1.6 on the target display), not from the integer
//! `GtkWidget::scale_factor`, so a 1:1 rectangle lands on whole physical pixels.

use std::path::Path;

use qimgv_core::{DecodedImage, ImageDecoder};
use qimgv_decode::{DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB, StaticDecoder};
use qimgv_dirmodel::DirectoryModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FitMode {
    /// The whole image visible, never upscaled, matching upstream's `fitWindow` with
    /// `expandImage=false`.
    #[default]
    Fit,
    /// One image pixel per physical framebuffer pixel.
    Normal,
}

impl FitMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Normal => "normal",
        }
    }
}

/// Destination rectangle in physical pixels, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PhysicalRect {
    pub fn compute(
        canvas_width: f64,
        canvas_height: f64,
        image_width: u32,
        image_height: u32,
        fit: FitMode,
    ) -> Self {
        let image_width = f64::from(image_width.max(1));
        let image_height = f64::from(image_height.max(1));
        let (width, height) = match fit {
            FitMode::Normal => (image_width, image_height),
            FitMode::Fit => {
                let scale = (canvas_width / image_width)
                    .min(canvas_height / image_height)
                    .min(1.0);
                (
                    (image_width * scale).round().max(1.0),
                    (image_height * scale).round().max(1.0),
                )
            }
        };
        Self {
            x: ((canvas_width - width) / 2.0).round() as i32,
            y: ((canvas_height - height) / 2.0).round() as i32,
            width: width as i32,
            height: height as i32,
        }
    }
}

/// Everything the window needs for the M1 viewer: the directory position and the decoder.
/// Config values land here in M2.
pub struct ViewerState {
    pub model: Option<DirectoryModel>,
    decoder: StaticDecoder,
    limit_bytes: u64,
}

impl ViewerState {
    /// `limit_mib` is upstream's `memoryAllocationLimit`, already clamped by the config.
    pub fn new(limit_mib: u64) -> Self {
        Self {
            model: None,
            decoder: StaticDecoder::new(),
            limit_bytes: limit_mib * 1024 * 1024,
        }
    }

    /// Opens a file or a directory. A directory selects its first entry.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let model = if path.is_dir() {
            DirectoryModel::open(path)
        } else {
            DirectoryModel::open_at(path)
        }
        .map_err(|error| error.to_string())?;
        self.model = Some(model);
        Ok(())
    }

    /// Decodes the selected entry. On failure the returned error is shown in the status
    /// label and the canvas keeps the previous image.
    pub fn reload_current(&mut self) -> Result<DecodedImage, String> {
        let Some(entry) = self.model.as_ref().and_then(DirectoryModel::current) else {
            return Err("the directory contains no supported images".to_owned());
        };
        let path = entry.path().to_path_buf();
        self.decoder
            .decode(&path, self.limit_bytes)
            .map_err(|error| error.to_string())
            .inspect(|image| {
                eprintln!(
                    "loaded {} ({}x{})",
                    path.display(),
                    image.width(),
                    image.height()
                );
            })
    }

    /// Moves the directory index. Returns whether the selection changed.
    pub fn step(&mut self, forward: bool) -> bool {
        let Some(model) = self.model.as_mut() else {
            return false;
        };
        if forward {
            model.next_entry().is_some()
        } else {
            model.prev_entry().is_some()
        }
    }

    pub fn current_name(&self) -> Option<&str> {
        self.model.as_ref()?.current().map(|entry| entry.name())
    }
}

impl Default for ViewerState {
    fn default() -> Self {
        Self::new(DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R3 geometry: a 100x100 image at 1:1 in an 800x600 logical canvas at surface scale
    /// 1.6 (1280x960 physical) maps to 100x100 integer-aligned physical pixels.
    #[test]
    fn normal_mode_is_one_to_one() {
        let rect = PhysicalRect::compute(1280.0, 960.0, 100, 100, FitMode::Normal);
        assert_eq!(
            rect,
            PhysicalRect {
                x: 590,
                y: 430,
                width: 100,
                height: 100
            }
        );
    }

    #[test]
    fn fractionally_sized_canvas_still_uses_integer_origins() {
        // 776x938 logical at scale 1.6.
        let rect = PhysicalRect::compute(1241.6, 1500.8, 100, 100, FitMode::Normal);
        assert_eq!(
            rect,
            PhysicalRect {
                x: 571,
                y: 700,
                width: 100,
                height: 100
            }
        );
    }

    #[test]
    fn fit_mode_scales_down_and_centers() {
        let rect = PhysicalRect::compute(1280.0, 960.0, 4000, 2000, FitMode::Fit);
        assert_eq!(
            rect,
            PhysicalRect {
                x: 0,
                y: 160,
                width: 1280,
                height: 640
            }
        );
    }

    #[test]
    fn fit_mode_never_upscales() {
        let rect = PhysicalRect::compute(1280.0, 960.0, 10, 10, FitMode::Fit);
        assert_eq!(
            rect,
            PhysicalRect {
                x: 635,
                y: 475,
                width: 10,
                height: 10
            }
        );
    }
}
