//! Photo metadata and previews.
//!
//! RAW formats are read with `rawler`, JPEG, HEIC and TIFF with `kamadak-exif` – the same
//! combination RapidRAW uses.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

use exif::{In, Tag, Value};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use jiff::Timestamp;
use jiff::civil::DateTime;
use rawler::decoders::{Decoder, RawDecodeParams};
use rawler::rawsource::RawSource;
use serde::Serialize;
use ts_rs::TS;

use crate::clock::parse_utc_offset;
use crate::error::CoreError;
use crate::heic;
use crate::model::{CameraId, GeoPoint};

/// Extensions (lower case) decoded with rawler.
const RAW_EXTENSIONS: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "fff", "iiq", "kdc", "mef", "mos",
    "mrw", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];
/// Extensions (lower case) whose EXIF is read with kamadak-exif.
const EXIF_EXTENSIONS: &[&str] = &["jpg", "jpeg", "heic", "heif", "hif", "tif", "tiff"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Raw,
    Exif,
}

/// Which reader handles `path`, by extension; `None` for unsupported files.
pub fn media_kind(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if RAW_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Raw)
    } else if EXIF_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Exif)
    } else {
        None
    }
}

/// What RapidLocate needs to know about a photo before matching it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PhotoMetadata {
    /// Capture time as the camera clock showed it (`DateTimeOriginal`), without time zone.
    pub captured_local: Option<DateTime>,
    /// Offset of the camera clock from UTC in minutes (`OffsetTimeOriginal`, else `OffsetTime`).
    pub utc_offset_minutes: Option<i32>,
    pub camera: Option<CameraId>,
    /// Position already stored in the file.
    pub gps: Option<GeoPoint>,
    /// When that position was fixed, in UTC (`GPSDateStamp` + `GPSTimeStamp`); phones write
    /// it, cameras rarely.
    pub gps_time: Option<Timestamp>,
}

/// Reads capture time, time zone offset, camera and stored position.
/// A file without EXIF yields empty metadata, not an error.
pub fn read_metadata(path: &Path) -> Result<PhotoMetadata, CoreError> {
    match media_kind(path) {
        Some(MediaKind::Raw) => guard_panics(path, || read_raw_metadata(path)),
        Some(MediaKind::Exif) => read_exif_metadata(path),
        None => Err(CoreError::UnsupportedFormat {
            path: path.to_path_buf(),
        }),
    }
}

/// A JPEG preview, upright (EXIF orientation applied) and at most `max_edge` pixels on the
/// long side. RAW files give their embedded preview; JPEG, TIFF and HEIC are scaled down.
/// `None` where no preview can be made: RAWs without an embedded preview, and HEIC where this
/// build has no decoder ([`crate::heic::available`]).
pub fn preview_jpeg(path: &Path, max_edge: u32) -> Result<Option<Vec<u8>>, CoreError> {
    let image = match media_kind(path) {
        Some(MediaKind::Raw) => guard_panics(path, || raw_preview_image(path))?,
        Some(MediaKind::Exif) if is_decodable(path) => Some(decode_image(path)?),
        Some(MediaKind::Exif) if heic::is_heif(path) => heic::decode(path, max_edge)?,
        Some(MediaKind::Exif) => None,
        None => {
            return Err(CoreError::UnsupportedFormat {
                path: path.to_path_buf(),
            });
        }
    };
    image
        .map(|image| encode_jpeg(path, image, max_edge))
        .transpose()
}

/// Formats the image crate decodes for us (HEIC goes through [`crate::heic`]).
fn is_decodable(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["jpg", "jpeg", "tif", "tiff"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

fn decode_image(path: &Path) -> Result<DynamicImage, CoreError> {
    // The image crate's default limits guard against decompression bombs.
    let reader = ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| CoreError::from_io(path, e))?;
    let mut decoder = reader.into_decoder().map_err(|e| unreadable(path, e))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| unreadable(path, e))?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn raw_preview_image(path: &Path) -> Result<Option<DynamicImage>, CoreError> {
    let (source, decoder) = open_raw(path)?;
    let params = RawDecodeParams::default();
    // The larger embedded preview first, the small thumbnail as a fallback.
    let image = match decoder.preview_image(&source, &params) {
        Ok(Some(image)) => Some(image),
        _ => decoder
            .thumbnail_image(&source, &params)
            .map_err(|e| unreadable(path, e))?,
    };
    // Embedded previews are stored as the sensor saw them; EXIF says how to turn them.
    let orientation = decoder
        .raw_metadata(&source, &params)
        .ok()
        .and_then(|m| m.exif.orientation)
        .and_then(|o| u8::try_from(o).ok())
        .and_then(Orientation::from_exif);
    Ok(image.map(|mut image| {
        if let Some(orientation) = orientation {
            image.apply_orientation(orientation);
        }
        image
    }))
}

/// rawler still has `expect`/`todo!` on some code paths; a damaged or crafted file must
/// produce an error for that one photo, not take down the app.
fn guard_panics<T>(
    path: &Path,
    read: impl FnOnce() -> Result<T, CoreError>,
) -> Result<T, CoreError> {
    crate::guard::catch_panics(read).unwrap_or_else(|detail| {
        Err(CoreError::UnreadableMetadata {
            path: path.to_path_buf(),
            detail,
        })
    })
}

fn encode_jpeg(path: &Path, image: DynamicImage, max_edge: u32) -> Result<Vec<u8>, CoreError> {
    let max_edge = max_edge.max(1);
    let mut rgb = image.into_rgb8();
    // Halving first is several times cheaper than filtering the full size, and as sharp.
    // Stop if either side would drop to zero (very thin panoramic/strip images).
    while rgb.width() >= 2
        && rgb.height() >= 2
        && rgb.width().max(rgb.height()) >= max_edge.saturating_mul(2)
    {
        rgb = halve(&rgb);
    }
    let image = DynamicImage::ImageRgb8(rgb);
    let image = if image.width().max(image.height()) > max_edge {
        image.thumbnail(max_edge, max_edge)
    } else {
        image
    };
    let mut jpeg = Cursor::new(Vec::new());
    image
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .map_err(|e| unreadable(path, e))?;
    Ok(jpeg.into_inner())
}

/// Half the width and height, each pixel the mean of a 2×2 block (an odd last row or
/// column is dropped).
fn halve(src: &RgbImage) -> RgbImage {
    let (width, height) = (src.width() / 2, src.height() / 2);
    let stride = src.width() as usize * 3;
    let raw = src.as_raw();
    let mut out = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height as usize {
        let top = &raw[2 * y * stride..][..stride];
        let bottom = &raw[(2 * y + 1) * stride..][..stride];
        for x in 0..width as usize {
            for c in 0..3 {
                let i = 6 * x + c;
                let sum = u16::from(top[i])
                    + u16::from(top[i + 3])
                    + u16::from(bottom[i])
                    + u16::from(bottom[i + 3]);
                out.push(((sum + 2) / 4) as u8);
            }
        }
    }
    RgbImage::from_raw(width, height, out).unwrap_or_else(|| src.clone())
}

// ---------------------------------------------------------------- RAW (rawler)

fn open_raw(path: &Path) -> Result<(RawSource, Box<dyn Decoder>), CoreError> {
    crate::tiff_check::check(path).map_err(|e| unreadable(path, e))?;
    let source = RawSource::new(path).map_err(|e| CoreError::from_io(path, e))?;
    let decoder = rawler::get_decoder(&source).map_err(|e| unreadable(path, e))?;
    Ok((source, decoder))
}

fn read_raw_metadata(path: &Path) -> Result<PhotoMetadata, CoreError> {
    let (source, decoder) = open_raw(path)?;
    let meta = decoder
        .raw_metadata(&source, &RawDecodeParams::default())
        .map_err(|e| unreadable(path, e))?;
    let exif = &meta.exif;
    let gps = exif.gps.as_ref().and_then(|g| {
        let dms = |v: &Option<[rawler::formats::tiff::Rational; 3]>| {
            v.map(|r| r.map(|x| ratio(x.n, x.d)))
        };
        gps_point(
            dms(&g.gps_latitude),
            g.gps_latitude_ref.as_deref(),
            dms(&g.gps_longitude),
            g.gps_longitude_ref.as_deref(),
            g.gps_altitude.map(|a| ratio(a.n, a.d)),
            g.gps_altitude_ref == Some(1),
        )
    });
    Ok(PhotoMetadata {
        captured_local: exif
            .date_time_original
            .as_deref()
            .and_then(parse_exif_datetime),
        utc_offset_minutes: exif
            .offset_time_original
            .as_deref()
            .or(exif.offset_time.as_deref())
            .and_then(parse_utc_offset),
        camera: CameraId::new(
            Some(&meta.make),
            Some(&meta.model),
            exif.serial_number.as_deref(),
        ),
        gps,
        // Cameras with GPS write it too, but rawler does not expose it; their photos carry
        // a zone or are matched by capture time anyway.
        gps_time: None,
    })
}

// ---------------------------------------------------------------- JPEG/HEIC/TIFF (kamadak-exif)

/// Whether a JPEG, HEIC, TIFF or DNG holds any GPS tag (a position, or only a time or a
/// direction). True when it cannot be told, so callers err on the side of saving them.
pub fn has_gps_tags(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return true;
    };
    match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(exif) => exif.fields().any(|f| f.tag.context() == exif::Context::Gps),
        Err(exif::Error::NotFound(_)) => false,
        Err(_) => true,
    }
}

fn read_exif_metadata(path: &Path) -> Result<PhotoMetadata, CoreError> {
    let file = File::open(path).map_err(|e| CoreError::from_io(path, e))?;
    let exif = match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(exif) => exif,
        Err(exif::Error::NotFound(_)) => return Ok(PhotoMetadata::default()),
        Err(exif::Error::Io(e)) => return Err(CoreError::from_io(path, e)),
        Err(e) => return Err(unreadable(path, e)),
    };
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let text = |tag| match field(tag) {
        Some(Value::Ascii(parts)) => parts.first().and_then(|b| std::str::from_utf8(b).ok()),
        _ => None,
    };
    let dms = |tag| match field(tag) {
        Some(Value::Rational(v)) if v.len() >= 3 => Some([
            ratio(v[0].num, v[0].denom),
            ratio(v[1].num, v[1].denom),
            ratio(v[2].num, v[2].denom),
        ]),
        _ => None,
    };
    let altitude = match field(Tag::GPSAltitude) {
        Some(Value::Rational(v)) => v.first().map(|r| ratio(r.num, r.denom)),
        _ => None,
    };
    let below_sea_level =
        matches!(field(Tag::GPSAltitudeRef), Some(Value::Byte(v)) if v.first() == Some(&1));

    Ok(PhotoMetadata {
        captured_local: text(Tag::DateTimeOriginal).and_then(parse_exif_datetime),
        utc_offset_minutes: text(Tag::OffsetTimeOriginal)
            .or(text(Tag::OffsetTime))
            .and_then(parse_utc_offset),
        camera: CameraId::new(
            text(Tag::Make),
            text(Tag::Model),
            text(Tag::BodySerialNumber),
        ),
        gps: gps_point(
            dms(Tag::GPSLatitude),
            text(Tag::GPSLatitudeRef),
            dms(Tag::GPSLongitude),
            text(Tag::GPSLongitudeRef),
            altitude,
            below_sea_level,
        ),
        gps_time: gps_time(text(Tag::GPSDateStamp), dms(Tag::GPSTimeStamp)),
    })
}

// ---------------------------------------------------------------- parsing helpers

/// `GPSDateStamp` ("2026:11:14") and `GPSTimeStamp` (hours, minutes, seconds) as UTC.
fn gps_time(date: Option<&str>, time: Option<[f64; 3]>) -> Option<Timestamp> {
    let date = crate::time::parse_date(date?.trim_matches(char::from(0)).trim(), "%Y:%m:%d")?;
    let [h, m, s] = time?;
    let valid = (0.0..24.0).contains(&h) && (0.0..60.0).contains(&m) && (0.0..61.0).contains(&s);
    if !valid {
        return None;
    }
    let millis = ((h * 3600.0 + m * 60.0 + s) * 1000.0).round() as i64;
    crate::time::shifted(
        crate::time::as_utc(date.to_datetime(jiff::civil::Time::midnight()))?,
        jiff::SignedDuration::from_millis(millis),
    )
}

fn unreadable(path: &Path, err: impl std::fmt::Display) -> CoreError {
    CoreError::UnreadableMetadata {
        path: path.to_path_buf(),
        detail: err.to_string(),
    }
}

fn ratio(n: u32, d: u32) -> f64 {
    f64::from(n) / f64::from(d)
}

/// EXIF date `2026:11:14 10:24:05`; blank or malformed values give `None`.
fn parse_exif_datetime(text: &str) -> Option<DateTime> {
    crate::time::parse_civil(
        text.trim_matches(|c: char| c == '\0' || c.is_whitespace()),
        "%Y:%m:%d %H:%M:%S",
    )
}

/// Degrees from degrees/minutes/seconds; south and west are negative.
fn degrees(dms: [f64; 3], reference: Option<&str>) -> f64 {
    let value = dms[0] + dms[1] / 60.0 + dms[2] / 3600.0;
    let negative = reference.is_some_and(|r| {
        let r = r.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        r.eq_ignore_ascii_case("S") || r.eq_ignore_ascii_case("W")
    });
    if negative { -value } else { value }
}

fn gps_point(
    lat: Option<[f64; 3]>,
    lat_ref: Option<&str>,
    lon: Option<[f64; 3]>,
    lon_ref: Option<&str>,
    altitude: Option<f64>,
    below_sea_level: bool,
) -> Option<GeoPoint> {
    let ele = altitude.map(|a| if below_sea_level { -a } else { a });
    GeoPoint::new(degrees(lat?, lat_ref), degrees(lon?, lon_ref), ele)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halving_averages_2x2_blocks_and_drops_an_odd_edge() {
        let src = RgbImage::from_fn(5, 2, |x, _| image::Rgb([(x * 10) as u8, 100, 255]));
        let half = halve(&src);
        assert_eq!(half.dimensions(), (2, 1));
        assert_eq!(half.get_pixel(0, 0).0, [5, 100, 255]);
        assert_eq!(half.get_pixel(1, 0).0, [25, 100, 255]);
    }

    #[test]
    fn recognises_formats_by_extension() {
        assert_eq!(
            media_kind(Path::new("a/DSCF4012.RAF")),
            Some(MediaKind::Raw)
        );
        assert_eq!(media_kind(Path::new("IMG_1.HEIC")), Some(MediaKind::Exif));
        assert_eq!(media_kind(Path::new("notes.txt")), None);
        assert_eq!(media_kind(Path::new("no_extension")), None);
    }

    #[test]
    fn parses_exif_dates() {
        let dt = parse_exif_datetime("2026:11:14 10:24:05\0").unwrap();
        assert_eq!(dt.to_string(), "2026-11-14T10:24:05");
        assert_eq!(parse_exif_datetime("    :  :     :  :  "), None);
    }

    #[test]
    fn converts_dms_with_hemisphere() {
        let p = gps_point(
            Some([38.0, 42.0, 50.4]),
            Some("N"),
            Some([9.0, 8.0, 24.0]),
            Some("W"),
            Some(12.0),
            true,
        )
        .unwrap();
        assert!((p.lat - 38.714).abs() < 1e-9);
        assert!((p.lon + 9.14).abs() < 1e-9);
        assert_eq!(p.ele, Some(-12.0));
        assert!(
            gps_point(
                None,
                Some("N"),
                Some([1.0, 0.0, 0.0]),
                Some("E"),
                None,
                false
            )
            .is_none()
        );
    }
}
