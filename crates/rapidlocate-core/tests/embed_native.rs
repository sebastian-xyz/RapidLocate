//! The built-in writer: positions into JPEG, HEIF, TIFF, DNG and the raw files of Sony, Nikon
//! and Canon, checked against ExifTool, and undo byte for byte.
//!
//! ExifTool is the reference here, not the writer: what the built-in writer wrote must read in
//! ExifTool like what ExifTool writes itself, with every other tag, the image data and
//! ExifTool's own validation unchanged. Without ExifTool those checks are skipped; CI sets
//! RAPIDLOCATE_REQUIRE_EXIFTOOL, so there they fail instead.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use rapidlocate_core::embed::{self, EmbedEntry, Embedder, Exiftool, Restored};
use rapidlocate_core::journal::JournalStore;
use rapidlocate_core::matching::MatchSettings;
use rapidlocate_core::media;
use rapidlocate_core::model::{GeoPoint, PhotoId, SourceId};
use rapidlocate_core::scan::{self, ScanOptions};
use rapidlocate_core::tagging::{self, Enrich, Outcome, TagContext, TagOptions, TagSummary};
use rapidlocate_core::track::Track;
use rapidlocate_core::track_io::gpx;
use rapidlocate_testkit::{self as kit, SAMPLE, Sample};
use serde_json::{Map, Value};

const RAW: Embedder = Embedder {
    raw: true,
    exiftool: None,
};

fn exiftool() -> Option<Exiftool> {
    let tool = Exiftool::find(None);
    if tool.is_none() {
        assert!(
            std::env::var_os("RAPIDLOCATE_REQUIRE_EXIFTOOL").is_none(),
            "ExifTool missing"
        );
        eprintln!("skipping the comparison with ExifTool: not found");
    }
    tool
}

fn no_gps() -> Sample<'static> {
    Sample {
        gps: false,
        ..SAMPLE
    }
}

fn lisbon() -> GeoPoint {
    GeoPoint::new(38.713_912, -9.139_405, Some(12.5)).unwrap()
}

fn gps(path: &Path) -> Option<GeoPoint> {
    media::read_metadata(path).unwrap().gps
}

fn write(path: &Path, pos: &GeoPoint, stand_in: bool) -> EmbedEntry {
    RAW.embed(&PhotoId("x".into()), path, pos, stand_in, &|_| Ok(()))
        .unwrap()
}

fn sha256(path: &Path) -> String {
    embed::file_sha256(path).unwrap()
}

/// What ExifTool reads from `file`: every tag, by group, values raw, binary data as base64.
fn exiftool_json(tool: &Exiftool, file: &Path, args: &[&str]) -> Map<String, Value> {
    let out = std::process::Command::new(&tool.path)
        .args(["-j", "-a", "-G1", "-n", "-b"])
        .args(args)
        .arg("--")
        .arg(file)
        .output()
        .unwrap();
    let mut objects: Vec<Map<String, Value>> = serde_json::from_slice(&out.stdout).unwrap();
    objects.pop().unwrap()
}

/// Tags that change with every write or describe the file, not its content.
fn describes_the_file(key: &str) -> bool {
    let group = key.split(':').next().unwrap_or("");
    matches!(
        group,
        "System" | "File" | "ExifTool" | "Composite" | "SourceFile"
    ) || key == "SourceFile"
}

/// Every tag but the GPS block and the file's own description.
fn other_tags(tags: &Map<String, Value>) -> BTreeMap<String, Value> {
    tags.iter()
        .filter(|(k, _)| !k.starts_with("GPS:") && !describes_the_file(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn gps_tags(tags: &Map<String, Value>) -> BTreeMap<String, Value> {
    tags.iter()
        .filter(|(k, _)| k.starts_with("GPS:"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// ExifTool's warnings about the file's structure (`-validate`).
fn warnings(tool: &Exiftool, file: &Path) -> BTreeSet<String> {
    let out = std::process::Command::new(&tool.path)
        .args(["-validate", "-warning", "-error", "-a", "-s3", "--"])
        .arg(file)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        // The summary line counts the warnings; the warnings themselves are compared.
        .filter(|l| !l.contains("Warning") || l.starts_with('['))
        .filter(|l| !l.ends_with("(all minor)") && *l != "OK")
        .map(str::to_string)
        .collect()
}

/// ExifTool writing `pos` into `file` the way the fallback does.
fn exiftool_reference(tool: &Exiftool, file: &Path, pos: &GeoPoint) {
    let hemisphere =
        |negative: bool, yes: &'static str, no: &'static str| if negative { yes } else { no };
    let mut args = vec![
        "-config".to_string(),
        String::new(),
        "-m".into(),
        "-overwrite_original".into(),
        "-n".into(),
        "-q".into(),
        "-q".into(),
        "-GPS:all=".into(),
        "-tagsFromFile".into(),
        "@".into(),
        "-GPS:GPSImgDirection".into(),
        "-GPS:GPSImgDirectionRef".into(),
        format!("-GPS:GPSLatitude={:.8}", pos.lat.abs()),
        format!(
            "-GPS:GPSLatitudeRef={}",
            hemisphere(pos.lat < 0.0, "S", "N")
        ),
        format!("-GPS:GPSLongitude={:.8}", pos.lon.abs()),
        format!(
            "-GPS:GPSLongitudeRef={}",
            hemisphere(pos.lon < 0.0, "W", "E")
        ),
    ];
    if let Some(ele) = pos.ele {
        args.push(format!("-GPS:GPSAltitude={:.2}", ele.abs()));
        args.push(format!("-GPS:GPSAltitudeRef={}", u8::from(ele < 0.0)));
    }
    let status = std::process::Command::new(&tool.path)
        .args(&args)
        .arg("--")
        .arg(file)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "ExifTool could not write {}",
        file.display()
    );
}

/// The latitude stored in `file` as its raw bytes (three rationals, little- and big-endian), if
/// it has one kamadak-exif reads: after writing, these must be nowhere in the file.
fn stored_latitude(file: &Path) -> Option<[Vec<u8>; 2]> {
    let mut reader = std::io::BufReader::new(fs::File::open(file).ok()?);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    let field = exif.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY)?;
    let exif::Value::Rational(v) = &field.value else {
        return None;
    };
    let values = v.get(..3)?;
    // 0/0 placeholders (cameras without a fix) hold no position.
    if values.iter().all(|r| r.num == 0) {
        return None;
    }
    let bytes = |f: fn(u32) -> [u8; 4]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|r| [f(r.num), f(r.denom)])
            .flatten()
            .collect()
    };
    Some([bytes(u32::to_le_bytes), bytes(u32::to_be_bytes)])
}

/// Positions as ExifTool reads them: equal to a millionth of a degree, altitude to a cm.
fn same_gps(a: &BTreeMap<String, Value>, b: &BTreeMap<String, Value>) -> Result<(), String> {
    let keys = |m: &BTreeMap<String, Value>| m.keys().cloned().collect::<BTreeSet<_>>();
    if keys(a) != keys(b) {
        return Err(format!("GPS tags differ: {:?} vs {:?}", keys(a), keys(b)));
    }
    for (k, va) in a {
        let vb = &b[k];
        let close = match (va.as_f64(), vb.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-6,
            _ => va == vb,
        };
        if !close {
            return Err(format!("{k}: {va} vs {vb}"));
        }
    }
    Ok(())
}

/// Writes `pos` into a copy of `original` with the built-in writer and into another copy
/// with ExifTool, and compares everything ExifTool sees. Then takes the position back out.
/// `Ok(false)`: the built-in writer leaves the file to ExifTool.
fn compare_with_exiftool(tool: &Exiftool, original: &Path, pos: &GeoPoint) -> Result<bool, String> {
    let dir = tempfile::tempdir().unwrap();
    let name = original.file_name().unwrap();
    let ours = dir.path().join(name);
    let theirs_dir = dir.path().join("exiftool");
    fs::create_dir(&theirs_dir).unwrap();
    let theirs = theirs_dir.join(name);
    fs::copy(original, &ours).unwrap();
    fs::copy(original, &theirs).unwrap();
    let before_hash = sha256(&ours);
    let before = exiftool_json(tool, &ours, &[]);
    let before_warnings = warnings(tool, &ours);
    let image_hash = |f: &Path| {
        exiftool_json(tool, f, &["-ImageDataHash"])
            .get("File:ImageDataHash")
            .cloned()
    };
    let before_image = image_hash(&ours);
    let old_latitude = stored_latitude(&ours);

    let entry = match RAW.embed(&PhotoId("x".into()), &ours, pos, false, &|_| Ok(())) {
        Ok(entry) => entry,
        Err(f)
            if matches!(
                f.error.code(),
                rapidlocate_core::ErrorCode::UnsupportedLayout
                    | rapidlocate_core::ErrorCode::UnsupportedFormat
            ) =>
        {
            assert_eq!(sha256(&ours), before_hash, "a refused file stays as it was");
            eprintln!("{}: left to ExifTool ({})", name.to_string_lossy(), f.error);
            return Ok(false);
        }
        Err(f) => return Err(format!("not written: {}", f.error)),
    };
    if old_latitude.is_some() {
        eprintln!("{}: old position wiped", name.to_string_lossy());
    }
    exiftool_reference(tool, &theirs, pos);
    let after = exiftool_json(tool, &ours, &[]);
    let reference = exiftool_json(tool, &theirs, &[]);
    let mut problems = Vec::new();
    // Every tag but the GPS block as before – or changed exactly as ExifTool changes it (an
    // MPF image's start, which ExifTool reports as an absolute offset, moves with the EXIF).
    let (b, a, r) = (
        other_tags(&before),
        other_tags(&after),
        other_tags(&reference),
    );
    let growth =
        fs::metadata(&ours).unwrap().len() as i64 - fs::metadata(original).unwrap().len() as i64;
    // Positions and sizes that move by just what was added: the start of an MPF secondary image
    // and primary MPF image length (`MPImage1:MPImageLength`) behind the longer EXIF segment,
    // and the size of the HEIF media data box that ends the file.
    let moved_with_the_rest = |k: &str| {
        (k.ends_with(":MPImageStart")
            || k == "MPImage1:MPImageLength"
            || k == "QuickTime:MediaDataSize")
            && matches!((b.get(k).and_then(Value::as_i64), a.get(k).and_then(Value::as_i64)),
                (Some(x), Some(y)) if y - x == growth)
    };
    let changed: Vec<_> = b
        .keys()
        .chain(a.keys())
        .filter(|k| b.get(*k) != a.get(*k) && r.get(*k) != a.get(*k) && !moved_with_the_rest(k))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(8)
        .collect();
    if !changed.is_empty() {
        problems.push(format!("other tags changed: {changed:?}"));
    }
    // No warning ExifTool's validation has neither for the original nor for its own writing.
    let reference_warnings = warnings(tool, &theirs);
    let new_warnings: Vec<_> = warnings(tool, &ours)
        .into_iter()
        .filter(|w| !before_warnings.contains(w) && !reference_warnings.contains(w))
        .collect();
    if !new_warnings.is_empty() {
        problems.push(format!("new ExifTool warnings: {new_warnings:?}"));
    }
    if image_hash(&ours) != before_image {
        problems.push("image data changed".into());
    }
    if let Some(patterns) = &old_latitude {
        let bytes = fs::read(&ours).unwrap();
        if patterns
            .iter()
            .any(|p| bytes.windows(p.len()).any(|w| w == p.as_slice()))
        {
            problems.push("the old latitude is still in the file".into());
        }
    }
    if let Err(e) = same_gps(&gps_tags(&after), &gps_tags(&reference)) {
        problems.push(format!("GPS block differs from ExifTool's: {e}"));
    }

    match embed::restore(None, &entry) {
        Ok(Restored::Done) if sha256(&ours) == before_hash => {}
        other => problems.push(format!("undo: {other:?}")),
    }
    if problems.is_empty() {
        Ok(true)
    } else {
        Err(problems.join("; "))
    }
}

#[test]
fn jpeg_and_dng_read_in_exiftool_like_its_own_writing() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("IMG_0001.jpg", kit::jpeg(Some(&no_gps()))),
        ("IMG_0002.jpg", kit::jpeg(Some(&SAMPLE))),
        ("IMG_0003.jpg", kit::jpeg(None)),
        ("DSCF0004.dng", kit::dng(&no_gps(), true)),
        ("DSCF0005.dng", kit::dng(&SAMPLE, false)),
    ];
    for (name, bytes) in files {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        for pos in [lisbon(), GeoPoint::new(-33.8568, 151.2153, None).unwrap()] {
            assert_eq!(
                compare_with_exiftool(&tool, &path, &pos),
                Ok(true),
                "{name}"
            );
        }
    }
}

/// A JPEG with an APP2 MPF segment after EXIF (as iPhone/Pixel GainMap and Portrait JPEGs
/// have) is updated natively (including Entry 0 `MPImageSize`), validates cleanly in ExifTool
/// and restores byte for byte without ExifTool.
#[test]
fn mpf_after_exif_validates_in_exiftool_and_restores_byte_for_byte() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let base = kit::jpeg(Some(&no_gps()));
    let secondary = kit::jpeg(None);
    // Locate the end of the EXIF APP1 segment so APP2 MPF goes right after it.
    let exif_at = base.windows(2).position(|w| w == [0xFF, 0xE1]).unwrap();
    let exif_len = u16::from_be_bytes([base[exif_at + 2], base[exif_at + 3]]) as usize;
    let mpf_insert = exif_at + 2 + exif_len;

    let mpf_tiff_len = 8 + 42 + 32;
    let app2_total = 4 + 4 + mpf_tiff_len;
    let primary_len = base.len() + app2_total;
    let mpf_tiff_start = mpf_insert + 8;
    let secondary_offset = (primary_len - mpf_tiff_start) as u32;
    let mut mpf_tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
    mpf_tiff.extend(3u16.to_be_bytes());
    mpf_tiff.extend([0xB0, 0x00, 0, 7, 0, 0, 0, 4, b'0', b'1', b'0', b'0']);
    mpf_tiff.extend([0xB0, 0x01, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
    mpf_tiff.extend([0xB0, 0x02, 0, 7, 0, 0, 0, 32, 0, 0, 0, 50]);
    mpf_tiff.extend(0u32.to_be_bytes());
    mpf_tiff.extend(0x0003_0000u32.to_be_bytes());
    mpf_tiff.extend((primary_len as u32).to_be_bytes());
    mpf_tiff.extend(0u32.to_be_bytes());
    mpf_tiff.extend(0u32.to_be_bytes());
    mpf_tiff.extend(0x0001_0002u32.to_be_bytes());
    mpf_tiff.extend((secondary.len() as u32).to_be_bytes());
    mpf_tiff.extend(secondary_offset.to_be_bytes());
    mpf_tiff.extend(0u32.to_be_bytes());

    let mut app2 = vec![0xFF, 0xE2];
    app2.extend(u16::try_from(2 + 4 + mpf_tiff.len()).unwrap().to_be_bytes());
    app2.extend(b"MPF\0");
    app2.extend(&mpf_tiff);

    let mut mpf_jpeg = base[..mpf_insert].to_vec();
    mpf_jpeg.extend(&app2);
    mpf_jpeg.extend(&base[mpf_insert..]);
    mpf_jpeg.extend(&secondary);

    let path = dir.path().join("IMG_MPF.jpg");
    fs::write(&path, &mpf_jpeg).unwrap();
    assert_eq!(compare_with_exiftool(&tool, &path, &lisbon()), Ok(true));
}

#[cfg(unix)]
#[test]
fn symlink_to_extensionless_target_embeds_and_restores() {
    let dir = tempfile::tempdir().unwrap();
    let annex_target = dir.path().join("SHA256E-s9999");
    fs::write(&annex_target, kit::jpeg(Some(&no_gps()))).unwrap();
    let original = sha256(&annex_target);
    let link = dir.path().join("IMG_ANNEX.JPG");
    std::os::unix::fs::symlink(&annex_target, &link).unwrap();

    let entry = write(&link, &lisbon(), false);
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "symlink must remain a symlink"
    );
    let written = gps(&link).unwrap();
    assert!((written.lat - lisbon().lat).abs() < 1e-6);
    assert_eq!(embed::restore(None, &entry).unwrap(), Restored::Done);
    assert_eq!(sha256(&annex_target), original);
}

#[test]
fn writes_takes_back_and_leaves_changed_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = dir.path().join("IMG_0011.jpg");
    let dng = dir.path().join("DSCF0012.dng");
    fs::write(&jpeg, kit::jpeg(Some(&no_gps()))).unwrap();
    fs::write(&dng, kit::dng(&no_gps(), true)).unwrap();
    let originals = [sha256(&jpeg), sha256(&dng)];

    let mut entries = Vec::new();
    for file in [&jpeg, &dng] {
        let entry = write(file, &lisbon(), false);
        let written = gps(file).unwrap();
        assert!((written.lat - 38.713_912).abs() < 1e-7 && (written.lon + 9.139_405).abs() < 1e-7);
        assert!((written.ele.unwrap() - 12.5).abs() < 0.01);
        assert_eq!(entry.before, None);
        assert!(entry.gps_before.is_empty() && entry.patch.is_some());
        entries.push(entry);
    }
    assert!(
        media::preview_jpeg(&jpeg, 64).unwrap().is_some(),
        "still an image"
    );

    // Undo through the journal, without ExifTool.
    let store = JournalStore::new(dir.path().join("journals"));
    store
        .finish(store.begin(dir.path()).unwrap(), Vec::new(), entries)
        .unwrap();
    let report = store.undo_last(dir.path(), None).unwrap().unwrap();
    assert_eq!(report.files, 2, "{report:?}");
    assert_eq!([sha256(&jpeg), sha256(&dng)], originals, "byte for byte");

    // Changed by another program since: left alone.
    let entry = write(&jpeg, &lisbon(), false);
    let mut bytes = fs::read(&jpeg).unwrap();
    bytes.push(0);
    fs::write(&jpeg, bytes).unwrap();
    assert_eq!(
        embed::restore(None, &entry).unwrap(),
        Restored::ChangedSince
    );
}

#[test]
fn a_run_cut_short_is_undone_by_the_note_made_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_0013.jpg");
    fs::write(&file, kit::jpeg(Some(&no_gps()))).unwrap();
    let original = sha256(&file);
    let noted = std::sync::Mutex::new(None);
    let note = |entry: &EmbedEntry| {
        *noted.lock().unwrap() = Some(entry.clone());
        Ok(())
    };
    RAW.embed(&PhotoId("x".into()), &file, &lisbon(), false, &note)
        .unwrap();
    let note = noted.lock().unwrap().take().unwrap();
    assert_eq!(note.after_sha256, None, "noted before writing");
    assert_eq!(embed::restore(None, &note).unwrap(), Restored::Done);
    assert_eq!(sha256(&file), original);
    assert_eq!(embed::restore(None, &note).unwrap(), Restored::NeverWritten);

    // A note that fails stops the write.
    let refused = RAW.embed(&PhotoId("x".into()), &file, &lisbon(), false, &|_| {
        Err(rapidlocate_core::CoreError::Internal {
            detail: "disk full".into(),
        })
    });
    assert!(refused.is_err());
    assert_eq!(sha256(&file), original);
}

#[test]
fn a_privacy_stand_in_leaves_nothing_of_the_real_position() {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("IMG_0021.jpg", kit::jpeg(Some(&SAMPLE))),
        ("DSCF0022.dng", kit::dng(&SAMPLE, false)),
    ] {
        let file = dir.path().join(name);
        fs::write(&file, &bytes).unwrap();
        // The sample's latitude seconds (50.4 s) as stored: 504/10.
        let (n, d) = (504u32, 10u32);
        let pattern = |le: bool| -> Vec<u8> {
            if le {
                [n.to_le_bytes(), d.to_le_bytes()].concat()
            } else {
                [n.to_be_bytes(), d.to_be_bytes()].concat()
            }
        };
        let holds = |b: &[u8]| {
            b.windows(8)
                .any(|w| w == pattern(true) || w == pattern(false))
        };
        assert!(holds(&bytes), "{name}: the sample holds its position");
        write(&file, &GeoPoint::new(38.0, -9.0, None).unwrap(), true);
        assert!(
            !holds(&fs::read(&file).unwrap()),
            "{name}: real position left behind"
        );
        assert!((gps(&file).unwrap().lat - 38.0).abs() < 1e-9);
    }
}

#[test]
fn raw_files_only_when_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let nef = dir.path().join("DSC_0001.NEF");
    fs::write(&nef, kit::dng(&no_gps(), false)).unwrap();
    let plain = Embedder::default();
    assert!(!plain.can_embed(&nef));
    let failure = plain
        .embed(&PhotoId("x".into()), &nef, &lisbon(), false, &|_| Ok(()))
        .unwrap_err();
    assert_eq!(
        failure.error.code(),
        rapidlocate_core::ErrorCode::UnsupportedFormat
    );
    assert_eq!(
        fs::read(&nef).unwrap(),
        kit::dng(&no_gps(), false),
        "left alone"
    );
    // Allowed, the TIFF-based raw formats are written like DNG.
    for name in [
        "DSC_0001.NEF",
        "DSC_0002.ARW",
        "IMG_0003.CR2",
        "DSCN0004.NRW",
    ] {
        let file = dir.path().join(name);
        fs::write(&file, kit::dng(&no_gps(), false)).unwrap();
        assert!(RAW.can_embed(&file));
        write(&file, &lisbon(), false);
        assert!(
            (gps(&file).unwrap().lat - 38.713_912).abs() < 1e-7,
            "{name}"
        );
    }
}

#[test]
fn tagging_writes_into_the_files_that_allow_it_and_always_the_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.jpg"), kit::jpeg(Some(&no_gps()))).unwrap();
    fs::write(dir.path().join("b.dng"), kit::dng(&no_gps(), false)).unwrap();
    let photos = scan::scan_folder(dir.path(), ScanOptions::default())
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
        enrich: Enrich::default(),
        zones: &[],
    };
    let embedder = Embedder::default();
    let dry = TagOptions {
        dry_run: true,
        embed: Some(&embedder),
        ..TagOptions::default()
    };
    let planned = tagging::tag_photos(&photos, &ctx, &dry);
    assert_eq!(TagSummary::of(&planned).embedded, 2);
    assert!(
        gps(&dir.path().join("a.jpg")).is_none(),
        "a dry run writes nothing"
    );

    let results = tagging::tag_photos(
        &photos,
        &ctx,
        &TagOptions {
            embed: Some(&embedder),
            ..TagOptions::default()
        },
    );
    for r in &results {
        assert!(
            matches!(r.outcome, Outcome::Tagged { embedded: true, .. }),
            "{:?}",
            r.outcome
        );
        assert!(r.embedded.is_some() && r.journal.is_some());
    }
    assert!(gps(&dir.path().join("a.jpg")).is_some());
    assert!(dir.path().join("a.jpg.xmp").exists() && dir.path().join("b.xmp").exists());
    // No temporary file is left next to the photos.
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|n| !n.starts_with(".rapidlocate-")),
        "{names:?}"
    );
}
