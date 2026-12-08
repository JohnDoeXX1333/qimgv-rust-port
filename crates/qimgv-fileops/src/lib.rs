//! Lane E, milestone M6: file operations.
//!
//! Ports `FileOperations` (`upstream/qimgv/utils/fileoperations.cpp`): copy and move with
//! upstream's checks and backup-on-overwrite, rename, permanent removal and trash, plus
//! `Core::setWallpaper` and `Core::showInDirectory` (`upstream/qimgv/core.cpp:725-760,
//! 1134-1162`).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use md5::{Digest, Md5};

/// `FileOpResult` with upstream's messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOpError {
    DestinationFileExists,
    DestinationDirExists,
    SourceNotWritable,
    DestinationNotWritable,
    SourceDoesNotExist,
    DestinationDoesNotExist,
    DirectoryNotEmpty,
    NothingToDo,
    OtherError,
}

impl fmt::Display for FileOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DestinationFileExists => "Destination file exists.",
            Self::DestinationDirExists => "Destination directory exists.",
            Self::SourceNotWritable => "Source file is not writable.",
            Self::DestinationNotWritable => "Destination is not writable.",
            Self::SourceDoesNotExist => "Source file does not exist.",
            Self::DestinationDoesNotExist => "Destination does not exist.",
            Self::DirectoryNotEmpty => "Directory is not empty.",
            Self::NothingToDo => "Nothing to do.",
            Self::OtherError => "Other error.",
        })
    }
}

impl std::error::Error for FileOpError {}

pub type FileOpResult = Result<PathBuf, FileOpError>;

/// `generateHash`: md5 of the path in hex.
fn hash(path: &Path) -> String {
    Md5::digest(path.to_string_lossy().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn writable_dir(dir: &Path) -> bool {
    // access(2) W_OK: what QFileInfo::isWritable checks.
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// Shared checks of `copyFileTo` and `moveFileTo`. Returns the destination path and, when
/// it exists and `force` is set, the backup path it was renamed to.
fn prepare(src: &Path, dest_dir: &Path, force: bool) -> Result<(PathBuf, Option<PathBuf>), FileOpError> {
    let src_dir = src.parent().unwrap_or(Path::new(""));
    if dest_dir == src_dir {
        return Err(FileOpError::NothingToDo);
    }
    if !src.exists() {
        return Err(FileOpError::SourceDoesNotExist);
    }
    if !dest_dir.exists() {
        return Err(FileOpError::DestinationDoesNotExist);
    }
    if !writable_dir(dest_dir) {
        return Err(FileOpError::DestinationNotWritable);
    }
    let dest = dest_dir.join(src.file_name().ok_or(FileOpError::OtherError)?);
    if dest.exists() {
        if dest.is_dir() {
            return Err(FileOpError::DestinationDirExists);
        }
        if !force {
            return Err(FileOpError::DestinationFileExists);
        }
        let mut backup = dest.clone().into_os_string();
        backup.push(format!("_{}", hash(&dest)));
        let backup = PathBuf::from(backup);
        let _ = fs::remove_file(&backup);
        fs::rename(&dest, &backup).map_err(|_| FileOpError::OtherError)?;
        return Ok((dest, Some(backup)));
    }
    Ok((dest, None))
}

fn finish(result: std::io::Result<()>, dest: &Path, backup: Option<PathBuf>) -> FileOpResult {
    match (result, backup) {
        (Ok(()), Some(backup)) => {
            let _ = fs::remove_file(backup);
            Ok(dest.to_path_buf())
        }
        (Ok(()), None) => Ok(dest.to_path_buf()),
        (Err(_), Some(backup)) => {
            let _ = fs::rename(backup, dest);
            Err(FileOpError::OtherError)
        }
        (Err(_), None) => Err(FileOpError::OtherError),
    }
}

/// `copyFileTo`: copies keeping modification and access times; an overwritten file is
/// backed up and restored if the copy fails.
pub fn copy_file_to(src: &Path, dest_dir: &Path, force: bool) -> FileOpResult {
    let (dest, backup) = prepare(src, dest_dir, force)?;
    let result = fs::copy(src, &dest).map(|_| ()).and_then(|()| {
        let meta = fs::metadata(src)?;
        let times = fs::FileTimes::new()
            .set_modified(meta.modified()?)
            .set_accessed(meta.accessed()?);
        fs::File::options().write(true).open(&dest)?.set_times(times)
    });
    finish(result, &dest, backup)
}

/// `moveFileTo`: rename, falling back to copy and remove across filesystems.
pub fn move_file_to(src: &Path, dest_dir: &Path, force: bool) -> FileOpResult {
    let (dest, backup) = prepare(src, dest_dir, force)?;
    let result = fs::rename(src, &dest).or_else(|_| {
        fs::copy(src, &dest)?;
        let meta = fs::metadata(src)?;
        let times = fs::FileTimes::new().set_modified(meta.modified()?).set_accessed(meta.accessed()?);
        fs::File::options().write(true).open(&dest)?.set_times(times)?;
        fs::remove_file(src)
    });
    finish(result, &dest, backup)
}

/// `FileOperations::rename`: a new name in the same directory; never overwrites.
pub fn rename_file(src: &Path, new_name: &str) -> FileOpResult {
    if new_name.is_empty() || new_name.contains('/') {
        return Err(FileOpError::OtherError);
    }
    if !src.exists() {
        return Err(FileOpError::SourceDoesNotExist);
    }
    let dest = src.with_file_name(new_name);
    if dest == src {
        return Err(FileOpError::NothingToDo);
    }
    if dest.exists() {
        return Err(if dest.is_dir() { FileOpError::DestinationDirExists } else { FileOpError::DestinationFileExists });
    }
    fs::rename(src, &dest).map_err(|_| FileOpError::OtherError)?;
    Ok(dest)
}

/// `removeFile(path, trash=false)`.
pub fn remove_file(path: &Path) -> Result<(), FileOpError> {
    if !path.exists() {
        return Err(FileOpError::SourceDoesNotExist);
    }
    fs::remove_file(path).map_err(|_| FileOpError::OtherError)
}

/// `removeFile(path, trash=true)`: the Freedesktop trash, as `QFile::moveToTrash`.
pub fn move_to_trash(path: &Path) -> Result<(), FileOpError> {
    if !path.exists() {
        return Err(FileOpError::SourceDoesNotExist);
    }
    trash::delete(path).map_err(|_| FileOpError::OtherError)
}

/// A program on `PATH`.
fn which(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| candidate.is_file())
}

/// `setWallpaper`. Upstream supports Plasma and GNOME only; on Hyprland the port uses awww,
/// then hyprpaper (reversible default from PLAN.md). Returns what was run.
pub fn set_wallpaper(path: &Path) -> Result<String, String> {
    let file = path.to_string_lossy().into_owned();
    let session = std::env::var("DESKTOP_SESSION").unwrap_or_default().to_lowercase();
    let hyprland = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    let attempt: Option<(&str, Vec<String>)> = if hyprland && which("awww").is_some() {
        Some(("awww", vec!["img".into(), file.clone()]))
    } else if hyprland && which("hyprctl").is_some() && which("hyprpaper").is_some() {
        Some(("hyprctl", vec!["hyprpaper".into(), "reload".into(), format!(",{file}")]))
    } else if session.contains("plasma") {
        Some(("plasma-apply-wallpaperimage", vec![file.clone()]))
    } else if session.contains("gnome") {
        Some(("gsettings", vec![
            "set".into(),
            "org.gnome.desktop.background".into(),
            "picture-uri".into(),
            file.clone(),
        ]))
    } else {
        None
    };
    let Some((program, args)) = attempt else {
        return Err(format!("Action is not supported in your desktop session (\"{session}\")"));
    };
    let status = Command::new(program).args(&args).status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(format!("{program} {}", args.join(" ")))
    } else {
        Err(format!("{program} failed ({status})"))
    }
}

/// `showInDirectory`: Dolphin or Nautilus with the file selected, otherwise the default
/// file manager on the directory.
pub fn show_in_directory(path: &Path) -> Result<String, String> {
    let default_fm = Command::new("xdg-mime")
        .args(["query", "default", "inode/directory"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let file = path.to_string_lossy().into_owned();
    let (program, args) = if default_fm.contains("dolphin") {
        ("dolphin", vec!["--select".to_owned(), file])
    } else if default_fm.contains("nautilus") {
        ("nautilus", vec!["--select".to_owned(), file])
    } else {
        let dir = path.parent().unwrap_or(path).to_string_lossy().into_owned();
        ("xdg-open", vec![dir])
    };
    Command::new(program)
        .args(&args)
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            format!("{program} {}", args.join(" "))
        })
        .map_err(|e| format!("{program}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qimgv-fileops-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dest")).unwrap();
        dir
    }

    // Expected results follow FileOperations::copyFileTo/moveFileTo checks in order.

    #[test]
    fn copy_keeps_times_and_refuses_same_directory() {
        let dir = tmp("copy");
        let src = dir.join("a.png");
        fs::write(&src, b"data").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
        let dest = copy_file_to(&src, &dir.join("dest"), false).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"data");
        assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), old);
        assert!(src.exists());
        assert_eq!(copy_file_to(&src, &dir, false), Err(FileOpError::NothingToDo));
    }

    #[test]
    fn existing_destination_needs_force_and_leaves_no_backup() {
        let dir = tmp("force");
        let src = dir.join("a.png");
        fs::write(&src, b"new").unwrap();
        fs::write(dir.join("dest/a.png"), b"old").unwrap();
        assert_eq!(copy_file_to(&src, &dir.join("dest"), false), Err(FileOpError::DestinationFileExists));
        copy_file_to(&src, &dir.join("dest"), true).unwrap();
        assert_eq!(fs::read(dir.join("dest/a.png")).unwrap(), b"new");
        let leftovers: Vec<_> = fs::read_dir(dir.join("dest")).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn move_and_error_cases() {
        let dir = tmp("move");
        let src = dir.join("m.png");
        fs::write(&src, b"x").unwrap();
        assert_eq!(move_file_to(&src, &dir.join("missing"), false), Err(FileOpError::DestinationDoesNotExist));
        let dest = move_file_to(&src, &dir.join("dest"), false).unwrap();
        assert!(!src.exists() && dest.exists());
        assert_eq!(move_file_to(&src, &dir.join("dest"), false), Err(FileOpError::SourceDoesNotExist));
        fs::create_dir(dir.join("dest/d.png")).unwrap();
        fs::write(dir.join("d.png"), b"y").unwrap();
        assert_eq!(move_file_to(&dir.join("d.png"), &dir.join("dest"), true), Err(FileOpError::DestinationDirExists));
    }

    #[test]
    fn rename_never_overwrites() {
        let dir = tmp("rename");
        fs::write(dir.join("a.png"), b"a").unwrap();
        fs::write(dir.join("b.png"), b"b").unwrap();
        assert_eq!(rename_file(&dir.join("a.png"), "b.png"), Err(FileOpError::DestinationFileExists));
        assert_eq!(rename_file(&dir.join("a.png"), "c.png").unwrap(), dir.join("c.png"));
        assert_eq!(rename_file(&dir.join("c.png"), "x/y.png"), Err(FileOpError::OtherError));
    }

    #[test]
    fn remove_permanently() {
        let dir = tmp("remove");
        fs::write(dir.join("r.png"), b"r").unwrap();
        remove_file(&dir.join("r.png")).unwrap();
        assert_eq!(remove_file(&dir.join("r.png")), Err(FileOpError::SourceDoesNotExist));
    }
}
