//! Test photos and tracks generated on the fly, so the repository carries no binary sample
//! files and no camera manufacturer's files with unclear licences. Used only by tests.

// Test support: a failed generator is a failed test.
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;
use std::io::{BufWriter, Cursor};

use exif::experimental::Writer as ExifWriter;
use exif::{Field, In, Tag, Value};
use image::{DynamicImage, ImageFormat, RgbImage};
use rawler::dng::writer::DngWriter;
use rawler::dng::{DNG_VERSION_V1_4, DngCompression};
use rawler::formats::tiff::{DirectoryWriter, Rational};
use rawler::tags::{ExifGpsTag, ExifTag, TiffCommonTag};

/// The metadata written into generated photos, and what the readers must return.
#[derive(Debug, Clone, Copy)]
pub struct Sample<'a> {
    pub make: &'static str,
    pub model: &'static str,
    pub serial: &'static str,
    /// EXIF format `YYYY:MM:DD HH:MM:SS`.
    pub taken: &'a str,
    /// `OffsetTimeOriginal`; empty writes none.
    pub offset: &'a str,
    /// Lisbon: 38° 42' 50.4" N, 9° 8' 24" W, 12.5 m.
    pub gps: bool,
    /// EXIF orientation, 1 = upright (JPEG only).
    pub orientation: u16,
    /// A position of its own instead of Lisbon (JPEG only), like a phone photo.
    pub position: Option<(f64, f64)>,
    /// `GPSDateStamp` and `GPSTimeStamp` (UTC), EXIF format (JPEG only).
    pub gps_utc: Option<&'a str>,
}

pub const SAMPLE: Sample<'static> = Sample {
    make: "RapidLocate",
    model: "Test Body",
    serial: "RL-0042",
    taken: "2026:11:14 10:24:05",
    offset: "+01:00",
    gps: true,
    orientation: 1,
    position: None,
    gps_utc: None,
};
pub const EXPECTED_LAT: f64 = 38.714;
pub const EXPECTED_LON: f64 = -9.14;
pub const EXPECTED_ELE: f64 = 12.5;

const LAT: [(u32, u32); 3] = [(38, 1), (42, 1), (504, 10)];
const LON: [(u32, u32); 3] = [(9, 1), (8, 1), (24, 1)];
const ALT: (u32, u32) = (125, 10);

/// A small gradient, enough for encoders and previews.
pub fn test_image(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 128])
    }))
}

/// A baseline JPEG, with an EXIF block (APP1) when `sample` is given.
pub fn jpeg(sample: Option<&Sample<'_>>) -> Vec<u8> {
    let mut jpeg = Cursor::new(Vec::new());
    test_image(64, 48)
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .unwrap();
    let jpeg = jpeg.into_inner();
    let Some(sample) = sample else {
        return jpeg;
    };

    let ascii = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
    let rationals = |v: &[(u32, u32)]| {
        Value::Rational(
            v.iter()
                .map(|&(num, denom)| exif::Rational { num, denom })
                .collect(),
        )
    };
    let mut fields = vec![
        (Tag::Make, ascii(sample.make)),
        (Tag::Model, ascii(sample.model)),
        (Tag::BodySerialNumber, ascii(sample.serial)),
        (Tag::DateTimeOriginal, ascii(sample.taken)),
    ];
    if !sample.offset.is_empty() {
        fields.push((Tag::OffsetTimeOriginal, ascii(sample.offset)));
    }
    if sample.orientation != 1 {
        fields.push((Tag::Orientation, Value::Short(vec![sample.orientation])));
    }
    if let Some((lat, lon)) = sample.position {
        fields.extend([
            (
                Tag::GPSLatitudeRef,
                ascii(if lat < 0.0 { "S" } else { "N" }),
            ),
            (Tag::GPSLatitude, rationals(&dms(lat))),
            (
                Tag::GPSLongitudeRef,
                ascii(if lon < 0.0 { "W" } else { "E" }),
            ),
            (Tag::GPSLongitude, rationals(&dms(lon))),
        ]);
    } else if sample.gps {
        fields.extend([
            (Tag::GPSLatitudeRef, ascii("N")),
            (Tag::GPSLatitude, rationals(&LAT)),
            (Tag::GPSLongitudeRef, ascii("W")),
            (Tag::GPSLongitude, rationals(&LON)),
            (Tag::GPSAltitudeRef, Value::Byte(vec![0])),
            (Tag::GPSAltitude, rationals(&[ALT])),
        ]);
    }
    if let Some(utc) = sample.gps_utc {
        let (date, time) = utc.split_once(' ').unwrap();
        let hms: Vec<u32> = time.split(':').map(|p| p.parse().unwrap()).collect();
        fields.extend([
            (Tag::GPSDateStamp, ascii(date)),
            (
                Tag::GPSTimeStamp,
                rationals(&[(hms[0], 1), (hms[1], 1), (hms[2], 1)]),
            ),
        ]);
    }
    let fields: Vec<Field> = fields
        .into_iter()
        .map(|(tag, value)| Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        })
        .collect();
    let mut writer = ExifWriter::new();
    for field in &fields {
        writer.push_field(field);
    }
    let mut tiff = Cursor::new(Vec::new());
    writer.write(&mut tiff, false).unwrap();
    let tiff = tiff.into_inner();

    // SOI, then APP1 "Exif\0\0" + TIFF, then the rest of the encoder's output.
    let length = u16::try_from(2 + 6 + tiff.len()).unwrap();
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Degrees, minutes and seconds (to 1/10000 s) of the absolute value, as EXIF rationals.
fn dms(value: f64) -> [(u32, u32); 3] {
    let value = value.abs();
    let degrees = value.trunc();
    let minutes = ((value - degrees) * 60.0).trunc();
    let seconds = ((value - degrees) * 60.0 - minutes) * 60.0;
    [
        (degrees as u32, 1),
        (minutes as u32, 1),
        ((seconds * 10_000.0).round() as u32, 10_000),
    ]
}

/// A minimal linear DNG (RGB raw data) with EXIF and, optionally, an embedded 640 × 480
/// preview.
pub fn dng(sample: &Sample<'_>, with_preview: bool) -> Vec<u8> {
    dng_with_preview(sample, with_preview.then_some((640, 480)))
}

/// A minimal DNG whose embedded preview has the given size: cameras embed from about
/// 1616 × 1080 (Sony) to the full sensor size (Canon, Nikon).
pub fn dng_with_preview(sample: &Sample<'_>, preview: Option<(u32, u32)>) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut dng = DngWriter::new(BufWriter::new(&mut buf), DNG_VERSION_V1_4).unwrap();
        let (width, height) = (32, 24);
        let raw: Vec<u16> = (0..width * height * 3).map(|i| (i % 4096) as u16).collect();
        let mut frame = dng.subframe(0);
        frame
            .rgb_image_u16(&raw, width, height, DngCompression::Uncompressed, 0)
            .unwrap();
        frame.finalize().unwrap();
        if let Some((width, height)) = preview {
            let mut frame = dng.subframe(1);
            frame.preview(&test_image(width, height), 0.8).unwrap();
            frame.finalize().unwrap();
        }

        let root = dng.root_ifd_mut();
        root.add_tag(TiffCommonTag::Make, sample.make);
        root.add_tag(TiffCommonTag::Model, sample.model);
        let exif = dng.exif_ifd_mut();
        exif.add_tag(ExifTag::DateTimeOriginal, sample.taken);
        exif.add_tag(ExifTag::OffsetTimeOriginal, sample.offset);
        exif.add_tag(ExifTag::SerialNumber, sample.serial);

        if sample.gps {
            let rationals = |v: &[(u32, u32)]| {
                v.iter()
                    .map(|&(n, d)| Rational::new(n, d))
                    .collect::<Vec<_>>()
            };
            let mut gps = DirectoryWriter::new();
            gps.add_tag(ExifGpsTag::GPSLatitudeRef, "N");
            gps.add_tag(ExifGpsTag::GPSLatitude, rationals(&LAT).as_slice());
            gps.add_tag(ExifGpsTag::GPSLongitudeRef, "W");
            gps.add_tag(ExifGpsTag::GPSLongitude, rationals(&LON).as_slice());
            gps.add_tag(ExifGpsTag::GPSAltitudeRef, 0_u8);
            gps.add_tag(ExifGpsTag::GPSAltitude, Rational::new(ALT.0, ALT.1));
            let offset = gps.build(&mut dng.dng).unwrap();
            dng.root_ifd_mut().add_tag(ExifTag::GPSInfo, offset);
        }
        dng.close().unwrap();
    }
    buf.into_inner()
}

/// A GPX 1.1 track from `(RFC 3339 time, lat, lon, elevation)` tuples.
pub fn gpx(points: &[(&str, f64, f64, Option<f64>)]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <gpx version=\"1.1\" creator=\"rapidlocate-testkit\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n\
         <trk><trkseg>\n",
    );
    for (time, lat, lon, ele) in points {
        let ele = ele.map(|e| format!("<ele>{e}</ele>")).unwrap_or_default();
        writeln!(
            out,
            "<trkpt lat=\"{lat}\" lon=\"{lon}\">{ele}<time>{time}</time></trkpt>"
        )
        .unwrap();
    }
    out.push_str("</trkseg></trk>\n</gpx>\n");
    out
}

/// A track through [`SAMPLE`]'s capture time (09:24:05 UTC): the photo sits halfway between
/// the two points around it, at [`SAMPLE_TRACK_POSITION`].
pub fn sample_track() -> String {
    gpx(&[
        ("2026-11-14T09:23:50Z", 38.7137, -9.1398, Some(10.0)),
        ("2026-11-14T09:24:00Z", 38.7139, -9.1394, Some(11.0)),
        ("2026-11-14T09:24:10Z", 38.7141, -9.1390, Some(13.0)),
        ("2026-11-14T09:24:20Z", 38.7143, -9.1386, Some(14.0)),
    ])
}
pub const SAMPLE_TRACK_POSITION: (f64, f64, f64) = (38.7140, -9.1392, 12.0);

/// Start of [`walk_gpx`]: 14 November 2026, 09:00:00 UTC (10:00 in Lisbon's winter zone,
/// written by cameras as `+01:00` like [`SAMPLE`]).
const WALK_START_S: u32 = 9 * 3600;
/// One track point every this many seconds.
const WALK_STEP_S: u32 = 10;

/// A walk through Lisbon of `minutes`, one point every 10 s, heading north-east with a gentle
/// zig-zag – enough for photos spread over a day trip, and for timing with many points.
pub fn walk_gpx(minutes: u32) -> String {
    let points: Vec<(String, f64, f64, Option<f64>)> = (0..=minutes * 60 / WALK_STEP_S)
        .map(|i| {
            let (lat, lon) = walk_position(i * WALK_STEP_S);
            let time = format!("2026-11-14T{}Z", clock(WALK_START_S + i * WALK_STEP_S));
            (time, lat, lon, Some(10.0 + f64::from(i % 20)))
        })
        .collect();
    let borrowed: Vec<_> = points
        .iter()
        .map(|(t, lat, lon, ele)| (t.as_str(), *lat, *lon, *ele))
        .collect();
    gpx(&borrowed)
}

/// Where [`walk_gpx`] is `seconds` after its start; exact at its points (multiples of 10 s).
pub fn walk_position(seconds: u32) -> (f64, f64) {
    let t = f64::from(seconds) / f64::from(WALK_STEP_S);
    let wobble = (t / 30.0).sin() * 0.0008;
    (38.7100 + t * 0.00002, -9.1450 + t * 0.000025 + wobble)
}

/// The EXIF capture time (`+01:00` camera clock) of a photo taken `seconds` into the walk.
pub fn walk_taken(seconds: u32) -> String {
    format!("2026:11:14 {}", clock(WALK_START_S + 3600 + seconds))
}

/// The same moment in UTC (as `GPSDateStamp` + `GPSTimeStamp` would say), EXIF format.
pub fn walk_utc(seconds: u32) -> String {
    format!("2026:11:14 {}", clock(WALK_START_S + seconds))
}

/// `HH:MM:SS` for seconds since midnight.
fn clock(seconds: u32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// How [`zip`] stores an entry.
#[derive(Debug, Clone, Copy)]
pub enum Compression {
    Stored,
    Deflated,
}

/// A ZIP archive (as in KMZ) with the given entries, without extra fields or comment.
pub fn zip(entries: &[(&str, &[u8], Compression)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, compression) in entries {
        let (method, stored) = match compression {
            Compression::Stored => (0u16, data.to_vec()),
            Compression::Deflated => {
                let mut encoder =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                encoder.write_all(data).unwrap();
                (8u16, encoder.finish().unwrap())
            }
        };
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let offset = u32::try_from(out.len()).unwrap();
        let sizes = [
            crc.sum(),
            u32::try_from(stored.len()).unwrap(),
            u32::try_from(data.len()).unwrap(),
        ];
        let name_len = u16::try_from(name.len()).unwrap();

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0]); // version needed, flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // time, date
        for v in sizes {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&[0, 0]); // extra length
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&stored);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0]); // made by, needed, flags
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        for v in sizes {
            central.extend_from_slice(&v.to_le_bytes());
        }
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&[0; 12]); // extra, comment, disk, attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = u32::try_from(out.len()).unwrap();
    let count = u16::try_from(entries.len()).unwrap();
    let central_len = u32::try_from(central.len()).unwrap();
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // disk numbers
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_len.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&[0, 0]); // comment length
    out
}

/// A FIT activity (Garmin's Flexible and Interoperable Data Transfer format) with one
/// `record` message per point: `(Unix seconds, lat, lon, altitude in metres)`. Only what
/// track readers need: file_id, then records with timestamp, position and enhanced altitude.
pub fn fit(points: &[(i64, f64, f64, Option<f64>)]) -> Vec<u8> {
    /// Seconds from the Unix epoch to the FIT epoch, 1989-12-31T00:00:00Z.
    const FIT_EPOCH: i64 = 631_065_600;
    let mut data = Vec::new();
    // Definition of local message 0 as file_id (global 0): type (enum) = 4, activity.
    data.extend_from_slice(&[0x40, 0, 0]);
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&[1, 0, 1, 0x00]);
    data.extend_from_slice(&[0x00, 4]);
    // Definition of local message 1 as record (global 20): timestamp, position_lat,
    // position_long (sint32 semicircles), enhanced_altitude (uint32, scale 5, offset 500).
    data.extend_from_slice(&[0x41, 0, 0]);
    data.extend_from_slice(&20u16.to_le_bytes());
    data.push(4);
    for (field, base_type) in [(253u8, 0x86u8), (0, 0x85), (1, 0x85), (78, 0x86)] {
        data.extend_from_slice(&[field, 4, base_type]);
    }
    let semicircles = |deg: f64| (deg * f64::from(1u32 << 31) / 180.0).round() as i32;
    for &(unix, lat, lon, ele) in points {
        data.push(0x01);
        data.extend_from_slice(&u32::try_from(unix - FIT_EPOCH).unwrap().to_le_bytes());
        data.extend_from_slice(&semicircles(lat).to_le_bytes());
        data.extend_from_slice(&semicircles(lon).to_le_bytes());
        let altitude = ele.map_or(u32::MAX, |e| ((e + 500.0) * 5.0).round() as u32);
        data.extend_from_slice(&altitude.to_le_bytes());
    }
    let mut out = vec![14, 0x20];
    out.extend_from_slice(&2132u16.to_le_bytes()); // profile version 21.32
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(b".FIT");
    out.extend_from_slice(&fit_crc(&out).to_le_bytes());
    out.extend_from_slice(&data);
    out.extend_from_slice(&fit_crc(&out).to_le_bytes());
    out
}

/// The CRC-16 of the FIT protocol.
fn fit_crc(bytes: &[u8]) -> u16 {
    const TABLE: [u16; 16] = [
        0x0000, 0xCC01, 0xD801, 0x1400, 0xF001, 0x3C00, 0x2800, 0xE401, 0xA001, 0x6C00, 0x7800,
        0xB401, 0x5000, 0x9C01, 0x8801, 0x4400,
    ];
    bytes.iter().fold(0u16, |mut crc, &byte| {
        for nibble in [byte & 0x0f, byte >> 4] {
            let tmp = TABLE[usize::from(crc & 0x0f)];
            crc = ((crc >> 4) & 0x0fff) ^ tmp ^ TABLE[usize::from(nibble)];
        }
        crc
    })
}
