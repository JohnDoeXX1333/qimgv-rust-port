//! Opt-in config writing (PLAN.md 7.4): changes `[General]` keys of `qimgv.conf` in place,
//! leaving every other line byte-for-byte, after a backup, with an atomic rename, and only
//! if the file was not modified since it was read (qimgv rewrites it on exit).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A value as Qt's INI writer prints it.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Value {
    /// `QSettingsPrivate::variantToString` plus `iniEscapedString`: strings with commas,
    /// leading/trailing spaces, quotes, semicolons or backslashes are quoted and escaped.
    pub fn to_ini(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{}", *f as i64)
                } else {
                    format!("{f}")
                }
            }
            Self::Str(s) => {
                let needs_quotes = s.contains([',', '"', ';', '\\', '=']) || s.starts_with(' ') || s.ends_with(' ');
                let s = if s.starts_with('@') { format!("@{s}") } else { s.clone() };
                if needs_quotes {
                    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
                } else {
                    s
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum WriteError {
    /// The file changed after it was read; nothing was written.
    ChangedOnDisk,
    Io(io::Error),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ChangedOnDisk => f.write_str("the config file changed since it was read; not saved"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// Backup path next to the config: `qimgv.conf.bak-qimgv-rs`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak-qimgv-rs");
    PathBuf::from(name)
}

/// Replaces or adds `[General]` keys in `text`; other lines are unchanged.
pub fn update_general(text: &str, changes: &[(&str, Value)]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut section_start = None;
    let mut section_end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            if section_start.is_some() {
                section_end = i;
                break;
            }
            if t.eq_ignore_ascii_case("[general]") {
                section_start = Some(i);
            }
        }
    }
    let start = match section_start {
        Some(s) => s,
        None => {
            lines.insert(0, "[General]".to_owned());
            section_end = 1;
            0
        }
    };
    for (key, value) in changes {
        let new_line = format!("{key}={}", value.to_ini());
        let existing = (start + 1..section_end).find(|&i| {
            lines[i].split_once('=').is_some_and(|(k, _)| k.trim() == *key)
        });
        match existing {
            Some(i) => lines[i] = new_line,
            None => {
                // Keep the blank line that separates sections after the new key.
                let mut at = section_end;
                while at > start + 1 && lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                lines.insert(at, new_line);
                section_end += 1;
            }
        }
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Writes `changes` into `path` if its modification time still equals `read_at`.
pub fn write_general(path: &Path, changes: &[(&str, Value)], read_at: Option<SystemTime>) -> Result<(), WriteError> {
    if modified(path) != read_at {
        return Err(WriteError::ChangedOnDisk);
    }
    let text = fs::read_to_string(path).unwrap_or_default();
    if path.exists() {
        fs::copy(path, backup_path(path))?;
    }
    let tmp = path.with_extension("conf.tmp-qimgv-rs");
    fs::write(&tmp, update_general(&text, changes))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONF: &str = "[General]\nJPEGSaveQuality=95\nblurBackground=true\nzoomStep=0.20000000298023224\n\n[Controls]\nshortcuts=\"zoomIn=+\", \"exit=Alt+X\"\n";

    #[test]
    fn replaces_and_adds_keys_and_keeps_other_lines() {
        let out = update_general(CONF, &[("blurBackground", Value::Bool(false)), ("newKey", Value::Int(7))]);
        assert_eq!(
            out,
            "[General]\nJPEGSaveQuality=95\nblurBackground=false\nzoomStep=0.20000000298023224\nnewKey=7\n\n[Controls]\nshortcuts=\"zoomIn=+\", \"exit=Alt+X\"\n"
        );
    }

    #[test]
    fn strings_are_quoted_like_qt() {
        assert_eq!(Value::Str("0.05,0.1,1".into()).to_ini(), "\"0.05,0.1,1\"");
        assert_eq!(Value::Str("/usr/bin/mpv".into()).to_ini(), "/usr/bin/mpv");
        assert_eq!(Value::Str("@home".into()).to_ini(), "@@home");
        assert_eq!(Value::Float(2.0).to_ini(), "2");
        assert_eq!(Value::Float(0.25).to_ini(), "0.25");
    }

    #[test]
    fn written_file_reads_back_with_backup_and_mtime_guard() {
        let dir = std::env::temp_dir().join(format!("qimgv-writer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("qimgv.conf");
        fs::write(&path, CONF).unwrap();
        let stamp = modified(&path);
        write_general(&path, &[("JPEGSaveQuality", Value::Int(80))], stamp).unwrap();
        let ini = crate::IniFile::parse(&fs::read(&path).unwrap());
        assert_eq!(ini.int_or("JPEGSaveQuality", 0), 80);
        assert_eq!(ini.string_list("Controls/shortcuts"), ["zoomIn=+", "exit=Alt+X"]);
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), CONF);
        // A stale timestamp means another writer touched the file: refuse.
        let stale = Some(SystemTime::UNIX_EPOCH);
        assert!(matches!(write_general(&path, &[("x", Value::Int(1))], stale), Err(WriteError::ChangedOnDisk)));
    }
}
