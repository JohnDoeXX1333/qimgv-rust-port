//! Directory scan and index navigation for the qimgv Rust port.
//!
//! M1 covers what the minimal viewer needs: list the files the decoder accepts, skip hidden
//! names, order them the way upstream does, and step forward and back without wrapping. Hidden
//! file toggling, sort modes, watching, folder view and the thumbnail panel belong to M4.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use qimgv_core::{DirectoryEntry, DirectoryError, DirectorySource};

/// Extensions M1 can decode. M4 and M7 extend this list with the remaining formats.
pub const M1_EXTENSIONS: &[&str] = &["jpg", "jpeg", "jfif", "png"];

/// Lists the navigable files of `directory`, hidden names excluded, in display order.
///
/// Ordering follows upstream's default `SORT_NAME` with `QCollator` numeric mode: a
/// case-insensitive natural comparison, here applied to the file name because all entries
/// share one directory (`qimgv/components/directorymanager/directorymanager.cpp:55-60`).
pub fn list_directory(directory: &Path) -> Result<Vec<DirectoryEntry>, DirectoryError> {
    if !directory.is_dir() {
        return Err(DirectoryError::NotADirectory {
            path: directory.to_path_buf(),
        });
    }
    let read = fs::read_dir(directory).map_err(|error| DirectoryError::Io {
        path: directory.to_path_buf(),
        message: error.to_string(),
    })?;

    let mut entries = Vec::new();
    for item in read {
        let item = match item {
            Ok(item) => item,
            Err(_) => continue,
        };
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if !is_supported_name(&name) {
            continue;
        }
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        entries.push(DirectoryEntry::new(path, name));
    }
    entries.sort_by(|a, b| natural_cmp(a.name(), b.name()));
    Ok(entries)
}

/// True when the file name carries one of the extensions M1 decodes.
pub fn is_supported_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            M1_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
        .unwrap_or(false)
}

/// Case-insensitive natural comparison with numeric runs compared by value.
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let mut i = 0;
    let mut j = 0;
    while i < left_chars.len() && j < right_chars.len() {
        let a = left_chars[i];
        let b = right_chars[j];
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let (a_value, a_next) = number_at(&left_chars, i);
            let (b_value, b_next) = number_at(&right_chars, j);
            match a_value.cmp(&b_value) {
                Ordering::Equal => {
                    i = a_next;
                    j = b_next;
                }
                other => return other,
            }
        } else {
            match a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()) {
                Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                other => return other,
            }
        }
    }
    left_chars.len().cmp(&right_chars.len())
}

/// Parses the digit run starting at `start`, returning its value and the index after it.
fn number_at(chars: &[char], start: usize) -> (u128, usize) {
    let mut value: u128 = 0;
    let mut index = start;
    while index < chars.len() && chars[index].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(u128::from(chars[index].to_digit(10).unwrap_or(0)));
        index += 1;
    }
    (value, index)
}

/// A directory listing plus the index of the current file.
#[derive(Debug, Clone)]
pub struct DirectoryModel {
    directory: PathBuf,
    entries: Vec<DirectoryEntry>,
    index: Option<usize>,
}

impl DirectoryModel {
    /// Lists `directory` and selects its first entry when one exists.
    pub fn open(directory: &Path) -> Result<Self, DirectoryError> {
        let entries = list_directory(directory)?;
        let index = (!entries.is_empty()).then_some(0);
        Ok(Self {
            directory: directory.to_path_buf(),
            entries,
            index,
        })
    }

    /// Lists the parent directory and selects `path`.
    ///
    /// A file whose name fails the extension filter is still inserted, matching upstream's
    /// `forceInsertFileEntry`, because the decoder decides by content
    /// (`qimgv/core.cpp:1240`).
    pub fn open_at(path: &Path) -> Result<Self, DirectoryError> {
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| DirectoryError::Io {
                path: path.to_path_buf(),
                message: "path has no file name".to_owned(),
            })?;
        let mut model = Self::open(&directory)?;
        if !model.select_name(&name) {
            if !path.is_file() {
                return Err(DirectoryError::Io {
                    path: path.to_path_buf(),
                    message: "not a file".to_owned(),
                });
            }
            model.insert_forced(path.to_path_buf(), name);
        }
        Ok(model)
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn entries(&self) -> &[DirectoryEntry] {
        &self.entries
    }

    pub fn index(&self) -> Option<usize> {
        self.index
    }

    pub fn current(&self) -> Option<&DirectoryEntry> {
        self.index.and_then(|index| self.entries.get(index))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Moves to the next entry. Stops at the end, which is upstream's default
    /// `folderEndAction=0` behavior; looping and adjacent-directory moves arrive in M4.
    pub fn next_entry(&mut self) -> Option<&DirectoryEntry> {
        let index = self.index?;
        if index + 1 < self.entries.len() {
            self.index = Some(index + 1);
            self.entries.get(index + 1)
        } else {
            None
        }
    }

    /// Moves to the previous entry. Stops at the start.
    pub fn prev_entry(&mut self) -> Option<&DirectoryEntry> {
        let index = self.index?;
        if index > 0 {
            self.index = Some(index - 1);
            self.entries.get(index - 1)
        } else {
            None
        }
    }

    /// Selects the entry with this file name; returns whether it was found.
    pub fn select_name(&mut self, name: &str) -> bool {
        match self.entries.iter().position(|entry| entry.name() == name) {
            Some(index) => {
                self.index = Some(index);
                true
            }
            None => false,
        }
    }

    fn insert_forced(&mut self, path: PathBuf, name: String) {
        let entry = DirectoryEntry::new(path, name);
        let position = self
            .entries
            .partition_point(|existing| natural_cmp(existing.name(), entry.name()) == Ordering::Less);
        self.entries.insert(position, entry);
        self.index = Some(position);
    }
}

impl DirectorySource for DirectoryModel {
    fn list(&self, directory: &Path) -> Result<Vec<DirectoryEntry>, DirectoryError> {
        list_directory(directory)
    }
}
