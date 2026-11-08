//! Directory position and decoding for the viewer window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use qimgv_core::{DecodedImage, ImageDecoder};
use qimgv_decode::{DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB, StaticDecoder};
use qimgv_dirmodel::{DirectoryModel, ListOptions, Randomizer};

/// Everything the window needs for the M1 viewer: the directory position and the decoder.
/// Config values land here in M2.
pub struct ViewerState {
    pub model: Option<DirectoryModel>,
    decoder: StaticDecoder,
    limit_bytes: u64,
    /// The decoded file and, after an edit, the unsaved result (`ImageStatic::image` and
    /// `imageEdited`).
    pub original: Option<Arc<DecodedImage>>,
    pub edited: Option<Arc<DecodedImage>>,
    pub options: ListOptions,
    /// Decoded files by path: the current one and, with `usePreloader`, its neighbors.
    pub cache: HashMap<PathBuf, Arc<DecodedImage>>,
    /// Files with a decode in flight.
    pub loading: HashSet<PathBuf>,
    /// Set while shuffle mode is on.
    pub randomizer: Option<Randomizer>,
}

impl ViewerState {
    /// `limit_mib` is upstream's `memoryAllocationLimit`, already clamped by the config.
    pub fn new(limit_mib: u64) -> Self {
        Self {
            model: None,
            decoder: StaticDecoder::new(),
            limit_bytes: limit_mib * 1024 * 1024,
            original: None,
            edited: None,
            options: ListOptions::default(),
            cache: HashMap::new(),
            loading: HashSet::new(),
            randomizer: None,
        }
    }

    /// Opens a file or a directory. A directory selects its first entry.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let model = if path.is_dir() {
            DirectoryModel::open_with(path, &self.options)
        } else {
            DirectoryModel::open_at_with(path, &self.options)
        }
        .map_err(|error| error.to_string())?;
        self.model = Some(model);
        Ok(())
    }

    /// Decodes the selected entry. On failure the returned error is shown in the status
    /// label and the canvas keeps the previous image.
    pub fn reload_current(&mut self) -> Result<Arc<DecodedImage>, String> {
        let Some(entry) = self.model.as_ref().and_then(DirectoryModel::current) else {
            return Err("the directory contains no supported images".to_owned());
        };
        let path = entry.path().to_path_buf();
        let image = self
            .decoder
            .decode(&path, self.limit_bytes)
            .map_err(|error| error.to_string())?;
        eprintln!("loaded {} ({}x{})", path.display(), image.width(), image.height());
        let image = Arc::new(image);
        self.cache.insert(path, image.clone());
        self.set_current_image(image.clone());
        Ok(image)
    }

    /// The image on screen: the edited one if there is one.
    pub fn current_image(&self) -> Option<Arc<DecodedImage>> {
        self.edited.clone().or_else(|| self.original.clone())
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
    }

    /// Makes `image` the displayed original for the current file.
    pub fn set_current_image(&mut self, image: Arc<DecodedImage>) {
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

/// Decodes one file on any thread.
pub fn decode_file(path: &Path, limit_bytes: u64) -> Result<DecodedImage, String> {
    StaticDecoder::new().decode(path, limit_bytes).map_err(|error| error.to_string())
}
