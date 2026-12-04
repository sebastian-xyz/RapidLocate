//! Test data for the end-to-end test (`e2e/`): photos, a track and the app's data folder,
//! all generated, nothing downloaded. Run by the test itself:
//!
//! ```sh
//! cargo run --release -p rapidlocate-app --example e2e_fixtures -- <dir> [photos for the timing folder]
//! ```
//!
//! The app is then started with `XDG_DATA_HOME=<dir>/data`, so it sees both folders in its
//! recent list, each with a saved session that has the track loaded – native file dialogs
//! cannot be driven through WebDriver. Prints the paths as JSON.

// A test tool: a failure should stop it loudly.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use rapidlocate_core::clock::ClockCorrection;
use rapidlocate_core::model::{SourceId, SourceKind, TrackFormat, TrackSource};
use rapidlocate_core::session::{Session, SessionStore};
use rapidlocate_testkit::{self as kit, SAMPLE, Sample};
use serde_json::json;

/// Must match `identifier` in tauri.conf.json: the app's data folder is named after it.
const IDENTIFIER: &str = "io.github.sebastian-xyz.rapidlocate";

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("usage: e2e_fixtures <dir> [count]"));
    let many: u32 = args.next().map_or(5000, |n| n.parse().expect("count"));
    fs::create_dir_all(&dir).unwrap();

    let track = dir.join("walk.gpx");
    fs::write(&track, kit::walk_gpx(many / 60 + 20)).unwrap();

    // A day in Lisbon: ten photos along the walk, one RAW, two taken a day later (no track).
    let lisbon = dir.join("photos").join("lisbon");
    fs::create_dir_all(&lisbon).unwrap();
    for k in 1..=10 {
        write_jpeg(
            &lisbon.join(format!("IMG_{k:04}.jpg")),
            &kit::walk_taken(k * 60),
        );
    }
    let raw = Sample {
        taken: &kit::walk_taken(11 * 60),
        gps: false,
        ..SAMPLE
    };
    fs::write(lisbon.join("DSCF0011.dng"), kit::dng(&raw, true)).unwrap();
    for k in 1..=2 {
        write_jpeg(
            &lisbon.join(format!("IMG_90{k:02}.jpg")),
            "2026:11:15 10:00:00",
        );
    }

    // Camera and phone mixed in one folder, no track: the camera clock runs 10 minutes fast.
    let mixed = dir.join("photos").join("mixed");
    fs::create_dir_all(&mixed).unwrap();
    let moments: [u32; 8] = [60, 130, 700, 1290, 1310, 2000, 2650, 3500];
    for (i, &m) in moments.iter().enumerate() {
        let taken = kit::walk_taken(m);
        let phone = Sample {
            make: "Phone",
            model: "Test Phone",
            serial: "",
            taken: &taken,
            gps: false,
            position: Some(kit::walk_position(m)),
            ..SAMPLE
        };
        fs::write(
            mixed.join(format!("PXL_{i:02}.jpg")),
            kit::jpeg(Some(&phone)),
        )
        .unwrap();
        if i % 4 != 3 {
            write_jpeg(
                &mixed.join(format!("DSCF{i:04}.jpg")),
                &kit::walk_taken(m + 600 + i as u32),
            );
        }
    }

    // Many photos, one per second, for timing the time slider.
    let timing = dir.join("photos").join("timing");
    fs::create_dir_all(&timing).unwrap();
    for i in 0..many {
        write_jpeg(&timing.join(format!("P{i:05}.jpg")), &kit::walk_taken(i));
    }

    let data = dir.join("data").join(IDENTIFIER);
    fs::create_dir_all(&data).unwrap();
    let store = SessionStore::new(data.join("sessions"));
    for folder in [&lisbon, &timing] {
        store.save(&mut session(folder, &track)).unwrap();
    }
    let recent = |path: &Path, photos: u32| {
        json!({
            "path": path,
            "name": path.file_name().unwrap().to_string_lossy(),
            "photos": photos,
            "withoutGps": photos,
            "openedAt": "2026-11-30T12:00:00Z",
        })
    };
    let settings = json!({
        "settings": {
            "theme": "dark",
            "language": "en",
            "showWelcome": true,
            "recursive": false,
            "sidecarNaming": "standard",
        },
        "recentFolders": [recent(&lisbon, 13), recent(&mixed, 14), recent(&timing, many)],
    });
    fs::write(data.join("settings.json"), settings.to_string()).unwrap();

    // Place names as if downloaded: a tiny extract in GeoNames' own formats.
    let geonames = data.join("geonames");
    fs::create_dir_all(&geonames).unwrap();
    let cities = "2267057\tLisbon\tLisbon\t\t38.71667\t-9.13333\tP\tPPLC\tPT\t\t14\t\t\t\t517802\t\t45\tEurope/Lisbon\t2024-01-01\n\
                  2264508\tAlfama\tAlfama\t\t38.71139\t-9.12972\tP\tPPLX\tPT\t\t14\t\t\t\t0\t\t50\tEurope/Lisbon\t2024-01-01\n";
    fs::write(
        geonames.join("cities500.zip"),
        kit::zip(&[(
            "cities500.txt",
            cities.as_bytes(),
            kit::Compression::Deflated,
        )]),
    )
    .unwrap();
    fs::write(
        geonames.join("admin1CodesASCII.txt"),
        "PT.14\tLisbon\tLisbon\t2267056\n",
    )
    .unwrap();
    fs::write(
        geonames.join("countryInfo.txt"),
        "#ISO\tISO3\tnum\tfips\tCountry\nPT\tPRT\t620\tPO\tPortugal\n",
    )
    .unwrap();

    let out =
        json!({ "data": dir.join("data"), "lisbon": lisbon, "timing": timing, "track": track });
    println!("{out}");
}

fn write_jpeg(path: &Path, taken: &str) {
    let sample = Sample {
        taken,
        gps: false,
        ..SAMPLE
    };
    fs::write(path, kit::jpeg(Some(&sample))).unwrap();
}

fn session(root: &Path, track: &Path) -> Session {
    let mut session = Session::new(root);
    session.sources.push(TrackSource {
        id: SourceId(0),
        kind: SourceKind::File {
            path: track.to_path_buf(),
            format: TrackFormat::Gpx,
        },
        disabled: false,
    });
    session.corrections.push(ClockCorrection::default());
    session
}
