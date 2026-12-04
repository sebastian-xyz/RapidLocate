//! Every track format against one reference: the files in `fixtures/tracks/` describe the
//! same walk as `rapidlocate_testkit::sample_track()` (GPX), and must give the same points.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use rapidlocate_core::model::{SourceId, TrackFormat, TrackPoint};
use rapidlocate_core::track_io::{self, gpx};
use rapidlocate_testkit::{self as kit, Compression};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tracks")
        .join(name)
}

fn reference() -> Vec<TrackPoint> {
    gpx::parse_gpx(kit::sample_track().as_bytes(), SourceId(0)).unwrap()
}

fn assert_same_walk(name: &str, points: &[TrackPoint]) {
    let expected = reference();
    assert_eq!(points.len(), expected.len(), "{name}: number of points");
    for (got, want) in points.iter().zip(&expected) {
        assert_eq!(got.time, want.time, "{name}: time");
        assert!(
            (got.pos.lat - want.pos.lat).abs() < 1e-9 && (got.pos.lon - want.pos.lon).abs() < 1e-9,
            "{name}: position {:?} vs {:?}",
            got.pos,
            want.pos
        );
        assert_eq!(got.pos.ele, want.pos.ele, "{name}: elevation");
    }
}

#[test]
fn every_format_reads_the_same_walk() {
    for (name, format) in [
        ("walk.kml", TrackFormat::Kml),
        ("walk.geojson", TrackFormat::GeoJson),
        ("walk.nmea", TrackFormat::Nmea),
        ("walk.csv", TrackFormat::Csv),
        ("columbus.csv", TrackFormat::Csv),
        ("google-records.json", TrackFormat::GoogleTimeline),
        ("google-timeline.json", TrackFormat::GoogleTimeline),
    ] {
        let path = fixture(name);
        assert_eq!(track_io::detect_file(&path), Some(format), "{name}");
        assert_same_walk(name, &track_io::read_points(&path, SourceId(0)).unwrap());
    }
}

#[test]
fn kmz_is_the_kml_in_an_archive() {
    let dir = tempfile::tempdir().unwrap();
    let kml = fs::read(fixture("walk.kml")).unwrap();
    let path = dir.path().join("walk.kmz");
    let archive = kit::zip(&[
        (
            "images/icon.png",
            b"\x89PNG".as_slice(),
            Compression::Stored,
        ),
        ("doc.kml", &kml, Compression::Deflated),
    ]);
    fs::write(&path, archive).unwrap();
    assert_eq!(track_io::detect_file(&path), Some(TrackFormat::Kmz));
    assert_same_walk(
        "walk.kmz",
        &track_io::read_points(&path, SourceId(0)).unwrap(),
    );
}

#[test]
fn fit_holds_the_walk_to_the_centimetre() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("walk.fit");
    let walk: Vec<_> = reference()
        .iter()
        .map(|p| (p.time.as_second(), p.pos.lat, p.pos.lon, p.pos.ele))
        .collect();
    fs::write(&path, kit::fit(&walk)).unwrap();
    assert_eq!(track_io::detect_file(&path), Some(TrackFormat::Fit));
    let points = track_io::read_points(&path, SourceId(0)).unwrap();
    let expected = reference();
    assert_eq!(points.len(), expected.len());
    for (got, want) in points.iter().zip(&expected) {
        assert_eq!(got.time, want.time);
        // FIT stores 2^31 steps per 180°: about 1 cm.
        assert!(
            (got.pos.lat - want.pos.lat).abs() < 1e-7 && (got.pos.lon - want.pos.lon).abs() < 1e-7
        );
        assert_eq!(got.pos.ele, want.pos.ele);
    }
}

#[test]
fn the_content_decides_not_the_extension() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.txt");
    fs::copy(fixture("walk.nmea"), &path).unwrap();
    assert_same_walk(
        "export.txt",
        &track_io::read_points(&path, SourceId(0)).unwrap(),
    );

    let html = dir.path().join("page.gpx");
    fs::write(&html, "<html><body>not a track</body></html>").unwrap();
    let err = track_io::read_points(&html, SourceId(0)).unwrap_err();
    assert_eq!(err.code(), rapidlocate_core::ErrorCode::UnreadableTrack);
}

#[test]
fn several_formats_make_one_track_and_the_first_file_wins_ties() {
    let paths = [fixture("walk.kml"), fixture("columbus.csv")];
    let track = track_io::read_tracks(&paths).unwrap();
    // Both files hold the same four instants: one point each, from the first file.
    assert_eq!(track.len(), 4);
    assert!(track.points().iter().all(|p| p.source == SourceId(0)));
}

const FORMATS: [TrackFormat; 8] = [
    TrackFormat::Gpx,
    TrackFormat::Kml,
    TrackFormat::Kmz,
    TrackFormat::Fit,
    TrackFormat::GeoJson,
    TrackFormat::GoogleTimeline,
    TrackFormat::Nmea,
    TrackFormat::Csv,
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Untrusted input: any bytes give points or an error, never a panic.
    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        for format in FORMATS {
            let _ = track_io::parse(format, &bytes, SourceId(0));
        }
    }

    /// Cut-off and damaged files: the same.
    #[test]
    fn damaged_fixtures_never_panic(cut in 0usize..2000, flip in 0usize..2000, value in any::<u8>()) {
        for name in [
            "walk.kml",
            "walk.geojson",
            "walk.nmea",
            "walk.csv",
            "columbus.csv",
            "google-records.json",
            "google-timeline.json",
        ] {
            let mut bytes = fs::read(fixture(name)).unwrap();
            bytes.truncate(cut.min(bytes.len()));
            if let Some(b) = bytes.get_mut(flip) {
                *b = value;
            }
            for format in FORMATS {
                let _ = track_io::parse(format, &bytes, SourceId(0));
            }
        }
    }
}
