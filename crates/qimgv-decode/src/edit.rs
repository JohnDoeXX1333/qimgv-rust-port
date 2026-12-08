//! Lossless edits: `ImageLib::rotated`, `flippedH`, `flippedV`, `cropped`
//! (`upstream/qimgv/utils/imagelib.cpp:11-59`). Resize is [`crate::scale::scale_level`]
//! with level 1, as `Core::resize` uses `QI_FILTER_BILINEAR` (`upstream/qimgv/core.cpp:1014`).
//!
//! Rotations use 64x64 cache-tiled blocks and rayon parallelism for large images so 24 MP
//! rotates avoid cache/TLB thrashing; vertical flips and crops copy whole rows with
//! `copy_from_slice`.

use qimgv_core::DecodedImage;
use rayon::prelude::*;

const TILE: usize = 64;
const PARALLEL_PIXELS: usize = 262_144;

/// Rotation by a multiple of 90 degrees, clockwise for positive values (QTransform::rotate
/// on a y-down image).
pub fn rotated(image: &DecodedImage, degrees: i32) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let src = image.rgba();
    let has_alpha = image.has_alpha();
    match degrees.rem_euclid(360) {
        90 => rotate_90_cw(src, w, h, has_alpha),
        180 => rotate_180(src, w, h, has_alpha),
        270 => rotate_270_cw(src, w, h, has_alpha),
        _ => image.clone(),
    }
}

fn rotate_90_cw(src: &[u8], w: usize, h: usize, has_alpha: bool) -> DecodedImage {
    // Destination dimensions: width = h, height = w.
    // dst(dx, dy) = src(dy, h - 1 - dx)
    let dw = h;
    let dh = w;
    let mut out = vec![0u8; dw * dh * 4];
    let row_bytes = dw * 4;
    let strip_bytes = TILE * row_bytes;

    let process = |tile_row: usize, out_strip: &mut [u8]| {
        let dy0 = tile_row * TILE;
        let dy_len = out_strip.len() / row_bytes;
        for dx0 in (0..dw).step_by(TILE) {
            let dx_end = (dx0 + TILE).min(dw);
            for local_dy in 0..dy_len {
                let dy = dy0 + local_dy;
                let dst_row = &mut out_strip[local_dy * row_bytes..(local_dy + 1) * row_bytes];
                for dx in dx0..dx_end {
                    let sy = h - 1 - dx;
                    let s = (sy * w + dy) * 4;
                    let d = dx * 4;
                    dst_row[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
        }
    };

    if w * h >= PARALLEL_PIXELS && dh > TILE {
        out.par_chunks_mut(strip_bytes).enumerate().for_each(|(i, strip)| process(i, strip));
    } else {
        out.chunks_mut(strip_bytes).enumerate().for_each(|(i, strip)| process(i, strip));
    }
    DecodedImage::from_rgba_with_alpha(dw as u32, dh as u32, out, has_alpha).expect("buffer size matches")
}

fn rotate_270_cw(src: &[u8], w: usize, h: usize, has_alpha: bool) -> DecodedImage {
    // Destination dimensions: width = h, height = w.
    // dst(dx, dy) = src(w - 1 - dy, dx)
    let dw = h;
    let dh = w;
    let mut out = vec![0u8; dw * dh * 4];
    let row_bytes = dw * 4;
    let strip_bytes = TILE * row_bytes;

    let process = |tile_row: usize, out_strip: &mut [u8]| {
        let dy0 = tile_row * TILE;
        let dy_len = out_strip.len() / row_bytes;
        for dx0 in (0..dw).step_by(TILE) {
            let dx_end = (dx0 + TILE).min(dw);
            for local_dy in 0..dy_len {
                let dy = dy0 + local_dy;
                let sx = w - 1 - dy;
                let dst_row = &mut out_strip[local_dy * row_bytes..(local_dy + 1) * row_bytes];
                for dx in dx0..dx_end {
                    let s = (dx * w + sx) * 4;
                    let d = dx * 4;
                    dst_row[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
        }
    };

    if w * h >= PARALLEL_PIXELS && dh > TILE {
        out.par_chunks_mut(strip_bytes).enumerate().for_each(|(i, strip)| process(i, strip));
    } else {
        out.chunks_mut(strip_bytes).enumerate().for_each(|(i, strip)| process(i, strip));
    }
    DecodedImage::from_rgba_with_alpha(dw as u32, dh as u32, out, has_alpha).expect("buffer size matches")
}

fn rotate_180(src: &[u8], w: usize, h: usize, has_alpha: bool) -> DecodedImage {
    let row_bytes = w * 4;
    let mut out = vec![0u8; h * row_bytes];
    let flip_row = |(dy, dst_row): (usize, &mut [u8])| {
        let sy = h - 1 - dy;
        let src_row = &src[sy * row_bytes..(sy + 1) * row_bytes];
        for (dst_px, src_px) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4).rev()) {
            dst_px.copy_from_slice(src_px);
        }
    };
    if w * h >= PARALLEL_PIXELS {
        out.par_chunks_exact_mut(row_bytes).enumerate().for_each(flip_row);
    } else {
        out.chunks_exact_mut(row_bytes).enumerate().for_each(flip_row);
    }
    DecodedImage::from_rgba_with_alpha(w as u32, h as u32, out, has_alpha).expect("buffer size matches")
}

pub fn flipped_h(image: &DecodedImage) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let src = image.rgba();
    let row_bytes = w * 4;
    let mut out = vec![0u8; h * row_bytes];
    let flip_row = |(y, dst_row): (usize, &mut [u8])| {
        let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
        for (dst_px, src_px) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4).rev()) {
            dst_px.copy_from_slice(src_px);
        }
    };
    if w * h >= PARALLEL_PIXELS {
        out.par_chunks_exact_mut(row_bytes).enumerate().for_each(flip_row);
    } else {
        out.chunks_exact_mut(row_bytes).enumerate().for_each(flip_row);
    }
    DecodedImage::from_rgba_with_alpha(w as u32, h as u32, out, image.has_alpha()).expect("buffer size matches")
}

pub fn flipped_v(image: &DecodedImage) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let src = image.rgba();
    let row_bytes = w * 4;
    let mut out = vec![0u8; h * row_bytes];
    let copy_row = |(dy, dst_row): (usize, &mut [u8])| {
        let sy = h - 1 - dy;
        dst_row.copy_from_slice(&src[sy * row_bytes..(sy + 1) * row_bytes]);
    };
    if w * h >= PARALLEL_PIXELS {
        out.par_chunks_exact_mut(row_bytes).enumerate().for_each(copy_row);
    } else {
        out.chunks_exact_mut(row_bytes).enumerate().for_each(copy_row);
    }
    DecodedImage::from_rgba_with_alpha(w as u32, h as u32, out, image.has_alpha()).expect("buffer size matches")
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
    let (sw, x, y, cw, ch) = (
        image.width() as usize,
        x as usize,
        y as usize,
        width as usize,
        height as usize,
    );
    let src = image.rgba();
    let src_row_bytes = sw * 4;
    let dst_row_bytes = cw * 4;
    let x_off = x * 4;
    let mut out = vec![0u8; ch * dst_row_bytes];
    let copy_row = |(cy, dst_row): (usize, &mut [u8])| {
        let s = (y + cy) * src_row_bytes + x_off;
        dst_row.copy_from_slice(&src[s..s + dst_row_bytes]);
    };
    if cw * ch >= PARALLEL_PIXELS {
        out.par_chunks_exact_mut(dst_row_bytes).enumerate().for_each(copy_row);
    } else {
        out.chunks_exact_mut(dst_row_bytes).enumerate().for_each(copy_row);
    }
    Some(DecodedImage::from_rgba_with_alpha(width, height, out, image.has_alpha()).expect("buffer size matches"))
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
