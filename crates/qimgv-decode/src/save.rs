//! `ImageStatic::save` (`upstream/qimgv/sourcecontainers/imagestatic.cpp:81-131`): back the
//! destination up to `<path>_<md5(path)>`, write, then drop the backup, or restore it when
//! the write fails. The format follows the extension; JPEG uses `JPEGSaveQuality`.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use md5::{Digest, Md5};
use qimgv_core::DecodedImage;

/// Upstream's backup path: `destPath + "_" + md5(destPath)` in hex.
pub fn backup_path(dest: &Path) -> PathBuf {
    let digest = Md5::digest(dest.to_string_lossy().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let mut name = dest.as_os_str().to_owned();
    name.push(format!("_{hex}"));
    PathBuf::from(name)
}

/// Saves `image` to `dest`. Supported extensions: jpg, jpeg, png.
pub fn save(image: &DecodedImage, dest: &Path, jpeg_quality: u8) -> io::Result<()> {
    save_with(dest, |path| encode(image, path, jpeg_quality))
}

/// The backup and restore protocol around an arbitrary writer.
fn save_with(dest: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let backup = backup_path(dest);
    let original_exists = dest.exists();
    if original_exists {
        let _ = fs::remove_file(&backup);
        fs::copy(dest, &backup)?;
    }
    let result = write(dest);
    if original_exists {
        if result.is_ok() {
            fs::remove_file(&backup)?;
        } else {
            let _ = fs::remove_file(dest);
            fs::copy(&backup, dest)?;
            fs::remove_file(&backup)?;
        }
    }
    result
}

fn encode(image: &DecodedImage, path: &Path, jpeg_quality: u8) -> io::Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let file = BufWriter::new(File::create(path)?);
    let (w, h) = (image.width(), image.height());
    let result = match ext.as_str() {
        "jpg" | "jpeg" => {
            // JPEG has no alpha; Qt drops it the same way.
            let rgb: Vec<u8> = image.rgba().chunks(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            JpegEncoder::new_with_quality(file, jpeg_quality).write_image(&rgb, w, h, ExtendedColorType::Rgb8)
        }
        "png" => PngEncoder::new_with_quality(file, CompressionType::Default, FilterType::Adaptive)
            .write_image(image.rgba(), w, h, ExtendedColorType::Rgba8),
        other => return Err(io::Error::new(io::ErrorKind::Unsupported, format!("cannot save .{other} files"))),
    };
    result.map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qimgv-save-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pixel() -> DecodedImage {
        DecodedImage::from_rgba(1, 1, vec![10, 20, 30, 255]).unwrap()
    }

    #[test]
    fn backup_name_is_md5_of_the_path() {
        // md5("/a.png") computed independently with `printf %s /a.png | md5sum`.
        assert_eq!(
            backup_path(Path::new("/a.png")),
            PathBuf::from("/a.png_8383dc409053dd78142a15575db25128")
        );
    }

    #[test]
    fn successful_save_replaces_the_file_and_removes_the_backup() {
        let dir = tmp("ok");
        let dest = dir.join("x.png");
        fs::write(&dest, b"old").unwrap();
        save(&pixel(), &dest, 95).unwrap();
        assert!(image::open(&dest).is_ok());
        assert!(!backup_path(&dest).exists());
    }

    #[test]
    fn failed_write_restores_the_original() {
        let dir = tmp("fail");
        let dest = dir.join("x.png");
        fs::write(&dest, b"original bytes").unwrap();
        let result = save_with(&dest, |path| {
            fs::write(path, b"half written")?;
            Err(io::Error::other("disk full"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"original bytes");
        assert!(!backup_path(&dest).exists());
    }

    #[test]
    fn jpeg_round_trip_keeps_size() {
        let dir = tmp("jpg");
        let dest = dir.join("x.jpg");
        let img = DecodedImage::from_rgba(4, 3, vec![128; 48]).unwrap();
        save(&img, &dest, 95).unwrap();
        let back = image::open(&dest).unwrap();
        assert_eq!((back.width(), back.height()), (4, 3));
    }
}
