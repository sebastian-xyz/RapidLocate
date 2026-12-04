//! The whole flow on generated files: scan a folder, read a GPX track, match, write
//! sidecars, read them back.

// Integration tests are their own crates, so clippy.toml's allow-unwrap-in-tests does not reach helpers.
#![allow(clippy::unwrap_used)]

use std::fs;

use rapidlocate_core::ErrorCode;
use rapidlocate_core::clock::ClockCorrection;
use rapidlocate_core::matching::{self, MatchSettings, NoMatch};
use rapidlocate_core::model::{Confidence, SourceId};
use rapidlocate_core::scan::{self, ScanOptions};
use rapidlocate_core::sidecar::{self, SidecarNaming};
use rapidlocate_core::track::Track;
use rapidlocate_core::track_io::{self, gpx};
use rapidlocate_testkit::{self as kit, SAMPLE, SAMPLE_TRACK_POSITION, Sample};

#[test]
fn scan_finds_photos_and_reports_unreadable_ones() {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("a.jpg"), kit::jpeg(Some(&no_gps))).unwrap();
    fs::write(dir.path().join("notes.txt"), "not a photo").unwrap();
    fs::write(dir.path().join("broken.dng"), "not a raw").unwrap();
    fs::create_dir(dir.path().join("day2")).unwrap();
    fs::write(dir.path().join("day2/b.dng"), kit::dng(&SAMPLE, false)).unwrap();
    fs::create_dir(dir.path().join(".thumbnails")).unwrap();
    fs::write(dir.path().join(".thumbnails/c.jpg"), kit::jpeg(None)).unwrap();

    let flat = scan::scan_folder(dir.path(), ScanOptions { recursive: false }).unwrap();
    let ids: Vec<&str> = flat.photos.iter().map(|p| p.id.0.as_str()).collect();
    assert_eq!(ids, ["a.jpg"]);
    assert_eq!(flat.failures.len(), 1);
    assert_eq!(flat.failures[0].error.code, ErrorCode::UnreadableMetadata);

    let deep = scan::scan_folder(dir.path(), ScanOptions { recursive: true }).unwrap();
    let ids: Vec<&str> = deep.photos.iter().map(|p| p.id.0.as_str()).collect();
    assert_eq!(ids, ["a.jpg", "day2/b.dng"], "hidden folders are skipped");
    assert!(deep.photos[1].metadata.gps.is_some());
    assert_eq!(deep.photos[0].known_position(), None);

    // A position in the sidecar counts as known.
    let a = dir.path().join("a.jpg");
    let pos = rapidlocate_core::model::GeoPoint::new(1.5, 2.5, None).unwrap();
    sidecar::write_gps(&a, Some(&pos), SidecarNaming::Standard).unwrap();
    let again = scan::scan_folder(dir.path(), ScanOptions { recursive: false }).unwrap();
    assert_eq!(again.photos[0].sidecar_gps, Some(pos));
    assert_eq!(again.photos[0].known_position(), Some(pos));

    let file = dir.path().join("a.jpg");
    assert_eq!(
        scan::scan_folder(&file, ScanOptions::default())
            .unwrap_err()
            .code(),
        ErrorCode::InvalidInput
    );
}

#[test]
fn photos_get_positions_from_the_track_and_sidecars_hold_them() {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("DSCF0001.dng"), kit::dng(&no_gps, false)).unwrap();
    fs::write(dir.path().join("IMG_0002.jpg"), kit::jpeg(Some(&no_gps))).unwrap();
    // One day later: no track there.
    let later = Sample {
        taken: "2026:11:15 10:24:05",
        ..no_gps
    };
    fs::write(dir.path().join("IMG_0003.jpg"), kit::jpeg(Some(&later))).unwrap();
    let gpx_path = dir.path().join("track.gpx");
    fs::write(&gpx_path, kit::sample_track()).unwrap();

    let photos = scan::scan_folder(dir.path(), ScanOptions::default())
        .unwrap()
        .photos;
    let track = Track::new(track_io::read_points(&gpx_path, SourceId(0)).unwrap());
    let settings = MatchSettings::default();

    let (lat, lon, ele) = SAMPLE_TRACK_POSITION;
    for photo in &photos {
        let path = photo.source.path().unwrap();
        let result = matching::assign(&photo.metadata, &track, &[], &settings, true);
        if photo.id.0 == "IMG_0003.jpg" {
            assert_eq!(result, Err(NoMatch::OutsideTrack));
            continue;
        }
        let assignment = result.unwrap();
        assert!((assignment.pos.lat - lat).abs() < 1e-9 && (assignment.pos.lon - lon).abs() < 1e-9);
        assert_eq!(assignment.pos.ele, Some(ele));
        assert_eq!(assignment.confidence, Confidence::High);

        let written =
            sidecar::write_gps(path, Some(&assignment.pos), SidecarNaming::Standard).unwrap();
        let back = sidecar::read_gps(path).unwrap().unwrap();
        assert!(
            (back.lat - lat).abs() < 1e-7 && (back.lon - lon).abs() < 1e-7,
            "{written:?}"
        );
        assert_eq!(back.ele, Some(ele));
    }
    assert!(dir.path().join("DSCF0001.xmp").exists());
    assert!(dir.path().join("IMG_0002.jpg.xmp").exists());
}

#[test]
fn a_wrong_camera_clock_is_corrected() {
    // The camera ran 5 minutes fast: without correction the photo misses the track.
    let fast = Sample {
        taken: "2026:11:14 10:29:05",
        gps: false,
        ..SAMPLE
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fast.jpg");
    fs::write(&path, kit::jpeg(Some(&fast))).unwrap();
    let meta = rapidlocate_core::media::read_metadata(&path).unwrap();
    let track = Track::new(gpx::parse_gpx(kit::sample_track().as_bytes(), SourceId(0)).unwrap());
    let settings = MatchSettings::default();

    assert_eq!(
        matching::assign(&meta, &track, &[], &settings, false),
        Err(NoMatch::OutsideTrack)
    );
    let correction = ClockCorrection {
        shift_s: -300,
        ..Default::default()
    };
    let fixed = matching::assign(&meta, &track, &[correction], &settings, false).unwrap();
    assert!((fixed.pos.lat - SAMPLE_TRACK_POSITION.0).abs() < 1e-9);
}

#[test]
fn a_written_run_can_be_undone_and_a_cancelled_one_writes_nothing() {
    use rapidlocate_core::journal::JournalStore;
    use rapidlocate_core::tagging::{self, Control, Outcome, TagContext, TagOptions};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let photos_dir = dir.path().join("photos");
    fs::create_dir(&photos_dir).unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    for name in ["a.jpg", "b.jpg"] {
        fs::write(photos_dir.join(name), kit::jpeg(Some(&no_gps))).unwrap();
    }
    let photos = scan::scan_folder(&photos_dir, ScanOptions::default())
        .unwrap()
        .photos;
    let track = Track::new(gpx::parse_gpx(kit::sample_track().as_bytes(), SourceId(0)).unwrap());
    let settings = MatchSettings::default();
    let overrides = BTreeMap::new();
    let ctx = TagContext {
        track: &track,
        corrections: &[],
        settings: &settings,
        overrides: &overrides,
        enrich: rapidlocate_core::tagging::Enrich::default(),
        zones: &[],
    };

    let cancel = AtomicBool::new(true);
    let cancelled = tagging::tag_photos_with(
        &photos,
        &ctx,
        &TagOptions::default(),
        Control {
            cancel: Some(&cancel),
            ..Control::default()
        },
    );
    assert!(cancelled.iter().all(|r| r.outcome == Outcome::Cancelled));
    assert!(!photos_dir.join("a.jpg.xmp").exists());

    let seen = AtomicUsize::new(0);
    let count = |_: &tagging::TagResult| {
        seen.fetch_add(1, Ordering::Relaxed);
    };
    let mut results = tagging::tag_photos_with(
        &photos,
        &ctx,
        &TagOptions::default(),
        Control {
            on_result: Some(&count),
            ..Control::default()
        },
    );
    assert_eq!(seen.load(Ordering::Relaxed), 2);
    assert!(photos_dir.join("a.jpg.xmp").exists());
    let json = serde_json::to_string(&results).unwrap();
    assert!(
        !json.contains("journal"),
        "sidecar contents stay out of reports"
    );

    let store = JournalStore::new(dir.path().join("journals"));
    let entries = results
        .iter_mut()
        .filter_map(|r| r.journal.take())
        .collect();
    store
        .finish(store.begin(&photos_dir).unwrap(), entries, Vec::new())
        .unwrap();
    let report = store.undo_last(&photos_dir, None).unwrap().unwrap();
    assert_eq!(report.removed, 2);
    assert!(!photos_dir.join("a.jpg.xmp").exists());
    assert!(!photos_dir.join("b.jpg.xmp").exists());
}

#[test]
fn privacy_zones_write_their_stand_in_or_nothing() {
    use rapidlocate_core::model::{GeoPoint, PrivacyZone, ZoneAction};
    use rapidlocate_core::tagging::{self, Outcome, TagContext, TagOptions, TagSummary};
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("a.jpg"), kit::jpeg(Some(&no_gps))).unwrap();
    let photos = scan::scan_folder(dir.path(), ScanOptions::default())
        .unwrap()
        .photos;
    let track = Track::new(gpx::parse_gpx(kit::sample_track().as_bytes(), SourceId(0)).unwrap());
    let settings = MatchSettings::default();
    let overrides = BTreeMap::new();
    let (lat, lon, _) = SAMPLE_TRACK_POSITION;
    let home = GeoPoint::new(lat, lon, None).unwrap();
    let stand_in = GeoPoint::new(lat + 0.004, lon, None).unwrap();
    let run = |action: ZoneAction| {
        let zones = [PrivacyZone {
            center: home,
            radius_m: 500.0,
            action,
        }];
        let ctx = TagContext {
            track: &track,
            corrections: &[],
            settings: &settings,
            overrides: &overrides,
            enrich: tagging::Enrich::default(),
            zones: &zones,
        };
        let options = TagOptions {
            overwrite: true,
            ..TagOptions::default()
        };
        tagging::tag_photos(&photos, &ctx, &options)
    };

    let replaced = run(ZoneAction::Replace { pos: stand_in });
    let Outcome::Tagged {
        assignment,
        private,
        ..
    } = &replaced[0].outcome
    else {
        panic!("{:?}", replaced[0].outcome);
    };
    assert!(*private);
    assert_eq!(assignment.pos, stand_in);
    let written = sidecar::read_gps(&dir.path().join("a.jpg"))
        .unwrap()
        .unwrap();
    assert!(
        (written.lat - stand_in.lat).abs() < 1e-6 && (written.lon - stand_in.lon).abs() < 1e-6,
        "the stand-in, not the real position: {written:?}"
    );
    assert_eq!(TagSummary::of(&replaced).private, 1);

    fs::remove_file(dir.path().join("a.jpg.xmp")).unwrap();
    let withheld = run(ZoneAction::Omit);
    assert_eq!(withheld[0].outcome, Outcome::Withheld);
    assert!(!dir.path().join("a.jpg.xmp").exists());
    assert_eq!(TagSummary::of(&withheld).withheld, 1);
}
