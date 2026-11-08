//! Static image decode for the qimgv Rust port.
//!
//! M1 decodes JPEG and PNG through `image` 0.25, applies the EXIF orientation and enforces
//! the `memoryAllocationLimit` byte cap before the full raster is allocated. Extended formats
//! (JXL, AVIF, HEIF, RAW, animation) belong to the same lane in M7.

pub mod edit;
pub mod exif_info;
pub mod save;
pub mod scale;
pub mod thumbnail;

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::{ImageError, ImageFormat, ImageReader, RgbaImage, imageops};
use qimgv_core::{DecodeError, DecodedImage, ImageDecoder};

/// Default value of upstream's `memoryAllocationLimit` setting, in MiB.
pub const DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB: u64 = 1024;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_EXIF_BYTES: u32 = 1024 * 1024;

/// Decoder for the still formats M1 supports.
#[derive(Debug, Default, Clone, Copy)]
pub struct StaticDecoder;

impl StaticDecoder {
    pub fn new() -> Self {
        Self
    }
}

impl ImageDecoder for StaticDecoder {
    fn decode(&self, path: &Path, max_allocation_bytes: u64) -> Result<DecodedImage, DecodeError> {
        let (format, width, height) = probe(path)?;
        let required = u64::from(width) * u64::from(height) * 4;
        if required > max_allocation_bytes {
            return Err(DecodeError::AllocationLimitExceeded {
                path: path.to_path_buf(),
                required_bytes: required,
                limit_bytes: max_allocation_bytes,
            });
        }

        let mut limits = image::Limits::default();
        limits.max_alloc = Some(max_allocation_bytes);
        let mut reader = ImageReader::open(path)
            .map_err(|error| DecodeError::io(path, &error))?
            .with_guessed_format()
            .map_err(|error| DecodeError::io(path, &error))?;
        reader.limits(limits);
        let decoded = reader.decode().map_err(|error| map_image_error(path, &error, required, max_allocation_bytes))?;
        let raster = decoded.into_rgba8();

        let orientation = read_orientation(path, format).unwrap_or(1);
        let raster = apply_orientation(raster, orientation);

        let (width, height) = raster.dimensions();
        DecodedImage::from_rgba(width, height, raster.into_raw())
            .ok_or_else(|| DecodeError::corrupt(path, "decoded buffer does not match its dimensions"))
    }
}

/// Reads the format and dimensions from the file header without decoding pixels.
fn probe(path: &Path) -> Result<(ImageFormat, u32, u32), DecodeError> {
    let reader = ImageReader::open(path)
        .map_err(|error| DecodeError::io(path, &error))?
        .with_guessed_format()
        .map_err(|error| DecodeError::io(path, &error))?;
    let format = reader.format().ok_or_else(|| DecodeError::UnsupportedFormat {
        path: path.to_path_buf(),
        format: "unknown".to_owned(),
    })?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return Err(DecodeError::UnsupportedFormat {
            path: path.to_path_buf(),
            format: format.to_mime_type().to_owned(),
        });
    }
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| map_image_error(path, &error, 0, 0))?;
    Ok((format, width, height))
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

/// Reads EXIF orientation (tag 0x0112). A missing or unreadable EXIF block means upright.
fn read_orientation(path: &Path, format: ImageFormat) -> Option<u16> {
    let exif = match format {
        ImageFormat::Jpeg => {
            let file = File::open(path).ok()?;
            let mut reader = BufReader::new(file);
            exif::Reader::new().read_from_container(&mut reader).ok()?
        }
        ImageFormat::Png => {
            let raw = png_exif_chunk(path)?;
            exif::Reader::new().read_raw(raw).ok()?
        }
        _ => return None,
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
        .value
        .get_uint(0)
        .and_then(|value| u16::try_from(value).ok())
}

/// Returns the payload of the PNG `eXIf` chunk, which holds a raw TIFF block.
fn png_exif_chunk(path: &Path) -> Option<Vec<u8>> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut signature = [0u8; 8];
    file.read_exact(&mut signature).ok()?;
    if &signature != PNG_SIGNATURE {
        return None;
    }
    loop {
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = &header[4..8];
        if kind == b"eXIf" {
            if length > MAX_EXIF_BYTES {
                return None;
            }
            let mut data = vec![0u8; length as usize];
            file.read_exact(&mut data).ok()?;
            return Some(data);
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None;
        }
        // Skip the chunk data and its CRC.
        let skip = u64::from(length) + 4;
        std::io::copy(&mut (&mut file).take(skip), &mut std::io::sink()).ok()?;
    }
}

/// Applies the eight EXIF orientation values. Matches upstream, which rotates the decoded
/// raster before display (`qimgv/sourcecontainers/imagestatic.cpp:47`).
fn apply_orientation(image: RgbaImage, orientation: u16) -> RgbaImage {
    match orientation {
        2 => imageops::flip_horizontal(&image),
        3 => imageops::rotate180(&image),
        4 => imageops::flip_vertical(&image),
        5 => imageops::flip_horizontal(&imageops::rotate90(&image)),
        6 => imageops::rotate90(&image),
        7 => imageops::flip_vertical(&imageops::rotate90(&image)),
        8 => imageops::rotate270(&image),
        _ => image,
    }
}
