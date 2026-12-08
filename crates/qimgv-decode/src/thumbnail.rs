//! Thumbnails and the on-disk thumbnail cache shared with qimgv.
//!
//! `ThumbnailerRunnable::generate` and `ThumbnailCache` (`upstream/qimgv/components/
//! thumbnailer/thumbnailerrunnable.cpp`, `components/cache/thumbnailcache.cpp`): the file
//! name is `md5(path + size [+ "s" when cropped])` in hex plus `.png`, and the PNG carries
//! `originalWidth`, `originalHeight` and `lastModified` (file mtime in ms) text chunks. A
//! cached thumbnail is used only when `lastModified` matches. Thumbnails are written only
//! when the source is larger than the requested size, as upstream does.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use md5::{Digest, Md5};
use qimgv_core::{DecodedImage, ImageDecoder};

use crate::scale::scale_level_single_thread;

static TEMP_FRAME_SEQ: AtomicU64 = AtomicU64::new(0);
static AUDIO_PLACEHOLDERS: OnceLock<Mutex<HashMap<u32, DecodedImage>>> = OnceLock::new();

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

#[derive(Debug)]
pub struct ThumbnailCache {
    dir: PathBuf,
    dir_created: AtomicBool,
}

impl Clone for ThumbnailCache {
    fn clone(&self) -> Self {
        Self {
            dir: self.dir.clone(),
            dir_created: AtomicBool::new(self.dir_created.load(Ordering::Relaxed)),
        }
    }
}

fn collect_png_text(info: &png::Info<'_>) -> HashMap<String, String> {
    info.uncompressed_latin1_text
        .iter()
        .map(|t| (t.keyword.clone(), t.text.clone()))
        .chain(info.compressed_latin1_text.iter().filter_map(|t| {
            Some((t.keyword.clone(), t.get_text().ok()?))
        }))
        .chain(info.utf8_text.iter().filter_map(|t| Some((t.keyword.clone(), t.get_text().ok()?))))
        .collect()
}

impl ThumbnailCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, dir_created: AtomicBool::new(false) }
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
        self.read_if_fresh(key, None)
    }

    /// Reads a cached thumbnail, rejecting stale `lastModified` entries right after reading
    /// pre-IDAT PNG headers so stale thumbnails skip full pixel decompression.
    pub fn read_if_fresh(
        &self,
        key: &str,
        expected_modified: Option<&str>,
    ) -> Option<(DecodedImage, HashMap<String, String>)> {
        let file = File::open(self.path_for(key)).ok()?;
        let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        if let Some(expected) = expected_modified {
            if let Some(found) = reader
                .info()
                .uncompressed_latin1_text
                .iter()
                .find(|t| t.keyword == "lastModified")
            {
                if found.text != expected {
                    return None;
                }
            }
        }
        let mut buf = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut buf).ok()?;
        let text = collect_png_text(reader.info());
        if let Some(expected) = expected_modified {
            if text.get("lastModified").map(String::as_str) != Some(expected) {
                return None;
            }
        }
        let (w, h) = (frame.width, frame.height);
        let size = frame.buffer_size();
        let (rgba, has_alpha) = match frame.color_type {
            png::ColorType::Rgba => {
                buf.truncate(size);
                let alpha = buf.chunks_exact(4).any(|p| p[3] != 255);
                (buf, alpha)
            }
            png::ColorType::Rgb => {
                let data = &buf[..size];
                let pixels = (w as usize) * (h as usize);
                let mut out = vec![255u8; pixels * 4];
                for (dst, src) in out.chunks_exact_mut(4).zip(data.chunks_exact(3)) {
                    dst[0] = src[0];
                    dst[1] = src[1];
                    dst[2] = src[2];
                }
                (out, false)
            }
            png::ColorType::GrayscaleAlpha => {
                let data = &buf[..size];
                let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
                let mut alpha = false;
                for p in data.chunks_exact(2) {
                    if p[1] != 255 {
                        alpha = true;
                    }
                    out.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
                (out, alpha)
            }
            png::ColorType::Grayscale => {
                let data = &buf[..size];
                let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
                for &g in data {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                (out, false)
            }
            png::ColorType::Indexed => return None,
        };
        Some((DecodedImage::from_rgba_with_alpha(w, h, rgba, has_alpha)?, text))
    }

    /// `saveThumbnail`: PNG with the text chunks, written to a per-call temporary name and
    /// renamed so concurrent writers never collide and readers never see a partial file.
    pub fn write(&self, key: &str, image: &DecodedImage, text: &[(&str, String)]) -> io::Result<()> {
        if !self.dir_created.load(Ordering::Relaxed) {
            fs::create_dir_all(&self.dir)?;
            self.dir_created.store(true, Ordering::Relaxed);
        }
        let final_path = self.path_for(key);
        let seq = TEMP_FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!(".{key}.{}.{seq}.tmp", std::process::id()));
        let write_result = (|| -> io::Result<()> {
            let file = match File::create(&tmp) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir_all(&self.dir)?;
                    File::create(&tmp)?
                }
                Err(e) => return Err(e),
            };
            let writer = BufWriter::new(file);
            let mut encoder = png::Encoder::new(writer, image.width(), image.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            for (keyword, value) in text {
                encoder
                    .add_text_chunk((*keyword).to_owned(), value.clone())
                    .map_err(io::Error::other)?;
            }
            let mut w = encoder.write_header().map_err(io::Error::other)?;
            w.write_image_data(image.rgba()).map_err(io::Error::other)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp, &final_path) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

/// Extracts one frame through `mpv --o=<bmp>` at `start` (`30%` for videos, `0` for audio
/// cover art). Writes uncompressed BMP to skip 4K PNG compression/decompression overhead in
/// `/tmp` and passes `--` before the path so `-`-prefixed filenames work.
fn extract_frame(mpv: &Path, path: &Path, start: &str) -> Result<DecodedImage, String> {
    let seq = TEMP_FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
    let out = std::env::temp_dir().join(format!(
        "qimgv-rs-frame-{}-{seq}-{}.bmp",
        std::process::id(),
        cache_key(path, 0, false)
    ));
    let mut child = std::process::Command::new(mpv)
        .args([
            &format!("--start={start}"),
            "--frames=1",
            "--aid=no",
            "--sid=no",
            "--no-config",
            "--load-scripts=no",
            "--no-terminal",
        ])
        .arg(format!("--o={}", out.display()))
        .arg("--")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", mpv.display()))?;
    // waitForFinished(8000) with short exponential backoff (2ms -> 10ms) to cut tail latency.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut sleep_ms = 2u64;
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        sleep_ms = (sleep_ms + 2).min(10);
    }
    let image = image::open(&out).map_err(|e| format!("no video frame: {e}"));
    let _ = fs::remove_file(&out);
    let rgba = image?.to_rgba8();
    DecodedImage::from_rgba_with_alpha(rgba.width(), rgba.height(), rgba.into_raw(), false)
        .ok_or_else(|| "empty frame".to_owned())
}

/// `createVideoThumbnail`: one frame at 30% through `mpv --o=<bmp>`, as upstream does with
/// `mpvBinary`.
fn video_frame(mpv: &Path, path: &Path) -> Result<DecodedImage, String> {
    extract_frame(mpv, path, "30%")
}

/// Extracts embedded cover art (attached picture at timestamp 0) from an audio file.
pub fn audio_cover_art(mpv: &Path, path: &Path) -> Result<DecodedImage, String> {
    extract_frame(mpv, path, "0")
}

/// Clean geometric vinyl/disc placeholder thumbnail for audio files without embedded cover art.
/// Cached per edge size (cloned in O(1) via `Arc`).
fn audio_placeholder(size: u32) -> DecodedImage {
    let edge = size.max(16);
    let cache = AUDIO_PLACEHOLDERS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(img) = map.get(&edge) {
            return img.clone();
        }
    }
    let mut rgba = vec![0u8; (edge * edge * 4) as usize];
    let half = (edge as f32 - 1.0) * 0.5;
    let outer_r = edge as f32 * 0.34;
    let groove_r = edge as f32 * 0.23;
    let inner_r = edge as f32 * 0.11;
    let hole_r = edge as f32 * 0.04;
    for y in 0..edge {
        for x in 0..edge {
            let dx = x as f32 - half;
            let dy = y as f32 - half;
            let dist = (dx * dx + dy * dy).sqrt();
            let (mut r, mut g, mut b) = (28.0f32, 26.0f32, 30.0f32);
            let disc = (outer_r + 0.75 - dist).clamp(0.0, 1.0);
            if disc > 0.0 {
                r += 18.0 * disc;
                g += 17.0 * disc;
                b += 20.0 * disc;
            }
            let groove = (1.2 - (dist - groove_r).abs()).clamp(0.0, 1.0);
            if groove > 0.0 {
                r += 24.0 * groove;
                g += 22.0 * groove;
                b += 24.0 * groove;
            }
            let label = (inner_r + 0.75 - dist).clamp(0.0, 1.0);
            if label > 0.0 {
                r += 54.0 * label;
                g += 48.0 * label;
                b += 42.0 * label;
            }
            let hole = (hole_r + 0.75 - dist).clamp(0.0, 1.0);
            if hole > 0.0 {
                r = r * (1.0 - hole) + 24.0 * hole;
                g = g * (1.0 - hole) + 22.0 * hole;
                b = b * (1.0 - hole) + 26.0 * hole;
            }
            let idx = ((y * edge + x) * 4) as usize;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }
    let img = DecodedImage::from_rgba_with_alpha(edge, edge, rgba, false).expect("placeholder dimensions match");
    if let Ok(mut map) = cache.lock() {
        if map.len() < 16 {
            map.insert(edge, img.clone());
        }
    }
    img
}

/// `ThumbnailerRunnable::generate`. Videos and audio cover art need the mpv binary
/// (`Settings::mpvBinary`); audio without cover art returns a clean placeholder instead of
/// an error tile.
pub fn thumbnail(
    path: &Path,
    size: u32,
    crop: bool,
    cache: Option<&ThumbnailCache>,
    limit_bytes: u64,
    mpv: Option<&Path>,
) -> Result<Thumbnail, String> {
    let key = cache_key(path, size, crop);
    let modified = last_modified_ms(path).ok_or_else(|| format!("cannot stat {}", path.display()))?;
    let modified_str = modified.to_string();
    if let Some((image, text)) = cache.and_then(|c| c.read_if_fresh(&key, Some(&modified_str))) {
        let dim = |k: &str| text.get(k).and_then(|v| v.parse().ok()).unwrap_or(0);
        let (ow, oh) = (dim("originalWidth"), dim("originalHeight"));
        let suffix = text.get("label").cloned().unwrap_or_default();
        return Ok(Thumbnail { image, original_width: ow, original_height: oh, label: format!("{ow}x{oh}{suffix}") });
    }
    if qimgv_core::is_audio_path(path) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "AUDIO".to_owned());
        if let Some(full) = mpv.and_then(|m| audio_cover_art(m, path).ok()) {
            let (ow, oh) = (full.width(), full.height());
            let image = fit(&full, size, crop);
            let suffix = format!(" [{ext}]");
            if let Some(cache) = cache {
                if ow > size || oh > size {
                    let text = vec![
                        ("originalWidth", ow.to_string()),
                        ("originalHeight", oh.to_string()),
                        ("lastModified", modified_str),
                        ("label", suffix.clone()),
                    ];
                    if let Err(error) = cache.write(&key, &image, &text) {
                        eprintln!("thumbnail cache write failed for {}: {error}", path.display());
                    }
                }
            }
            return Ok(Thumbnail { image, original_width: ow, original_height: oh, label: format!("{ow}x{oh}{suffix}") });
        }
        return Ok(Thumbnail {
            image: audio_placeholder(size),
            original_width: 0,
            original_height: 0,
            label: ext,
        });
    }
    let video = qimgv_core::is_video_path(path);
    let (full, ow, oh) = if video {
        let f = video_frame(mpv.ok_or("video thumbnails need mpv")?, path)?;
        let (ow, oh) = (f.width(), f.height());
        (f, ow, oh)
    } else if let Some(fast) = crate::formats::decode_thumbnail_fast(path, size, limit_bytes) {
        fast.map_err(|e| e.to_string())?
    } else {
        let f = crate::StaticDecoder::new().decode(path, limit_bytes).map_err(|e| e.to_string())?;
        let (ow, oh) = (f.width(), f.height());
        (f, ow, oh)
    };
    let suffix = if video { " [v]" } else { "" };
    let image = fit(&full, size, crop);
    if let Some(cache) = cache {
        if ow > size || oh > size {
            let mut text = vec![
                ("originalWidth", ow.to_string()),
                ("originalHeight", oh.to_string()),
                ("lastModified", modified_str),
            ];
            if video {
                text.push(("label", suffix.to_owned()));
            }
            if let Err(error) = cache.write(&key, &image, &text) {
                eprintln!("thumbnail cache write failed for {}: {error}", path.display());
            }
        }
    }
    Ok(Thumbnail { image, original_width: ow, original_height: oh, label: format!("{ow}x{oh}{suffix}") })
}

/// `QSize::scaled(size, size, KeepAspectRatio)` or, with `crop`, `KeepAspectRatioByExpanding`
/// plus a centered `size` x `size` clip; Qt smooth scaling (level 1), single-threaded so
/// concurrent thumbnailer workers do not oversubscribe CPU cores.
fn fit(image: &DecodedImage, size: u32, crop: bool) -> DecodedImage {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let s = f64::from(size);
    let ratio = if crop { (s / w).max(s / h) } else { (s / w).min(s / h) };
    let (sw, sh) = (((w * ratio).round() as u32).max(1), ((h * ratio).round() as u32).max(1));
    let scaled = scale_level_single_thread(image, sw, sh, 1);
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
        let first = thumbnail(&src, 100, false, Some(&cache), 1 << 30, None).unwrap();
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
        let second = thumbnail(&src, 100, false, Some(&cache), 1 << 30, None).unwrap();
        assert_eq!((second.image.width(), second.label.as_str()), (100, "400x200"));
    }

    #[test]
    fn stale_entries_are_regenerated_and_small_sources_not_written() {
        let dir = tmp("stale");
        let src = dir.join("a.png");
        png(&src, 300, 300);
        let cache = ThumbnailCache::new(dir.join("thumbnails"));
        thumbnail(&src, 100, false, Some(&cache), 1 << 30, None).unwrap();
        png(&src, 600, 300);
        File::options().write(true).open(&src).unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000)).unwrap();
        let t = thumbnail(&src, 100, false, Some(&cache), 1 << 30, None).unwrap();
        assert_eq!(t.label, "600x300");
        let small = dir.join("s.png");
        png(&small, 50, 40);
        thumbnail(&small, 100, false, Some(&cache), 1 << 30, None).unwrap();
        assert!(cache.read(&cache_key(&small, 100, false)).is_none());
    }

    #[test]
    fn crop_makes_a_centered_square() {
        let dir = tmp("crop");
        let src = dir.join("wide.png");
        png(&src, 400, 200);
        let t = thumbnail(&src, 100, true, None, 1 << 30, None).unwrap();
        assert_eq!((t.image.width(), t.image.height()), (100, 100));
    }

    #[test]
    fn video_thumbnail_through_mpv() {
        let mpv = Path::new("/usr/bin/mpv");
        if !mpv.exists() {
            eprintln!("skipped: no /usr/bin/mpv");
            return;
        }
        // 640x480 ffmpeg testsrc clip committed as a fixture.
        let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/clip.mp4");
        let t = thumbnail(&clip, 100, false, None, 1 << 30, Some(mpv)).unwrap();
        assert_eq!(t.label, "640x480 [v]");
        assert_eq!((t.image.width(), t.image.height()), (100, 75));
    }

    #[test]
    fn empty_cache_file_is_a_miss() {
        let dir = tmp("empty");
        let cache = ThumbnailCache::new(dir.clone());
        fs::write(dir.join("abc.png"), b"").unwrap();
        assert!(cache.read("abc").is_none());
    }

    #[test]
    fn audio_without_cover_art_uses_placeholder_and_not_error() {
        let dir = tmp("audio");
        let track = dir.join("song.mp3");
        fs::write(&track, b"no cover art").unwrap();
        let cache = ThumbnailCache::new(dir.join("thumbnails"));
        let t = thumbnail(&track, 100, false, Some(&cache), 1 << 30, None).unwrap();
        assert_eq!((t.image.width(), t.image.height()), (100, 100));
        assert_eq!(t.label, "MP3");
        assert!(cache.read(&cache_key(&track, 100, false)).is_none());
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
        let t = thumbnail(Path::new(source), size, false, Some(&cache), 1 << 30, None).unwrap();
        assert_eq!(t.label, format!("{}x{}", text["originalWidth"], text["originalHeight"]));
        assert_eq!((t.image.width(), t.image.height()), (image.width(), image.height()));
    }
}
