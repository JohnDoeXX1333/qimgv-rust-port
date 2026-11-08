//! Image scaling with upstream's `scalingFilter` levels.
//!
//! Ports `ImageLib::scaled`, `scaled_Qt` and `scaled_CV` (`upstream/qimgv/utils/imagelib.cpp:
//! 143-222`). Levels 2 to 4 follow OpenCV `cv::resize` (pixel-center mapping, replicated
//! borders, cubic with A = -0.75, exact area coverage) and the unsharp mask
//! (`GaussianBlur` sigma 2, `addWeighted` 1.25 / -0.25). Arithmetic is f32 instead of
//! OpenCV's fixed point; results differ by rounding only. Channels, alpha included, are
//! resampled independently on straight (not premultiplied) RGBA, as upstream does on
//! `Format_ARGB32` data.

use qimgv_core::DecodedImage;

/// One resampling kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kernel {
    /// Qt `FastTransformation`: source index `ceil((d + 0.5) * src / dst) - 1`, measured
    /// against Qt 6.12 output.
    Nearest,
    /// OpenCV `INTER_LINEAR`.
    Linear,
    /// OpenCV `INTER_CUBIC`.
    Cubic,
    /// OpenCV `INTER_AREA` downscale: exact coverage averaging.
    Area,
}

/// `ImageLib::scaled(source, size, filter)` for `scalingFilter` levels 0 to 4. Level 1 is
/// Qt's `SmoothTransformation`, approximated as area averaging when shrinking and linear
/// interpolation when enlarging (Qt's `qSmoothScaleImage` behaves that way); its exact
/// fixed-point output is not reproduced.
pub fn scale_level(image: &DecodedImage, width: u32, height: u32, level: i32) -> DecodedImage {
    let width = width.max(1);
    let height = height.max(1);
    if (width, height) == (image.width(), image.height()) {
        return image.clone();
    }
    let upscale = width > image.width();
    match level {
        0 => resize(image, width, height, Kernel::Nearest),
        2..=4 => {
            let mut kernel = if level == 2 { Kernel::Linear } else { Kernel::Cubic };
            let mut sharpen = level == 4;
            if !upscale && (width as f32 / image.width() as f32) < 0.5 {
                // imagelib.cpp:200-206: area below half size; cubic forces the unsharp mask.
                sharpen |= kernel == Kernel::Cubic;
                kernel = Kernel::Area;
            }
            let scaled = resize(image, width, height, kernel);
            if sharpen && !upscale {
                unsharp(&scaled)
            } else {
                scaled
            }
        }
        _ => resize(image, width, height, if upscale { Kernel::Linear } else { Kernel::Area }),
    }
}

/// Resamples to `width` x `height` with one kernel on both axes.
pub fn resize(image: &DecodedImage, width: u32, height: u32, kernel: Kernel) -> DecodedImage {
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let (dw, dh) = (width.max(1) as usize, height.max(1) as usize);
    // OpenCV turns INTER_LINEAR with an exact 2x shrink on both axes into INTER_AREA.
    let kernel = if kernel == Kernel::Linear && sw == dw * 2 && sh == dh * 2 {
        Kernel::Area
    } else {
        kernel
    };
    let xw = Taps::new(taps(sw, dw, kernel));
    let yw = Taps::new(taps(sh, dh, kernel));
    let src = image.rgba();

    // Horizontal pass into f32 rows, then vertical pass with rounding to u8. Both passes
    // split rows across threads; each output row depends only on the input.
    let mut rows = vec![0f32; sh * dw * 4];
    for_rows(&mut rows, dw * 4, |y, out| {
        let line = &src[y * sw * 4..(y + 1) * sw * 4];
        for x in 0..dw {
            let mut acc = [0f32; 4];
            for (sx, w) in xw.get(x) {
                let p = &line[sx * 4..sx * 4 + 4];
                for c in 0..4 {
                    acc[c] += f32::from(p[c]) * w;
                }
            }
            out[x * 4..x * 4 + 4].copy_from_slice(&acc);
        }
    });
    let mut dst = vec![0u8; dw * dh * 4];
    for_rows(&mut dst, dw * 4, |y, out| {
        let mut acc = vec![0f32; dw * 4];
        for (sy, w) in yw.get(y) {
            let row = &rows[sy * dw * 4..(sy + 1) * dw * 4];
            for (a, v) in acc.iter_mut().zip(row) {
                *a += v * w;
            }
        }
        for (o, a) in out.iter_mut().zip(&acc) {
            *o = saturate(*a);
        }
    });
    DecodedImage::from_rgba(dw as u32, dh as u32, dst).expect("buffer size matches")
}

/// Flattened tap lists: per destination index a range into `index` and `weight`.
struct Taps {
    ranges: Vec<(usize, usize)>,
    index: Vec<usize>,
    weight: Vec<f32>,
}

impl Taps {
    fn new(lists: Vec<Vec<(usize, f32)>>) -> Self {
        let mut taps = Self { ranges: Vec::with_capacity(lists.len()), index: Vec::new(), weight: Vec::new() };
        for list in lists {
            let start = taps.index.len();
            for (i, w) in list {
                taps.index.push(i);
                taps.weight.push(w);
            }
            taps.ranges.push((start, taps.index.len()));
        }
        taps
    }

    fn get(&self, d: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        let (a, b) = self.ranges[d];
        self.index[a..b].iter().copied().zip(self.weight[a..b].iter().copied())
    }
}

/// Runs `f(row_index, row)` for every `row_len`-sized row of `data`, split across threads.
fn for_rows<T: Send>(data: &mut [T], row_len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let rows = data.len() / row_len.max(1);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(rows.max(1));
    if threads <= 1 {
        for (y, row) in data.chunks_mut(row_len).enumerate() {
            f(y, row);
        }
        return;
    }
    let per_thread = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in data.chunks_mut(per_thread * row_len).enumerate() {
            let f = &f;
            scope.spawn(move || {
                for (i, row) in chunk.chunks_mut(row_len).enumerate() {
                    f(chunk_index * per_thread + i, row);
                }
            });
        }
    });
}

/// Per destination index, the contributing source indices and weights.
fn taps(src: usize, dst: usize, kernel: Kernel) -> Vec<Vec<(usize, f32)>> {
    let scale = src as f64 / dst as f64;
    let last = src as isize - 1;
    let clamp = |i: isize| i.clamp(0, last) as usize;
    (0..dst)
        .map(|d| match kernel {
            Kernel::Nearest => {
                let s = ((2 * d + 1) * src).saturating_sub(1) / (2 * dst);
                vec![(s.min(src - 1), 1.0)]
            }
            Kernel::Linear => {
                let f = (d as f64 + 0.5) * scale - 0.5;
                let mut s = f.floor() as isize;
                let mut t = f - s as f64;
                if s < 0 {
                    s = 0;
                    t = 0.0;
                }
                if s >= last {
                    s = last;
                    t = 0.0;
                }
                vec![(clamp(s), (1.0 - t) as f32), (clamp(s + 1), t as f32)]
            }
            Kernel::Cubic => {
                let f = (d as f64 + 0.5) * scale - 0.5;
                let s = f.floor() as isize;
                let t = f - s as f64;
                let c = cubic_coefficients(t);
                (0..4).map(|k| (clamp(s + k as isize - 1), c[k] as f32)).collect()
            }
            Kernel::Area => area_taps(src, scale, d),
        })
        .collect()
}

/// OpenCV `interpolateCubic` with A = -0.75.
fn cubic_coefficients(x: f64) -> [f64; 4] {
    const A: f64 = -0.75;
    let c0 = ((A * (x + 1.0) - 5.0 * A) * (x + 1.0) + 8.0 * A) * (x + 1.0) - 4.0 * A;
    let c1 = ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
    let c2 = ((A + 2.0) * (1.0 - x) - (A + 3.0)) * (1.0 - x) * (1.0 - x) + 1.0;
    [c0, c1, c2, 1.0 - c0 - c1 - c2]
}

/// OpenCV `computeResizeAreaTab` for one destination index.
fn area_taps(src: usize, scale: f64, d: usize) -> Vec<(usize, f32)> {
    let f1 = d as f64 * scale;
    let f2 = f1 + scale;
    let cell = scale.min(src as f64 - f1);
    let mut s1 = f1.ceil() as usize;
    let s2 = (f2.floor() as usize).min(src - 1);
    s1 = s1.min(s2);
    let mut out = Vec::new();
    if s1 as f64 - f1 > 1e-3 {
        out.push((s1 - 1, ((s1 as f64 - f1) / cell) as f32));
    }
    for s in s1..s2 {
        out.push((s, (1.0 / cell) as f32));
    }
    if f2 - s2 as f64 > 1e-3 {
        out.push((s2, ((f2 - s2 as f64).min(1.0).min(cell) / cell) as f32));
    }
    out
}

/// `GaussianBlur(dst, blurred, Size(0,0), 2)` then `addWeighted(dst, 1.25, blurred, -0.25)`.
fn unsharp(image: &DecodedImage) -> DecodedImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let kernel = gaussian_kernel(2.0);
    let radius = kernel.len() as isize / 2;
    let src = image.rgba();
    // BORDER_REFLECT_101 index tables: entry k of position i is the source index for tap k.
    let reflect_table = |n: usize| -> Vec<usize> {
        let last = n as isize - 1;
        let mut table = Vec::with_capacity(n * kernel.len());
        for i in 0..n as isize {
            for k in 0..kernel.len() as isize {
                let mut j = i + k - radius;
                if last == 0 {
                    j = 0;
                }
                while j < 0 || j > last {
                    j = if j < 0 { -j } else { 2 * last - j };
                }
                table.push(j as usize);
            }
        }
        table
    };
    let (xs, ys) = (reflect_table(w), reflect_table(h));
    let taps = kernel.len();

    let mut horizontal = vec![0f32; w * h * 4];
    for_rows(&mut horizontal, w * 4, |y, out| {
        let line = &src[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let mut acc = [0f32; 4];
            for (k, weight) in kernel.iter().enumerate() {
                let p = &line[xs[x * taps + k] * 4..][..4];
                for c in 0..4 {
                    acc[c] += f32::from(p[c]) * weight;
                }
            }
            out[x * 4..x * 4 + 4].copy_from_slice(&acc);
        }
    });
    let mut out = vec![0u8; w * h * 4];
    for_rows(&mut out, w * 4, |y, row| {
        let mut acc = vec![0f32; w * 4];
        for (k, weight) in kernel.iter().enumerate() {
            let sy = ys[y * taps + k];
            for (a, v) in acc.iter_mut().zip(&horizontal[sy * w * 4..(sy + 1) * w * 4]) {
                *a += v * weight;
            }
        }
        let original = &src[y * w * 4..(y + 1) * w * 4];
        for ((o, a), s) in row.iter_mut().zip(&acc).zip(original) {
            let blurred = f32::from(saturate(*a));
            *o = saturate(f32::from(*s) * 1.25 - blurred * 0.25);
        }
    });
    DecodedImage::from_rgba(w as u32, h as u32, out).expect("buffer size matches")
}

/// `getGaussianKernel` with the 8-bit automatic size `round(sigma * 6 + 1) | 1`.
fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let size = (((sigma * 6.0 + 1.0).round() as usize) | 1).max(1);
    let center = (size / 2) as f32;
    let raw: Vec<f32> = (0..size)
        .map(|i| (-(i as f32 - center).powi(2) / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = raw.iter().sum();
    raw.into_iter().map(|v| v / sum).collect()
}

fn saturate(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}
