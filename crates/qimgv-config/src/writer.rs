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
    String::from_utf8(update_general_bytes(text.as_bytes(), changes))
        .expect("UTF-8 input produces UTF-8 output")
}

/// Byte-preserving variant of [`update_general`]: leaves non-UTF-8 lines (such as Qt
/// `@Variant(...)` blobs in `[Scripts]`) untouched byte-for-byte. Preserves UTF-8 BOMs,
/// treats bare pre-section keys as `[General]`, and updates the last matching duplicate key
/// (matching `IniFile::parse` precedence).
pub fn update_general_bytes(raw: &[u8], changes: &[(&str, Value)]) -> Vec<u8> {
    let (bom, content) = match raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (&[0xEF, 0xBB, 0xBF][..], rest),
        None => (&[][..], raw),
    };
    let trailing_newline = content.ends_with(b"\n");
    let body = content.strip_suffix(b"\n").unwrap_or(content);
    let mut lines: Vec<Vec<u8>> = if body.is_empty() {
        Vec::new()
    } else {
        body.split(|&b| b == b'\n').map(|l| l.to_vec()).collect()
    };
    let mut section_start = None;
    let mut first_section = None;
    let mut section_end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = trim_ascii_bytes(line);
        if trimmed.starts_with(b"[") {
            if first_section.is_none() {
                first_section = Some(i);
            }
            if section_start.is_some() {
                section_end = i;
                break;
            }
            if trimmed.eq_ignore_ascii_case(b"[general]") {
                section_start = Some(i);
            }
        }
    }
    let has_bare_keys = (0..first_section.unwrap_or(lines.len()))
        .any(|i| lines[i].contains(&b'='));
    let (key_start, mut section_end) = match section_start {
        Some(s) => (s + 1, section_end),
        None if has_bare_keys => (0, first_section.unwrap_or(lines.len())),
        None => {
            lines.insert(0, b"[General]".to_vec());
            (1, 1)
        }
    };
    for (key, value) in changes {
        let new_line = format!("{key}={}", value.to_ini()).into_bytes();
        // Match the last occurrence so precedence agrees with `IniFile::parse`.
        let existing = (key_start..section_end).rev().find(|&i| {
            lines[i]
                .iter()
                .position(|&b| b == b'=')
                .is_some_and(|eq| trim_ascii_bytes(&lines[i][..eq]) == key.as_bytes())
        });
        match existing {
            Some(i) => lines[i] = new_line,
            None => {
                // Keep the blank line that separates sections after the new key.
                let mut at = section_end;
                while at > key_start && trim_ascii_bytes(&lines[at - 1]).is_empty() {
                    at -= 1;
                }
                lines.insert(at, new_line);
                section_end += 1;
            }
        }
    }
    let mut out = Vec::with_capacity(bom.len() + raw.len() + 64);
    out.extend_from_slice(bom);
    out.extend_from_slice(&lines.join(&b'\n'));
    if trailing_newline || content.is_empty() {
        out.push(b'\n');
    }
    out
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Writes `changes` into `path` if its modification time still equals `read_at`.
/// Returns the new modification time on disk so callers can allow subsequent saves in the
/// same session.
pub fn write_general(
    path: &Path,
    changes: &[(&str, Value)],
    read_at: Option<SystemTime>,
) -> Result<Option<SystemTime>, WriteError> {
    if modified(path) != read_at {
        return Err(WriteError::ChangedOnDisk);
    }
    let raw = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(WriteError::Io(e)),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        fs::copy(path, backup_path(path))?;
    }
    let tmp = path.with_extension("conf.tmp-qimgv-rs");
    fs::write(&tmp, update_general_bytes(&raw, changes))?;
    fs::rename(&tmp, path)?;
    Ok(modified(path))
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
        let new_stamp = write_general(&path, &[("JPEGSaveQuality", Value::Int(80))], stamp).unwrap();
        let ini = crate::IniFile::parse(&fs::read(&path).unwrap());
        assert_eq!(ini.int_or("JPEGSaveQuality", 0), 80);
        assert_eq!(ini.string_list("Controls/shortcuts"), ["zoomIn=+", "exit=Alt+X"]);
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), CONF);
        // Second save using the returned mtime succeeds.
        write_general(&path, &[("JPEGSaveQuality", Value::Int(85))], new_stamp).unwrap();
        let ini = crate::IniFile::parse(&fs::read(&path).unwrap());
        assert_eq!(ini.int_or("JPEGSaveQuality", 0), 85);
        // A stale timestamp means another writer touched the file: refuse.
        let stale = Some(SystemTime::UNIX_EPOCH);
        assert!(matches!(write_general(&path, &[("x", Value::Int(1))], stale), Err(WriteError::ChangedOnDisk)));
    }

    #[test]
    fn preserves_non_utf8_variant_bytes() {
        let raw = b"[General]\nblurBackground=true\n\n[Scripts]\nscript\\1\\value=@Variant(\x00\x00\x00\x7f\xff\xfe)\n";
        let out = update_general_bytes(raw, &[("blurBackground", Value::Bool(false))]);
        assert!(out.starts_with(b"[General]\nblurBackground=false\n"));
        assert!(out.ends_with(b"[Scripts]\nscript\\1\\value=@Variant(\x00\x00\x00\x7f\xff\xfe)\n"));
    }

    #[test]
    fn handles_utf8_bom_bare_keys_and_duplicate_precedence() {
        let bom_raw = b"\xEF\xBB\xBF[General]\nfoo=1\nfoo=2\n\n[Controls]\na=b\n";
        let out = update_general_bytes(bom_raw, &[("foo", Value::Int(9))]);
        assert!(out.starts_with(b"\xEF\xBB\xBF[General]\nfoo=1\nfoo=9\n"));
        let ini = crate::IniFile::parse(&out);
        assert_eq!(ini.int_or("foo", 0), 9);

        let bare = b"blurBackground=true\n\n[Controls]\na=b\n";
        let out2 = update_general_bytes(bare, &[("blurBackground", Value::Bool(false))]);
        assert_eq!(out2, b"blurBackground=false\n\n[Controls]\na=b\n");
    }
}
