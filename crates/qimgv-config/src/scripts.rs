//! `[Scripts]`: user commands bound as `s:<name>` actions (`Settings::readScripts`,
//! `ScriptManager::runScript`, `upstream/qimgv/settings.cpp`, `components/scriptmanager/
//! scriptmanager.cpp`). Each value is a `@Variant` blob: QDataStream (Qt 4.0 format) of a
//! user type `Script` = QString command + bool blocking.

use crate::ini::{IniFile, RawValue};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub name: String,
    pub command: String,
    pub blocking: bool,
}

/// Decodes the bytes inside `@Variant(...)`.
fn decode_variant(bytes: &[u8]) -> Option<(String, bool)> {
    let mut pos = 0;
    let u32_at = |pos: &mut usize| -> Option<u32> {
        let v = u32::from_be_bytes(bytes.get(*pos..*pos + 4)?.try_into().ok()?);
        *pos += 4;
        Some(v)
    };
    let type_id = u32_at(&mut pos)?;
    if type_id != 127 {
        return None; // not a user type
    }
    let name_len = u32_at(&mut pos)? as usize;
    let type_name = bytes.get(pos..pos + name_len)?;
    pos += name_len;
    if type_name.strip_suffix(b"\0").unwrap_or(type_name) != b"Script" {
        return None;
    }
    let str_len = u32_at(&mut pos)?;
    let command = if str_len == u32::MAX {
        String::new()
    } else {
        let raw = bytes.get(pos..pos + str_len as usize)?;
        pos += str_len as usize;
        let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16(&units).ok()?
    };
    let blocking = *bytes.get(pos)? != 0;
    Some((command, blocking))
}

/// Reads the `[Scripts]` array; entries that do not decode are skipped.
pub fn scripts(ini: &IniFile) -> Vec<Script> {
    let size = ini.int_or("Scripts/script/size", 0).max(0);
    (1..=size)
        .filter_map(|i| {
            let name = ini.string(&format!("Scripts/script/{i}/name"))?;
            let RawValue::String(raw) = ini.raw(&format!("Scripts/script/{i}/value"))? else {
                return None;
            };
            let inner = raw.strip_prefix("@Variant(")?.strip_suffix(')')?;
            // The INI layer yields the blob as one char per byte (Latin-1).
            let bytes: Option<Vec<u8>> = inner.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
            let (command, blocking) = decode_variant(&bytes?)?;
            Some(Script { name, command, blocking })
        })
        .collect()
}

/// `ScriptManager::splitCommandLine`: whitespace separates, double quotes group.
pub fn split_command(line: &str) -> Vec<String> {
    #[derive(PartialEq)]
    enum State {
        Idle,
        Arg,
        Quoted,
    }
    let mut out = Vec::new();
    let mut arg = String::new();
    let mut state = State::Idle;
    for c in line.chars() {
        match state {
            State::Idle => {
                if c == '"' {
                    state = State::Quoted;
                } else if !c.is_whitespace() {
                    arg.push(c);
                    state = State::Arg;
                }
            }
            State::Arg => {
                if c == '"' {
                    state = State::Quoted;
                } else if !c.is_whitespace() {
                    arg.push(c);
                } else {
                    out.push(std::mem::take(&mut arg));
                    state = State::Idle;
                }
            }
            State::Quoted => {
                if c == '"' {
                    state = if arg.is_empty() { State::Idle } else { State::Arg };
                } else {
                    arg.push(c);
                }
            }
        }
    }
    if !arg.is_empty() {
        out.push(arg);
    }
    out
}

/// `processArguments`: `%file%` becomes the current file path.
pub fn arguments(command: &str, file: &str) -> Vec<String> {
    split_command(command).into_iter().map(|a| a.replace("%file%", file)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_scripts_written_by_qt() {
        // tests/fixtures/scripts.conf was written by Qt 6.12 QSettings with qimgv's Script
        // type and stream operators (gen_scripts.cpp).
        let ini = IniFile::parse(include_bytes!("../tests/fixtures/scripts.conf"));
        assert_eq!(
            scripts(&ini),
            [
                Script { name: "edit".into(), command: "gimp \"%file%\"".into(), blocking: false },
                Script { name: "echo, ä".into(), command: "/bin/echo hi %file%".into(), blocking: true },
            ]
        );
    }

    #[test]
    fn command_splitting_matches_upstream() {
        assert_eq!(split_command(r#"gimp "%file%""#), ["gimp", "%file%"]);
        assert_eq!(split_command(r#"cp "a b" c"#), ["cp", "a b", "c"]);
        assert_eq!(split_command("  x   y "), ["x", "y"]);
        assert_eq!(arguments("convert %file% %file%.png", "/p/a.jpg"), ["convert", "/p/a.jpg", "/p/a.jpg.png"]);
    }
}
