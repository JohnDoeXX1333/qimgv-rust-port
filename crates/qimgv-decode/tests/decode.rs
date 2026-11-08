use std::path::{Path, PathBuf};

use qimgv_core::{DecodeError, DecodedImage, ImageDecoder};
use qimgv_decode::StaticDecoder;

const LIMIT: u64 = 1024 * 1024 * 1024;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn pixel(image: &DecodedImage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * image.width() + x) * 4) as usize;
    let rgba = &image.rgba()[offset..offset + 4];
    [rgba[0], rgba[1], rgba[2], rgba[3]]
}

/// Fixture pixels are solid color blocks, so lossless PNG rotation is exact.
#[test]
fn png_orientation_2_mirrors() {
    let image = StaticDecoder::new()
        .decode(&fixture("orientation2.png"), LIMIT)
        .unwrap();
    assert_eq!((image.width(), image.height()), (2, 3));
    assert_eq!(pixel(&image, 0, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&image, 1, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 0, 1), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 1, 1), [0, 0, 255, 255]);
    assert_eq!(pixel(&image, 0, 2), [255, 255, 0, 255]);
    assert_eq!(pixel(&image, 1, 2), [0, 0, 0, 255]);
}

#[test]
fn png_orientation_6_rotates_clockwise() {
    let image = StaticDecoder::new()
        .decode(&fixture("orientation6.png"), LIMIT)
        .unwrap();
    assert_eq!((image.width(), image.height()), (3, 2));
    assert_eq!(pixel(&image, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel(&image, 1, 0), [0, 0, 255, 255]);
    assert_eq!(pixel(&image, 2, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 0, 1), [255, 255, 0, 255]);
    assert_eq!(pixel(&image, 1, 1), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 2, 1), [0, 255, 0, 255]);
}

#[test]
fn png_orientation_8_rotates_counter_clockwise() {
    let image = StaticDecoder::new()
        .decode(&fixture("orientation8.png"), LIMIT)
        .unwrap();
    assert_eq!((image.width(), image.height()), (3, 2));
    assert_eq!(pixel(&image, 0, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&image, 1, 0), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 2, 0), [255, 255, 0, 255]);
    assert_eq!(pixel(&image, 0, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 1, 1), [0, 0, 255, 255]);
    assert_eq!(pixel(&image, 2, 1), [0, 0, 0, 255]);
}

#[test]
fn jpeg_orientation_6_swaps_dimensions() {
    let image = StaticDecoder::new()
        .decode(&fixture("orientation6.jpg"), LIMIT)
        .unwrap();
    assert_eq!((image.width(), image.height()), (3, 2));
    assert_eq!(image.byte_len(), 3 * 2 * 4);
}

#[test]
fn allocation_limit_is_checked_from_the_header() {
    let error = StaticDecoder::new()
        .decode(&fixture("oversize.png"), LIMIT)
        .unwrap_err();
    match error {
        DecodeError::AllocationLimitExceeded {
            required_bytes,
            limit_bytes,
            ..
        } => {
            assert_eq!(required_bytes, 30_000 * 30_000 * 4);
            assert_eq!(limit_bytes, LIMIT);
        }
        other => panic!("expected an allocation limit error, got {other:?}"),
    }
}

#[test]
fn allocation_limit_applies_to_small_images() {
    let error = StaticDecoder::new()
        .decode(&fixture("orientation6.png"), 8)
        .unwrap_err();
    assert!(matches!(
        error,
        DecodeError::AllocationLimitExceeded {
            required_bytes: 24,
            limit_bytes: 8,
            ..
        }
    ));
}

#[test]
fn corrupt_jpeg_reports_an_error_and_keeps_pixels_out() {
    let error = StaticDecoder::new()
        .decode(&fixture("corrupt.jpg"), LIMIT)
        .unwrap_err();
    assert!(matches!(error, DecodeError::Corrupt { .. }), "{error:?}");
}
