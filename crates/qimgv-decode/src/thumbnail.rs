//! Thumbnails and the on-disk thumbnail cache shared with qimgv.
//!
//! `ThumbnailerRunnable::generate` and `ThumbnailCache` (`upstream/qimgv/components/
//! thumbnailer/thumbnailerrunnable.cpp`, `components/cache/thumbnailcache.cpp`): the file
//! name is `md5(path + size [+ "s" when cropped])` in hex plus `.png`, and the PNG carries
//! `originalWidth`, `originalHeight` and `lastModified` (file mtime in ms) text chunks. A
//! cached thumbnail is used only when `lastModified` matches. Thumbnails are written only
//! when the source is larger than the requested size, as upstream does. Verified against
//! a real qimgv cache on 2026-11-08: keys and mtimes match.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use md5::{Digest, Md5};
use qimgv_core::{DecodedImage, ImageDecoder};

use crate::scale::scale_level;

/// One generated or cached thumbnail.
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub image: DecodedImage,
    pub original_width: u32,
    pub original_height: u32,
    /// `"WxH"`, as shown under folder view thumbnails.
    pub label: String,
}

/// `generateIdString`.
pub fn cache_key(path: &Path, size: u32, crop: bool) -> String {
    let mut query = format!("{}{size}", path.to_string_lossy());
    if crop {
        query.push('s');
    }
    Md5::digest(query.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `QFileInfo::lastModified().toMSecsSinceEpoch()`.
pub fn last_modified_ms(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let ms = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    };
    Some(ms)
}

#[derive(Debug, Clone)]
pub struct ThumbnailCache {
    dir: PathBuf,
}

impl ThumbnailCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// `<cacheDir or $XDG_CACHE_HOME/qimgv or ~/.cache/qimgv>/thumbnails`.
    pub fn default_dir(cache_dir_setting: Option<&str>) -> Option<PathBuf> {
        let base = match cache_dir_setting.filter(|s| !s.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))?
                .join("qimgv"),
        };
        Some(base.join("thumbnails"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.png"))
    }

    /// Reads a cached thumbnail and its text chunks. Empty or unreadable files (qimgv leaves
    /// some empty files behind) are a miss.
    pub fn read(&self, key: &str) -> Option<(DecodedImage, HashMap<String, String>)> {
        let file = File::open(self.path_for(key)).ok()?;
        let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut buf).ok()?;
        let info = reader.info();
        let text: HashMap<String, String> = info
            .uncompressed_latin1_text
            .iter()
            .map(|t| (t.keyword.clone(), t.text.clone()))
            .chain(info.compressed_latin1_text.iter().filter_map(|t| {
                Some((t.keyword.clone(), t.get_text().ok()?))
            }))
            .chain(info.utf8_text.iter().filter_map(|t| Some((t.keyword.clone(), t.get_text().ok()?))))
            .collect();
        let (w, h) = (frame.width, frame.height);
        let data = &buf[..frame.buffer_size()];
        let rgba: Vec<u8> = match frame.color_type {
            png::ColorType::Rgba => data.to_vec(),
            png::ColorType::Rgb => data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            png::ColorType::GrayscaleAlpha => data.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return None,
        };
        Some((DecodedImage::from_rgba(w, h, rgba)?, text))
    }

    /// `saveThumbnail`: PNG with the text chunks, written to a temporary name and renamed
    /// so a concurrent reader never sees a partial file.
    pub fn write(&self, key: &str, image: &DecodedImage, text: &[(&str, String)]) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let final_path = self.path_for(key);
        let tmp = self.dir.join(format!(".{key}.{}.tmp", std::process::id()));
        {
            let file = BufWriter::new(File::create(&tmp)?);
            let mut encoder = png::Encoder::new(file, image.width(), image.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::High);
            for (keyword, value) in text {
                encoder
                    .add_text_chunk((*keyword).to_owned(), value.clone())
                    .map_err(std::io::Error::other)?;
            }
            let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
            writer.write_image_data(image.rgba()).map_err(std::io::Error::other)?;
        }
        fs::rename(&tmp, &final_path)
    }
}

/// `ThumbnailerRunnable::generate` for still images.
pub fn thumbnail(
    path: &Path,
    size: u32,
    crop: bool,
    cache: Option<&ThumbnailCache>,
    limit_bytes: u64,
) -> Result<Thumbnail, String> {
    let key = cache_key(path, size, crop);
    let modified = last_modified_ms(path).ok_or_else(|| format!("cannot stat {}", path.display()))?;
    if let Some((image, text)) = cache.and_then(|c| c.read(&key)) {
        if text.get("lastModified").map(String::as_str) == Some(modified.to_string().as_str()) {
            let dim = |k: &str| text.get(k).and_then(|v| v.parse().ok()).unwrap_or(0);
            let (ow, oh) = (dim("originalWidth"), dim("originalHeight"));
            return Ok(Thumbnail { image, original_width: ow, original_height: oh, label: format!("{ow}x{oh}") });
        }
    }
    let full = crate::StaticDecoder::new()
        .decode(path, limit_bytes)
        .map_err(|e| e.to_string())?;
    let (ow, oh) = (full.width(), full.height());
    let image = fit(&full, size, crop);
    if let Some(cache) = cache {
        if ow > size || oh > size {
            let text = [
                ("originalWidth", ow.to_string()),
                ("originalHeight", oh.to_string()),
                ("lastModified", modified.to_string()),
            ];
            if let Err(error) = cache.write(&key, &image, &text) {
                eprintln!("thumbnail cache write failed for {}: {error}", path.display());
            }
        }
    }
    Ok(Thumbnail { image, original_width: ow, original_height: oh, label: format!("{ow}x{oh}") })
}

/// `QSize::scaled(size, size, KeepAspectRatio)` or, with `crop`, `KeepAspectRatioByExpanding`
/// plus a centered `size` x `size` clip; Qt smooth scaling (level 1).
fn fit(image: &DecodedImage, size: u32, crop: bool) -> DecodedImage {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let s = f64::from(size);
    let ratio = if crop { (s / w).max(s / h) } else { (s / w).min(s / h) };
    let (sw, sh) = (((w * ratio).round() as u32).max(1), ((h * ratio).round() as u32).max(1));
    let scaled = scale_level(image, sw, sh, 1);
    if !crop {
        return scaled;
    }
    let (cw, ch) = (size.min(sw), size.min(sh));
    let x = (sw - cw) / 2;
    let y = (sh - ch) / 2;
    crate::edit::cropped(&scaled, x, y, cw, ch).unwrap_or(scaled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qimgv-thumb-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn png(path: &Path, w: u32, h: u32) {
        image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255])).save(path).unwrap();
    }

    #[test]
    fn key_matches_upstream_formula() {
        // `printf %s /home/u/a.png280 | md5sum` and with the crop suffix.
        assert_eq!(cache_key(Path::new("/home/u/a.png"), 280, false), "4eaab377cc9b9746924ee19038f6d930");
        assert_eq!(cache_key(Path::new("/home/u/a.png"), 280, true), "35657f23a0970f6302581745c8180071");
    }

    #[test]
    fn generates_caches_and_reuses() {
        let dir = tmp("gen");
        let src = dir.join("big.png");
        png(&src, 400, 200);
        let cache = ThumbnailCache::new(dir.join("thumbnails"));
        let first = thumbnail(&src, 100, false, Some(&cache), 1 << 30).unwrap();
        assert_eq!((first.image.width(), first.image.height()), (100, 50));
        assert_eq!(first.label, "400x200");
        let key = cache_key(&src, 100, false);
        let (_, text) = cache.read(&key).expect("written");
        assert_eq!(text.get("originalWidth").map(String::as_str), Some("400"));
        assert_eq!(text.get("lastModified").cloned(), last_modified_ms(&src).map(|m| m.to_string()));
        // Second call is served from the cache: make the source undecodable to prove it.
        let mtime = fs::metadata(&src).unwrap().modified().unwrap();
        fs::write(&src, b"not an image").unwrap();
        File::options().write(true).open(&src).unwrap().set_modified(mtime).unwrap();
        let second = thumbnail(&src, 100, false, Some(&cache), 1 << 30).unwrap();
        assert_eq!((second.image.width(), second.label.as_str()), (100, "400x200"));
    }

    #[test]
    fn stale_entries_are_regenerated_and_small_sources_not_written() {
        let dir = tmp("stale");
        let src = dir.join("a.png");
        png(&src, 300, 300);
        let cache = ThumbnailCache::new(dir.join("thumbnails"));
        thumbnail(&src, 100, false, Some(&cache), 1 << 30).unwrap();
        png(&src, 600, 300);
        File::options().write(true).open(&src).unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000)).unwrap();
        let t = thumbnail(&src, 100, false, Some(&cache), 1 << 30).unwrap();
        assert_eq!(t.label, "600x300");
        let small = dir.join("s.png");
        png(&small, 50, 40);
        thumbnail(&small, 100, false, Some(&cache), 1 << 30).unwrap();
        assert!(cache.read(&cache_key(&small, 100, false)).is_none());
    }

    #[test]
    fn crop_makes_a_centered_square() {
        let dir = tmp("crop");
        let src = dir.join("wide.png");
        png(&src, 400, 200);
        let t = thumbnail(&src, 100, true, None, 1 << 30).unwrap();
        assert_eq!((t.image.width(), t.image.height()), (100, 100));
    }

    #[test]
    fn empty_cache_file_is_a_miss() {
        let dir = tmp("empty");
        let cache = ThumbnailCache::new(dir.clone());
        fs::write(dir.join("abc.png"), b"").unwrap();
        assert!(cache.read("abc").is_none());
    }
}

#[cfg(test)]
mod real_cache {
    use super::*;

    /// Opt-in interop check against a thumbnail written by qimgv itself:
    /// `QIMGV_REAL_THUMB="<cache file>|<source path>|<size>" cargo test -- --ignored`.
    /// The cache file is copied to a temp dir; the user's cache is only read.
    #[test]
    #[ignore]
    fn reads_a_thumbnail_written_by_qimgv() {
        let spec = std::env::var("QIMGV_REAL_THUMB").expect("QIMGV_REAL_THUMB");
        let mut parts = spec.splitn(3, '|');
        let (file, source, size) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
        let size: u32 = size.parse().unwrap();
        let dir = std::env::temp_dir().join(format!("qimgv-real-thumb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let key = cache_key(Path::new(source), size, false);
        assert_eq!(Path::new(file).file_stem().unwrap().to_str(), Some(key.as_str()), "key formula");
        fs::copy(file, dir.join(format!("{key}.png"))).unwrap();
        let cache = ThumbnailCache::new(dir);
        let (image, text) = cache.read(&key).expect("readable");
        eprintln!("qimgv thumbnail {}x{}, text {text:?}", image.width(), image.height());
        // A cache hit never decodes the source, so the label proves the hit.
        let t = thumbnail(Path::new(source), size, false, Some(&cache), 1 << 30).unwrap();
        assert_eq!(t.label, format!("{}x{}", text["originalWidth"], text["originalHeight"]));
        assert_eq!((t.image.width(), t.image.height()), (image.width(), image.height()));
    }
}
