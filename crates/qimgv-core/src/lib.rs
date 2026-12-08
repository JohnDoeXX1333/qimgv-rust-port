//! Shared types and contracts for the qimgv Rust port.
//!
//! Lane crates depend on this crate only. It holds the action registry, the raster type that
//! decode produces and the viewer consumes, and the two traits that separate the binary from
//! the decode and directory lanes. It must stay free of GTK and of file-system policy.

pub mod action;

pub use action::{Action, UnknownAction};

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Zero-copy shared RGBA8 pixel buffer backed by `Arc<Vec<u8>>`.
/// Wrapping `Vec<u8>` directly avoids the full-buffer reallocation and copy that
/// `Arc::<[u8]>::from(Vec<u8>)` performs, while still implementing `AsRef<[u8]> + Send + 'static`
/// for zero-copy `glib::Bytes::from_owned(...)`.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedRgba(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedRgba {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// A decoded, orientation-corrected image in RGBA8 order, rows top to bottom.
///
/// Decode applies the EXIF orientation before handing the raster to the viewer, matching
/// upstream's `ImageLib::exifRotated` step in `qimgv/sourcecontainers/imagestatic.cpp`.
/// Pixel bytes are stored in [`SharedRgba`] so cloning and handing buffers to GTK's
/// `GdkMemoryTexture` via `glib::Bytes::from_owned` is zero-copy.
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedImage {
    width: u32,
    height: u32,
    rgba: SharedRgba,
    has_alpha: bool,
}

impl DecodedImage {
    /// Builds an image, checking that the buffer length matches its dimensions and scanning
    /// for any non-opaque alpha channel off the UI thread.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let has_alpha = rgba.chunks_exact(4).any(|p| p[3] != 255);
        Self::from_rgba_with_alpha(width, height, rgba, has_alpha)
    }

    /// Builds an image with a known transparency flag, avoiding a full-image alpha scan when
    /// the source format cannot carry alpha (e.g. JPEG, RGB PNG, BMP, RAW).
    pub fn from_rgba_with_alpha(width: u32, height: u32, rgba: Vec<u8>, has_alpha: bool) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (rgba.len() == expected).then(|| Self {
            width,
            height,
            rgba: SharedRgba(Arc::new(rgba)),
            has_alpha,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Tightly packed RGBA8 pixels, `width * height * 4` bytes.
    #[inline]
    pub fn rgba(&self) -> &[u8] {
        self.rgba.as_ref()
    }

    /// Shared handle to the RGBA8 pixel buffer for zero-copy texture upload.
    #[inline]
    pub fn rgba_arc(&self) -> SharedRgba {
        self.rgba.clone()
    }

    /// Whether any pixel has `alpha < 255` (computed at decode time, O(1) to query).
    #[inline]
    pub fn has_alpha(&self) -> bool {
        self.has_alpha
    }

    /// Bytes held by the pixel buffer; used for the allocation limit report.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.rgba.0.len()
    }
}

impl fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.0.len())
            .finish()
    }
}

/// Decodes a file into an orientation-corrected RGBA8 raster.
///
/// Implementations must reject an image whose worst-case RGBA allocation exceeds
/// `max_allocation_bytes` before allocating the full buffer, matching upstream's
/// `QImageReader` allocation limit derived from `memoryAllocationLimit`.
pub trait ImageDecoder {
    fn decode(&self, path: &Path, max_allocation_bytes: u64) -> Result<DecodedImage, DecodeError>;
}

/// One file returned by a directory listing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DirectoryEntry {
    path: PathBuf,
    name: String,
}

impl DirectoryEntry {
    pub fn new(path: PathBuf, name: String) -> Self {
        Self { path, name }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Lists the navigable files of a directory in display order.
pub trait DirectorySource {
    fn list(&self, directory: &Path) -> Result<Vec<DirectoryEntry>, DirectoryError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Io {
        path: PathBuf,
        message: String,
    },
    UnsupportedFormat {
        path: PathBuf,
        format: String,
    },
    AllocationLimitExceeded {
        path: PathBuf,
        required_bytes: u64,
        limit_bytes: u64,
    },
    Corrupt {
        path: PathBuf,
        message: String,
    },
}

impl DecodeError {
    pub fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }

    pub fn corrupt(path: &Path, message: impl Into<String>) -> Self {
        Self::Corrupt {
            path: path.to_path_buf(),
            message: message.into(),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => write!(f, "cannot read {}: {message}", path.display()),
            Self::UnsupportedFormat { path, format } => {
                write!(f, "unsupported image format {format} for {}", path.display())
            }
            Self::AllocationLimitExceeded {
                path,
                required_bytes,
                limit_bytes,
            } => write!(
                f,
                "{} needs {} MiB, above the {} MiB decode limit",
                path.display(),
                required_bytes / (1024 * 1024),
                limit_bytes / (1024 * 1024)
            ),
            Self::Corrupt { path, message } => {
                write!(f, "cannot decode {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryError {
    Io { path: PathBuf, message: String },
    NotADirectory { path: PathBuf },
    Empty { path: PathBuf },
}

impl fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(f, "cannot list {}: {message}", path.display())
            }
            Self::NotADirectory { path } => write!(f, "{} is not a directory", path.display()),
            Self::Empty { path } => write!(f, "{} contains no supported images", path.display()),
        }
    }
}

impl std::error::Error for DirectoryError {}

/// Video file extensions upstream plays (`Settings::fillVideoFormats`, `upstream/qimgv/
/// settings.cpp:279-288`).
pub const VIDEO_EXTENSIONS: &[&str] =
    &["webm", "mp4", "m4v", "mpg", "mpeg", "mkv", "wmv", "avi", "mov", "flv"];

/// Audio file extensions played through the same mpv backend, with cover-art display and
/// audio-specific thumbnails (no `--start=30%` video seek or `[v]` tag).
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "ogg", "opus", "m4a", "wav"];

pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.iter().any(|v| v.eq_ignore_ascii_case(e)))
}

pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

/// True for any video or audio file handled by the mpv player.
pub fn is_media_path(path: &Path) -> bool {
    is_video_path(path) || is_audio_path(path)
}

/// Still and animated image extensions the decoders accept (M7).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jfif", "jpe", "png", "apng", "gif", "webp", "bmp", "dib", "tif", "tiff",
    "ico", "tga", "pbm", "pgm", "ppm", "pnm", "pam", "qoi", "svg", "svgz", "avif", "heic",
    "heif", "jxl",
];

/// Camera RAW extensions handed to rawler.
pub const RAW_EXTENSIONS: &[&str] = &[
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf",
    "pef", "srw", "erf", "3fr", "mrw", "mos", "kdc", "dcr", "iiq", "rwl",
];

pub fn is_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        IMAGE_EXTENSIONS.iter().chain(RAW_EXTENSIONS).any(|known| known.eq_ignore_ascii_case(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_length_must_match_dimensions() {
        assert!(DecodedImage::from_rgba(2, 1, vec![0; 8]).is_some());
        assert!(DecodedImage::from_rgba(2, 1, vec![0; 7]).is_none());
        assert!(DecodedImage::from_rgba(2, 1, vec![0; 9]).is_none());
        assert!(DecodedImage::from_rgba(0, 0, Vec::new()).is_some());
    }

    #[test]
    fn allocation_limit_message_reports_mebibytes() {
        let error = DecodeError::AllocationLimitExceeded {
            path: PathBuf::from("/tmp/huge.png"),
            required_bytes: 3_600 * 1024 * 1024,
            limit_bytes: 1024 * 1024 * 1024,
        };
        assert_eq!(
            error.to_string(),
            "/tmp/huge.png needs 3600 MiB, above the 1024 MiB decode limit"
        );
    }
}
