//! Directory scan and index navigation for the qimgv Rust port.
//!
//! Zero-allocation strict-weak-ordering natural comparator, `d_type`-first directory scanning
//! (skipping `statx` syscalls for regular files in name-sort mode and for unsupported
//! extensions), lightweight subdirectory-only sibling lookup, and absolute path normalization.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use qimgv_core::{DirectoryEntry, DirectoryError, DirectorySource};

/// Listing and ordering settings: `sortingMode`, `sortFolders`, `showHiddenFiles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListOptions {
    /// 0 name, 1 name desc, 2 size, 3 size desc, 4 time, 5 time desc.
    pub sorting_mode: i32,
    pub sort_folders: bool,
    pub show_hidden: bool,
    /// List video/audio files too (`videoPlayback`).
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
/// subdirectories, each sorted by `compareFunction`.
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
    let need_stat_for_sort = matches!(options.sorting_mode, 2..=5);
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !options.show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        // Use d_type from getdents64 (0 syscalls on Linux) to avoid stat() on unsupported
        // files and, in name-sort modes, on regular files altogether.
        let ft = item.file_type().ok();
        let (is_dir, is_file) = match ft {
            Some(ft) if ft.is_dir() => (true, false),
            Some(ft) if ft.is_file() => (false, true),
            _ => match fs::metadata(&path) {
                Ok(meta) => (meta.is_dir(), meta.is_file()),
                Err(_) => continue,
            },
        };
        if is_dir {
            dirs.push(DirectoryEntry::new(path, name));
        } else if is_file
            && (is_supported_name(&name) || (options.video && qimgv_core::is_media_path(Path::new(&name))))
        {
            let (size, modified) = if need_stat_for_sort {
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH))
            } else {
                (0, std::time::UNIX_EPOCH)
            };
            files.push(Scanned {
                entry: DirectoryEntry::new(path, name),
                size,
                modified,
            });
        }
    }
    // All entries share `directory`, so comparing `entry.name()` produces the identical order
    // without re-scanning the shared directory prefix on every comparison.
    let by_name = |a: &DirectoryEntry, b: &DirectoryEntry| natural_cmp(a.name(), b.name());
    files.sort_by(|a, b| {
        let primary = match options.sorting_mode {
            1 => by_name(&b.entry, &a.entry),
            2 => a.size.cmp(&b.size),
            3 => b.size.cmp(&a.size),
            4 => a.modified.cmp(&b.modified),
            5 => b.modified.cmp(&a.modified),
            _ => by_name(&a.entry, &b.entry),
        };
        primary.then_with(|| by_name(&a.entry, &b.entry))
    });
    let dirs_descending = options.sort_folders && options.sorting_mode == 1;
    dirs.sort_by(|a, b| if dirs_descending { by_name(b, a) } else { by_name(a, b) });
    Ok((files.into_iter().map(|s| s.entry).collect(), dirs))
}

/// Lightweight subdirectory-only scan for `sibling_directory`: skips all regular files and
/// avoids `stat()` on non-symlink entries.
fn scan_subdirs(directory: &Path, options: &ListOptions) -> Result<Vec<DirectoryEntry>, DirectoryError> {
    let read = fs::read_dir(directory).map_err(|error| DirectoryError::Io {
        path: directory.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut dirs = Vec::new();
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !options.show_hidden && name.starts_with('.') {
            continue;
        }
        let is_dir = match item.file_type().ok() {
            Some(ft) if ft.is_dir() => true,
            Some(ft) if ft.is_file() => false,
            _ => fs::metadata(item.path()).is_ok_and(|m| m.is_dir()),
        };
        if is_dir {
            dirs.push(DirectoryEntry::new(item.path(), name));
        }
    }
    let dirs_descending = options.sort_folders && options.sorting_mode == 1;
    dirs.sort_by(|a, b| {
        if dirs_descending {
            natural_cmp(b.name(), a.name())
        } else {
            natural_cmp(a.name(), b.name())
        }
    });
    Ok(dirs)
}

/// True when the file name carries an extension the decoders accept.
pub fn is_supported_name(name: &str) -> bool {
    qimgv_core::is_image_path(Path::new(name))
}

/// Zero-allocation case-insensitive natural comparison with numeric runs compared by value
/// and a strict weak ordering guarantee (handles leading zeros and equal-value ties
/// transitively so `slice::sort_by` never panics).
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let lb = left.as_bytes();
    let rb = right.as_bytes();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < lb.len() && j < rb.len() {
        let a = lb[i];
        let b = rb[j];
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let (a_start, mut a_end) = (i, i);
            while a_end < lb.len() && lb[a_end].is_ascii_digit() {
                a_end += 1;
            }
            let (b_start, mut b_end) = (j, j);
            while b_end < rb.len() && rb[b_end].is_ascii_digit() {
                b_end += 1;
            }
            // Strip leading zeros to compare arbitrary-length unsigned integers without overflow.
            let a_trim = trim_leading_zeros(&lb[a_start..a_end]);
            let b_trim = trim_leading_zeros(&rb[b_start..b_end]);
            match a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim)) {
                Ordering::Equal => {
                    i = a_end;
                    j = b_end;
                }
                other => return other,
            }
        } else if a < 0x80 && b < 0x80 {
            match a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()) {
                Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                other => return other,
            }
        } else {
            let ac = left[i..].chars().next().expect("valid utf-8 boundary");
            let bc = right[j..].chars().next().expect("valid utf-8 boundary");
            match ac.to_ascii_lowercase().cmp(&bc.to_ascii_lowercase()) {
                Ordering::Equal => {
                    i += ac.len_utf8();
                    j += bc.len_utf8();
                }
                other => return other,
            }
        }
    }
    // Compare remaining unconsumed bytes first, then exact tie-breaker for strict total order.
    (lb.len() - i)
        .cmp(&(rb.len() - j))
        .then_with(|| left.cmp(right))
}

#[inline]
fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let mut k = 0;
    while k < digits.len() && digits[k] == b'0' {
        k += 1;
    }
    &digits[k..]
}

fn normalize_dir(directory: &Path) -> PathBuf {
    std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf())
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
        let directory = normalize_dir(directory);
        let (entries, dirs) = scan(&directory, options)?;
        let index = (!entries.is_empty()).then_some(0);
        Ok(Self {
            directory,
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
        let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let directory = abs_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| normalize_dir(Path::new(".")));
        let name = abs_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| DirectoryError::Io {
                path: path.to_path_buf(),
                message: "path has no file name".to_owned(),
            })?;
        let mut model = Self::open_with(&directory, options)?;
        if !model.select_name(&name) {
            if !abs_path.is_file() {
                return Err(DirectoryError::Io {
                    path: path.to_path_buf(),
                    message: "not a file".to_owned(),
                });
            }
            model.insert_forced(abs_path, name);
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
    /// `folderEndAction=0` behavior.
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
        let siblings = scan_subdirs(parent, &self.options).ok()?;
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

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn natural_cmp_is_strict_total_order() {
        let items = ["/d/1a", "/d/01", "/d/1b", "001", "1a", "1", "01", "2", "10", "a1", "A1", "a01"];
        for &a in &items {
            assert_eq!(natural_cmp(a, a), Ordering::Equal);
            for &b in &items {
                assert_eq!(natural_cmp(a, b), natural_cmp(b, a).reverse(), "{a} vs {b}");
                for &c in &items {
                    if natural_cmp(a, b) != Ordering::Greater && natural_cmp(b, c) != Ordering::Greater {
                        assert_ne!(natural_cmp(a, c), Ordering::Greater, "transitivity: {a} <= {b} <= {c}");
                    }
                }
            }
        }
        let mut sorted = items.to_vec();
        sorted.sort_by(|a, b| natural_cmp(a, b));
    }
}
