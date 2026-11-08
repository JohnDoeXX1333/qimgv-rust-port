//! Directory position and decoding for the viewer window.

use std::path::Path;

use qimgv_core::{DecodedImage, ImageDecoder};
use qimgv_decode::{DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB, StaticDecoder};
use qimgv_dirmodel::DirectoryModel;

/// Everything the window needs for the M1 viewer: the directory position and the decoder.
/// Config values land here in M2.
pub struct ViewerState {
    pub model: Option<DirectoryModel>,
    decoder: StaticDecoder,
    limit_bytes: u64,
}

impl ViewerState {
    /// `limit_mib` is upstream's `memoryAllocationLimit`, already clamped by the config.
    pub fn new(limit_mib: u64) -> Self {
        Self {
            model: None,
            decoder: StaticDecoder::new(),
            limit_bytes: limit_mib * 1024 * 1024,
        }
    }

    /// Opens a file or a directory. A directory selects its first entry.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let model = if path.is_dir() {
            DirectoryModel::open(path)
        } else {
            DirectoryModel::open_at(path)
        }
        .map_err(|error| error.to_string())?;
        self.model = Some(model);
        Ok(())
    }

    /// Decodes the selected entry. On failure the returned error is shown in the status
    /// label and the canvas keeps the previous image.
    pub fn reload_current(&mut self) -> Result<DecodedImage, String> {
        let Some(entry) = self.model.as_ref().and_then(DirectoryModel::current) else {
            return Err("the directory contains no supported images".to_owned());
        };
        let path = entry.path().to_path_buf();
        self.decoder
            .decode(&path, self.limit_bytes)
            .map_err(|error| error.to_string())
            .inspect(|image| {
                eprintln!(
                    "loaded {} ({}x{})",
                    path.display(),
                    image.width(),
                    image.height()
                );
            })
    }

    /// Moves the directory index. Returns whether the selection changed.
    pub fn step(&mut self, forward: bool) -> bool {
        let Some(model) = self.model.as_mut() else {
            return false;
        };
        if forward {
            model.next_entry().is_some()
        } else {
            model.prev_entry().is_some()
        }
    }

    pub fn current_name(&self) -> Option<&str> {
        self.model.as_ref()?.current().map(|entry| entry.name())
    }
}

impl Default for ViewerState {
    fn default() -> Self {
        Self::new(DEFAULT_MEMORY_ALLOCATION_LIMIT_MIB)
    }
}
