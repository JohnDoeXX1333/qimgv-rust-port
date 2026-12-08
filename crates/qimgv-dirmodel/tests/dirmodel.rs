use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

use qimgv_core::DirectoryError;
use qimgv_dirmodel::{DirectoryModel, list_directory, natural_cmp};

static NEXT_ID: AtomicU32 = AtomicU32::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, AtomicOrdering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "qimgv-dirmodel-test-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn touch(&self, name: &str) {
        fs::write(self.0.join(name), b"fixture").unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(model: &DirectoryModel) -> Vec<&str> {
    model.entries().iter().map(|entry| entry.name()).collect()
}

#[test]
fn natural_order_compares_numbers_by_value() {
    assert_eq!(natural_cmp("img2.png", "img10.png"), Ordering::Less);
    assert_eq!(natural_cmp("img10.png", "img2.png"), Ordering::Greater);
    assert_eq!(natural_cmp("A.png", "b.png"), Ordering::Less);
    assert_eq!(natural_cmp("photo.png", "photo.png"), Ordering::Equal);
}

#[test]
fn listing_skips_hidden_names_directories_and_unsupported_extensions() {
    let dir = TempDir::new();
    dir.touch("b10.PNG");
    dir.touch("b2.jpg");
    dir.touch("a.jpeg");
    dir.touch(".hidden.png");
    dir.touch("notes.txt");
    fs::create_dir(dir.path().join("sub.png")).unwrap();

    let entries = list_directory(dir.path()).unwrap();
    let names: Vec<&str> = entries.iter().map(|entry| entry.name()).collect();
    assert_eq!(names, ["a.jpeg", "b2.jpg", "b10.PNG"]);
}

#[test]
fn steps_next_and_prev_and_stops_at_the_edges() {
    let dir = TempDir::new();
    for name in ["b10.PNG", "a.jpeg", "b2.jpg"] {
        dir.touch(name);
    }

    let mut model = DirectoryModel::open_at(&dir.path().join("b2.jpg")).unwrap();
    assert_eq!(names(&model), ["a.jpeg", "b2.jpg", "b10.PNG"]);
    assert_eq!(model.current().unwrap().name(), "b2.jpg");

    assert_eq!(model.next_entry().unwrap().name(), "b10.PNG");
    assert_eq!(model.next_entry(), None);
    assert_eq!(model.current().unwrap().name(), "b10.PNG");

    assert_eq!(model.prev_entry().unwrap().name(), "b2.jpg");
    assert_eq!(model.prev_entry().unwrap().name(), "a.jpeg");
    assert_eq!(model.prev_entry(), None);
    assert_eq!(model.current().unwrap().name(), "a.jpeg");
}

#[test]
fn opening_a_directory_selects_the_first_entry() {
    let dir = TempDir::new();
    dir.touch("z.png");
    dir.touch("a.png");
    let model = DirectoryModel::open(dir.path()).unwrap();
    assert_eq!(model.current().unwrap().name(), "a.png");
}

#[test]
fn empty_directory_has_no_current_entry() {
    let dir = TempDir::new();
    let mut model = DirectoryModel::open(dir.path()).unwrap();
    assert!(model.is_empty());
    assert!(model.current().is_none());
    assert!(model.next_entry().is_none());
    assert!(model.prev_entry().is_none());
}

#[test]
fn opening_a_file_outside_the_extension_filter_inserts_it_in_order() {
    let dir = TempDir::new();
    dir.touch("a.png");
    dir.touch("zzz.dat");

    let model = DirectoryModel::open_at(&dir.path().join("zzz.dat")).unwrap();
    assert_eq!(names(&model), ["a.png", "zzz.dat"]);
    assert_eq!(model.current().unwrap().name(), "zzz.dat");
}

#[test]
fn missing_directory_is_rejected() {
    let dir = TempDir::new();
    let missing = dir.path().join("does-not-exist");
    assert!(matches!(
        DirectoryModel::open(&missing),
        Err(DirectoryError::NotADirectory { .. })
    ));
}

// M4: expected orders follow upstream's comparators (directorymanager.cpp:23-60).

fn write_sized(dir: &TempDir, name: &str, bytes: usize) {
    fs::write(dir.path().join(name), vec![0u8; bytes]).unwrap();
}

fn opts(sorting_mode: i32) -> qimgv_dirmodel::ListOptions {
    qimgv_dirmodel::ListOptions { sorting_mode, sort_folders: true, show_hidden: false, video: false }
}

#[test]
fn size_modes_sort_by_byte_count() {
    let dir = TempDir::new();
    write_sized(&dir, "a.png", 300);
    write_sized(&dir, "b.png", 100);
    write_sized(&dir, "c.png", 200);
    let asc = DirectoryModel::open_with(dir.path(), &opts(2)).unwrap();
    assert_eq!(names(&asc), ["b.png", "c.png", "a.png"]);
    let desc = DirectoryModel::open_with(dir.path(), &opts(3)).unwrap();
    assert_eq!(names(&desc), ["a.png", "c.png", "b.png"]);
}

#[test]
fn time_modes_sort_by_modification_time() {
    let dir = TempDir::new();
    for (name, secs) in [("x.png", 3_000), ("y.png", 1_000), ("z.png", 2_000)] {
        dir.touch(name);
        let file = fs::File::options().write(true).open(dir.path().join(name)).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
    }
    let asc = DirectoryModel::open_with(dir.path(), &opts(4)).unwrap();
    assert_eq!(names(&asc), ["y.png", "z.png", "x.png"]);
    let desc = DirectoryModel::open_with(dir.path(), &opts(5)).unwrap();
    assert_eq!(names(&desc), ["x.png", "z.png", "y.png"]);
}

#[test]
fn name_desc_and_hidden_files() {
    let dir = TempDir::new();
    for name in ["img2.png", "img10.png", "img1.png", ".hidden.png"] {
        dir.touch(name);
    }
    let desc = DirectoryModel::open_with(dir.path(), &opts(1)).unwrap();
    assert_eq!(names(&desc), ["img10.png", "img2.png", "img1.png"]);
    let shown = qimgv_dirmodel::ListOptions { show_hidden: true, ..opts(0) };
    let all = DirectoryModel::open_with(dir.path(), &shown).unwrap();
    assert_eq!(names(&all), [".hidden.png", "img1.png", "img2.png", "img10.png"]);
}

#[test]
fn step_wraps_only_when_looping() {
    let dir = TempDir::new();
    for name in ["1.png", "2.png"] {
        dir.touch(name);
    }
    let mut model = DirectoryModel::open(dir.path()).unwrap();
    assert!(model.step(true, false));
    assert!(!model.step(true, false));
    assert_eq!(model.index(), Some(1));
    assert!(model.step(true, true));
    assert_eq!(model.index(), Some(0));
    assert!(model.step(false, true));
    assert_eq!(model.index(), Some(1));
}

#[test]
fn sibling_directories_in_path_order() {
    let root = TempDir::new();
    for sub in ["d1", "d2", "d10"] {
        fs::create_dir(root.path().join(sub)).unwrap();
    }
    let model = DirectoryModel::open(&root.path().join("d2")).unwrap();
    assert_eq!(model.sibling_directory(true), Some(root.path().join("d10")));
    assert_eq!(model.sibling_directory(false), Some(root.path().join("d1")));
    let last = DirectoryModel::open(&root.path().join("d10")).unwrap();
    assert_eq!(last.sibling_directory(true), None);
}

#[test]
fn randomizer_walks_a_shuffled_order() {
    // Randomizer::next/prev step through a permutation and reshuffle at its ends, keeping
    // the current item, so consecutive results never repeat and every item comes up.
    for seed in [1, 42, 7_777] {
        let mut r = qimgv_dirmodel::Randomizer::new(20, seed);
        r.set_current(5);
        let mut last = 5;
        let mut seen = [false; 20];
        for step in 0..200 {
            let value = if step % 7 == 6 { r.prev_index() } else { r.next_index() }.unwrap();
            assert!(value < 20);
            assert_ne!(value, last, "seed {seed} step {step}");
            seen[value] = true;
            last = value;
        }
        assert!(seen.iter().all(|s| *s), "seed {seed}");
    }
}

#[test]
fn relative_dot_path_normalizes_to_absolute_directory() {
    let model = DirectoryModel::open(Path::new(".")).unwrap();
    assert!(model.directory().is_absolute(), "expected absolute dir, got {:?}", model.directory());
    assert!(model.directory().parent().is_some());
}
