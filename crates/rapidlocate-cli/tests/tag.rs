//! `rapidlocate tag` end to end, on generated photos and a generated track.

// Integration tests are their own crates, so clippy.toml's allow-unwrap-in-tests does not reach helpers.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

use rapidlocate_testkit::{self as kit, SAMPLE, SAMPLE_TRACK_POSITION, Sample};
use serde_json::Value;

/// Runs the CLI; returns exit success and the JSON report.
fn rapidlocate(args: &[&str]) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_rapidlocate"))
        .args(args)
        .output()
        .unwrap();
    let json = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.success(), json)
}

fn folder_with_photos() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("DSCF0001.dng"), kit::dng(&no_gps, false)).unwrap();
    fs::write(dir.path().join("IMG_0002.jpg"), kit::jpeg(Some(&SAMPLE))).unwrap(); // has GPS
    let no_zone = Sample {
        offset: "",
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("IMG_0003.jpg"), kit::jpeg(Some(&no_zone))).unwrap();
    fs::write(dir.path().join("track.gpx"), kit::sample_track()).unwrap();
    dir
}

fn statuses(report: &Value) -> Vec<(String, String)> {
    report["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["photo"].as_str().unwrap().to_string(),
                p["status"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn arg(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn dry_run_reports_and_writes_nothing() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    let (ok, report) = rapidlocate(&["tag", "--dry-run", "--track", arg(&gpx), arg(dir.path())]);
    assert!(ok);
    assert_eq!(report["dryRun"], true);
    assert_eq!(
        statuses(&report),
        [
            ("DSCF0001.dng".into(), "tagged".into()),
            ("IMG_0002.jpg".into(), "keptExisting".into()),
            ("IMG_0003.jpg".into(), "unmatched".into()),
        ]
    );
    assert_eq!(report["photos"][2]["reason"], "noTimeZone");
    assert_eq!(report["summary"]["tagged"], 1);
    assert!(
        fs::read_dir(dir.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".xmp"))
    );
}

#[test]
fn tags_with_time_zone_and_overwrite() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    let (ok, report) = rapidlocate(&[
        "tag",
        "--tz",
        "+01:00",
        "--overwrite",
        "--gpx",
        arg(&gpx),
        arg(dir.path()),
    ]);
    assert!(ok, "{report}");
    assert_eq!(report["summary"]["tagged"], 3);
    let (lat, lon, _) = SAMPLE_TRACK_POSITION;
    let assignment = &report["photos"][0]["assignment"];
    assert!((assignment["pos"]["lat"].as_f64().unwrap() - lat).abs() < 1e-9);
    assert!((assignment["pos"]["lon"].as_f64().unwrap() - lon).abs() < 1e-9);
    assert_eq!(assignment["confidence"], "high");

    let xmp = fs::read_to_string(dir.path().join("DSCF0001.xmp")).unwrap();
    assert!(
        xmp.contains("exif:GPSLatitude=\"38,42.84000000N\""),
        "{xmp}"
    );
    assert!(dir.path().join("IMG_0002.jpg.xmp").exists());

    // A second run keeps what is now in the sidecars.
    let (ok, again) = rapidlocate(&["tag", "--tz", "+01:00", "--gpx", arg(&gpx), arg(dir.path())]);
    assert!(ok);
    assert_eq!(again["summary"]["keptExisting"], 3);
}

#[test]
fn camera_clock_shift_and_darktable_names() {
    let dir = tempfile::tempdir().unwrap();
    // Camera clock 5 minutes fast.
    let fast = Sample {
        taken: "2026:11:14 10:29:05",
        gps: false,
        ..SAMPLE
    };
    let photo = dir.path().join("fast.dng");
    fs::write(&photo, kit::dng(&fast, false)).unwrap();
    let gpx = dir.path().join("track.gpx");
    fs::write(&gpx, kit::sample_track()).unwrap();

    let (_, unshifted) = rapidlocate(&["tag", "--dry-run", "--gpx", arg(&gpx), arg(&photo)]);
    assert_eq!(unshifted["photos"][0]["reason"], "outsideTrack");

    let (ok, report) = rapidlocate(&[
        "tag",
        "--shift",
        "-300",
        "--naming",
        "darktable",
        "--gpx",
        arg(&gpx),
        arg(&photo),
    ]);
    assert!(ok, "{report}");
    assert_eq!(report["photos"][0]["status"], "tagged");
    assert!(dir.path().join("fast.dng.xmp").exists());
}

#[test]
fn bad_input_fails_clearly() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    let missing = dir.path().join("missing.gpx");
    let (ok, report) = rapidlocate(&["tag", "--gpx", arg(&missing), arg(dir.path())]);
    assert!(!ok);
    assert_eq!(report, Value::Null, "no report without a track");

    let (ok, report) = rapidlocate(&[
        "tag",
        "--dry-run",
        "--gpx",
        arg(&gpx),
        arg(&dir.path().join("nope")),
    ]);
    assert!(!ok);
    assert_eq!(report["failures"][0]["error"]["code"], "fileNotFound");

    let (ok, _) = rapidlocate(&["tag", "--tz", "+1", "--gpx", arg(&gpx), arg(dir.path())]);
    assert!(!ok, "malformed --tz is refused");
}

#[test]
fn phone_photos_are_the_track_and_find_the_camera_clock() {
    let dir = tempfile::tempdir().unwrap();
    let (camera, phone) = (dir.path().join("camera"), dir.path().join("phone"));
    fs::create_dir_all(&camera).unwrap();
    fs::create_dir_all(&phone).unwrap();
    // A walk with photos at irregular moments; the camera clock runs 10 minutes fast.
    let moments = [
        40, 95, 400, 410, 980, 1500, 1520, 2400, 3100, 3700, 3720, 4800,
    ];
    for (i, &m) in moments.iter().enumerate() {
        let (lat, lon) = kit::walk_position(m);
        let taken = kit::walk_taken(m);
        let utc = kit::walk_utc(m);
        // Every third phone photo has no time zone, only the GPS time (older Android).
        let phone_photo = Sample {
            taken: &taken,
            offset: if i % 3 == 0 { "" } else { "+01:00" },
            gps: false,
            position: Some((lat, lon)),
            gps_utc: Some(&utc),
            ..SAMPLE
        };
        fs::write(
            phone.join(format!("PXL_{i:02}.jpg")),
            kit::jpeg(Some(&phone_photo)),
        )
        .unwrap();
        if i % 4 != 3 {
            let late = kit::walk_taken(m + 600 + (i as u32 % 3) * 2);
            let camera_photo = Sample {
                taken: &late,
                gps: false,
                ..SAMPLE
            };
            fs::write(
                camera.join(format!("DSCF{i:04}.jpg")),
                kit::jpeg(Some(&camera_photo)),
            )
            .unwrap();
        }
    }

    // Camera photos whose position is within about 20 m of where they were taken.
    let placed_right = |report: &Value| {
        let photos = report["photos"].as_array().unwrap();
        photos
            .iter()
            .filter(|photo| {
                let pos = &photo["assignment"]["pos"];
                let i: usize = photo["photo"].as_str().unwrap()[4..8].parse().unwrap();
                let (lat, lon) = kit::walk_position(moments[i]);
                pos["lat"]
                    .as_f64()
                    .is_some_and(|v| (v - lat).abs() < 0.0002)
                    && pos["lon"]
                        .as_f64()
                        .is_some_and(|v| (v - lon).abs() < 0.0002)
            })
            .count()
    };

    let (_, without) = rapidlocate(&["tag", "--dry-run", "--photos", arg(&phone), arg(&camera)]);
    assert_eq!(
        placed_right(&without),
        0,
        "10 minutes off: every photo in the wrong place"
    );

    let (ok, report) = rapidlocate(&[
        "tag",
        "--dry-run",
        "--auto-shift",
        "--photos",
        arg(&phone),
        arg(&camera),
    ]);
    assert!(ok, "{report}");
    assert_eq!(
        report["suggestion"]["confidence"], "high",
        "{}",
        report["suggestion"]
    );
    let shift = report["shiftS"].as_i64().unwrap();
    assert!((-604..=-600).contains(&shift), "shift {shift}");
    assert_eq!(report["summary"]["tagged"], 9);
    assert_eq!(placed_right(&report), 9);
}

#[test]
fn a_bad_fix_at_the_photo_is_dropped_unless_raw() {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("DSCF0001.jpg"), kit::jpeg(Some(&no_gps))).unwrap();
    // Photo at 09:24:05 UTC; the logger jumped 60 km east for the fix at that very second.
    let csv = "time,latitude,longitude\n\
        2026-11-14T09:23:50Z,38.7137,-9.1398\n\
        2026-11-14T09:24:00Z,38.7139,-9.1394\n\
        2026-11-14T09:24:05Z,38.7140,-8.4500\n\
        2026-11-14T09:24:10Z,38.7141,-9.1390\n\
        2026-11-14T09:24:20Z,38.7143,-9.1386\n";
    let track = dir.path().join("logger.csv");
    fs::write(&track, csv).unwrap();
    let photo = dir.path().join("DSCF0001.jpg");

    let (ok, cleaned) = rapidlocate(&["tag", "--dry-run", "--track", arg(&track), arg(&photo)]);
    assert!(ok);
    assert_eq!(cleaned["processing"]["jumps"], 1);
    let lon = cleaned["photos"][0]["assignment"]["pos"]["lon"]
        .as_f64()
        .unwrap();
    assert!((lon + 9.1392).abs() < 0.0001, "{lon}");

    let (_, raw) = rapidlocate(&[
        "tag",
        "--dry-run",
        "--raw",
        "--track",
        arg(&track),
        arg(&photo),
    ]);
    assert_eq!(raw["processing"]["jumps"], 0);
    let lon = raw["photos"][0]["assignment"]["pos"]["lon"]
        .as_f64()
        .unwrap();
    assert!((lon + 8.45).abs() < 0.0001, "{lon}");
}

#[test]
fn writes_place_names_and_the_capture_time_with_the_zone_of_the_place() {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    let photo = dir.path().join("DSCF0001.jpg");
    fs::write(&photo, kit::jpeg(Some(&no_gps))).unwrap();
    let track = dir.path().join("track.gpx");
    fs::write(&track, kit::sample_track()).unwrap();
    // A tiny GeoNames extract, in the files' own formats.
    let places = dir.path().join("geonames");
    fs::create_dir(&places).unwrap();
    let cities = "2267057\tLisbon\tLisbon\t\t38.71667\t-9.13333\tP\tPPLC\tPT\t\t14\t\t\t\t517802\t\t45\tEurope/Lisbon\t2024-01-01\n\
                  2264508\tAlfama\tAlfama\t\t38.71139\t-9.12972\tP\tPPLX\tPT\t\t14\t\t\t\t0\t\t50\tEurope/Lisbon\t2024-01-01\n";
    fs::write(
        places.join("cities500.zip"),
        kit::zip(&[(
            "cities500.txt",
            cities.as_bytes(),
            kit::Compression::Deflated,
        )]),
    )
    .unwrap();
    fs::write(
        places.join("admin1CodesASCII.txt"),
        "PT.14\tLisbon\tLisbon\t2267056\n",
    )
    .unwrap();
    fs::write(
        places.join("countryInfo.txt"),
        "#ISO\tISO3\tnum\tfips\tCountry\nPT\tPRT\t620\tPO\tPortugal\n",
    )
    .unwrap();

    // The camera clock was 5 s slow: corrected, so the capture time is written with its zone.
    let (ok, report) = rapidlocate(&[
        "tag",
        "--track",
        arg(&track),
        "--shift",
        "5",
        "--place-names",
        arg(&places),
        "--time-zone",
        arg(&photo),
    ]);
    assert!(ok, "{report}");
    assert_eq!(report["photos"][0]["place"]["city"], "Lisbon");
    let xmp = fs::read_to_string(dir.path().join("DSCF0001.jpg.xmp")).unwrap();
    assert!(xmp.contains(r#"photoshop:City="Lisbon""#), "{xmp}");
    assert!(xmp.contains(r#"photoshop:State="Lisbon""#));
    assert!(xmp.contains(r#"photoshop:Country="Portugal""#));
    assert!(xmp.contains(r#"Iptc4xmpCore:CountryCode="PT""#));
    assert!(xmp.contains(r#"Iptc4xmpCore:Location="Alfama""#));
    // 10:24:05 at +01:00 plus 5 s is 09:24:10 UTC – Lisbon is on UTC in November.
    assert!(
        xmp.contains(r#"exif:DateTimeOriginal="2026-11-14T09:24:10+00:00""#),
        "{xmp}"
    );
}

#[test]
fn privacy_zones_keep_positions_out() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    let (lat, lon, _) = SAMPLE_TRACK_POSITION;
    let zone = format!("{lat},{lon},300");
    let (ok, report) = rapidlocate(&[
        "tag",
        "--tz",
        "+01:00",
        "--privacy-zone",
        &zone,
        "--gpx",
        arg(&gpx),
        arg(dir.path()),
    ]);
    assert!(ok, "{report}");
    assert_eq!(report["summary"]["withheld"], 2);
    assert_eq!(
        report["summary"]["keptExisting"], 1,
        "a photo's own position is left alone"
    );
    assert!(!dir.path().join("DSCF0001.xmp").exists());

    let (ok, _) = rapidlocate(&[
        "tag",
        "--privacy-zone",
        "38.7,-9.1,5",
        "--gpx",
        arg(&gpx),
        arg(dir.path()),
    ]);
    assert!(!ok, "a 5 m zone protects nothing");
}

#[test]
fn embed_writes_into_jpeg_and_dng_too() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    // The built-in writer: no ExifTool needed.
    let (ok, report) = rapidlocate(&[
        "tag",
        "--tz",
        "+01:00",
        "--embed",
        "--gpx",
        arg(&gpx),
        arg(dir.path()),
    ]);
    assert!(ok, "{report}");
    assert_eq!(report["summary"]["tagged"], 2);
    assert_eq!(report["summary"]["embedded"], 2);
    assert_eq!(report["photos"][0]["embedded"], true);
    let (_, inspected) = rapidlocate(&["inspect", arg(&dir.path().join("IMG_0003.jpg"))]);
    assert!(inspected.to_string().contains("38.714"), "{inspected}");

    let (ok, _) = rapidlocate(&[
        "tag",
        "--embed",
        "--exiftool",
        "/nonexistent/exiftool",
        "--gpx",
        arg(&gpx),
        arg(dir.path()),
    ]);
    assert!(!ok, "an ExifTool named but missing is an error");
    let (ok, _) = rapidlocate(&["tag", "--embed-raw", "--gpx", arg(&gpx), arg(dir.path())]);
    assert!(!ok, "--embed-raw needs --embed");
}

#[test]
fn raw_files_get_the_position_only_with_embed_raw() {
    let dir = tempfile::tempdir().unwrap();
    let no_gps = Sample {
        gps: false,
        ..SAMPLE
    };
    fs::write(dir.path().join("DSC_0001.NEF"), kit::dng(&no_gps, false)).unwrap();
    fs::write(dir.path().join("track.gpx"), kit::sample_track()).unwrap();
    let gpx = dir.path().join("track.gpx");
    let tag = |extra: &[&str]| {
        let mut args = vec!["tag", "--tz", "+01:00", "--overwrite", "--embed"];
        args.extend_from_slice(extra);
        args.extend(["--gpx", arg(&gpx), arg(dir.path())]);
        let (ok, report) = rapidlocate(&args);
        assert!(ok, "{report}");
        report["summary"]["embedded"].as_u64().unwrap()
    };
    assert_eq!(tag(&[]), 0, "the raw file gets the sidecar only");
    assert_eq!(tag(&["--embed-raw"]), 1);
}

/// Runs the CLI with extra environment variables; returns success, the JSON report (or each
/// JSON line) and stderr.
fn rapidlocate_env(args: &[&str], env: &[(&str, &str)]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rapidlocate"))
        .args(args)
        .envs(env.iter().copied())
        .env_remove("RAPIDLOCATE_CONFIG")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_configuration_file_sets_what_the_command_line_does_not() {
    let dir = folder_with_photos();
    let (lat, lon, _) = SAMPLE_TRACK_POSITION;
    let config = dir.path().join("rapidlocate.toml");
    fs::write(
        &config,
        format!(
            r#"
photos = ["."]
tracks = ["track.gpx"]
tz = "+01:00"
naming = "darktable"
dry_run = true

[[privacy_zone]]
lat = {lat}
lon = {lon}
radius = 1000
stand_in = [{}, {lon}]
"#,
            lat + 0.007
        ),
    )
    .unwrap();
    let (ok, stdout, stderr) = rapidlocate_env(&["tag", "--config", arg(&config)], &[]);
    assert!(ok, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["dryRun"], true);
    assert_eq!(report["summary"]["private"], 2, "{report}");
    let first = report["photos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["status"] == "tagged")
        .unwrap();
    assert!((first["assignment"]["pos"]["lat"].as_f64().unwrap() - (lat + 0.007)).abs() < 1e-9);
    assert!(
        first["sidecar"].as_str().unwrap().ends_with(".dng.xmp"),
        "darktable naming"
    );

    // The command line wins: written for real, standard names.
    let (ok, _, stderr) = rapidlocate_env(
        &[
            "tag",
            "--config",
            arg(&config),
            "--naming",
            "standard",
            "--privacy-zone",
            "10,10",
        ],
        &[],
    );
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("dry run"),
        "dry_run still comes from the file"
    );

    fs::write(&config, "photos = [\".\"]\nwrong = 1\n").unwrap();
    let (ok, _, stderr) = rapidlocate_env(&["tag", "--config", arg(&config)], &[]);
    assert!(!ok && stderr.contains("unknown field"), "{stderr}");
}

#[test]
fn dawarich_points_are_a_track_with_the_key_from_the_environment() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let body = if request.contains("authorization: bearer cli-key") {
                r#"[{"latitude":"38.7139","longitude":"-9.1394","timestamp":1794648240},{"latitude":"38.7141","longitude":"-9.1390","timestamp":1794648250}]"#
            } else {
                "[]"
            };
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Total-Pages: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG_0001.jpg");
    fs::write(
        &photo,
        kit::jpeg(Some(&Sample {
            gps: false,
            ..SAMPLE
        })),
    )
    .unwrap();

    let (ok, stdout, stderr) = rapidlocate_env(
        &["tag", "--dry-run", "--dawarich", &url, arg(&photo)],
        &[("RAPIDLOCATE_DAWARICH_KEY", "cli-key")],
    );
    assert!(ok, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["summary"]["tagged"], 1, "{report}");
    assert!(
        !stdout.contains("cli-key") && !stderr.contains("cli-key"),
        "the key is never printed"
    );

    let (ok, _, stderr) = rapidlocate_env(&["tag", "--dawarich", &url, arg(&photo)], &[]);
    assert!(
        !ok && stderr.contains("RAPIDLOCATE_DAWARICH_KEY"),
        "{stderr}"
    );
}

#[test]
fn watch_tags_photos_once_they_have_settled() {
    let dir = folder_with_photos();
    let gpx = dir.path().join("track.gpx");
    let watch = |extra: &[&str]| {
        let mut args = vec!["watch", "--once", "--tz", "+01:00", "--gpx", arg(&gpx)];
        args.extend_from_slice(extra);
        args.push(arg(dir.path()));
        rapidlocate_env(&args, &[])
    };
    // Just written: not settled yet.
    let (ok, stdout, stderr) = watch(&[]);
    assert!(ok, "{stderr}");
    assert!(stdout.trim().is_empty(), "{stdout}");

    let (ok, stdout, stderr) = watch(&["--settle", "0"]);
    assert!(ok, "{stderr}");
    let report: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(report["summary"]["tagged"], 2, "{report}");
    assert_eq!(stdout.trim().lines().count(), 1, "one JSON line per run");
    assert!(dir.path().join("IMG_0003.jpg.xmp").exists());
}
