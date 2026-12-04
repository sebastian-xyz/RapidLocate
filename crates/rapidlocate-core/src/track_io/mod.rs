//! Track files in every supported format: GPX, KML, KMZ, FIT, GeoJSON, Google location
//! history, NMEA and CSV.
//!
//! All track files are untrusted input: sizes are limited, XML entities are never expanded,
//! archives are read in memory with limits and never unpacked to disk, and anything malformed
//! is an error, not a partial result. The format is recognised from the content, so a wrong
//! file extension does not matter. Points without a time cannot be matched and are skipped;
//! a file without a single timestamped point is an error.

mod csv;
mod fit;
mod geojson;
mod google;
pub mod gpx;
mod kml;
mod kmz;
mod nmea;
pub mod photos;

use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::error::CoreError;
use crate::fsutil::{self, MIB};
use crate::model::{GeoPoint, SourceId, SourceKind, TrackFormat, TrackPoint};
use crate::scan::ScanOptions;
use crate::track::Track;

/// Larger than any real track file (a year at one point per second is about 150 MiB of GPX).
const MAX_TRACK_BYTES: u64 = 256 * MIB;
/// Google location history is read as a stream, straight into track points; years of it
/// can be several gigabytes.
const MAX_GOOGLE_BYTES: u64 = 4096 * MIB;
/// GeoJSON is parsed into a tree first, which takes several times the file size in memory.
const MAX_GEOJSON_BYTES: usize = 64 * 1024 * 1024;

/// File extensions offered in the open dialog (lower case).
pub const EXTENSIONS: &[&str] = &[
    "gpx", "kml", "kmz", "fit", "geojson", "json", "nmea", "nma", "csv", "txt", "log",
];

/// The format of a track file, from its first bytes.
pub fn detect(bytes: &[u8]) -> Option<TrackFormat> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Some(TrackFormat::Kmz);
    }
    // FIT: header size 12 or 14, then ".FIT" at byte 8.
    if matches!(bytes.first(), Some(12 | 14)) && bytes.get(8..12) == Some(b".FIT") {
        return Some(TrackFormat::Fit);
    }
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let start = text.iter().position(|b| !b.is_ascii_whitespace())?;
    let head = &text[start..text.len().min(start + 4096)];
    let contains = |needle: &[u8]| head.windows(needle.len()).any(|w| w == needle);
    match head.first()? {
        b'<' if contains(b"<gpx") || contains(b":gpx") => Some(TrackFormat::Gpx),
        b'<' if contains(b"<kml") || contains(b":kml") => Some(TrackFormat::Kml),
        b'<' => None,
        b'{' | b'[' if google::looks_like(head) => Some(TrackFormat::GoogleTimeline),
        b'{' | b'[' => Some(TrackFormat::GeoJson),
        b'$' | b'!' => Some(TrackFormat::Nmea),
        _ => Some(TrackFormat::Csv),
    }
}

/// The format of a track file from its first bytes; `None` if unreadable or unknown.
pub fn detect_file(path: &Path) -> Option<TrackFormat> {
    use std::io::Read;
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut head)
        .ok()?;
    detect(&head)
}

/// Reads the timestamped points of a track file.
pub fn read_points(path: &Path, source: SourceId) -> Result<Vec<TrackPoint>, CoreError> {
    let unreadable = |detail: String| CoreError::UnreadableTrack {
        path: path.to_path_buf(),
        detail,
    };
    if detect_file(path) == Some(TrackFormat::GoogleTimeline) {
        let reader = fsutil::open_limited(path, MAX_GOOGLE_BYTES)?;
        return google::read(reader, source)
            .and_then(some_points)
            .map_err(unreadable);
    }
    let bytes = fsutil::read_limited(path, MAX_TRACK_BYTES)?;
    let format =
        detect(&bytes).ok_or_else(|| unreadable("not a track format RapidLocate reads".into()))?;
    parse(format, &bytes, source).map_err(unreadable)
}

/// Parses a track in a known format from memory; the error is a technical detail.
pub fn parse(
    format: TrackFormat,
    bytes: &[u8],
    source: SourceId,
) -> Result<Vec<TrackPoint>, String> {
    let points = match format {
        TrackFormat::Gpx => gpx::parse_gpx(bytes, source)?,
        TrackFormat::Kml => kml::parse(text(bytes)?, source)?,
        TrackFormat::Kmz => kml::parse(text(&kmz::first_kml(bytes)?)?, source)?,
        TrackFormat::GeoJson => {
            if bytes.len() > MAX_GEOJSON_BYTES {
                return Err("GeoJSON larger than 64 MiB".into());
            }
            geojson::parse(bytes, source)?
        }
        TrackFormat::Nmea => nmea::parse(text(bytes)?, source)?,
        TrackFormat::Fit => fit::parse(bytes, source)?,
        TrackFormat::GoogleTimeline => google::read(bytes, source)?,
        TrackFormat::Csv => csv::parse(text(bytes)?, source)?,
    };
    some_points(points)
}

fn some_points(points: Vec<TrackPoint>) -> Result<Vec<TrackPoint>, String> {
    if points.is_empty() {
        return Err("no track points with a time".into());
    }
    Ok(points)
}

/// A track file as a source (its format is recognised again when it is read).
pub fn file_source(path: PathBuf) -> SourceKind {
    let format = detect_file(&path).unwrap_or(TrackFormat::Gpx);
    SourceKind::File { path, format }
}

/// The points of one source.
pub fn read_source(
    source: &SourceKind,
    id: SourceId,
    options: ScanOptions,
) -> Result<Vec<TrackPoint>, CoreError> {
    match source {
        SourceKind::File { path, .. } => read_points(path, id),
        SourceKind::PhotoFolder { path } => photos::read_photo_folder(path, options, id),
        // Needs the network and a key from the keychain: the app reads these.
        SourceKind::Service { .. } => Err(CoreError::InvalidInput {
            field: "source",
            reason: "online sources are read by the app".into(),
        }),
    }
}

/// The raw points of several sources, numbered in the given order (at equal instants the
/// earlier source wins). [`crate::processing::build`] makes the track from them.
pub fn read_all(
    sources: &[SourceKind],
    options: ScanOptions,
) -> Result<Vec<TrackPoint>, CoreError> {
    let mut points = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        points.extend(read_source(source, source_id(i)?, options)?);
    }
    Ok(points)
}

/// One raw track from several files.
pub fn read_tracks(paths: &[PathBuf]) -> Result<Track, CoreError> {
    let sources: Vec<_> = paths.iter().cloned().map(file_source).collect();
    read_all(&sources, ScanOptions::default()).map(Track::new)
}

/// Times of the raw points that came from photos (folders, Immich): the reference for
/// [`crate::shift_suggest`] (a track file says nothing about when photos were taken).
pub fn photo_times(points: &[TrackPoint], sources: &[SourceKind]) -> Vec<Timestamp> {
    points
        .iter()
        .filter(|p| {
            sources
                .get(usize::from(p.source.0))
                .is_some_and(SourceKind::is_photos)
        })
        .map(|p| p.time)
        .collect()
}

/// What [`read_available`] could read, and what not.
#[derive(Debug, Default)]
pub struct Available {
    /// Raw points of the sources that were read.
    pub points: Vec<TrackPoint>,
    /// The sources that were read, in source id order.
    pub sources: Vec<SourceKind>,
    pub failed: Vec<(SourceKind, CoreError)>,
}

/// Like [`read_all`], but skips sources that are gone or unreadable instead of failing.
pub fn read_available(sources: &[SourceKind], options: ScanOptions) -> Available {
    let mut out = Available::default();
    for source in sources {
        let Ok(id) = source_id(out.sources.len()) else {
            break;
        };
        match read_source(source, id, options) {
            Ok(read) => {
                out.points.extend(read);
                out.sources.push(source.clone());
            }
            Err(err) => out.failed.push((source.clone(), err)),
        }
    }
    out
}

fn source_id(index: usize) -> Result<SourceId, CoreError> {
    u16::try_from(index)
        .map(SourceId)
        .map_err(|_| CoreError::InvalidInput {
            field: "tracks",
            reason: "too many track files".into(),
        })
}

fn text(bytes: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// A track point, or `None` for impossible coordinates.
fn point(
    lat: f64,
    lon: f64,
    ele: Option<f64>,
    time: Timestamp,
    source: SourceId,
) -> Option<TrackPoint> {
    Some(TrackPoint {
        time,
        pos: GeoPoint::new(lat, lon, ele.filter(|e| e.is_finite()))?,
        accuracy_m: None,
        source,
    })
}

/// ISO 8601 with `T` or a space. A time without zone is UTC: GPX and KML require it, and GPS
/// loggers record UTC.
fn parse_time(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    if let Some(t) = crate::time::parse_instant(text) {
        return Some(t);
    }
    [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y/%m/%d %H:%M:%S%.f",
    ]
    .iter()
    .find_map(|f| crate::time::parse_civil(text, f))
    .and_then(crate::time::as_utc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_formats_by_content() {
        assert_eq!(
            detect(b"\xef\xbb\xbf<?xml?>\n<gpx version=\"1.1\">"),
            Some(TrackFormat::Gpx)
        );
        assert_eq!(detect(b"<?xml?><kml xmlns=\"x\">"), Some(TrackFormat::Kml));
        assert_eq!(detect(b"PK\x03\x04rest"), Some(TrackFormat::Kmz));
        assert_eq!(
            detect(b"  {\"type\":\"FeatureCollection\"}"),
            Some(TrackFormat::GeoJson)
        );
        assert_eq!(detect(b"$GPRMC,1"), Some(TrackFormat::Nmea));
        assert_eq!(detect(b"time,lat,lon\n"), Some(TrackFormat::Csv));
        assert_eq!(detect(b"<html>"), None);
        assert_eq!(detect(b"   "), None);
    }

    #[test]
    fn reads_times_with_and_without_zone() {
        let utc = parse_time("2026-11-14T09:24:00Z").unwrap();
        assert_eq!(parse_time("2026-11-14T10:24:00+01:00"), Some(utc));
        assert_eq!(parse_time("2026-11-14 09:24:00"), Some(utc));
        assert_eq!(parse_time("2026/11/14 09:24:00.000"), Some(utc));
        assert_eq!(parse_time("14.11.2026"), None);
    }

    #[test]
    fn read_available_skips_missing_files_and_renumbers_sources() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.gpx");
        std::fs::write(&good, gpx::tests::SAMPLE).unwrap();
        let gone = dir.path().join("gone.gpx");
        let read = read_available(
            &[file_source(gone.clone()), file_source(good.clone())],
            ScanOptions::default(),
        );
        assert_eq!(read.sources.len(), 1);
        assert_eq!(read.sources[0].path(), Some(good.as_path()));
        assert_eq!(read.failed.len(), 1);
        assert_eq!(read.failed[0].0.path(), Some(gone.as_path()));
        assert!(!read.points.is_empty());
        assert!(read.points.iter().all(|p| p.source == SourceId(0)));
    }
}
