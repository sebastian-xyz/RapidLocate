//! Robustness against hostile input (SECURITY.md): every parser of
//! untrusted bytes gets random and damaged input and must answer with a value or an error,
//! never a panic, a hang or a runaway allocation.
//!
//! Property-based fuzzing on the stable toolchain: each test mutates valid samples (flip,
//! insert, delete, duplicate, cut) as well as feeding random bytes. CI runs the default 256
//! cases per test; the nightly workflow runs many more with `PROPTEST_CASES`.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use rapidlocate_core::embed::{self, Embedder, Restored};
use rapidlocate_core::model::{GeoPoint, PhotoId, SourceId, TrackFormat};
use rapidlocate_core::{
    geonames::Gazetteer, location_text, media, places, services::dawarich, track_io, xmp,
};
use rapidlocate_testkit::{self as kit, Compression};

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

/// One change to a sample: what, where (taken modulo the length), which byte.
#[derive(Debug, Clone, Copy)]
enum Edit {
    Flip(usize, u8),
    Insert(usize, u8),
    Delete(usize),
    /// Repeats a stretch, the way nested or repeated elements grow.
    Repeat(usize, usize),
    Cut(usize),
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Flip(i, b)),
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Insert(i, b)),
        any::<usize>().prop_map(Edit::Delete),
        (any::<usize>(), 1usize..64).prop_map(|(i, n)| Edit::Repeat(i, n)),
        any::<usize>().prop_map(Edit::Cut),
    ]
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    proptest::collection::vec(edit(), 1..8)
}

fn mutate(mut bytes: Vec<u8>, edits: &[Edit]) -> Vec<u8> {
    for edit in edits {
        let len = bytes.len();
        let at = |i: usize| if len == 0 { 0 } else { i % len };
        match *edit {
            Edit::Flip(i, b) if len > 0 => bytes[at(i)] = b,
            Edit::Insert(i, b) => bytes.insert(at(i), b),
            Edit::Delete(i) if len > 0 => {
                bytes.remove(at(i));
            }
            Edit::Repeat(i, n) if len > 0 => {
                let start = at(i);
                let end = (start + n).min(len);
                let copy = bytes[start..end].to_vec();
                bytes.splice(end..end, copy);
            }
            Edit::Cut(i) => bytes.truncate(at(i)),
            _ => {}
        }
    }
    bytes
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join(name),
    )
    .unwrap()
}

/// One valid sample per track format.
fn track_samples() -> Vec<Vec<u8>> {
    let kml = fixture("fixtures/tracks/walk.kml");
    vec![
        kit::sample_track().into_bytes(),
        kml.clone(),
        kit::zip(&[("doc.kml", &kml, Compression::Deflated)]),
        kit::fit(&[
            (1_794_648_000, 38.7139, -9.1394, Some(11.0)),
            (1_794_648_060, 38.7141, -9.1390, None),
        ]),
        fixture("fixtures/tracks/walk.geojson"),
        fixture("fixtures/tracks/google-timeline.json"),
        fixture("fixtures/tracks/google-records.json"),
        fixture("fixtures/tracks/walk.nmea"),
        fixture("fixtures/tracks/walk.csv"),
    ]
}

fn parse_all(bytes: &[u8]) {
    let _ = track_io::detect(bytes);
    for format in FORMATS {
        let _ = track_io::parse(format, bytes, SourceId(0));
    }
}

/// Writes `bytes` under `name` in a fresh folder and reads it as a photo.
fn read_photo(name: &str, bytes: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path: PathBuf = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    let _ = media::read_metadata(&path);
    let _ = media::preview_jpeg(&path, 256);
}

/// Writes a position into `bytes` saved as `name` with the built-in writer. A file it writes
/// must hold the position and come back byte for byte on undo; any other file must stay as
/// it was.
fn write_photo(name: &str, bytes: &[u8]) -> Result<(), TestCaseError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    let embedder = Embedder {
        raw: true,
        exiftool: None,
    };
    let pos = GeoPoint::new(38.7139, -9.1394, Some(12.0)).unwrap();
    match embedder.embed(&PhotoId(name.into()), &path, &pos, false, &|_| Ok(())) {
        Ok(entry) => {
            let written = media::read_metadata(&path).unwrap().gps.unwrap();
            prop_assert!((written.lat - pos.lat).abs() < 1e-6);
            prop_assert_eq!(embed::restore(None, &entry).unwrap(), Restored::Done);
            prop_assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        Err(_) => prop_assert_eq!(fs::read(&path).unwrap(), bytes),
    }
    Ok(())
}

proptest! {
    /// Track files: damaged samples of every format, read as every format.
    #[test]
    fn track_files(sample in 0usize..9, edits in edits()) {
        let samples = track_samples();
        parse_all(&mutate(samples[sample % samples.len()].clone(), &edits));
    }

    #[test]
    fn track_files_random(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        parse_all(&bytes);
    }

    /// Sidecars written by other programs: read, and rewritten only into something readable.
    #[test]
    fn xmp_sidecars(sample in 0usize..4, edits in edits()) {
        let name = ["golden/lightroom.in.xmp", "golden/darktable.in.xmp", "golden/new.xmp",
            "golden/lightroom.out.xmp"][sample];
        let bytes = mutate(fixture(name), &edits);
        let text = String::from_utf8_lossy(&bytes);
        let _ = xmp::read_gps(&text);
        let pos = GeoPoint::new(38.7139, -9.1394, Some(12.0)).unwrap();
        if let Ok(written) = xmp::set_location(&text, Some(&pos), &xmp::Extras::default()) {
            prop_assert_eq!(xmp::read_gps(&written).unwrap(), Some(pos));
        }
        if let Ok(cleared) = xmp::set_location(&text, None, &xmp::Extras::default()) {
            prop_assert_eq!(xmp::read_gps(&cleared).unwrap(), None);
        }
    }

    /// Photos: damaged JPEG and DNG (EXIF, TIFF structure, embedded preview).
    #[test]
    fn photos(dng in any::<bool>(), edits in edits()) {
        let (name, bytes) = if dng {
            ("damaged.dng", kit::dng(&kit::SAMPLE, true))
        } else {
            ("damaged.jpg", kit::jpeg(Some(&kit::SAMPLE)))
        };
        read_photo(name, &mutate(bytes, &edits));
    }

    /// Writing into damaged JPEG, DNG and TIFF-based raw files.
    #[test]
    fn writing_into_photos(sample in 0usize..5, edits in edits()) {
        let (name, bytes) = match sample {
            0 => ("damaged.jpg", kit::jpeg(Some(&kit::SAMPLE))),
            1 => ("damaged.jpeg", kit::jpeg(None)),
            2 => ("damaged.dng", kit::dng(&kit::SAMPLE, true)),
            3 => ("damaged.NEF", kit::dng(&kit::SAMPLE, false)),
            _ => ("damaged.tif", kit::dng(&kit::SAMPLE, false)),
        };
        write_photo(name, &mutate(bytes, &edits))?;
    }

    #[test]
    fn writing_into_random_bytes(
        ext in prop::sample::select(vec!["jpg", "tif", "dng", "arw", "cr2", "cr3", "heic", "hif"]),
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        write_photo(&format!("random.{ext}"), &bytes)?;
    }

    /// Pasted text and map links.
    #[test]
    fn pasted_locations(text in "\\PC{0,200}") {
        if let Some(pos) = location_text::parse(&text) {
            prop_assert!(pos.lat.abs() <= 90.0 && pos.lon.abs() <= 180.0);
        }
    }

    #[test]
    fn pasted_location_links(sample in 0usize..4, edits in edits()) {
        let text = ["38.7139, -9.1394", "38°42'50.4\"N 9°8'24\"W",
            "https://www.openstreetmap.org/#map=17/38.71390/-9.13940",
            "geo:38.7139,-9.1394?z=17"][sample];
        let bytes = mutate(text.as_bytes().to_vec(), &edits);
        let _ = location_text::parse(&String::from_utf8_lossy(&bytes));
    }

    /// Answers of online services (the server may be compromised or not what it claims).
    #[test]
    fn service_answers(sample in 0usize..2, edits in edits()) {
        let bytes = match sample {
            0 => br#"[{"id":1,"latitude":"38.7139","longitude":"-9.1394","timestamp":1794648240,"altitude":11,"accuracy":5}]"#.to_vec(),
            _ => br#"[{"lat":"38.7139","lon":"-9.1394","name":"Lisboa","display_name":"Lisboa, Portugal","boundingbox":["38.6","38.8","-9.2","-9.0"]}]"#.to_vec(),
        };
        let bytes = mutate(bytes, &edits);
        let _ = dawarich::parse_points(&bytes, SourceId(0));
        if let Ok(hits) = places::parse_nominatim(&bytes) {
            for hit in hits {
                prop_assert!(hit.pos.lat.abs() <= 90.0 && hit.pos.lon.abs() <= 180.0);
            }
        }
    }

    /// GeoNames files, downloaded once.
    #[test]
    fn geonames(edits in edits()) {
        let cities = "2267057\tLisbon\tLisbon\tLisboa\t38.71667\t-9.13333\tP\tPPLC\tPT\t\t14\t1106\t\t\t517802\t\t45\tEurope/Lisbon\t2024-01-01\n\
            2264508\tAlfama\tAlfama\t\t38.71139\t-9.12972\tP\tPPLX\tPT\t\t14\t1106\t\t\t0\t\t50\tEurope/Lisbon\t2024-01-01\n";
        let bytes = mutate(cities.as_bytes().to_vec(), &edits);
        let cities = String::from_utf8_lossy(&bytes);
        if let Ok(gazetteer) = Gazetteer::parse(&cities, "PT.14\tLisbon\tLisbon\t2267056\n", "PT\tPRT\t620\tPO\tPortugal\tLisbon\n") {
            let _ = gazetteer.name_at(&GeoPoint::new(38.7, -9.1, None).unwrap());
        }
    }
}
