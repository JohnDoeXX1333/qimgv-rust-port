//! M7 corpus from tests/fixtures/formats/gen.sh: 64x48 solid red stills and 3-frame
//! red/green/blue animations at 100 ms per frame.

use std::path::PathBuf;

use qimgv_core::{DecodeError, DecodedImage, ImageDecoder};
use qimgv_decode::formats::decode_animation;
use qimgv_decode::StaticDecoder;

const LIMIT: u64 = 1 << 30;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats").join(name)
}

fn center(image: &DecodedImage) -> [u8; 4] {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let i = ((h / 2) * w + w / 2) * 4;
    image.rgba()[i..i + 4].try_into().unwrap()
}

fn close(a: [u8; 4], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 12)
}

#[test]
fn stills_decode_to_red_64x48() {
    for name in [
        "red.webp", "red.bmp", "red.tiff", "red.tga", "red.ico", "red.qoi", "red.ppm", "red.avif",
        "red.heic", "red.jxl", "red.svg",
    ] {
        let image = StaticDecoder::new().decode(&fixture(name), LIMIT).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (w, h) = (image.width(), image.height());
        // SVG is rasterized with its longest side at 2048 px.
        let expected = if name.ends_with(".svg") { (2048, 1536) } else { (64, 48) };
        assert_eq!((w, h), expected, "{name}");
        assert!(close(center(&image), [255, 0, 0]), "{name}: {:?}", center(&image));
    }
}

#[test]
fn animations_have_three_frames_of_100_ms() {
    for name in ["anim.gif", "anim.webp", "anim.apng", "anim.jxl"] {
        let frames = decode_animation(&fixture(name), LIMIT, true)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: not detected as animated"));
        assert_eq!(frames.len(), 3, "{name}");
        let colors: Vec<_> = frames.iter().map(|f| center(&f.image)).collect();
        assert!(close(colors[0], [255, 0, 0]) && close(colors[1], [0, 255, 0]) && close(colors[2], [0, 0, 255]), "{name}: {colors:?}");
        assert!(frames.iter().all(|f| f.delay_ms == 100), "{name}: {:?}", frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>());
    }
}

#[test]
fn stills_are_not_animations() {
    for name in ["red.webp", "red.jxl", "red.avif"] {
        assert!(decode_animation(&fixture(name), LIMIT, true).unwrap().is_none(), "{name}");
    }
}

#[test]
fn animated_jxl_is_refused_without_jxl_animation() {
    let result = decode_animation(&fixture("anim.jxl"), LIMIT, false);
    assert!(matches!(result, Err(DecodeError::UnsupportedFormat { .. })), "{result:?}");
}

#[test]
fn malformed_and_oversized_files_are_errors() {
    let dir = std::env::temp_dir().join(format!("qimgv-formats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let broken = dir.join("broken.heic");
    let bytes = std::fs::read(fixture("red.heic")).unwrap();
    std::fs::write(&broken, &bytes[..40]).unwrap();
    assert!(StaticDecoder::new().decode(&broken, LIMIT).is_err());
    let huge = dir.join("huge.svg");
    std::fs::write(&huge, r#"<svg xmlns="http://www.w3.org/2000/svg" width="60000" height="60000"/>"#).unwrap();
    let result = StaticDecoder::new().decode(&huge, 1024 * 1024 * 1024);
    assert!(matches!(result, Err(DecodeError::AllocationLimitExceeded { .. })), "{result:?}");
}
