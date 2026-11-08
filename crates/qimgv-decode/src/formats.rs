//! Format detection and the decoders beyond JPEG and PNG (M7): the `image` crate's raster
//! formats, JPEG XL (`jxl-oxide`), AVIF and HEIF (`libheif-rs`), SVG (`resvg`), camera
//! RAW (`rawler`), and frame lists for animated GIF, WebP, APNG and JPEG XL.
//! `DocumentInfo` (`upstream/qimgv/sourcecontainers/documentinfo.cpp:80-112`) decides
//! still versus animated the same way; animated JPEG XL is refused unless `jxlAnimation`.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::{AnimationDecoder, ImageFormat};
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
    let io = |e: std::io::Error| DecodeError::io(path, &e);
    let frames: Vec<image::Frame> = match detect(path) {
        Some(Kind::Raster(ImageFormat::Gif)) => {
            let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            collect(path, decoder.into_frames(), limit)?
        }
        Some(Kind::Raster(ImageFormat::WebP)) => {
            let decoder = image::codecs::webp::WebPDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            if !decoder.has_animation() {
                return Ok(None);
            }
            collect(path, decoder.into_frames(), limit)?
        }
        Some(Kind::Raster(ImageFormat::Png)) => {
            let decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path).map_err(io)?))
                .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            if !decoder.is_apng().unwrap_or(false) {
                return Ok(None);
            }
            let apng = decoder.apng().map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
            collect(path, apng.into_frames(), limit)?
        }
        Some(Kind::Jxl) => return jxl_frames(path, limit, jxl_animation),
        _ => return Ok(None),
    };
    if frames.len() < 2 {
        return Ok(None);
    }
    frames
        .into_iter()
        .map(|frame| {
            let (num, den) = frame.delay().numer_denom_ms();
            let delay_ms = num.checked_div(den).unwrap_or(0);
            let buffer = frame.into_buffer();
            let (w, h) = buffer.dimensions();
            Ok(Frame { image: rgba(path, w, h, buffer.into_raw())?, delay_ms })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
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
    let mut buf = vec![0u8; w as usize * h as usize * channels];
    stream.write_to_buffer(&mut buf);
    let data = match channels {
        4 => buf,
        3 => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        2 => buf.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        1 => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        n => return Err(DecodeError::corrupt(path, format!("{n} channels"))),
    };
    rgba(path, w, h, data)
}

fn jxl_frames(path: &Path, limit: u64, jxl_animation: bool) -> Result<Option<Vec<Frame>>, DecodeError> {
    let image = jxl_open(path)?;
    let count = image.num_loaded_keyframes();
    if count < 2 {
        return Ok(None);
    }
    if !jxl_animation {
        // DocumentInfo: "animated jxl is off; skipping file".
        return Err(DecodeError::UnsupportedFormat {
            path: path.to_path_buf(),
            format: "animated JPEG XL (jxlAnimation is off)".to_owned(),
        });
    }
    let frame_bytes = u64::from(image.width()) * u64::from(image.height()) * 4;
    check_limit(path, frame_bytes * count as u64, limit)?;
    let tps = image
        .image_header()
        .metadata
        .animation
        .as_ref()
        .map_or(1000.0, |a| f64::from(a.tps_numerator) / f64::from(a.tps_denominator.max(1)));
    (0..count)
        .map(|i| {
            let ticks = image.frame_header(i).map_or(0, |h| h.duration);
            Ok(Frame { image: jxl_render(path, &image, i)?, delay_ms: (f64::from(ticks) * 1000.0 / tps) as u32 })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Stills for the formats outside the `image` crate. `None` for raster formats, which the
/// caller decodes with orientation handling.
pub fn decode_special(path: &Path, limit: u64) -> Option<Result<DecodedImage, DecodeError>> {
    Some(match detect(path)? {
        Kind::Raster(_) => return None,
        Kind::Jxl => jxl_open(path).and_then(|image| {
            check_limit(path, u64::from(image.width()) * u64::from(image.height()) * 4, limit)?;
            jxl_render(path, &image, 0)
        }),
        Kind::Heif => decode_heif(path, limit),
        Kind::Svg => decode_svg(path, limit),
        Kind::Raw => decode_raw(path, limit),
    })
}

fn decode_heif(path: &Path, limit: u64) -> Result<DecodedImage, DecodeError> {
    use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
    let corrupt = |e: libheif_rs::HeifError| DecodeError::corrupt(path, e.to_string());
    let ctx = HeifContext::read_from_file(&path.to_string_lossy()).map_err(corrupt)?;
    let handle = ctx.primary_image_handle().map_err(corrupt)?;
    check_limit(path, u64::from(handle.width()) * u64::from(handle.height()) * 4, limit)?;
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
    rgba(path, w, h, data)
}

/// Longest side SVGs are rasterized to when their own size is smaller, so zooming stays
/// sharp; qimgv rasterizes through QtSvg as well.
const SVG_MIN_EDGE: f32 = 2048.0;

fn decode_svg(path: &Path, limit: u64) -> Result<DecodedImage, DecodeError> {
    let data = std::fs::read(path).map_err(|e| DecodeError::io(path, &e))?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default())
        .map_err(|e| DecodeError::corrupt(path, e.to_string()))?;
    let size = tree.size();
    let scale = (SVG_MIN_EDGE / size.width().max(size.height())).max(1.0);
    let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
    check_limit(path, u64::from(w) * u64::from(h) * 4, limit)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1))
        .ok_or_else(|| DecodeError::corrupt(path, "empty SVG"))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    // tiny-skia stores premultiplied RGBA.
    let data = pixmap
        .data()
        .chunks(4)
        .flat_map(|p| {
            let a = p[3];
            if a == 0 {
                [0, 0, 0, 0]
            } else {
                let un = |c: u8| ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)) as u8;
                [un(p[0]), un(p[1]), un(p[2]), a]
            }
        })
        .collect();
    rgba(path, pixmap.width(), pixmap.height(), data)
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
    rgba(path, w, h, buffer.into_raw())
}
