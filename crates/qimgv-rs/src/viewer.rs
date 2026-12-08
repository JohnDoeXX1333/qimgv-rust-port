//! Directory position and decoding for the viewer window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use qimgv_core::DecodedImage;
use qimgv_decode::formats::Frame;
use qimgv_decode::{DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB, decode_with_animation};
use qimgv_dirmodel::{DirectoryModel, ListOptions, Randomizer};

/// The directory position and the decoded images the window shows.
pub struct ViewerState {
    pub model: Option<DirectoryModel>,
    limit_bytes: u64,
    /// Path that `original` / `edited` belong to; prevents ever saving or editing a stale
    /// previous image against a newly selected path during async decode or decode failure.
    pub image_path: Option<PathBuf>,
    /// The decoded file and, after an edit, the unsaved result (`ImageStatic::image` and
    /// `imageEdited`).
    pub original: Option<Arc<DecodedImage>>,
    pub edited: Option<Arc<DecodedImage>>,
    pub options: ListOptions,
    /// Decoded files by path: the current one and, with `usePreloader`, its neighbors.
    pub cache: HashMap<PathBuf, Arc<DecodedImage>>,
    /// Files with a decode in flight.
    pub loading: HashSet<PathBuf>,
    /// Animation frames of resident animated files.
    pub frames: HashMap<PathBuf, Arc<Vec<Frame>>>,
    /// `jxlAnimation`.
    pub jxl_animation: bool,
    /// Set while shuffle mode is on.
    pub randomizer: Option<Randomizer>,
}

impl ViewerState {
    /// `limit_mib` is upstream's `memoryAllocationLimit`, already clamped by the config.
    pub fn new(limit_mib: u64) -> Self {
        Self {
            model: None,
            limit_bytes: limit_mib * 1024 * 1024,
            image_path: None,
            original: None,
            edited: None,
            options: ListOptions::default(),
            cache: HashMap::new(),
            loading: HashSet::new(),
            frames: HashMap::new(),
            jxl_animation: false,
            randomizer: None,
        }
    }

    /// Opens a file or a directory. A directory selects its first entry.
    /// Clears cached images/frames when switching to a different directory.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let prev_dir = self.model.as_ref().map(|m| m.directory().to_path_buf());
        let model = if path.is_dir() {
            DirectoryModel::open_with(path, &self.options)
        } else {
            DirectoryModel::open_at_with(path, &self.options)
        }
        .map_err(|error| error.to_string())?;
        if prev_dir.as_deref() != Some(model.directory()) {
            self.cache.clear();
            self.frames.clear();
        }
        self.model = Some(model);
        Ok(())
    }

    /// Decodes the selected entry synchronously (used once on startup).
    pub fn reload_current(&mut self) -> Result<Arc<DecodedImage>, String> {
        let Some(entry) = self.model.as_ref().and_then(DirectoryModel::current) else {
            return Err("the directory contains no supported images".to_owned());
        };
        let path = entry.path().to_path_buf();
        let loaded = decode_file(&path, self.limit_bytes, self.jxl_animation)?;
        let image = Arc::new(loaded.image);
        if let Some(frames) = loaded.frames {
            self.frames.insert(path.clone(), Arc::new(frames));
        } else {
            self.frames.remove(&path);
        }
        self.cache.insert(path.clone(), image.clone());
        self.set_current_image(path, image.clone());
        Ok(image)
    }

    /// The image on screen, ONLY if it matches the currently selected path.
    pub fn current_image(&self) -> Option<Arc<DecodedImage>> {
        let current = self.current_path()?;
        if self.image_path.as_deref() != Some(current.as_path()) {
            return None;
        }
        self.edited.clone().or_else(|| self.original.clone())
    }

    pub fn clear_current_image(&mut self) {
        self.image_path = None;
        self.original = None;
        self.edited = None;
    }

    pub fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    /// `nextOf` / `prevOf` of the current file, without wrapping.
    pub fn neighbors(&self) -> Vec<PathBuf> {
        let Some(model) = self.model.as_ref() else {
            return Vec::new();
        };
        let Some(index) = model.index() else {
            return Vec::new();
        };
        let entries = model.entries();
        [index.checked_add(1), index.checked_sub(1)]
            .into_iter()
            .flatten()
            .filter_map(|i| entries.get(i))
            .map(|e| e.path().to_path_buf())
            .collect()
    }

    /// `unloadExcept(current, keepNeighbors)`.
    pub fn retain_resident(&mut self, keep_neighbors: bool) {
        let mut keep: HashSet<PathBuf> = self.current_path().into_iter().collect();
        if keep_neighbors {
            keep.extend(self.neighbors());
        }
        self.cache.retain(|path, _| keep.contains(path));
        self.frames.retain(|path, _| keep.contains(path));
    }

    /// Makes `image` the displayed original for `path`.
    pub fn set_current_image(&mut self, path: PathBuf, image: Arc<DecodedImage>) {
        self.image_path = Some(path);
        self.original = Some(image);
        self.edited = None;
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        Some(self.model.as_ref()?.current()?.path().to_path_buf())
    }
}

impl Default for ViewerState {
    fn default() -> Self {
        Self::new(DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB)
    }
}

/// A decoded file: the image to show first and, for animations, every frame.
pub struct Loaded {
    pub image: DecodedImage,
    pub frames: Option<Vec<Frame>>,
}

/// Decodes one file in a single pass on any thread: animated GIF, WebP, APNG and JPEG XL
/// as frames (`jxl_animation` gates JPEG XL), everything else as a still.
pub fn decode_file(path: &Path, limit_bytes: u64, jxl_animation: bool) -> Result<Loaded, String> {
    let (image, frames) =
        decode_with_animation(path, limit_bytes, jxl_animation).map_err(|error| error.to_string())?;
    Ok(Loaded { image, frames })
}
