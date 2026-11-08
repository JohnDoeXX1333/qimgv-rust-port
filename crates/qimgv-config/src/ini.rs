//! Read-only reader for Qt's QSettings INI format, as written by qimgv on Linux.
//!
//! Ported from Qt 6.10 `qsettings.cpp`: `readIniLine`, `readIniFile`, `readIniSection`,
//! `iniUnescapedKey`, `iniUnescapedStringList` and `stringToVariant`. Accessors follow
//! QVariant's string conversions, because upstream reads every value with
//! `value(key, default).toInt()`, `.toBool()` and so on.

use std::collections::BTreeMap;

/// A raw value after INI unescaping. Strings keep a leading `@` type marker; it is
/// interpreted by the accessors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawValue {
    String(String),
    List(Vec<String>),
}

/// One parsed INI file. Keys are `group/key`, with `[General]` mapping to no prefix, as
/// QSettings exposes them. Later duplicates win.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IniFile {
    values: BTreeMap<String, RawValue>,
}

/// The QVariant a value decodes to, limited to the types qimgv stores.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Variant {
    String(String),
    StringList(Vec<String>),
    Rect([i32; 4]),
    /// `@Variant`, `@DateTime`, `@Size`, `@Point`, `@Invalid` and lists containing them.
    /// qimgv reads none of these as strings; they convert to empty values.
    Other,
}

impl IniFile {
    pub fn parse(data: &[u8]) -> Self {
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let mut values = BTreeMap::new();
        let mut section = String::new();
        let mut pos = 0;
        while let Some(line) = read_line(data, &mut pos) {
            let bytes = &data[line.start..line.start + line.len];
            if bytes.first() == Some(&b'[') {
                let end = bytes.iter().position(|&b| b == b']').unwrap_or(bytes.len());
                let name = trim(&bytes[1..end]);
                section.clear();
                if !name.eq_ignore_ascii_case(b"general") {
                    if name.eq_ignore_ascii_case(b"%general") {
                        section.push_str(&String::from_utf8_lossy(&name[1..]));
                    } else {
                        unescape_key(name, &mut section);
                    }
                    section.push('/');
                }
                continue;
            }
            let Some(equals) = line.equals else {
                continue;
            };
            let key_bytes = trim(&data[line.start..equals]);
            let value_bytes = &data[equals + 1..line.start + line.len];
            let mut key = section.clone();
            unescape_key(key_bytes, &mut key);
            values.insert(key, unescape_value(value_bytes));
        }
        Self { values }
    }

    pub fn raw(&self, key: &str) -> Option<&RawValue> {
        self.values.get(key)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    fn variant(&self, key: &str) -> Option<Variant> {
        Some(match self.values.get(key)? {
            RawValue::String(s) => string_to_variant(s),
            RawValue::List(items) => list_to_variant(items),
        })
    }

    /// `QVariant::toString`. A list converts only when it has exactly one element.
    pub fn string(&self, key: &str) -> Option<String> {
        Some(match self.variant(key)? {
            Variant::String(s) => s,
            Variant::StringList(mut items) if items.len() == 1 => items.remove(0),
            _ => String::new(),
        })
    }

    /// `value(key, default).toString()`.
    pub fn string_or(&self, key: &str, default: &str) -> String {
        self.string(key).unwrap_or_else(|| default.to_owned())
    }

    /// `value(key).toStringList()`: a missing key is an empty list, a plain string is a
    /// one-element list.
    pub fn string_list(&self, key: &str) -> Vec<String> {
        match self.variant(key) {
            None => Vec::new(),
            Some(Variant::String(s)) => vec![s],
            Some(Variant::StringList(items)) => items,
            Some(_) => Vec::new(),
        }
    }

    /// `value(key, default).toBool()`: a string is false when empty, `0` or `false`
    /// (any case), true otherwise.
    pub fn bool_or(&self, key: &str, default: bool) -> bool {
        match self.variant(key) {
            None => default,
            Some(Variant::String(s)) => !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false")),
            Some(_) => false,
        }
    }

    /// `value(key, default).toInt(&ok)`. A present but non-integer value is `(0, false)`.
    pub fn int(&self, key: &str, default: i32) -> (i32, bool) {
        match self.variant(key) {
            None => (default, true),
            Some(Variant::String(s)) => match s.trim().parse::<i32>() {
                Ok(value) => (value, true),
                Err(_) => (0, false),
            },
            Some(_) => (0, false),
        }
    }

    pub fn int_or(&self, key: &str, default: i32) -> i32 {
        self.int(key, default).0
    }

    /// `value(key, default).toDouble(&ok)`, also used for `toFloat` and `toReal`.
    pub fn float(&self, key: &str, default: f64) -> (f64, bool) {
        match self.variant(key) {
            None => (default, true),
            Some(Variant::String(s)) => match s.trim().parse::<f64>() {
                Ok(value) if value.is_finite() => (value, true),
                _ => (0.0, false),
            },
            Some(_) => (0.0, false),
        }
    }

    /// `value(key).toRect()` for `@Rect(x y w h)`.
    pub fn rect(&self, key: &str) -> Option<[i32; 4]> {
        match self.variant(key)? {
            Variant::Rect(rect) => Some(rect),
            _ => None,
        }
    }
}

struct Line {
    start: usize,
    len: usize,
    equals: Option<usize>,
}

/// `QConfFileSettingsPrivate::readIniLine`: one logical line, honoring quotes, backslash
/// continuations and `;` comments.
fn read_line(data: &[u8], pos: &mut usize) -> Option<Line> {
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c');
    let mut start = *pos;
    while start < data.len() && is_space(data[start]) {
        start += 1;
    }
    let mut equals = None;
    let mut in_quotes = false;
    let mut i = start;
    while i < data.len() {
        let ch = data[i];
        i += 1;
        match ch {
            b'=' => {
                if !in_quotes && equals.is_none() {
                    equals = Some(i - 1);
                }
            }
            b'\n' | b'\r' => {
                if i == start + 1 {
                    start += 1;
                } else if !in_quotes {
                    i -= 1;
                    break;
                }
            }
            b'\\' => {
                if i < data.len() {
                    let next = data[i];
                    i += 1;
                    if i < data.len() {
                        let after = data[i];
                        if (next == b'\n' && after == b'\r') || (next == b'\r' && after == b'\n') {
                            i += 1;
                        }
                    }
                }
            }
            b'"' => in_quotes = !in_quotes,
            b';' => {
                if i == start + 1 {
                    while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                        i += 1;
                    }
                    while i < data.len() && is_space(data[i]) {
                        i += 1;
                    }
                    start = i;
                } else if !in_quotes {
                    i -= 1;
                    break;
                }
            }
            _ => {}
        }
    }
    *pos = i;
    let len = i - start;
    (len > 0).then_some(Line { start, len, equals })
}

fn trim(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(start, |e| e + 1);
    &bytes[start..end]
}

/// `iniUnescapedKey`: `\` is a group separator, `%XX` and `%UXXXX` are escapes.
fn unescape_key(key: &[u8], out: &mut String) {
    let decoded: Vec<char> = String::from_utf8_lossy(key).chars().collect();
    let mut i = 0;
    while i < decoded.len() {
        let ch = decoded[i];
        if ch == '\\' {
            out.push('/');
            i += 1;
            continue;
        }
        if ch != '%' || i == decoded.len() - 1 {
            out.push(ch);
            i += 1;
            continue;
        }
        let (first, digits) = if decoded[i + 1] == 'U' { (i + 2, 4) } else { (i + 1, 2) };
        let parsed = (first + digits <= decoded.len())
            .then(|| decoded[first..first + digits].iter().collect::<String>())
            .and_then(|hex| u16::from_str_radix(&hex, 16).ok())
            .and_then(|code| char::from_u32(u32::from(code)));
        match parsed {
            Some(c) => {
                out.push(c);
                i = first + digits;
            }
            None => {
                out.push('%');
                i += 1;
            }
        }
    }
}

/// `iniUnescapedStringList`: quotes group, unquoted commas split a list, C escapes,
/// surrounding blanks of unquoted items are dropped.
fn unescape_value(value: &[u8]) -> RawValue {
    let mut current: Vec<u16> = Vec::new();
    let mut list: Option<Vec<String>> = None;
    let mut in_quotes = false;
    let mut quoted = false;
    let mut i = 0;
    let skip_spaces = |i: &mut usize| {
        while *i < value.len() && matches!(value[*i], b' ' | b'\t') {
            *i += 1;
        }
    };
    let finish = |buf: &mut Vec<u16>| String::from_utf16_lossy(buf);
    let chop_trailing = |buf: &mut Vec<u16>, limit: usize| {
        while buf.len() > limit && matches!(buf.last(), Some(&0x20) | Some(&0x09)) {
            buf.pop();
        }
    };

    skip_spaces(&mut i);
    let mut chop_limit = 0;
    while i < value.len() {
        match value[i] {
            b'\\' => {
                i += 1;
                if i >= value.len() {
                    break;
                }
                let ch = value[i];
                i += 1;
                let simple = match ch {
                    b'a' => Some(0x07),
                    b'b' => Some(0x08),
                    b'f' => Some(0x0c),
                    b'n' => Some(0x0a),
                    b'r' => Some(0x0d),
                    b't' => Some(0x09),
                    b'v' => Some(0x0b),
                    b'"' | b'?' | b'\'' | b'\\' => Some(u16::from(ch)),
                    _ => None,
                };
                if let Some(code) = simple {
                    current.push(code);
                } else if ch == b'x' {
                    let mut code: u16 = 0;
                    while i < value.len() && value[i].is_ascii_hexdigit() {
                        code = (code << 4) + (value[i] as char).to_digit(16).unwrap_or(0) as u16;
                        i += 1;
                    }
                    current.push(code);
                } else if (b'0'..=b'7').contains(&ch) {
                    let mut code = u16::from(ch - b'0');
                    while i < value.len() && (b'0'..=b'7').contains(&value[i]) {
                        code = (code << 3) + u16::from(value[i] - b'0');
                        i += 1;
                    }
                    current.push(code);
                } else if (ch == b'\n' || ch == b'\r')
                    && i < value.len()
                    && matches!(value[i], b'\n' | b'\r')
                    && value[i] != ch
                {
                    i += 1;
                }
                chop_limit = current.len();
            }
            b'"' => {
                i += 1;
                quoted = true;
                in_quotes = !in_quotes;
                if !in_quotes {
                    skip_spaces(&mut i);
                    chop_limit = current.len();
                }
            }
            b',' if !in_quotes => {
                if !quoted {
                    chop_trailing(&mut current, chop_limit);
                }
                list.get_or_insert_with(Vec::new).push(finish(&mut current));
                current.clear();
                quoted = false;
                i += 1;
                skip_spaces(&mut i);
                chop_limit = 0;
            }
            _ => {
                let mut j = i + 1;
                while j < value.len() && !matches!(value[j], b'\\' | b'"' | b',') {
                    j += 1;
                }
                current.extend(String::from_utf8_lossy(&value[i..j]).encode_utf16());
                i = j;
            }
        }
    }
    if !quoted {
        chop_trailing(&mut current, chop_limit);
    }
    match list {
        Some(mut items) => {
            items.push(finish(&mut current));
            RawValue::List(items)
        }
        None => RawValue::String(finish(&mut current)),
    }
}

/// `stringToVariant` for the types qimgv stores.
fn string_to_variant(s: &str) -> Variant {
    if let Some(rest) = s.strip_prefix('@') {
        if s.ends_with(')') {
            let inner = |prefix: &str| rest.strip_prefix(prefix).map(|r| &r[..r.len() - 1]);
            if let Some(v) = inner("ByteArray(").or_else(|| inner("String(")) {
                return Variant::String(v.to_owned());
            }
            if let Some(args) = inner("Rect(") {
                let parts: Vec<i32> = args.split(' ').map(|p| p.parse().unwrap_or(0)).collect();
                if let [x, y, w, h] = parts[..] {
                    return Variant::Rect([x, y, w, h]);
                }
            }
            if ["Variant(", "DateTime(", "Size(", "Point(", "Invalid("]
                .iter()
                .any(|p| rest.starts_with(p))
            {
                return Variant::Other;
            }
        }
        if let Some(literal) = rest.strip_prefix('@') {
            return Variant::String(format!("@{literal}"));
        }
    }
    Variant::String(s.to_owned())
}

/// `stringListToVariantList`: any item with a type marker turns the list into a variant
/// list, otherwise `@@` escapes are removed.
fn list_to_variant(items: &[String]) -> Variant {
    if items
        .iter()
        .any(|s| s.starts_with('@') && !s.starts_with("@@"))
    {
        return Variant::Other;
    }
    Variant::StringList(
        items
            .iter()
            .map(|s| s.strip_prefix('@').filter(|_| s.starts_with("@@")).unwrap_or(s).to_owned())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> IniFile {
        IniFile::parse(text.as_bytes())
    }

    // Expected values below follow Qt's documented QSettings INI behavior and the
    // qsettings.cpp state machine, not this implementation.

    #[test]
    fn general_section_has_no_prefix_and_other_sections_do() {
        let ini = parse("[General]\na=1\n[Controls]\nb=2\n");
        assert_eq!(ini.string("a").as_deref(), Some("1"));
        assert_eq!(ini.string("Controls/b").as_deref(), Some("2"));
    }

    #[test]
    fn backslash_in_key_is_a_group_separator() {
        let ini = parse("[Scripts]\nscript\\size=0\n");
        assert_eq!(ini.int_or("Scripts/script/size", -1), 0);
    }

    #[test]
    fn percent_escapes_in_keys() {
        let ini = parse("a%20b=1\n");
        assert!(ini.contains("a b"));
    }

    #[test]
    fn quoted_string_with_commas_is_one_string() {
        let ini = parse("fixedZoomLevels=\"0.05,0.1,1\"\n");
        assert_eq!(ini.string("fixedZoomLevels").as_deref(), Some("0.05,0.1,1"));
    }

    #[test]
    fn unquoted_commas_make_a_trimmed_list() {
        let ini = parse("savedPaths=/home/a, /home/b , /c\n");
        assert_eq!(ini.string_list("savedPaths"), ["/home/a", "/home/b", "/c"]);
    }

    #[test]
    fn quoted_list_items_keep_inner_characters() {
        let ini = parse("shortcuts=\"zoomIn=+\", \"frameStepBack=,\", \"x= y \"\n");
        assert_eq!(ini.string_list("shortcuts"), ["zoomIn=+", "frameStepBack=,", "x= y "]);
    }

    #[test]
    fn single_string_is_a_one_element_list() {
        let ini = parse("shortcuts=\"exit=Ctrl+Q\"\n");
        assert_eq!(ini.string_list("shortcuts"), ["exit=Ctrl+Q"]);
    }

    #[test]
    fn rect_values() {
        let ini = parse("windowGeometry=@Rect(0 0 776 938)\n");
        assert_eq!(ini.rect("windowGeometry"), Some([0, 0, 776, 938]));
        assert_eq!(ini.string("windowGeometry").as_deref(), Some(""));
    }

    #[test]
    fn double_at_is_a_literal_at() {
        let ini = parse("a=@@home\n");
        assert_eq!(ini.string("a").as_deref(), Some("@home"));
    }

    #[test]
    fn variant_blobs_are_not_strings() {
        let ini = parse("a=@Variant(\\0\\0\\0\\x7f)\n");
        assert_eq!(ini.string("a").as_deref(), Some(""));
        assert!(!ini.bool_or("a", true));
    }

    #[test]
    fn escapes_in_values() {
        let ini = parse("a=\"x\\ty\\\\z\\\"q\"\n");
        assert_eq!(ini.string("a").as_deref(), Some("x\ty\\z\"q"));
    }

    #[test]
    fn semicolon_comments_and_bom() {
        let ini = parse("\u{feff}; comment\n[General]\na=1 ; trailing\nb=\"x;y\"\n");
        assert_eq!(ini.string("a").as_deref(), Some("1"));
        assert_eq!(ini.string("b").as_deref(), Some("x;y"));
    }

    #[test]
    fn later_duplicate_key_wins() {
        let ini = parse("a=1\na=2\n");
        assert_eq!(ini.int_or("a", 0), 2);
    }

    #[test]
    fn qvariant_bool_and_number_conversions() {
        let ini = parse("t=true\nf=false\nF=FALSE\nz=0\nn=7\nx=abc\nr=0.20000000298023224\n");
        assert!(ini.bool_or("t", false));
        assert!(!ini.bool_or("f", true));
        assert!(!ini.bool_or("F", true));
        assert!(!ini.bool_or("z", true));
        assert!(ini.bool_or("n", false));
        assert!(ini.bool_or("missing", true));
        assert_eq!(ini.int("x", 5), (0, false));
        assert_eq!(ini.int("missing", 5), (5, true));
        assert_eq!(ini.float("r", 0.0).0 as f32, 0.2_f32);
    }
}
