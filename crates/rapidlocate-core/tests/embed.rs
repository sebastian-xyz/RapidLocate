//! Writing positions into image files with ExifTool – the fallback for files the built-in
//! writer does not take – and taking them back. Skipped without ExifTool; CI installs it and
//! sets RAPIDLOCATE_REQUIRE_EXIFTOOL, so there it fails instead.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use rapidlocate_core::embed::{self, Embedder, Exiftool, GpsTags, Restored};
use rapidlocate_core::journal::JournalStore;
use rapidlocate_core::media;
use rapidlocate_core::model::{GeoPoint, PhotoId};
use rapidlocate_testkit::{self as kit, SAMPLE, Sample};

fn exiftool() -> Option<Exiftool> {
    let tool = Exiftool::find(None);
    if tool.is_none() {
        assert!(
            std::env::var_os("RAPIDLOCATE_REQUIRE_EXIFTOOL").is_none(),
            "ExifTool missing"
        );
        eprintln!("skipping: no ExifTool");
    }
    tool
}

fn no_gps() -> Sample<'static> {
    Sample {
        gps: false,
        ..SAMPLE
    }
}

fn gps(path: &Path) -> Option<GeoPoint> {
    media::read_metadata(path).unwrap().gps
}

#[test]
fn writes_into_jpeg_and_dng_and_takes_it_back() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let jpeg = dir.path().join("IMG_0001.jpg");
    let dng = dir.path().join("DSCF0002.dng");
    fs::write(&jpeg, kit::jpeg(Some(&no_gps()))).unwrap();
    fs::write(&dng, kit::dng(&no_gps(), true)).unwrap();
    let pos = GeoPoint::new(38.7139, -9.1394, Some(12.5)).unwrap();

    let mut entries = Vec::new();
    for file in [&jpeg, &dng] {
        let entry =
            embed::exiftool::embed(&tool, &PhotoId("x".into()), file, &pos, false, &|_| Ok(()))
                .unwrap();
        let written = gps(file).unwrap();
        assert!((written.lat - pos.lat).abs() < 1e-6 && (written.lon - pos.lon).abs() < 1e-6);
        assert_eq!(entry.before, None);
        entries.push(entry);
    }
    // The image itself is still readable.
    assert!(media::preview_jpeg(&jpeg, 64).unwrap().is_some());

    let store = JournalStore::new(dir.path().join("journals"));
    store
        .finish(store.begin(dir.path()).unwrap(), Vec::new(), entries)
        .unwrap();
    assert_eq!(store.last_run(dir.path()).unwrap().unwrap().files, 2);
    let report = store.undo_last(dir.path(), Some(&tool)).unwrap().unwrap();
    assert_eq!(report.files, 2, "{report:?}");
    assert_eq!(gps(&jpeg), None);
    assert_eq!(gps(&dng), None);
}

#[test]
fn an_earlier_position_comes_back_and_changed_files_are_left_alone() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_0003.jpg");
    fs::write(&file, kit::jpeg(Some(&SAMPLE))).unwrap(); // has a position
    let before = gps(&file).unwrap();
    let pos = GeoPoint::new(41.1579, -8.6291, None).unwrap();

    let entry =
        embed::exiftool::embed(&tool, &PhotoId("x".into()), &file, &pos, false, &|_| Ok(()))
            .unwrap();
    assert_eq!(entry.before, Some(before));
    assert_eq!(
        gps(&file).unwrap().ele,
        None,
        "no old altitude with the new position"
    );
    assert_eq!(embed::restore(Some(&tool), &entry).unwrap(), Restored::Done);
    let back = gps(&file).unwrap();
    assert!((back.lat - before.lat).abs() < 1e-6);

    let entry =
        embed::exiftool::embed(&tool, &PhotoId("x".into()), &file, &pos, false, &|_| Ok(()))
            .unwrap();
    let mut bytes = fs::read(&file).unwrap();
    bytes.push(0); // changed by another program
    fs::write(&file, bytes).unwrap();
    assert_eq!(
        embed::restore(Some(&tool), &entry).unwrap(),
        Restored::ChangedSince
    );
}

/// All GPS tags (including embedded XMP GPS tags) of `file` as ExifTool reads them.
fn gps_tags(tool: &Exiftool, file: &Path) -> GpsTags {
    let out = std::process::Command::new(&tool.path)
        .args(["-j", "-n", "-G1", "-GPS:all", "-XMP:GPS*", "--"])
        .arg(file)
        .output()
        .unwrap();
    let mut objects: Vec<GpsTags> = serde_json::from_slice(&out.stdout).unwrap();
    let mut tags = objects.pop().unwrap();
    tags.remove("SourceFile");
    tags
}

fn set_tags(tool: &Exiftool, file: &Path, args: &[&str]) {
    let status = std::process::Command::new(&tool.path)
        .args(["-q", "-overwrite_original", "-n"])
        .args(args)
        .arg("--")
        .arg(file)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn keeps_the_camera_direction_drops_the_old_fix_and_undo_brings_all_back() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_0004.jpg");
    fs::write(&file, kit::jpeg(Some(&SAMPLE))).unwrap();
    set_tags(
        &tool,
        &file,
        &[
            "-GPS:GPSImgDirection=123.4",
            "-GPS:GPSImgDirectionRef=T",
            "-GPS:GPSTimeStamp=10:24:05",
            "-GPS:GPSDateStamp=2026:11:14",
            "-GPS:GPSSpeed=3",
        ],
    );
    let original = gps_tags(&tool, &file);
    let pos = GeoPoint::new(41.1579, -8.6291, None).unwrap();

    let entry =
        embed::exiftool::embed(&tool, &PhotoId("x".into()), &file, &pos, false, &|_| Ok(()))
            .unwrap();
    let written = gps_tags(&tool, &file);
    assert_eq!(written["GPS:GPSImgDirection"], 123.4);
    assert_eq!(written["GPS:GPSImgDirectionRef"], "T");
    for stale in [
        "GPS:GPSTimeStamp",
        "GPS:GPSDateStamp",
        "GPS:GPSSpeed",
        "GPS:GPSAltitude",
    ] {
        assert!(!written.contains_key(stale), "{stale} in {written:?}");
    }
    assert_eq!(embed::restore(Some(&tool), &entry).unwrap(), Restored::Done);
    // ExifTool adds the version tag the EXIF standard requires to a new GPS block.
    let mut back = gps_tags(&tool, &file);
    back.remove("GPS:GPSVersionID");
    assert_eq!(back, original, "undo puts every tag back");

    // A privacy zone's stand-in says nothing about the real spot, the direction included.
    embed::exiftool::embed(&tool, &PhotoId("x".into()), &file, &pos, true, &|_| Ok(())).unwrap();
    assert!(!gps_tags(&tool, &file).contains_key("GPS:GPSImgDirection"));
}

#[test]
fn stand_in_clears_embedded_xmp_gps_via_exiftool_fallback_and_undo_restores_it() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_XMP.jpg");
    fs::write(&file, kit::jpeg(Some(&SAMPLE))).unwrap();
    set_tags(
        &tool,
        &file,
        &[
            "-XMP-exif:GPSLatitude=48.1372",
            "-XMP-exif:GPSLongitude=11.5755",
        ],
    );
    let stand_in = GeoPoint::new(41.1579, -8.6291, None).unwrap();

    // Without ExifTool, the built-in writer refuses so embedded XMP GPS cannot leak.
    let native_only = Embedder::default();
    let refused = native_only
        .embed(&PhotoId("x".into()), &file, &stand_in, true, &|_| Ok(()))
        .unwrap_err();
    assert_eq!(
        refused.error.code(),
        rapidlocate_core::ErrorCode::UnsupportedLayout
    );

    // With ExifTool fallback, ExifTool writes the stand-in and strips XMP GPS tags.
    let with_tool = Embedder {
        raw: false,
        exiftool: Some(tool.clone()),
    };
    let entry = with_tool
        .embed(&PhotoId("x".into()), &file, &stand_in, true, &|_| Ok(()))
        .unwrap();
    assert!(entry.patch.is_none(), "handled by ExifTool fallback");
    let after = gps_tags(&tool, &file);
    assert!(
        !after.keys().any(|k| k.starts_with("XMP")),
        "embedded XMP GPS tags must be stripped: {after:?}"
    );
    assert_eq!(embed::restore(Some(&tool), &entry).unwrap(), Restored::Done);
    let restored = gps_tags(&tool, &file);
    assert!(
        restored.contains_key("XMP-exif:GPSLatitude"),
        "undo puts embedded XMP GPS tags back: {restored:?}"
    );
}

/// A stand-in for ExifTool that answers `-ver` and otherwise succeeds without writing, so the
/// written position does not read back; with `broken_after_first`, every call after the first
/// write fails, so the old tags cannot be put back either.
#[cfg(unix)]
fn lazy_tool(dir: &Path, broken_after_first: bool) -> Exiftool {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(if broken_after_first { "broken" } else { "lazy" });
    let fail = if broken_after_first {
        "[ -e \"$0.wrote\" ] && exit 1\ntouch \"$0.wrote\"\n"
    } else {
        ""
    };
    let script =
        format!("#!/bin/sh\ncase \"$*\" in *-ver*) echo 12.76; exit 0;; esac\n{fail}exit 0\n");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    Exiftool::at(&path).unwrap()
}

#[cfg(unix)]
#[test]
fn a_position_that_does_not_read_back_is_taken_back_or_kept_for_undo() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_0005.jpg");
    fs::write(&file, kit::jpeg(Some(&no_gps()))).unwrap();
    let pos = GeoPoint::new(38.7139, -9.1394, None).unwrap();

    let put_back = embed::exiftool::embed(
        &lazy_tool(dir.path(), false),
        &PhotoId("x".into()),
        &file,
        &pos,
        false,
        &|_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(
        put_back.error.code(),
        rapidlocate_core::ErrorCode::ToolFailed
    );
    assert!(
        put_back.entry.is_none(),
        "the old tags are back: nothing to undo"
    );

    let kept = embed::exiftool::embed(
        &lazy_tool(dir.path(), true),
        &PhotoId("x".into()),
        &file,
        &pos,
        false,
        &|_| Ok(()),
    )
    .unwrap_err();
    let entry = kept
        .entry
        .expect("the file may be changed: undo must know it");
    assert_eq!(entry.file, file);
    assert_eq!(entry.gps_before, GpsTags::new());
}

#[test]
fn a_file_noted_before_writing_is_undone_by_its_position() {
    let Some(tool) = exiftool() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("IMG_0006.jpg");
    fs::write(&file, kit::jpeg(Some(&no_gps()))).unwrap();
    let pos = GeoPoint::new(38.7139, -9.1394, None).unwrap();
    let noted = std::sync::Mutex::new(None);
    let note = |entry: &embed::EmbedEntry| {
        *noted.lock().unwrap() = Some(entry.clone());
        Ok(())
    };

    embed::exiftool::embed(&tool, &PhotoId("x".into()), &file, &pos, false, &note).unwrap();
    // What a run cut short right after writing leaves: the note without the hash.
    let note = noted.lock().unwrap().take().unwrap();
    assert_eq!(note.after_sha256, None);
    assert_eq!(embed::restore(Some(&tool), &note).unwrap(), Restored::Done);
    assert_eq!(gps(&file), None);
    // Cut short before writing: nothing to do.
    assert_eq!(
        embed::restore(Some(&tool), &note).unwrap(),
        Restored::NeverWritten
    );
}

/// Files the built-in writer takes never reach ExifTool; other raw formats do, when allowed.
#[cfg(unix)]
#[test]
fn exiftool_gets_only_what_the_built_in_writer_does_not_take() {
    let dir = tempfile::tempdir().unwrap();
    let embedder = Embedder {
        raw: true,
        exiftool: Some(lazy_tool(dir.path(), false)),
    };
    let pos = GeoPoint::new(38.7139, -9.1394, None).unwrap();
    let jpeg = dir.path().join("IMG_0007.jpg");
    fs::write(&jpeg, kit::jpeg(Some(&no_gps()))).unwrap();
    let entry = embedder
        .embed(&PhotoId("x".into()), &jpeg, &pos, false, &|_| Ok(()))
        .unwrap();
    assert!(entry.patch.is_some(), "written by the built-in writer");

    // An Olympus file: only ExifTool writes it. The stand-in tool writes nothing, so the
    // position does not read back – proof that ExifTool was asked.
    let orf = dir.path().join("P0000008.ORF");
    fs::write(&orf, kit::dng(&no_gps(), false)).unwrap();
    assert!(embedder.can_embed(&orf));
    assert!(
        !Embedder {
            raw: false,
            ..embedder.clone()
        }
        .can_embed(&orf)
    );
    let failure = embedder
        .embed(&PhotoId("y".into()), &orf, &pos, false, &|_| Ok(()))
        .unwrap_err();
    assert_eq!(
        failure.error.code(),
        rapidlocate_core::ErrorCode::ToolFailed
    );
    assert!(
        Embedder {
            exiftool: None,
            ..embedder
        }
        .embed(&PhotoId("y".into()), &orf, &pos, false, &|_| Ok(()))
        .is_err()
    );
}
