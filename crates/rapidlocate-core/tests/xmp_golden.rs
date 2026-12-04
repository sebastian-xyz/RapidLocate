//! XMP output byte for byte against reviewed reference files in `tests/golden/`.
//! After an intended change, regenerate with `UPDATE_GOLDEN=1 cargo test -p rapidlocate-core --test xmp_golden`
//! and review the diff.

// Integration tests are their own crates, so clippy.toml's allow-unwrap-in-tests does not reach helpers.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use rapidlocate_core::model::GeoPoint;
use rapidlocate_core::xmp;

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn check(name: &str, actual: &str) {
    // The packet names the writing version; keep the files stable across releases.
    let actual = actual.replace(
        &format!("RapidLocate {}", rapidlocate_core::VERSION),
        "RapidLocate VERSION",
    );
    let path = golden(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::write(&path, &actual).unwrap();
    }
    let expected = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{name} differs from the golden file:\n{actual}"
    );
}

fn lisbon() -> GeoPoint {
    GeoPoint::new(38.714, -9.1392, Some(12.0)).unwrap()
}

#[test]
fn new_sidecar() {
    check("new.xmp", &xmp::new_packet(&lisbon()));
}

#[test]
fn lightroom_sidecar_keeps_everything_but_gps() {
    let input = fs::read_to_string(golden("lightroom.in.xmp")).unwrap();
    check(
        "lightroom.out.xmp",
        &xmp::set_gps(&input, Some(&lisbon())).unwrap(),
    );
}

#[test]
fn darktable_sidecar_loses_old_gps_elements() {
    let input = fs::read_to_string(golden("darktable.in.xmp")).unwrap();
    let south = GeoPoint::new(-33.8568, 151.2153, None).unwrap();
    check(
        "darktable.out.xmp",
        &xmp::set_gps(&input, Some(&south)).unwrap(),
    );
}

#[test]
fn removing_the_position() {
    let input = fs::read_to_string(golden("lightroom.in.xmp")).unwrap();
    check(
        "lightroom.cleared.xmp",
        &xmp::set_gps(&input, None).unwrap(),
    );
}
