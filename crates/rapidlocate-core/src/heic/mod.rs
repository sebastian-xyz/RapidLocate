//! HEIC/HEIF images (phones, newer cameras) for previews, through the system's decoder:
//! - Linux: libheif, loaded at run time; without it the app still starts and HEIC photos show
//!   a placeholder.
//! - macOS: ImageIO, always there.
//! - Windows: WIC with Microsoft's HEIF extension; without it, a placeholder.
//!
//! All three turn the image upright. Builds without the `heic` feature return no preview.

use std::path::Path;

use image::DynamicImage;

use crate::error::CoreError;

#[cfg(all(feature = "heic", target_os = "macos"))]
mod imageio;
#[cfg(all(feature = "heic", target_os = "linux"))]
mod libheif;
#[cfg(all(feature = "heic", target_os = "windows"))]
mod wic;

/// Extensions (lower case) of HEIF files.
pub const HEIF_EXTENSIONS: &[&str] = &["heic", "heif", "hif"];

/// A phone photo is a few MiB; anything far larger is not worth a preview.
#[cfg(all(
    feature = "heic",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
const MAX_FILE: u64 = 256 * crate::fsutil::MIB;

pub fn is_heif(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| HEIF_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Whether this build can decode HEIF images: built in, and on Linux libheif found. On
/// Windows it only tells whether WIC is asked; whether the HEIF extension is installed shows
/// with the first file.
pub fn available() -> bool {
    #[cfg(all(feature = "heic", target_os = "linux"))]
    return libheif::Libheif::get().is_some();
    #[cfg(all(feature = "heic", any(target_os = "macos", target_os = "windows")))]
    return true;
    #[cfg(not(all(
        feature = "heic",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    )))]
    return false;
}

/// A decoded image larger than this (200 megapixels) is refused before copying or scaling.
#[cfg(all(
    feature = "heic",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(super) const MAX_PIXELS: u64 = 200_000_000;

/// Checks the ISO BMFF `ftyp` header so non-HEIF files renamed to `.heic` never reach other
/// OS ImageIO / WIC codecs.
#[cfg(all(
    feature = "heic",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
fn has_heif_header(bytes: &[u8]) -> bool {
    const BRANDS: &[[u8; 4]] = &[
        *b"heic", *b"heix", *b"hevc", *b"hevx", *b"heim", *b"heis", *b"hevm", *b"hevs", *b"mif1",
        *b"msf1", *b"mif2",
    ];
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = if box_len >= 12 {
        box_len.min(bytes.len()).min(256)
    } else {
        bytes.len().min(256)
    };
    let major = &bytes[8..12];
    if BRANDS.iter().any(|b| b == major) {
        return true;
    }
    if end >= 16 {
        return bytes[16..end]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|brand| BRANDS.contains(brand));
    }
    false
}

/// The image upright. ImageIO and WIC scale it to at most `max_edge` pixels on the long side
/// while decoding; libheif decodes the full size. `None` where no decoder is available.
pub fn decode(path: &Path, max_edge: u32) -> Result<Option<DynamicImage>, CoreError> {
    #[cfg(all(feature = "heic", target_os = "linux"))]
    {
        let _ = max_edge;
        let Some(lib) = libheif::Libheif::get() else {
            return Ok(None);
        };
        let bytes = crate::fsutil::read_limited(path, MAX_FILE)?;
        if !has_heif_header(&bytes) {
            return Err(unreadable(path, "not a HEIF file".into()));
        }
        let rgb = lib.decode_rgb(&bytes).map_err(|d| unreadable(path, d))?;
        let image = image::RgbImage::from_raw(rgb.width, rgb.height, rgb.pixels)
            .ok_or_else(|| unreadable(path, "libheif: size mismatch".into()))?;
        Ok(Some(DynamicImage::ImageRgb8(image)))
    }
    #[cfg(all(feature = "heic", target_os = "macos"))]
    {
        let bytes = crate::fsutil::read_limited(path, MAX_FILE)?;
        if !has_heif_header(&bytes) {
            return Err(unreadable(path, "not a HEIF file".into()));
        }
        let rgb = imageio::decode(&bytes, max_edge).map_err(|d| unreadable(path, d))?;
        Ok(Some(DynamicImage::ImageRgb8(rgb)))
    }
    #[cfg(all(feature = "heic", target_os = "windows"))]
    {
        let bytes = crate::fsutil::read_limited(path, MAX_FILE)?;
        if !has_heif_header(&bytes) {
            return Err(unreadable(path, "not a HEIF file".into()));
        }
        wic::decode(&bytes, max_edge).map_err(|d| unreadable(path, d))
    }
    #[cfg(not(all(
        feature = "heic",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    )))]
    {
        let _ = (path, max_edge);
        Ok(None)
    }
}

#[cfg(all(
    feature = "heic",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
fn unreadable(path: &Path, detail: String) -> CoreError {
    CoreError::UnreadableMetadata {
        path: path.to_path_buf(),
        detail,
    }
}

#[cfg(test)]
#[cfg(all(feature = "heic", target_os = "linux"))]
mod linux_tests {
    use super::*;
    use libheif_rs::{
        Channel, ColorSpace, CompressionFormat, EncoderQuality, HeifContext, Image, LibHeif,
        RgbChroma,
    };

    /// A HEIC file encoded by libheif (through libheif-rs, test only), or `None` without an
    /// HEVC encoder plugin. CI installs it and sets RAPIDLOCATE_REQUIRE_HEIC, so there a missing
    /// plugin fails instead of skipping.
    fn encode(width: u32, height: u32) -> Option<Vec<u8>> {
        encode_with_exif(width, height, None)
    }

    /// [`encode`], with an EXIF block (a TIFF structure) as a phone writes it.
    fn encode_with_exif(width: u32, height: u32, exif: Option<&[u8]>) -> Option<Vec<u8>> {
        let lib = LibHeif::new();
        let Ok(mut encoder) = lib.encoder_for_format(CompressionFormat::Hevc) else {
            assert!(
                std::env::var_os("RAPIDLOCATE_REQUIRE_HEIC").is_none(),
                "HEVC encoder plugin missing"
            );
            eprintln!("skipping: no HEVC encoder plugin for libheif");
            return None;
        };
        encoder.set_quality(EncoderQuality::Lossy(80)).unwrap();
        let mut image = Image::new(width, height, ColorSpace::Rgb(RgbChroma::Rgb)).unwrap();
        image
            .create_plane(Channel::Interleaved, width, height, 8)
            .unwrap();
        let mut planes = image.planes_mut();
        let plane = planes.interleaved.as_mut().unwrap();
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = y * plane.stride + x * 3;
                plane.data[i..i + 3].copy_from_slice(&[(x * 4) as u8, (y * 4) as u8, 128]);
            }
        }
        let mut context = HeifContext::new().unwrap();
        let handle = context.encode_image(&image, &mut encoder, None).unwrap();
        if let Some(exif) = exif {
            context.add_exif_metadata(&handle, exif).unwrap();
        }
        Some(context.write_to_bytes().unwrap())
    }

    #[test]
    fn decodes_a_heic_file() {
        let Some(bytes) = encode(64, 48) else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0001.HEIC");
        std::fs::write(&path, bytes).unwrap();
        assert!(available());
        let image = decode(&path, 1024).unwrap().unwrap();
        assert_eq!((image.width(), image.height()), (64, 48));
        // Colours survive (lossy, so roughly).
        let px = image.to_rgb8().get_pixel(32, 24).0;
        assert!(px[2].abs_diff(128) < 24, "{px:?}");
    }

    #[test]
    fn broken_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.heic");
        std::fs::write(&path, b"\0\0\0\x18ftypheic not really").unwrap();
        assert!(decode(&path, 1024).is_err());
    }

    #[test]
    fn a_missing_library_is_not_an_error() {
        assert!(libheif::Libheif::load("libheif-that-does-not-exist.so.1").is_none());
    }

    #[test]
    fn the_built_in_writer_writes_a_position_into_a_heic_file() {
        // The EXIF block of a test JPEG: after SOI, the APP1 header and "Exif\0\0".
        let jpeg = rapidlocate_testkit::jpeg(Some(&rapidlocate_testkit::SAMPLE));
        let len = usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
        let Some(bytes) = encode_with_exif(64, 48, Some(&jpeg[12..4 + len])) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0003.HEIC");
        std::fs::write(&path, &bytes).unwrap();
        assert!(crate::media::read_metadata(&path).unwrap().gps.is_some());
        let pos = crate::model::GeoPoint::new(41.1579, -8.6291, None).unwrap();
        let id = crate::model::PhotoId("IMG_0003.HEIC".into());
        let entry = crate::embed::Embedder::default()
            .embed(&id, &path, &pos, false, &|_| Ok(()))
            .unwrap();
        assert!(entry.patch.is_some(), "written without ExifTool");
        let read = crate::media::read_metadata(&path).unwrap().gps.unwrap();
        assert!((read.lat - pos.lat).abs() < 1e-6 && (read.lon - pos.lon).abs() < 1e-6);
        assert!(decode(&path, 1024).unwrap().is_some(), "still an image");
        crate::embed::restore(None, &entry).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "undone byte for byte");
    }

    #[test]
    fn a_heic_file_without_exif_goes_to_exiftool() {
        let Some(tool) = crate::embed::Exiftool::find(None) else {
            assert!(std::env::var_os("RAPIDLOCATE_REQUIRE_EXIFTOOL").is_none());
            return;
        };
        let Some(bytes) = encode(64, 48) else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0004.HEIC");
        std::fs::write(&path, bytes).unwrap();
        let pos = crate::model::GeoPoint::new(41.1579, -8.6291, None).unwrap();
        let id = crate::model::PhotoId("IMG_0004.HEIC".into());
        let alone = crate::embed::Embedder::default().embed(&id, &path, &pos, false, &|_| Ok(()));
        let refused = alone.unwrap_err().error.code();
        assert_eq!(
            refused,
            crate::ErrorCode::UnsupportedLayout,
            "no EXIF item to point"
        );
        let embedder = crate::embed::Embedder {
            raw: false,
            exiftool: Some(tool),
        };
        let entry = embedder
            .embed(&id, &path, &pos, false, &|_| Ok(()))
            .unwrap();
        assert!(entry.patch.is_none(), "written by ExifTool");
        let read = crate::media::read_metadata(&path).unwrap().gps.unwrap();
        assert!((read.lat - pos.lat).abs() < 1e-6);
    }

    #[test]
    fn exiftool_writes_a_position_into_a_heic_file() {
        let Some(tool) = crate::embed::Exiftool::find(None) else {
            assert!(std::env::var_os("RAPIDLOCATE_REQUIRE_EXIFTOOL").is_none());
            return;
        };
        let Some(bytes) = encode(64, 48) else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0002.HEIC");
        std::fs::write(&path, bytes).unwrap();
        let pos = crate::model::GeoPoint::new(38.7139, -9.1394, None).unwrap();
        let id = crate::model::PhotoId("IMG_0002.HEIC".into());
        crate::embed::exiftool::embed(&tool, &id, &path, &pos, false, &|_| Ok(())).unwrap();
        assert!(decode(&path, 1024).unwrap().is_some(), "still an image");
    }
}

/// ImageIO, with a HEIC made by `sips`, which every Mac has.
#[cfg(test)]
#[cfg(all(feature = "heic", target_os = "macos"))]
mod macos_tests {
    use super::*;

    fn heic(dir: &Path, width: u32, height: u32) -> std::path::PathBuf {
        let jpeg = dir.join("source.jpg");
        image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        })
        .save(&jpeg)
        .unwrap();
        let heic = dir.join("IMG_0001.HEIC");
        let status = std::process::Command::new("sips")
            .args(["-s", "format", "heic"])
            .arg(&jpeg)
            .arg("--out")
            .arg(&heic)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        heic
    }

    #[test]
    fn decodes_and_scales_a_heic_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = heic(dir.path(), 640, 480);
        assert!(available());
        let image = decode(&path, 256).unwrap().unwrap();
        assert_eq!((image.width(), image.height()), (256, 192));
        let px = image.to_rgb8().get_pixel(128, 96).0;
        assert!(px[2].abs_diff(128) < 24, "{px:?}");
        let full = decode(&path, 1024).unwrap().unwrap();
        assert_eq!((full.width(), full.height()), (640, 480));
    }

    #[test]
    fn broken_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.heic");
        std::fs::write(&path, b"\0\0\0\x18ftypheic not really").unwrap();
        assert!(decode(&path, 256).is_err());
    }
}

/// WIC on Windows. GitHub's runners have no HEIF extension, so only the way without a decoder
/// can be checked there; the decoding itself is checked by hand.
#[cfg(test)]
#[cfg(all(feature = "heic", target_os = "windows"))]
mod windows_tests {
    use super::*;

    #[test]
    fn a_missing_extension_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.heic");
        std::fs::write(&path, b"\0\0\0\x18ftypheic not really").unwrap();
        // Without the extension: no preview; with it: these bytes are no image.
        match decode(&path, 256) {
            Ok(None) | Err(_) => {}
            Ok(Some(_)) => panic!("decoded garbage"),
        }
    }
}
