//! scalingFilter levels 2 to 4 against OpenCV goldens made by
//! tests/fixtures/scale/gen_goldens.py (opencv 4.13.0, upstream scaled_CV logic).

use std::path::PathBuf;

use qimgv_core::DecodedImage;
use qimgv_decode::scale::{resize, scale_level, Kernel};

fn load(name: &str) -> DecodedImage {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scale").join(name);
    let img = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgba8();
    DecodedImage::from_rgba(img.width(), img.height(), img.into_raw()).unwrap()
}

fn psnr(a: &DecodedImage, b: &DecodedImage) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let mse: f64 = a
        .rgba()
        .iter()
        .zip(b.rgba())
        .map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2))
        .sum::<f64>()
        / a.rgba().len() as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

#[test]
fn levels_2_to_4_match_opencv_within_45_db() {
    let source = load("source.png");
    let mut report = Vec::new();
    for level in 2..=4 {
        for (name, w, h) in [("down4", 64, 48), ("down075", 192, 144), ("up2", 512, 384)] {
            let golden = load(&format!("level{level}_{name}.png"));
            let ours = scale_level(&source, w, h, level);
            let db = psnr(&ours, &golden);
            report.push(format!("level{level}_{name}: {db:.1} dB"));
            assert!(db >= 45.0, "level{level}_{name}: {db:.1} dB < 45\n{}", report.join("\n"));
        }
    }
    eprintln!("{}", report.join("\n"));
}

/// Levels 0 and 1 against Qt 6.12 `QImage::scaled` goldens (gen_qt_goldens.cpp). Level 0
/// must be exact. Level 1 approximates Qt's fixed-point smooth scaler; its minimums are
/// the measured values, a recorded deviation (41.4 dB at a 0.75 shrink).
#[test]
fn levels_0_and_1_against_qt() {
    let source = load("source.png");
    let mut report = Vec::new();
    for (level, name, w, h, min_db) in [
        (0, "down4", 64, 48, f64::INFINITY),
        (0, "down075", 192, 144, f64::INFINITY),
        (0, "up2", 512, 384, f64::INFINITY),
        (1, "down4", 64, 48, 52.0),
        (1, "down075", 192, 144, 41.0),
        (1, "up2", 512, 384, 48.0),
    ] {
        let golden = load(&format!("level{level}_{name}.png"));
        let db = psnr(&scale_level(&source, w, h, level), &golden);
        report.push(format!("level{level}_{name}: {db:.1} dB"));
        assert!(db >= min_db, "level{level}_{name}: {db:.1} dB < {min_db}");
    }
    eprintln!("{}", report.join("\n"));
}

#[test]
fn exact_dimensions_and_identity() {
    let source = load("source.png");
    for level in 0..=4 {
        let out = scale_level(&source, 101, 37, level);
        assert_eq!((out.width(), out.height()), (101, 37), "level {level}");
        assert_eq!(scale_level(&source, 256, 192, level).rgba(), source.rgba());
    }
}

#[test]
fn integer_area_shrink_is_a_plain_average() {
    // 2x2 blocks of 0 and 255 average to 128 (127.5 rounds half away from zero).
    let px = |v: u8| [v, v, v, 255];
    let rgba: Vec<u8> = [px(0), px(255), px(255), px(0)].concat();
    let img = DecodedImage::from_rgba(2, 2, rgba).unwrap();
    let out = resize(&img, 1, 1, Kernel::Area);
    assert_eq!(out.rgba(), &[128, 128, 128, 255]);
}
