//! Format detection and the decoders beyond JPEG and PNG (M7): the `image` crate's raster
//! formats, JPEG XL (`jxl-oxide`), AVIF and HEIF (`libheif-rs`), SVG (`resvg`), camera
//! RAW (`rawler`), and frame lists for animated GIF, WebP, APNG and JPEG XL.
//! `DocumentInfo` (`upstream/qimgv/sourcecontainers/documentinfo.cpp:80-112`) decides
//! still versus animated the same way; animated JPEG XL is refused unless `jxlAnimation`.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::{AnimationDecoder, ImageDecoder as _, ImageFormat};
use qimgv_core::{DecodeError, DecodedImage};

/// How a file is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Raster(ImageFormat),
    Jxl,
    Heif,
    Svg,
    Raw,
}

/// One frame of an animation with its display time.
#[derive(Debug, Clone)]
pub struct Frame {
    pub image: DecodedImage,
    pub delay_ms: u32,
}

/// Result of single-pass animation-or-still decode.
pub(crate) enum DecodedMedia {
    Animated(Vec<Frame>),
    Still(DecodedImage),
    FallbackRaster(ImageFormat),
}

/// Content sniffing first (as Qt's mime detection does), the extension as a fallback.
pub fn detect(path: &Path) -> Option<Kind> {
    let mut head = [0u8; 32];
    let n = File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let head = &head[..n];
    if head.starts_with(&[0xff, 0x0a]) || head.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
        return Some(Kind::Jxl);
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if [&b"avif"[..], b"avis", b"heic", b"heix", b"hevc", b"heim", b"heis", b"mif1", b"msf1"].contains(&brand) {
            return Some(Kind::Heif);
        }
    }
    if let Ok(format) = image::guess_format(head) {
        // TIFF magic also starts many RAW files; the extension decides between them.
        if format != ImageFormat::Tiff || !is_raw_name(path) {
            return Some(Kind::Raster(format));
        }
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "svg" | "svgz" => Some(Kind::Svg),
        "jxl" => Some(Kind::Jxl),
        "avif" | "heic" | "heif" => Some(Kind::Heif),
        _ if is_raw_name(path) => Some(Kind::Raw),
        _ => ImageFormat::from_extension(&ext).map(Kind::Raster),
    }
}

fn is_raw_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| qimgv_core::RAW_EXTENSIONS.iter().any(|r| r.eq_ignore_ascii_case(e)))
}

fn rgba(path: &Path, width: u32, height: u32, data: Vec<u8>) -> Result<DecodedImage, DecodeError> {
    DecodedImage::from_rgba(width, height, data)
        .ok_or_else(|| DecodeError::corrupt(path, "decoded buffer does not match its dimensions"))
}

fn rgba_with_alpha(
    path: &Path,
    width: u32,
    height: u32,
    data: Vec<u8>,
    has_alpha: bool,
) -> Result<DecodedImage, DecodeError> {
    DecodedImage::from_rgba_with_alpha(width, height, data, has_alpha)
        .ok_or_else(|| DecodeError::corrupt(path, "decoded buffer does not match its dimensions"))
}

fn check_limit(path: &Path, bytes: u64, limit: u64) -> Result<(), DecodeError> {
    if bytes > limit {
        return Err(DecodeError::AllocationLimitExceeded {
            path: path.to_path_buf(),
            required_bytes: bytes,
            limit_bytes: limit,
        });
    }
    Ok(())
}

/// Animation frames for animated GIF, WebP, APNG and (with `jxl_animation`) JPEG XL.
/// `Ok(None)` means the file is a still image. The total decoded size of all frames counts
/// against `limit`.
pub fn decode_animation(path: &Path, limit: u64, jxl_animation: bool) -> Result<Option<Vec<Frame>>, DecodeError> {
    let Some(kind) = detect(path) else {
        return Ok(None);
    };
    match decode_animation_or_still(path, kind, limit, jxl_animation)? {
        DecodedMedia::Animated(frames) => Ok(Some(frames)),
        DecodedMedia::Still(_) | DecodedMedia::FallbackRaster(_) => Ok(None),
    }
}

pub(crate) fn decode_animation_or_still(
    path: &Path,
    kind: Kind,
    limit: u64,
    jxl_animation: bool,
) -> Result<DecodedMedia, DecodeError> {
    let io = |e: std::io::Error| DecodeError::io(path, &e);
    let mut img_limits = image::Limits::default();
    img_limits.max_alloc = Some(limit);

    let frames: Vec<image::Frame> = match kind {
        Kind::Raster(ImageFormat::Gif) => {
            let mut decoder = image::codecs::gif::GifDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            let (w, h) = decoder.dimensions();
            check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
            decoder.set_limits(img_limits).map_err(|_| DecodeError::AllocationLimitExceeded {
                path: path.to_path_buf(),
                required_bytes: u64::from(w) * u64::from(h) * 4,
                limit_bytes: limit,
            })?;
            collect(path, decoder.into_frames(), limit)?
        }
        Kind::Raster(ImageFormat::WebP) => {
            let decoder = image::codecs::webp::WebPDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            if !decoder.has_animation() {
                return Ok(DecodedMedia::FallbackRaster(ImageFormat::WebP));
            }
            let (w, h) = decoder.dimensions();
            check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
            collect(path, decoder.into_frames(), limit)?
        }
        Kind::Raster(ImageFormat::Png) => {
            let mut decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            if !decoder.is_apng().unwrap_or(false) {
                return Ok(DecodedMedia::FallbackRaster(ImageFormat::Png));
            }
            let (w, h) = decoder.dimensions();
            check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
            decoder.set_limits(img_limits).map_err(|_| DecodeError::AllocationLimitExceeded {
                path: path.to_path_buf(),
                required_bytes: u64::from(w) * u64::from(h) * 4,
                limit_bytes: limit,
            })?;
            let apng = decoder.apng().map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            collect(path, apng.into_frames(), limit)?
        }
        Kind::Jxl => return jxl_decode_once(path, limit, jxl_animation),
        Kind::Raster(fmt) => return Ok(DecodedMedia::FallbackRaster(fmt)),
        _ => return Ok(DecodedMedia::Still(decode_special_kind(path, kind, limit)?)),
    };
    if frames.len() < 2 {
        // Still GIF/APNG/WebP: return the already-decoded single frame instead of decoding again.
        if let Some(frame) = frames.into_iter().next() {
            let buffer = frame.into_buffer();
            let (w, h) = buffer.dimensions();
            return Ok(DecodedMedia::Still(rgba(path, w, h, buffer.into_raw())?));
        }
        return match kind {
            Kind::Raster(fmt) => Ok(DecodedMedia::FallbackRaster(fmt)),
            _ => Err(DecodeError::corrupt(path, "no frames decoded")),
        };
    }
    let out = frames
        .into_iter()
        .map(|frame| {
            let (num, den) = frame.delay().numer_denom_ms();
            let delay_ms = num.checked_div(den).unwrap_or(0);
            let buffer = frame.into_buffer();
            let (w, h) = buffer.dimensions();
            Ok(Frame { image: rgba(path, w, h, buffer.into_raw())?, delay_ms })
        })
        .collect::<Result<Vec<_>, DecodeError>>()?;
    Ok(DecodedMedia::Animated(out))
}

fn collect(path: &Path, frames: image::Frames<'_>, limit: u64) -> Result<Vec<image::Frame>, DecodeError> {
    let mut out = Vec::new();
    let mut total = 0u64;
    for frame in frames {
        let frame = frame.map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
        let (w, h) = frame.buffer().dimensions();
        total += u64::from(w) * u64::from(h) * 4;
        check_limit(path, total, limit)?;
        out.push(frame);
    }
    Ok(out)
}

fn jxl_open(path: &Path) -> Result<jxl_oxide::JxlImage, DecodeError> {
    jxl_oxide::JxlImage::builder()
        .open(path)
        .map_err(|e| DecodeError::corrupt(path, e.to_string()))
}

fn jxl_render(path: &Path, image: &jxl_oxide::JxlImage, index: usize) -> Result<DecodedImage, DecodeError> {
    let render = image.render_frame(index).map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
    let mut stream = render.stream();
    let (w, h, channels) = (stream.width(), stream.height(), stream.channels() as usize);
    let pixels = w as usize * h as usize;
    let mut buf = vec![0u8; pixels * channels];
    stream.write_to_buffer(&mut buf);
    match channels {
        4 => rgba(path, w, h, buf),
        3 => {
            let mut data = Vec::with_capacity(pixels * 4);
            for p in buf.chunks_exact(3) {
                data.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
            rgba_with_alpha(path, w, h, data, false)
        }
        2 => {
            let mut data = Vec::with_capacity(pixels * 4);
            for p in buf.chunks_exact(2) {
                data.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
            rgba(path, w, h, data)
        }
        1 => {
            let mut data = Vec::with_capacity(pixels * 4);
            for &g in &buf {
                data.extend_from_slice(&[g, g, g, 255]);
            }
            rgba_with_alpha(path, w, h, data, false)
        }
        n => Err(DecodeError::corrupt(path, format!("{n} channels"))),
    }
}

fn jxl_decode_once(path: &Path, limit: u64, jxl_animation: bool) -> Result<DecodedMedia, DecodeError> {
    let image = jxl_open(path)?;
    let count = image.num_loaded_keyframes();
    let frame_bytes = u64::from(image.width()) * u64::from(image.height()) * 4;
    if count < 2 {
        check_limit(path, frame_bytes, limit)?;
        return Ok(DecodedMedia::Still(jxl_render(path, &image, 0)?));
    }
    if !jxl_animation {
        // DocumentInfo: "animated jxl is off; skipping file".
        return Err(DecodeError::UnsupportedFormat {
            path: path.to_path_buf(),
            format: "animated JPEG XL (jxlAnimation is off)".to_owned(),
        });
    }
    check_limit(path, frame_bytes * count as u64, limit)?;
    let tps = image
        .image_header()
        .metadata
        .animation
        .as_ref()
        .map_or(1000.0, |a| f64::from(a.tps_numerator) / f64::from(a.tps_denominator.max(1)));
    let frames = (0..count)
        .map(|i| {
            let ticks = image.frame_header(i).map_or(0, |h| h.duration);
            Ok(Frame { image: jxl_render(path, &image, i)?, delay_ms: (f64::from(ticks) * 1000.0 / tps) as u32 })
        })
        .collect::<Result<Vec<_>, DecodeError>>()?;
    Ok(DecodedMedia::Animated(frames))
}

/// Stills for the formats outside the `image` crate. `None` for raster formats, which the
/// caller decodes with orientation handling.
pub fn decode_special(path: &Path, limit: u64) -> Option<Result<DecodedImage, DecodeError>> {
    let kind = detect(path)?;
    if matches!(kind, Kind::Raster(_)) {
        return None;
    }
    Some(decode_special_kind(path, kind, limit))
}

pub(crate) fn decode_special_kind(path: &Path, kind: Kind, limit: u64) -> Result<DecodedImage, DecodeError> {
    match kind {
        Kind::Raster(fmt) => crate::decode_raster(path, Some(fmt), limit),
        Kind::Jxl => jxl_open(path).and_then(|image| {
            check_limit(path, u64::from(image.width()) * u64::from(image.height()) * 4, limit)?;
            jxl_render(path, &image, 0)
        }),
        Kind::Heif => decode_heif(path, limit),
        Kind::Svg => decode_svg_sized(path, SVG_MIN_EDGE, limit),
        Kind::Raw => decode_raw(path, limit),
    }
}

/// Fast thumbnail-source decoder for formats where full-resolution decode is unnecessarily
/// expensive: rasterizes SVGs directly at `target_size` (not 2048px) and extracts embedded
/// JPEG previews from camera RAW files instead of full software Bayer demosaicing.
/// Returns `Some(Ok((preview, original_width, original_height)))` on fast path, or `None`
/// to fall through to normal decoding.
pub(crate) fn decode_thumbnail_fast(
    path: &Path,
    target_size: u32,
    limit: u64,
) -> Option<Result<(DecodedImage, u32, u32), DecodeError>> {
    match detect(path)? {
        Kind::Svg => {
            let result = decode_svg_thumbnail(path, target_size, limit);
            Some(result)
        }
        Kind::Raw => decode_raw_preview(path, limit).map(Ok),
        _ => None,
    }
}

fn decode_heif(path: &Path, limit: u64) -> Result<DecodedImage, DecodeError> {
    use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
    let corrupt = |e: libheif_rs::HeifError| DecodeError::corrupt(path, e.to_string());
    let ctx = HeifContext::read_from_file(&path.to_string_lossy()).map_err(corrupt)?;
    let handle = ctx.primary_image_handle().map_err(corrupt)?;
    check_limit(path, u64::from(handle.width()) * u64::from(handle.height()) * 4, limit)?;
    let has_alpha_channel = handle.has_alpha_channel();
    // libheif applies the container's rotation, mirroring and cropping while decoding.
    let image = LibHeif::new()
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
        .map_err(corrupt)?;
    let plane = image.planes().interleaved.ok_or_else(|| DecodeError::corrupt(path, "no interleaved plane"))?;
    let (w, h) = (plane.width, plane.height);
    let row = w as usize * 4;
    let mut data = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        data.extend_from_slice(&plane.data[y * plane.stride..y * plane.stride + row]);
    }
    if has_alpha_channel {
        rgba(path, w, h, data)
    } else {
        rgba_with_alpha(path, w, h, data, false)
    }
}

/// Longest side SVGs are rasterized to when their own size is smaller, so zooming stays
/// sharp; qimgv rasterizes through QtSvg as well.
const SVG_MIN_EDGE: f32 = 2048.0;

fn unpremultiply_in_place(data: &mut [u8]) -> bool {
    let mut has_alpha = false;
    for p in data.chunks_exact_mut(4) {
        let a = p[3];
        if a == 255 {
            continue;
        }
        has_alpha = true;
        if a == 0 {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
        } else {
            let a16 = u16::from(a);
            let half = a16 / 2;
            p[0] = ((u16::from(p[0]) * 255 + half) / a16) as u8;
            p[1] = ((u16::from(p[1]) * 255 + half) / a16) as u8;
            p[2] = ((u16::from(p[2]) * 255 + half) / a16) as u8;
        }
    }
    has_alpha
}

fn decode_svg_sized(path: &Path, min_edge: f32, limit: u64) -> Result<DecodedImage, DecodeError> {
    let data = std::fs::read(path).map_err(|e| DecodeError::io(path, &e))?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default())
        .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
    let size = tree.size();
    let max_dim = size.width().max(size.height()).max(1.0);
    let scale = (min_edge / max_dim).max(1.0);
    let (w, h) = ((size.width() * scale).ceil().max(1.0) as u32, (size.height() * scale).ceil().max(1.0) as u32);
    check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| DecodeError::corrupt(path, "empty SVG"))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let (pw, ph) = (pixmap.width(), pixmap.height());
    let mut raw = pixmap.take();
    let has_alpha = unpremultiply_in_place(&mut raw);
    rgba_with_alpha(path, pw, ph, raw, has_alpha)
}

fn decode_svg_thumbnail(path: &Path, target_size: u32, limit: u64) -> Result<(DecodedImage, u32, u32), DecodeError> {
    let data = std::fs::read(path).map_err(|e| DecodeError::io(path, &e))?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default())
        .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
    let size = tree.size();
    let max_dim = size.width().max(size.height()).max(1.0);
    let full_scale = (SVG_MIN_EDGE / max_dim).max(1.0);
    let (ow, oh) = (
        (size.width() * full_scale).ceil().max(1.0) as u32,
        (size.height() * full_scale).ceil().max(1.0) as u32,
    );
    // Rasterize directly near `target_size` (with 2x ceiling for square crop headroom).
    let thumb_edge = (target_size.max(16) * 2) as f32;
    let scale = thumb_edge / max_dim;
    let (w, h) = ((size.width() * scale).ceil().max(1.0) as u32, (size.height() * scale).ceil().max(1.0) as u32);
    check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| DecodeError::corrupt(path, "empty SVG"))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let (pw, ph) = (pixmap.width(), pixmap.height());
    let mut raw = pixmap.take();
    let has_alpha = unpremultiply_in_place(&mut raw);
    let image = rgba_with_alpha(path, pw, ph, raw, has_alpha)?;
    Ok((image, ow, oh))
}

fn decode_raw_preview(path: &Path, limit: u64) -> Option<(DecodedImage, u32, u32)> {
    let rawfile = rawler::rawsource::RawSource::new(path).ok()?;
    let decoder = rawler::get_decoder(&rawfile).ok()?;
    let params = rawler::decoders::RawDecodeParams::default();
    let preview = decoder
        .preview_image(&rawfile, &params)
        .ok()
        .flatten()
        .or_else(|| decoder.thumbnail_image(&rawfile, &params).ok().flatten())?;
    let (pw, ph) = (preview.width(), preview.height());
    if u64::from(pw) * u64::from(ph) * 4 > limit {
        return None;
    }
    let buffer = preview.into_rgba8();
    let (w, h) = buffer.dimensions();
    let image = DecodedImage::from_rgba_with_alpha(w, h, buffer.into_raw(), false)?;
    Some((image, w, h))
}

fn decode_raw(path: &Path, limit: u64) -> Result<DecodedImage, DecodeError> {
    let corrupt = |e: rawler::RawlerError| DecodeError::corrupt(path, e.to_string());
    let raw = rawler::decode_file(path).map_err(corrupt)?;
    check_limit(path, raw.width as u64 * raw.height as u64 * 4, limit)?;
    let developed = rawler::imgop::develop::RawDevelop::default()
        .develop_intermediate(&raw)
        .map_err(corrupt)?
        .to_dynamic_image()
        .ok_or_else(|| DecodeError::corrupt(path, "RAW develop produced no image"))?;
    let buffer = developed.into_rgba8();
    let (w, h) = buffer.dimensions();
    rgba_with_alpha(path, w, h, buffer.into_raw(), false)
}
