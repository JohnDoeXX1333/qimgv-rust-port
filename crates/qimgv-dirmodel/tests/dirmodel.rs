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
