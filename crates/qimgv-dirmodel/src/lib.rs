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

/// Listing and ordering settings: `sortingMode`, `sortFolders`, `showHiddenFiles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListOptions {
    /// 0 name, 1 name desc, 2 size, 3 size desc, 4 time, 5 time desc.
    pub sorting_mode: i32,
    pub sort_folders: bool,
    pub show_hidden: bool,
    /// List video files too (`videoPlayback`).
    pub video: bool,
}

struct Scanned {
    entry: DirectoryEntry,
    size: u64,
    modified: std::time::SystemTime,
}

/// Lists the navigable files of `directory` with default options (name order, hidden
/// names excluded).
pub fn list_directory(directory: &Path) -> Result<Vec<DirectoryEntry>, DirectoryError> {
    Ok(scan(directory, &ListOptions::default())?.0)
}

/// `DirectoryManager::loadEntryList` and `sortEntryLists`
/// (`upstream/qimgv/components/directorymanager/directorymanager.cpp:311-396`): files and
/// subdirectories, each sorted by `compareFunction`. Name modes use `QCollator` numeric
/// order on the full path, here the case-insensitive natural comparison. Subdirectories
/// carry no size or time upstream, so size and time modes leave them in path order (a
/// deterministic stand-in for upstream's unspecified order); `sortFolders=false` always uses
/// path order. Equal sizes or times fall back to path order.
pub fn scan(
    directory: &Path,
    options: &ListOptions,
) -> Result<(Vec<DirectoryEntry>, Vec<DirectoryEntry>), DirectoryError> {
    if !directory.is_dir() {
        return Err(DirectoryError::NotADirectory {
            path: directory.to_path_buf(),
        });
    }
    let read = fs::read_dir(directory).map_err(|error| DirectoryError::Io {
        path: directory.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !options.show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            dirs.push(DirectoryEntry::new(path, name));
        } else if meta.is_file()
            && (is_supported_name(&name) || (options.video && qimgv_core::is_video_path(Path::new(&name))))
        {
            files.push(Scanned {
                entry: DirectoryEntry::new(path, name),
                size: meta.len(),
                modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            });
        }
    }
    let by_path = |a: &DirectoryEntry, b: &DirectoryEntry| {
        natural_cmp(&a.path().to_string_lossy(), &b.path().to_string_lossy())
    };
    files.sort_by(|a, b| {
        let primary = match options.sorting_mode {
            1 => by_path(&b.entry, &a.entry),
            2 => a.size.cmp(&b.size),
            3 => b.size.cmp(&a.size),
            4 => a.modified.cmp(&b.modified),
            5 => b.modified.cmp(&a.modified),
            _ => by_path(&a.entry, &b.entry),
        };
        primary.then_with(|| by_path(&a.entry, &b.entry))
    });
    let dirs_descending = options.sort_folders && options.sorting_mode == 1;
    dirs.sort_by(|a, b| if dirs_descending { by_path(b, a) } else { by_path(a, b) });
    Ok((files.into_iter().map(|s| s.entry).collect(), dirs))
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
    options: ListOptions,
    entries: Vec<DirectoryEntry>,
    dirs: Vec<DirectoryEntry>,
    index: Option<usize>,
}

impl DirectoryModel {
    /// Lists `directory` and selects its first entry when one exists.
    pub fn open(directory: &Path) -> Result<Self, DirectoryError> {
        Self::open_with(directory, &ListOptions::default())
    }

    pub fn open_with(directory: &Path, options: &ListOptions) -> Result<Self, DirectoryError> {
        let (entries, dirs) = scan(directory, options)?;
        let index = (!entries.is_empty()).then_some(0);
        Ok(Self {
            directory: directory.to_path_buf(),
            options: *options,
            entries,
            dirs,
            index,
        })
    }

    /// Lists the parent directory and selects `path`.
    ///
    /// A file whose name fails the extension filter is still inserted, matching upstream's
    /// `forceInsertFileEntry`, because the decoder decides by content
    /// (`qimgv/core.cpp:1240`).
    pub fn open_at(path: &Path) -> Result<Self, DirectoryError> {
        Self::open_at_with(path, &ListOptions::default())
    }

    pub fn open_at_with(path: &Path, options: &ListOptions) -> Result<Self, DirectoryError> {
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
        let mut model = Self::open_with(&directory, options)?;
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

    /// `Core::nextImage` / `prevImage` index arithmetic. With `wrap` (`folderEndAction=1`)
    /// the ends loop around; otherwise the step fails at an end.
    pub fn step(&mut self, forward: bool, wrap: bool) -> bool {
        let (Some(index), len) = (self.index, self.entries.len()) else {
            return false;
        };
        let next = if forward {
            if index + 1 < len {
                index + 1
            } else if wrap {
                0
            } else {
                return false;
            }
        } else if index > 0 {
            index - 1
        } else if wrap {
            len - 1
        } else {
            return false;
        };
        let changed = next != index;
        self.index = Some(next);
        changed
    }

    pub fn select_index(&mut self, index: usize) -> bool {
        if index < self.entries.len() {
            self.index = Some(index);
            true
        } else {
            false
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn subdirectories(&self) -> &[DirectoryEntry] {
        &self.dirs
    }

    pub fn options(&self) -> &ListOptions {
        &self.options
    }

    /// `nextOfDir` / `prevOfDir` of this directory within its parent
    /// (`upstream/qimgv/core.cpp:1299-1347`).
    pub fn sibling_directory(&self, forward: bool) -> Option<PathBuf> {
        let parent = self.directory.parent()?;
        let (_, siblings) = scan(parent, &self.options).ok()?;
        let position = siblings.iter().position(|d| d.path() == self.directory)?;
        let target = if forward { position.checked_add(1)? } else { position.checked_sub(1)? };
        siblings.get(target).map(|d| d.path().to_path_buf())
    }

    /// Re-lists the directory (after an external change), keeping the current file
    /// selected when it still exists, otherwise the entry now at its position.
    pub fn refresh(&mut self) -> Result<(), DirectoryError> {
        let current = self.current().map(|e| e.name().to_owned());
        let old_index = self.index;
        let (entries, dirs) = scan(&self.directory, &self.options)?;
        self.entries = entries;
        self.dirs = dirs;
        self.index = None;
        if let Some(name) = current {
            if self.select_name(&name) {
                return Ok(());
            }
        }
        if !self.entries.is_empty() {
            self.index = Some(old_index.unwrap_or(0).min(self.entries.len() - 1));
        }
        Ok(())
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
        // Forced entries keep name order even in size or time modes; upstream inserts with
        // the active comparator (`forceInsertFileEntry`).
        self.entries.insert(position, entry);
        self.index = Some(position);
    }
}

/// `Randomizer` (`upstream/qimgv/utils/randomizer.cpp`): a shuffled index order walked
/// forward and back; reaching the end reshuffles, keeping the current item.
#[derive(Debug, Clone, Default)]
pub struct Randomizer {
    order: Vec<usize>,
    position: usize,
    seed: u64,
}

impl Randomizer {
    pub fn new(count: usize, seed: u64) -> Self {
        let mut r = Self { order: (0..count).collect(), position: 0, seed: seed | 1 };
        r.shuffle();
        r
    }

    /// xorshift64*; upstream seeds mt19937 from the clock, so exact sequences differ.
    fn next_random(&mut self) -> u64 {
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn shuffle(&mut self) {
        for i in (1..self.order.len()).rev() {
            let j = (self.next_random() % (i as u64 + 1)) as usize;
            self.order.swap(i, j);
        }
    }

    pub fn set_current(&mut self, item: usize) {
        if let Some(position) = self.order.iter().position(|&i| i == item) {
            self.position = position;
        }
    }

    pub fn next_index(&mut self) -> Option<usize> {
        if self.order.is_empty() {
            return None;
        }
        while self.position == self.order.len() - 1 && self.order.len() > 1 {
            let current = self.order[self.position];
            self.shuffle();
            self.set_current(current);
        }
        if self.order.len() == 1 {
            return Some(self.order[0]);
        }
        self.position += 1;
        Some(self.order[self.position])
    }

    pub fn prev_index(&mut self) -> Option<usize> {
        if self.order.is_empty() {
            return None;
        }
        if self.order.len() == 1 {
            return Some(self.order[0]);
        }
        while self.position == 0 {
            let current = self.order[self.position];
            self.shuffle();
            self.set_current(current);
        }
        self.position -= 1;
        Some(self.order[self.position])
    }
}

impl DirectorySource for DirectoryModel {
    fn list(&self, directory: &Path) -> Result<Vec<DirectoryEntry>, DirectoryError> {
        list_directory(directory)
    }
}
