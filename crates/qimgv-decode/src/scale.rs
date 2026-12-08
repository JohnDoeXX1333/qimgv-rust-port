//! Image scaling with upstream's `scalingFilter` levels.
//!
//! Ports `ImageLib::scaled`, `scaled_Qt` and `scaled_CV` (`upstream/qimgv/utils/imagelib.cpp:
//! 143-222`). Levels 2 to 4 follow OpenCV `cv::resize` (pixel-center mapping, replicated
//! borders, cubic with A = -0.75, exact area coverage) and the unsharp mask
//! (`GaussianBlur` sigma 2, `addWeighted` 1.25 / -0.25).
//!
//! Uses cache-resident row strips with reusable per-thread scratch buffers (avoiding
//! 150-384 MiB full-image f32 intermediates), rayon work-stealing (no per-call OS thread
//! spawning), a direct nearest-neighbor path, symmetric-folded unsharp filtering, and
//! strip-level cancellation for stale viewer pre-scale jobs.

use std::sync::atomic::{AtomicU64, Ordering};

use qimgv_core::DecodedImage;
use rayon::prelude::*;

/// Minimum source or output pixels before fanning strips across rayon workers.
const PARALLEL_PIXELS: usize = 65_536;

/// Contiguous area-kernel tap descriptor for one destination pixel: optional partial left
/// pixel, contiguous full-weight middle range `mid_start..mid_end`, and optional partial
/// right pixel. Eliminates indirect index tables and replaces per-tap float multiplies with
/// integer accumulation + a single float scale.
#[derive(Clone, Copy)]
struct AreaRun {
    left_idx: usize,
    left_w: f32,
    mid_start: usize,
    mid_end: usize,
    mid_w: f32,
    right_idx: usize,
    right_w: f32,
}

fn area_runs(src: usize, dst: usize) -> Vec<AreaRun> {
    let scale = src as f64 / dst as f64;
    (0..dst)
        .map(|d| {
            let f1 = d as f64 * scale;
            let f2 = f1 + scale;
            let cell = scale.min(src as f64 - f1);
            let mut s1 = f1.ceil() as usize;
            let s2 = (f2.floor() as usize).min(src - 1);
            s1 = s1.min(s2);
            let (left_idx, left_w) = if s1 as f64 - f1 > 1e-3 {
                (s1 - 1, ((s1 as f64 - f1) / cell) as f32)
            } else {
                (0, 0.0)
            };
            let (right_idx, right_w) = if f2 - s2 as f64 > 1e-3 {
                (s2, ((f2 - s2 as f64).min(1.0).min(cell) / cell) as f32)
            } else {
                (0, 0.0)
            };
            AreaRun {
                left_idx,
                left_w,
                mid_start: s1,
                mid_end: s2,
                mid_w: (1.0 / cell) as f32,
                right_idx,
                right_w,
            }
        })
        .collect()
}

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

/// `ImageLib::scaled(source, size, filter)` for `scalingFilter` levels 0 to 4.
pub fn scale_level(image: &DecodedImage, width: u32, height: u32, level: i32) -> DecodedImage {
    scale_level_impl(image, width, height, level, true, None).expect("uncancelable scale")
}

/// Single-threaded variant for thumbnailer worker threads (prevents nested oversubscription).
pub fn scale_level_single_thread(image: &DecodedImage, width: u32, height: u32, level: i32) -> DecodedImage {
    scale_level_impl(image, width, height, level, false, None).expect("uncancelable scale")
}

/// Cancelable parallel variant for viewer pre-scaling: aborts between strips when
/// `cancel.0.load(Relaxed) != cancel.1`.
pub fn scale_level_cancelable(
    image: &DecodedImage,
    width: u32,
    height: u32,
    level: i32,
    cancel: (&AtomicU64, u64),
) -> Option<DecodedImage> {
    scale_level_impl(image, width, height, level, true, Some(cancel))
}

fn axis_kernels(sw: u32, sh: u32, dw: u32, dh: u32, level: i32) -> (Kernel, Kernel, bool) {
    match level {
        0 => (Kernel::Nearest, Kernel::Nearest, false),
        2..=4 => {
            let base = if level == 2 { Kernel::Linear } else { Kernel::Cubic };
            let x_area = dw < sw && (dw as f32 / sw as f32) < 0.5;
            let y_area = dh < sh && (dh as f32 / sh as f32) < 0.5;
            let xk = if x_area { Kernel::Area } else { base };
            let yk = if y_area { Kernel::Area } else { base };
            let any_down = dw < sw || dh < sh;
            let mut sharpen = level == 4 && any_down;
            if base == Kernel::Cubic && (x_area || y_area) {
                // imagelib.cpp:200-206: area below half size; cubic forces the unsharp mask.
                sharpen = true;
            }
            (xk, yk, sharpen)
        }
        _ => {
            let xk = if dw > sw { Kernel::Linear } else if dw < sw { Kernel::Area } else { Kernel::Nearest };
            let yk = if dh > sh { Kernel::Linear } else if dh < sh { Kernel::Area } else { Kernel::Nearest };
            (xk, yk, false)
        }
    }
}

fn scale_level_impl(
    image: &DecodedImage,
    width: u32,
    height: u32,
    level: i32,
    parallel: bool,
    cancel: Option<(&AtomicU64, u64)>,
) -> Option<DecodedImage> {
    let width = width.max(1);
    let height = height.max(1);
    if (width, height) == (image.width(), image.height()) {
        return Some(image.clone());
    }
    let (xk, yk, sharpen) = axis_kernels(image.width(), image.height(), width, height, level);
    let scaled = resize_axes(image, width, height, xk, yk, parallel, cancel)?;
    if sharpen {
        unsharp(&scaled, parallel, cancel)
    } else {
        Some(scaled)
    }
}

/// Resamples to `width` x `height` with one kernel on both axes.
pub fn resize(image: &DecodedImage, width: u32, height: u32, kernel: Kernel) -> DecodedImage {
    resize_axes(image, width, height, kernel, kernel, true, None).expect("uncancelable resize")
}

#[inline]
fn is_canceled(cancel: Option<(&AtomicU64, u64)>) -> bool {
    cancel.is_some_and(|(atom, expected)| atom.load(Ordering::Relaxed) != expected)
}

fn resize_axes(
    image: &DecodedImage,
    width: u32,
    height: u32,
    mut x_kernel: Kernel,
    mut y_kernel: Kernel,
    parallel: bool,
    cancel: Option<(&AtomicU64, u64)>,
) -> Option<DecodedImage> {
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let (dw, dh) = (width.max(1) as usize, height.max(1) as usize);
    // OpenCV turns INTER_LINEAR with an exact 2x shrink on both axes into INTER_AREA.
    if x_kernel == Kernel::Linear && y_kernel == Kernel::Linear && sw == dw * 2 && sh == dh * 2 {
        x_kernel = Kernel::Area;
        y_kernel = Kernel::Area;
    }

    // Fast path: Nearest on both axes needs zero f32 intermediate buffers.
    if x_kernel == Kernel::Nearest && y_kernel == Kernel::Nearest {
        return resize_nearest(image, dw, dh, parallel, cancel);
    }

    // Never pass an upscaled axis to Kernel::Area (area_taps assumes scale >= 1.0).
    if x_kernel == Kernel::Area && dw > sw {
        x_kernel = Kernel::Linear;
    }
    if y_kernel == Kernel::Area && dh > sh {
        y_kernel = Kernel::Linear;
    }

    let x_area_runs = (x_kernel == Kernel::Area).then(|| area_runs(sw, dw));
    let xw = (x_kernel != Kernel::Area).then(|| Taps::new(taps(sw, dw, x_kernel)));
    let yw = Taps::new(taps(sh, dh, y_kernel));
    let src = image.rgba();
    let row_floats = dw * 4;
    let threads = rayon::current_num_threads().max(1);
    let strip_rows = (dh.div_ceil(threads * 2)).clamp(8, 64);
    let strip_bytes = strip_rows * row_floats;
    let mut dst = vec![0u8; dh * row_floats];
    let use_par = parallel && (sw * sh).max(dw * dh) >= PARALLEL_PIXELS && dh > strip_rows;

    let process_strip = |strip_idx: usize, out_strip: &mut [u8], horiz: &mut Vec<f32>, acc: &mut Vec<f32>| -> Result<(), ()> {
        if is_canceled(cancel) {
            return Err(());
        }
        let y_start = strip_idx * strip_rows;
        let strip_h = out_strip.len() / row_floats;
        let y_end = y_start + strip_h;

        let mut sy_min = usize::MAX;
        let mut sy_max = 0usize;
        for y in y_start..y_end {
            let (a, b) = yw.ranges[y];
            for &sy in &yw.index[a..b] {
                sy_min = sy_min.min(sy);
                sy_max = sy_max.max(sy);
            }
        }
        if sy_min > sy_max {
            return Ok(());
        }

        let needed_rows = sy_max - sy_min + 1;
        let horiz_len = needed_rows * row_floats;
        if horiz.len() < horiz_len {
            horiz.resize(horiz_len, 0.0);
        }
        let horiz_slice = &mut horiz[..horiz_len];

        // Horizontal pass for only the source rows needed by this strip (stays in L2/L3 cache).
        if let Some(runs) = x_area_runs.as_deref() {
            for rel_y in 0..needed_rows {
                let sy = sy_min + rel_y;
                let line = &src[sy * sw * 4..(sy + 1) * sw * 4];
                let out_row = &mut horiz_slice[rel_y * row_floats..(rel_y + 1) * row_floats];
                horiz_area_row(line, out_row, runs);
            }
        } else if let Some(xw) = xw.as_ref() {
            for rel_y in 0..needed_rows {
                let sy = sy_min + rel_y;
                let line = &src[sy * sw * 4..(sy + 1) * sw * 4];
                let out_row = &mut horiz_slice[rel_y * row_floats..(rel_y + 1) * row_floats];
                horiz_resample_row(line, out_row, xw, dw);
            }
        }

        if acc.len() != row_floats {
            acc.resize(row_floats, 0.0);
        }
        // Vertical pass: linear saxpy over contiguous f32 rows (auto-vectorizes to AVX2/AVX-512).
        for (local_y, out_row) in out_strip.chunks_exact_mut(row_floats).enumerate() {
            let y = y_start + local_y;
            let (a, b) = yw.ranges[y];
            let indices = &yw.index[a..b];
            let weights = &yw.weight[a..b];
            if let Some((&first_sy, rest_sy)) = indices.split_first() {
                let first_w = weights[0];
                let first_row = &horiz_slice[(first_sy - sy_min) * row_floats..][..row_floats];
                for (a_slot, &v) in acc.iter_mut().zip(first_row) {
                    *a_slot = v * first_w;
                }
                for (&sy, &w) in rest_sy.iter().zip(&weights[1..]) {
                    let row = &horiz_slice[(sy - sy_min) * row_floats..][..row_floats];
                    for (a_slot, &v) in acc.iter_mut().zip(row) {
                        *a_slot += v * w;
                    }
                }
            } else {
                acc.fill(0.0);
            }
            for (o, &a_val) in out_row.iter_mut().zip(acc.iter()) {
                *o = saturate(a_val);
            }
        }
        Ok(())
    };

    let result = if use_par {
        dst.par_chunks_mut(strip_bytes).enumerate().try_for_each_init(
            || (Vec::new(), Vec::new()),
            |(horiz, acc), (strip_idx, out_strip)| process_strip(strip_idx, out_strip, horiz, acc),
        )
    } else {
        let (mut horiz, mut acc) = (Vec::new(), Vec::new());
        dst.chunks_mut(strip_bytes)
            .enumerate()
            .try_for_each(|(strip_idx, out_strip)| process_strip(strip_idx, out_strip, &mut horiz, &mut acc))
    };

    result.ok()?;
    let has_alpha = image.has_alpha();
    Some(DecodedImage::from_rgba_with_alpha(dw as u32, dh as u32, dst, has_alpha).expect("buffer size matches"))
}

fn resize_nearest(
    image: &DecodedImage,
    dw: usize,
    dh: usize,
    parallel: bool,
    cancel: Option<(&AtomicU64, u64)>,
) -> Option<DecodedImage> {
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let src = image.rgba();
    let x_map: Vec<usize> = (0..dw)
        .map(|d| ((((2 * d + 1) * sw).saturating_sub(1) / (2 * dw)).min(sw - 1)) * 4)
        .collect();
    let y_map: Vec<usize> = (0..dh)
        .map(|d| (((2 * d + 1) * sh).saturating_sub(1) / (2 * dh)).min(sh - 1))
        .collect();
    let row_bytes = dw * 4;
    let threads = rayon::current_num_threads().max(1);
    let strip_rows = (dh.div_ceil(threads * 2)).clamp(8, 64);
    let strip_bytes = strip_rows * row_bytes;
    let mut dst = vec![0u8; dh * row_bytes];
    let use_par = parallel && (sw * sh).max(dw * dh) >= PARALLEL_PIXELS && dh > strip_rows;

    let copy_strip = |strip_idx: usize, out_strip: &mut [u8]| -> Result<(), ()> {
        if is_canceled(cancel) {
            return Err(());
        }
        let y_start = strip_idx * strip_rows;
        for (local_y, out_row) in out_strip.chunks_exact_mut(row_bytes).enumerate() {
            let sy = y_map[y_start + local_y];
            let sline = &src[sy * sw * 4..(sy + 1) * sw * 4];
            for (dst_px, &sx4) in out_row.chunks_exact_mut(4).zip(&x_map) {
                dst_px.copy_from_slice(&sline[sx4..sx4 + 4]);
            }
        }
        Ok(())
    };

    let result = if use_par {
        dst.par_chunks_mut(strip_bytes)
            .enumerate()
            .try_for_each(|(idx, strip)| copy_strip(idx, strip))
    } else {
        dst.chunks_mut(strip_bytes)
            .enumerate()
            .try_for_each(|(idx, strip)| copy_strip(idx, strip))
    };
    result.ok()?;
    Some(DecodedImage::from_rgba_with_alpha(dw as u32, dh as u32, dst, image.has_alpha()).expect("buffer size matches"))
}

#[inline]
fn horiz_area_row(line: &[u8], out_row: &mut [f32], runs: &[AreaRun]) {
    for (dst, run) in out_row.chunks_exact_mut(4).zip(runs) {
        let mut r = 0.0f32;
        let mut g = 0.0f32;
        let mut b = 0.0f32;
        let mut a = 0.0f32;
        if run.left_w > 0.0 {
            let p = &line[run.left_idx * 4..run.left_idx * 4 + 4];
            r = f32::from(p[0]) * run.left_w;
            g = f32::from(p[1]) * run.left_w;
            b = f32::from(p[2]) * run.left_w;
            a = f32::from(p[3]) * run.left_w;
        }
        if run.mid_start < run.mid_end {
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            let mut sa = 0u32;
            for p in line[run.mid_start * 4..run.mid_end * 4].chunks_exact(4) {
                sr += u32::from(p[0]);
                sg += u32::from(p[1]);
                sb += u32::from(p[2]);
                sa += u32::from(p[3]);
            }
            r += (sr as f32) * run.mid_w;
            g += (sg as f32) * run.mid_w;
            b += (sb as f32) * run.mid_w;
            a += (sa as f32) * run.mid_w;
        }
        if run.right_w > 0.0 {
            let p = &line[run.right_idx * 4..run.right_idx * 4 + 4];
            r += f32::from(p[0]) * run.right_w;
            g += f32::from(p[1]) * run.right_w;
            b += f32::from(p[2]) * run.right_w;
            a += f32::from(p[3]) * run.right_w;
        }
        dst[0] = r;
        dst[1] = g;
        dst[2] = b;
        dst[3] = a;
    }
}

#[inline]
fn horiz_resample_row(line: &[u8], out_row: &mut [f32], xw: &Taps, dw: usize) {
    let ranges = &xw.ranges;
    let indices = &xw.index;
    let weights = &xw.weight;
    for x in 0..dw {
        let (a, b) = ranges[x];
        let idx = &indices[a..b];
        let wts = &weights[a..b];
        let mut r = 0.0f32;
        let mut g = 0.0f32;
        let mut b_ch = 0.0f32;
        let mut al = 0.0f32;
        for (&sx, &w) in idx.iter().zip(wts) {
            let off = sx * 4;
            let p = &line[off..off + 4];
            r += f32::from(p[0]) * w;
            g += f32::from(p[1]) * w;
            b_ch += f32::from(p[2]) * w;
            al += f32::from(p[3]) * w;
        }
        let dst = &mut out_row[x * 4..x * 4 + 4];
        dst[0] = r;
        dst[1] = g;
        dst[2] = b_ch;
        dst[3] = al;
    }
}

/// Flattened tap lists: per destination index a range into `index` and `weight`.
struct Taps {
    ranges: Vec<(usize, usize)>,
    index: Vec<usize>,
    weight: Vec<f32>,
}

impl Taps {
    fn new(lists: Vec<Vec<(usize, f32)>>) -> Self {
        let total: usize = lists.iter().map(Vec::len).sum();
        let mut taps = Self {
            ranges: Vec::with_capacity(lists.len()),
            index: Vec::with_capacity(total),
            weight: Vec::with_capacity(total),
        };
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

#[inline]
fn reflect_101(mut j: isize, last: isize) -> usize {
    if last == 0 {
        return 0;
    }
    while j < 0 || j > last {
        j = if j < 0 { -j } else { 2 * last - j };
    }
    j as usize
}

/// `GaussianBlur(dst, blurred, Size(0,0), 2)` then `addWeighted(dst, 1.25, blurred, -0.25)`.
/// Strip-based + symmetric-kernel folding: keeps intermediates L2/L3-resident (~1.3 MiB per
/// worker vs 39 MiB full-frame) and avoids border-reflection lookups in the interior.
fn unsharp(image: &DecodedImage, parallel: bool, cancel: Option<(&AtomicU64, u64)>) -> Option<DecodedImage> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let kernel = gaussian_kernel(2.0);
    let radius = kernel.len() / 2; // 6 for sigma = 2.0 (13 taps)
    debug_assert_eq!(radius, 6);
    let center_w = kernel[radius];
    let half_w: [f32; 6] = [
        kernel[radius - 1],
        kernel[radius - 2],
        kernel[radius - 3],
        kernel[radius - 4],
        kernel[radius - 5],
        kernel[radius - 6],
    ];
    let src = image.rgba();
    let row_floats = w * 4;
    let threads = rayon::current_num_threads().max(1);
    let strip_rows = (h.div_ceil(threads)).clamp(32, 128);
    let strip_bytes = strip_rows * row_floats;
    let mut out = vec![0u8; h * row_floats];
    let use_par = parallel && w * h >= PARALLEL_PIXELS && h > strip_rows;
    let last_x = w as isize - 1;
    let last_y = h as isize - 1;

    let blur_horiz_row = |line: &[u8], dst_row: &mut [f32]| {
        if w <= radius * 2 {
            for x in 0..w {
                let off0 = x * 4;
                let mut acc = [
                    f32::from(line[off0]) * center_w,
                    f32::from(line[off0 + 1]) * center_w,
                    f32::from(line[off0 + 2]) * center_w,
                    f32::from(line[off0 + 3]) * center_w,
                ];
                for (d_idx, &wt) in half_w.iter().enumerate() {
                    let d = (d_idx + 1) as isize;
                    let lx = reflect_101(x as isize - d, last_x) * 4;
                    let rx = reflect_101(x as isize + d, last_x) * 4;
                    for c in 0..4 {
                        acc[c] += (f32::from(line[lx + c]) + f32::from(line[rx + c])) * wt;
                    }
                }
                dst_row[off0..off0 + 4].copy_from_slice(&acc);
            }
            return;
        }
        // Left border
        for x in 0..radius {
            let off0 = x * 4;
            let mut acc = [
                f32::from(line[off0]) * center_w,
                f32::from(line[off0 + 1]) * center_w,
                f32::from(line[off0 + 2]) * center_w,
                f32::from(line[off0 + 3]) * center_w,
            ];
            for (d_idx, &wt) in half_w.iter().enumerate() {
                let d = (d_idx + 1) as isize;
                let lx = reflect_101(x as isize - d, last_x) * 4;
                let rx = (x + d as usize) * 4;
                for c in 0..4 {
                    acc[c] += (f32::from(line[lx + c]) + f32::from(line[rx + c])) * wt;
                }
            }
            dst_row[off0..off0 + 4].copy_from_slice(&acc);
        }
        // Fast interior: zero border reflection, folded symmetric pairs.
        for x in radius..(w - radius) {
            let off0 = x * 4;
            let mut r = f32::from(line[off0]) * center_w;
            let mut g = f32::from(line[off0 + 1]) * center_w;
            let mut b = f32::from(line[off0 + 2]) * center_w;
            let mut a = f32::from(line[off0 + 3]) * center_w;
            for (d_idx, &wt) in half_w.iter().enumerate() {
                let delta = (d_idx + 1) * 4;
                let lp = &line[off0 - delta..off0 - delta + 4];
                let rp = &line[off0 + delta..off0 + delta + 4];
                r += (f32::from(lp[0]) + f32::from(rp[0])) * wt;
                g += (f32::from(lp[1]) + f32::from(rp[1])) * wt;
                b += (f32::from(lp[2]) + f32::from(rp[2])) * wt;
                a += (f32::from(lp[3]) + f32::from(rp[3])) * wt;
            }
            let d = &mut dst_row[off0..off0 + 4];
            d[0] = r;
            d[1] = g;
            d[2] = b;
            d[3] = a;
        }
        // Right border
        for x in (w - radius)..w {
            let off0 = x * 4;
            let mut acc = [
                f32::from(line[off0]) * center_w,
                f32::from(line[off0 + 1]) * center_w,
                f32::from(line[off0 + 2]) * center_w,
                f32::from(line[off0 + 3]) * center_w,
            ];
            for (d_idx, &wt) in half_w.iter().enumerate() {
                let d = (d_idx + 1) as isize;
                let lx = (x - d as usize) * 4;
                let rx = reflect_101(x as isize + d, last_x) * 4;
                for c in 0..4 {
                    acc[c] += (f32::from(line[lx + c]) + f32::from(line[rx + c])) * wt;
                }
            }
            dst_row[off0..off0 + 4].copy_from_slice(&acc);
        }
    };

    let process_strip = |strip_idx: usize, out_strip: &mut [u8], horiz: &mut Vec<f32>, acc: &mut Vec<f32>| -> Result<(), ()> {
        if is_canceled(cancel) {
            return Err(());
        }
        let y_start = strip_idx * strip_rows;
        let strip_h = out_strip.len() / row_floats;
        let padded_h = strip_h + radius * 2;
        let horiz_len = padded_h * row_floats;
        if horiz.len() < horiz_len {
            horiz.resize(horiz_len, 0.0);
        }
        let horiz_slice = &mut horiz[..horiz_len];
        for p in 0..padded_h {
            let sy = reflect_101(y_start as isize + p as isize - radius as isize, last_y);
            let line = &src[sy * row_floats..(sy + 1) * row_floats];
            let dst_row = &mut horiz_slice[p * row_floats..(p + 1) * row_floats];
            blur_horiz_row(line, dst_row);
        }

        if acc.len() != row_floats {
            acc.resize(row_floats, 0.0);
        }
        for (local_y, out_row) in out_strip.chunks_exact_mut(row_floats).enumerate() {
            let center_p = local_y + radius;
            let c_row = &horiz_slice[center_p * row_floats..(center_p + 1) * row_floats];
            for (a_slot, &v) in acc.iter_mut().zip(c_row) {
                *a_slot = v * center_w;
            }
            for (d_idx, &wt) in half_w.iter().enumerate() {
                let d = d_idx + 1;
                let top_row = &horiz_slice[(center_p - d) * row_floats..][..row_floats];
                let bot_row = &horiz_slice[(center_p + d) * row_floats..][..row_floats];
                for ((a_slot, &t), &b) in acc.iter_mut().zip(top_row).zip(bot_row) {
                    *a_slot += (t + b) * wt;
                }
            }
            let y = y_start + local_y;
            let original = &src[y * row_floats..(y + 1) * row_floats];
            for ((o, &a_val), &s) in out_row.iter_mut().zip(acc.iter()).zip(original) {
                let blurred = f32::from(saturate(a_val));
                *o = saturate(f32::from(s) * 1.25 - blurred * 0.25);
            }
        }
        Ok(())
    };

    let result = if use_par {
        out.par_chunks_mut(strip_bytes).enumerate().try_for_each_init(
            || (Vec::new(), Vec::new()),
            |(horiz, acc), (strip_idx, out_strip)| process_strip(strip_idx, out_strip, horiz, acc),
        )
    } else {
        let (mut horiz, mut acc) = (Vec::new(), Vec::new());
        out.chunks_mut(strip_bytes)
            .enumerate()
            .try_for_each(|(strip_idx, out_strip)| process_strip(strip_idx, out_strip, &mut horiz, &mut acc))
    };

    result.ok()?;
    Some(DecodedImage::from_rgba_with_alpha(w as u32, h as u32, out, image.has_alpha()).expect("buffer size matches"))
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

#[inline]
fn saturate(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_uniform_resize_does_not_pass_upscale_to_area() {
        let img = DecodedImage::from_rgba(400, 200, vec![120; 400 * 200 * 4]).unwrap();
        for level in 0..=4 {
            let out = scale_level(&img, 200, 400, level);
            assert_eq!((out.width(), out.height()), (200, 400));
            assert!(out.rgba().chunks_exact(4).all(|p| p == [120, 120, 120, 120]), "level {level} produced wrong pixel");
        }
    }

    #[test]
    fn cancelable_scale_aborts_on_generation_change() {
        let img = DecodedImage::from_rgba(200, 200, vec![200; 200 * 200 * 4]).unwrap();
        let gen = AtomicU64::new(2);
        assert!(scale_level_cancelable(&img, 100, 100, 3, (&gen, 1)).is_none());
        assert!(scale_level_cancelable(&img, 100, 100, 3, (&gen, 2)).is_some());
    }
}
