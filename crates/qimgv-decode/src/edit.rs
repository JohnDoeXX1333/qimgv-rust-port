//! Lossless edits: `ImageLib::rotated`, `flippedH`, `flippedV`, `cropped`
//! (`upstream/qimgv/utils/imagelib.cpp:11-59`). Resize is [`crate::scale::scale_level`]
//! with level 1, as `Core::resize` uses `QI_FILTER_BILINEAR` (`upstream/qimgv/core.cpp:1014`).

use qimgv_core::DecodedImage;

fn build(width: usize, height: usize, f: impl Fn(usize, usize) -> usize, src: &[u8]) -> DecodedImage {
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let s = f(x, y) * 4;
            out[(y * width + x) * 4..][..4].copy_from_slice(&src[s..s + 4]);
        }
    }
    DecodedImage::from_rgba(width as u32, height as u32, out).expect("buffer size matches")
}

/// Rotation by a multiple of 90 degrees, clockwise for positive values (QTransform::rotate
/// on a y-down image).
pub fn rotated(image: &DecodedImage, degrees: i32) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let src = image.rgba();
    match degrees.rem_euclid(360) {
        90 => build(h, w, |x, y| (h - 1 - x) * w + y, src),
        180 => build(w, h, |x, y| (h - 1 - y) * w + (w - 1 - x), src),
        270 => build(h, w, |x, y| x * w + (w - 1 - y), src),
        _ => image.clone(),
    }
}

pub fn flipped_h(image: &DecodedImage) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    build(w, h, |x, y| y * w + (w - 1 - x), image.rgba())
}

pub fn flipped_v(image: &DecodedImage) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    build(w, h, |x, y| (h - 1 - y) * w + x, image.rgba())
}

/// `croppedRaw`: `None` unless the rectangle lies inside the image.
pub fn cropped(image: &DecodedImage, x: u32, y: u32, width: u32, height: u32) -> Option<DecodedImage> {
    let inside = width > 0
        && height > 0
        && x.checked_add(width)? <= image.width()
        && y.checked_add(height)? <= image.height();
    if !inside {
        return None;
    }
    let (w, x, y) = (image.width() as usize, x as usize, y as usize);
    Some(build(width as usize, height as usize, |cx, cy| (y + cy) * w + x + cx, image.rgba()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 image whose pixels carry their row-major index in the red channel:
    /// 0 1 2
    /// 3 4 5
    fn sample() -> DecodedImage {
        let rgba = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
        DecodedImage::from_rgba(3, 2, rgba).unwrap()
    }

    fn reds(image: &DecodedImage) -> (u32, u32, Vec<u8>) {
        (image.width(), image.height(), image.rgba().chunks(4).map(|p| p[0]).collect())
    }

    #[test]
    fn rotations() {
        assert_eq!(reds(&rotated(&sample(), 90)), (2, 3, vec![3, 0, 4, 1, 5, 2]));
        assert_eq!(reds(&rotated(&sample(), -90)), (2, 3, vec![2, 5, 1, 4, 0, 3]));
        assert_eq!(reds(&rotated(&sample(), 180)), (3, 2, vec![5, 4, 3, 2, 1, 0]));
    }

    #[test]
    fn flips() {
        assert_eq!(reds(&flipped_h(&sample())), (3, 2, vec![2, 1, 0, 5, 4, 3]));
        assert_eq!(reds(&flipped_v(&sample())), (3, 2, vec![3, 4, 5, 0, 1, 2]));
    }

    #[test]
    fn crop_inside_and_outside() {
        assert_eq!(reds(&cropped(&sample(), 1, 0, 2, 2).unwrap()), (2, 2, vec![1, 2, 4, 5]));
        assert!(cropped(&sample(), 2, 0, 2, 1).is_none());
        assert!(cropped(&sample(), 0, 0, 0, 1).is_none());
    }
}
