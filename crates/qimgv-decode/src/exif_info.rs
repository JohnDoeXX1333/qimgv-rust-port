//! The tags the image info overlay lists, formatted as `DocumentInfo::loadExifTags` does
//! (`upstream/qimgv/sourcecontainers/documentinfo.cpp:195-269`). Keys are sorted, as the
//! upstream `QMap` is.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use exif::{In, Tag, Value};

pub fn exif_tags(path: &Path) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    let Ok(file) = File::open(path) else {
        return tags;
    };
    let Ok(exif) = exif::Reader::new().read_from_container(&mut BufReader::new(file)) else {
        return tags;
    };
    let field = |tag: Tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let text = |value: &Value| match value {
        Value::Ascii(parts) => parts
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect::<Vec<_>>()
            .join(" "),
        other => other.display_as(Tag::Make).to_string(),
    };
    let rational = |value: &Value| match value {
        Value::Rational(r) => r
            .first()
            .filter(|r| r.denom > 0)
            .map(|r| (f64::from(r.num), f64::from(r.denom))),
        _ => None,
    };

    if let Some(v) = field(Tag::Make) {
        tags.insert("Make".into(), text(v));
    }
    if let Some(v) = field(Tag::Model) {
        tags.insert("Model".into(), text(v));
    }
    if let Some(v) = field(Tag::DateTime) {
        tags.insert("Date/Time".into(), text(v));
    }
    if let Some((num, den)) = field(Tag::ExposureTime).and_then(rational) {
        if num > 0.0 {
            let value = if num < den {
                format!("1/{} sec", (den / num).round())
            } else {
                format!("{} sec", (num / den).round())
            };
            tags.insert("ExposureTime".into(), value);
        }
    }
    if let Some((num, den)) = field(Tag::FNumber).and_then(rational) {
        if num > 0.0 {
            tags.insert("F Number".into(), format!("f/{}", format_g3(num / den)));
        }
    }
    if let Some(v) = field(Tag::PhotographicSensitivity) {
        tags.insert("ISO Speed ratings".into(), number_list(v));
    }
    if let Some(v) = field(Tag::Flash) {
        tags.insert("Flash".into(), number_list(v));
    }
    if let Some((num, den)) = field(Tag::FocalLength).and_then(rational) {
        if num > 0.0 {
            tags.insert("Focal Length".into(), format!("{} mm", format_g3(num / den)));
        }
    }
    // Cameras store UserComment as Undefined; some writers (Pillow) use Byte.
    let comment_bytes = match field(Tag::UserComment) {
        Some(Value::Undefined(bytes, _)) | Some(Value::Byte(bytes)) => Some(bytes),
        _ => None,
    };
    if let Some(bytes) = comment_bytes {
        // An 8-byte character code precedes the text; Exiv2 prints it as `charset=...`,
        // which upstream strips.
        let body = bytes.get(8..).unwrap_or_default();
        let comment = String::from_utf8_lossy(body).trim_end_matches('\0').to_owned();
        tags.insert("UserComment".into(), comment);
    }
    tags
}

/// Exiv2's `toString` for integer values: space-separated numbers.
fn number_list(value: &Value) -> String {
    match value {
        Value::Short(v) => v.iter().map(u16::to_string).collect::<Vec<_>>().join(" "),
        Value::Long(v) => v.iter().map(u32::to_string).collect::<Vec<_>>().join(" "),
        other => other.display_as(Tag::Flash).to_string(),
    }
}

/// `QString::number(value, 'g', 3)`: three significant digits, no trailing zeros.
pub fn format_g3(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return format!("{value}");
    }
    let magnitude = value.abs().log10().floor() as i32;
    if !(-5..3).contains(&magnitude) {
        let s = format!("{value:.2e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exp: i32 = exp.parse().unwrap_or(0);
        return format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let decimals = (2 - magnitude).max(0) as usize;
    let s = format!("{value:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_from_fixture() {
        // Values written by Pillow into tests/fixtures/exif.jpg.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/exif.jpg");
        let tags = exif_tags(&path);
        let get = |k: &str| tags.get(k).map(String::as_str);
        assert_eq!(get("Make"), Some("Canon"));
        assert_eq!(get("Model"), Some("EOS 5D"));
        assert_eq!(get("Date/Time"), Some("2024:05:01 12:34:56"));
        assert_eq!(get("ExposureTime"), Some("1/250 sec"));
        assert_eq!(get("F Number"), Some("f/2.8"));
        assert_eq!(get("ISO Speed ratings"), Some("400"));
        assert_eq!(get("Flash"), Some("16"));
        assert_eq!(get("Focal Length"), Some("50 mm"));
        assert_eq!(get("UserComment"), Some("hello world"));
    }

    #[test]
    fn qt_g3_formatting() {
        // QString::number(x, 'g', 3) outputs.
        assert_eq!(format_g3(2.8), "2.8");
        assert_eq!(format_g3(50.0), "50");
        assert_eq!(format_g3(4.0), "4");
        assert_eq!(format_g3(5.6), "5.6");
        assert_eq!(format_g3(18.55), "18.6");
        assert_eq!(format_g3(105.0), "105");
        assert_eq!(format_g3(1234.0), "1.23e+03");
        assert_eq!(format_g3(0.0125), "0.0125");
    }
}
