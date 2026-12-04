//! Reading metadata and previews from generated photos.

// Integration tests are their own crates, so clippy.toml's allow-unwrap-in-tests does not reach helpers.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use rapidlocate_core::ErrorCode;
use rapidlocate_core::media::{PhotoMetadata, preview_jpeg, read_metadata};
use rapidlocate_testkit::{self as kit, EXPECTED_ELE, EXPECTED_LAT, EXPECTED_LON, SAMPLE, Sample};
use tempfile::TempDir;

fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    path
}

fn assert_sample(meta: &PhotoMetadata) {
    assert_eq!(
        meta.captured_local.unwrap().to_string(),
        "2026-11-14T10:24:05"
    );
    assert_eq!(meta.utc_offset_minutes, Some(60));
    let camera = meta.camera.as_ref().expect("camera");
    assert_eq!(camera.make, SAMPLE.make);
    assert_eq!(camera.model, SAMPLE.model);
    assert_eq!(camera.serial.as_deref(), Some(SAMPLE.serial));
    let gps = meta.gps.expect("gps");
    assert!((gps.lat - EXPECTED_LAT).abs() < 1e-9, "lat {}", gps.lat);
    assert!((gps.lon - EXPECTED_LON).abs() < 1e-9, "lon {}", gps.lon);
    assert_eq!(gps.ele, Some(EXPECTED_ELE));
}

#[test]
fn reads_jpeg_exif() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "photo.JPG", &kit::jpeg(Some(&SAMPLE)));
    assert_sample(&read_metadata(&path).unwrap());
}

#[test]
fn jpeg_without_exif_gives_empty_metadata() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "plain.jpg", &kit::jpeg(None));
    assert_eq!(read_metadata(&path).unwrap(), PhotoMetadata::default());
}

#[test]
fn jpeg_without_gps_has_no_position() {
    let dir = TempDir::new().unwrap();
    let sample = Sample {
        gps: false,
        ..SAMPLE
    };
    let path = write(&dir, "nogps.jpg", &kit::jpeg(Some(&sample)));
    let meta = read_metadata(&path).unwrap();
    assert!(meta.gps.is_none());
    assert!(meta.captured_local.is_some());
}

#[test]
fn reads_dng_metadata() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "raw.dng", &kit::dng(&SAMPLE, true));
    assert_sample(&read_metadata(&path).unwrap());
}

#[test]
fn extracts_and_scales_dng_preview() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "raw.DNG", &kit::dng(&SAMPLE, true));
    let jpeg = preview_jpeg(&path, 320).unwrap().expect("preview");
    let preview = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((preview.width(), preview.height()), (320, 240));
}

#[test]
fn dng_without_preview_gives_none() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "bare.dng", &kit::dng(&SAMPLE, false));
    assert_eq!(preview_jpeg(&path, 320).unwrap(), None);
}

fn size_of(jpeg: &[u8]) -> (u32, u32) {
    let image = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
    (image.width(), image.height())
}

#[test]
fn jpeg_preview_is_scaled_and_upright() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "photo.jpg", &kit::jpeg(Some(&SAMPLE)));
    assert_eq!(
        size_of(&preview_jpeg(&path, 32).unwrap().unwrap()),
        (32, 24)
    );
    // Orientation 6: stored landscape, shown portrait.
    let turned = Sample {
        orientation: 6,
        ..SAMPLE
    };
    let path = write(&dir, "turned.jpg", &kit::jpeg(Some(&turned)));
    assert_eq!(
        size_of(&preview_jpeg(&path, 32).unwrap().unwrap()),
        (24, 32)
    );
    // A HEIC file that is not one: an error where libheif is built in, else no preview.
    let heic = write(&dir, "phone.heic", b"not decoded");
    let result = preview_jpeg(&heic, 32);
    if rapidlocate_core::heic::available() {
        assert!(result.is_err());
    } else {
        assert_eq!(result.unwrap(), None);
    }
}

#[test]
fn tiff_preview() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("scan.tif");
    kit::test_image(400, 300)
        .save_with_format(&path, image::ImageFormat::Tiff)
        .unwrap();
    assert_eq!(
        size_of(&preview_jpeg(&path, 256).unwrap().unwrap()),
        (256, 192)
    );
}

#[test]
fn errors_are_classified() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing.jpg");
    assert_eq!(
        read_metadata(&missing).unwrap_err().code(),
        ErrorCode::FileNotFound
    );

    let text = write(&dir, "notes.txt", b"hello");
    assert_eq!(
        read_metadata(&text).unwrap_err().code(),
        ErrorCode::UnsupportedFormat
    );

    let broken = write(&dir, "broken.nef", b"not a raw file");
    assert_eq!(
        read_metadata(&broken).unwrap_err().code(),
        ErrorCode::UnreadableMetadata
    );
}

#[test]
fn damaged_files_give_errors_not_panics() {
    let dir = TempDir::new().unwrap();
    let dng = kit::dng(&SAMPLE, true);
    let jpeg = kit::jpeg(Some(&SAMPLE));
    // Cut at many points, including inside headers, IFDs and image data.
    for len in (0..dng.len()).step_by(dng.len() / 64 + 1) {
        let path = write(&dir, "cut.dng", &dng[..len]);
        let _ = read_metadata(&path);
        let _ = preview_jpeg(&path, 160);
    }
    for len in (0..jpeg.len()).step_by(jpeg.len() / 64 + 1) {
        let path = write(&dir, "cut.jpg", &jpeg[..len]);
        let _ = read_metadata(&path);
    }
}
