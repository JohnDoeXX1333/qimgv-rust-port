//! Static image decode for the qimgv Rust port.
//!
//! Raster formats go through `image` 0.25 with EXIF orientation (JPEG, PNG, TIFF, WebP) and
//! the `memoryAllocationLimit` byte cap checked before the full raster is allocated; JPEG XL,
//! AVIF/HEIF, SVG and RAW go through `formats`.

pub mod edit;
pub mod exif_info;
pub mod formats;
pub mod save;
pub mod scale;
pub mod thumbnail;

use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;

use image::{ImageError, ImageFormat, ImageReader, RgbaImage, imageops};
use qimgv_core::{DecodeError, DecodedImage, ImageDecoder};

/// Default value of upstream's `memoryAllocationLimit` setting, in MiB.
pub const DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB: u64 = 1024;

/// Decoder for still formats.
#[derive(Debug, Default, Clone, Copy)]
pub struct StaticDecoder;

impl StaticDecoder {
    pub fn new() -> Self {
        Self
    }
}

impl ImageDecoder for StaticDecoder {
    fn decode(&self, path: &Path, max_allocation_bytes: u64) -> Result<DecodedImage, DecodeError> {
        let kind = formats::detect(path);
        match kind {
            Some(formats::Kind::Raster(format)) => {
                decode_raster(path, Some(format), max_allocation_bytes)
            }
            Some(_) => formats::decode_special_kind(path, kind.unwrap(), max_allocation_bytes),
            None => decode_raster(path, None, max_allocation_bytes),
        }
    }
}

/// Decodes a file once, returning both the first frame and (for animated GIF/WebP/APNG/JXL)
/// the full frame sequence. Avoids double-decoding still GIFs and double-opening JXLs/PNGs.
pub fn decode_with_animation(
    path: &Path,
    max_allocation_bytes: u64,
    jxl_animation: bool,
) -> Result<(DecodedImage, Option<Vec<formats::Frame>>), DecodeError> {
    let kind = formats::detect(path);
    match kind {
        Some(formats::Kind::Raster(ImageFormat::Gif | ImageFormat::WebP | ImageFormat::Png))
        | Some(formats::Kind::Jxl) => {
            match formats::decode_animation_or_still(path, kind.unwrap(), max_allocation_bytes, jxl_animation)? {
                formats::DecodedMedia::Animated(frames) => {
                    let first = frames[0].image.clone();
                    Ok((first, Some(frames)))
                }
                formats::DecodedMedia::Still(image) => Ok((image, None)),
                formats::DecodedMedia::FallbackRaster(fmt) => {
                    let image = decode_raster(path, Some(fmt), max_allocation_bytes)?;
                    Ok((image, None))
                }
            }
        }
        Some(formats::Kind::Raster(format)) => {
            let image = decode_raster(path, Some(format), max_allocation_bytes)?;
            Ok((image, None))
        }
        Some(special) => {
            let image = formats::decode_special_kind(path, special, max_allocation_bytes)?;
            Ok((image, None))
        }
        None => {
            let image = decode_raster(path, None, max_allocation_bytes)?;
            Ok((image, None))
        }
    }
}

/// Single-open raster decode: probes dimensions, enforces `max_allocation_bytes`, decodes,
/// and seeks back on the same `BufReader<File>` to read EXIF orientation (JPEG/PNG/TIFF/WebP).
pub(crate) fn decode_raster(
    path: &Path,
    known_format: Option<ImageFormat>,
    max_allocation_bytes: u64,
) -> Result<DecodedImage, DecodeError> {
    let file = File::open(path).map_err(|error| DecodeError::io(path, &error))?;
    let mut reader = BufReader::new(file);

    let mut img_reader = ImageReader::new(&mut reader);
    if let Some(format) = known_format {
        img_reader.set_format(format);
    } else {
        img_reader = img_reader
            .with_guessed_format()
            .map_err(|error| DecodeError::io(path, &error))?;
    }
    let format = img_reader.format().ok_or_else(|| DecodeError::UnsupportedFormat {
        path: path.to_path_buf(),
        format: "unknown".to_owned(),
    })?;

    let (width, height) = img_reader
        .into_dimensions()
        .map_err(|error| map_image_error(path, &error, 0, max_allocation_bytes))?;
    let required = u64::from(width) * u64::from(height) * 4;
    if required > max_allocation_bytes {
        return Err(DecodeError::AllocationLimitExceeded {
            path: path.to_path_buf(),
            required_bytes: required,
            limit_bytes: max_allocation_bytes,
        });
    }

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|error| DecodeError::io(path, &error))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_allocation_bytes);
    let mut decode_reader = ImageReader::with_format(&mut reader, format);
    decode_reader.limits(limits);
    let decoded = decode_reader
        .decode()
        .map_err(|error| map_image_error(path, &error, required, max_allocation_bytes))?;
    let color_has_alpha = decoded.color().has_alpha();
    let raster = decoded.into_rgba8();

    let orientation = if matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Tiff | ImageFormat::WebP
    ) {
        if reader.seek(SeekFrom::Start(0)).is_ok() {
            read_orientation_from_reader(&mut reader).unwrap_or(1)
        } else {
            1
        }
    } else {
        1
    };
    let raster = apply_orientation(raster, orientation);

    let (width, height) = raster.dimensions();
    let raw = raster.into_raw();
    let has_alpha = color_has_alpha && raw.chunks_exact(4).any(|p| p[3] != 255);
    DecodedImage::from_rgba_with_alpha(width, height, raw, has_alpha)
        .ok_or_else(|| DecodeError::corrupt(path, "decoded buffer does not match its dimensions"))
}

fn map_image_error(path: &Path, error: &ImageError, required: u64, limit: u64) -> DecodeError {
    match error {
        ImageError::IoError(io) => DecodeError::io(path, io),
        ImageError::Limits(_) => DecodeError::AllocationLimitExceeded {
            path: path.to_path_buf(),
            required_bytes: required,
            limit_bytes: limit,
        },
        ImageError::Unsupported(_) => DecodeError::UnsupportedFormat {
            path: path.to_path_buf(),
            format: "unsupported by the decoder".to_owned(),
        },
        _ => DecodeError::corrupt(path, error.to_string()),
    }
}

/// Reads EXIF orientation (tag 0x0112) from JPEG, PNG (pre- or post-IDAT `eXIf`), TIFF, or
/// WebP via `kamadak-exif`. A missing or unreadable EXIF block means upright.
fn read_orientation_from_reader<R: std::io::BufRead + std::io::Seek>(reader: &mut R) -> Option<u16> {
    let exif = exif::Reader::new().read_from_container(reader).ok()?;
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
        .value
        .get_uint(0)
        .and_then(|value| u16::try_from(value).ok())
}

/// Applies the eight EXIF orientation values. Matches upstream, which rotates the decoded
/// raster before display (`qimgv/sourcecontainers/imagestatic.cpp:47`).
fn apply_orientation(image: RgbaImage, orientation: u16) -> RgbaImage {
    match orientation {
        2 => imageops::flip_horizontal(&image),
        3 => imageops::rotate180(&image),
        4 => imageops::flip_vertical(&image),
        5 => transpose_image(&image),
        6 => imageops::rotate90(&image),
        7 => transverse_image(&image),
        8 => imageops::rotate270(&image),
        _ => image,
    }
}

/// Single-pass EXIF orientation 5 (rotate90 + flip_horizontal = transpose).
fn transpose_image(image: &RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    let mut out = RgbaImage::new(h, w);
    for y in 0..h {
        for x in 0..w {
            out.put_pixel(y, x, *image.get_pixel(x, y));
        }
    }
    out
}

/// Single-pass EXIF orientation 7 (rotate90 + flip_vertical = transverse).
fn transverse_image(image: &RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    let mut out = RgbaImage::new(h, w);
    for y in 0..h {
        for x in 0..w {
            out.put_pixel(h - 1 - y, w - 1 - x, *image.get_pixel(x, y));
        }
    }
    out
}
