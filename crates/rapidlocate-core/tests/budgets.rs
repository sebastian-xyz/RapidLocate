//! Performance budgets (CONTRIBUTING.md), measured on generated photos.
//! Timings only mean something in release builds, so the tests are ignored by default:
//!
//! ```sh
//! cargo test --release -p rapidlocate-core --test budgets -- --ignored --nocapture
//! ```
//!
//! CI runs them nightly; the budgets are for a five-year-old mid-range laptop. The app side
//! (IPC, drawing) is measured by the end-to-end test (`e2e/`).
//!
//! `scripts/measure-performance.mjs` runs them on one core and on all of them and writes a
//! report. For that, `RAPIDLOCATE_BUDGETS_OUT` names a file that gets one JSON line per
//! measurement, and `RAPIDLOCATE_BUDGETS_MEASURE_ONLY=1` records a missed budget instead of
//! failing, so every measurement is taken.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use rapidlocate_core::matching::MatchSettings;
use rapidlocate_core::media;
use rapidlocate_core::model::{Photo, SourceId};
use rapidlocate_core::preview::PreviewCache;
use rapidlocate_core::scan::{self, ScanOptions};
use rapidlocate_core::tagging::{self, Outcome, TagContext, TagOptions};
use rapidlocate_core::track::Track;
use rapidlocate_core::track_io::gpx;
use rapidlocate_testkit::{self as kit, SAMPLE, Sample};
use rayon::prelude::*;

/// Prints a measurement and adds it to the file in `RAPIDLOCATE_BUDGETS_OUT`, if set.
/// `id` stays the same across versions, so reports can be compared.
fn record(id: &str, what: &str, value: f64, unit: &str, budget: Option<f64>) {
    match budget {
        Some(budget) => println!("{what}: {value:.2} {unit} (budget {budget} {unit})"),
        None => println!("{what}: {value:.2} {unit}"),
    }
    if let Some(path) = std::env::var_os("RAPIDLOCATE_BUDGETS_OUT") {
        let line = serde_json::json!({
            "id": id, "what": what, "value": value, "unit": unit, "budget": budget,
        });
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }
}

/// Fails if a budget was missed – but not in debug builds, whose timings mean nothing, nor
/// when only measuring.
fn check(met: bool, message: impl FnOnce() -> String) {
    if cfg!(debug_assertions) || std::env::var_os("RAPIDLOCATE_BUDGETS_MEASURE_ONLY").is_some() {
        return;
    }
    assert!(met, "{}", message());
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Records `elapsed` against `budget` and checks it.
fn within(id: &str, what: &str, elapsed: Duration, budget: Duration) {
    record(id, what, ms(elapsed), "ms", Some(ms(budget)));
    check(elapsed <= budget, || {
        format!("{what} took {elapsed:.2?}, budget {budget:.0?}")
    });
}

/// Records a timing that has no budget of its own.
fn note(id: &str, what: &str, elapsed: Duration) {
    record(id, what, ms(elapsed), "ms", None);
}

/// `count` JPEGs without position, one per second along [`kit::walk_gpx`].
fn walk_jpegs(dir: &Path, count: u32) {
    (0..count).into_par_iter().for_each(|i| {
        let taken = kit::walk_taken(i);
        let sample = Sample {
            taken: &taken,
            gps: false,
            ..SAMPLE
        };
        fs::write(dir.join(format!("P{i:05}.jpg")), kit::jpeg(Some(&sample))).unwrap();
    });
}

fn walk_track(minutes: u32) -> Track {
    Track::new(gpx::parse_gpx(kit::walk_gpx(minutes).as_bytes(), SourceId(0)).unwrap())
}

#[test]
#[ignore = "timing: run in release with --ignored"]
fn reading_1000_raws_with_previews_takes_under_3_s() {
    let dir = tempfile::tempdir().unwrap();
    (0..1000u32).into_par_iter().for_each(|i| {
        let taken = kit::walk_taken(i);
        let sample = Sample {
            taken: &taken,
            gps: false,
            ..SAMPLE
        };
        let raw = kit::dng(&sample, true);
        fs::write(dir.path().join(format!("DSC{i:05}.dng")), raw).unwrap();
    });
    let cache = PreviewCache::new(dir.path().join(".previews"));

    let start = Instant::now();
    let scanned = scan::scan_folder(dir.path(), ScanOptions::default()).unwrap();
    let scan_time = start.elapsed();
    assert_eq!(scanned.photos.len(), 1000);
    // Worst case: every preview at once (the app asks only for the visible ones).
    scanned.photos.par_iter().for_each(|photo| {
        let path = photo.source.path().unwrap();
        assert!(cache.get(path, 256).unwrap().is_some());
    });
    note("raws-1000-metadata", "1,000 RAWs: metadata only", scan_time);
    within(
        "raws-1000-open",
        "1,000 RAWs: metadata and previews",
        start.elapsed(),
        Duration::from_secs(3),
    );
}

#[test]
#[ignore = "timing: run in release with --ignored"]
fn placing_5000_photos_fits_in_a_fraction_of_a_frame() {
    let dir = tempfile::tempdir().unwrap();
    walk_jpegs(dir.path(), 5000);
    let photos = scan::scan_folder(dir.path(), ScanOptions::default())
        .unwrap()
        .photos;
    assert_eq!(photos.len(), 5000);
    let track = walk_track(5000 / 60 + 20);
    let settings = MatchSettings::default();
    let overrides = BTreeMap::new();

    // What the slider asks for once per frame (without the IPC around it).
    let place = |shift_s: i32| {
        let corrections = [rapidlocate_core::clock::ClockCorrection {
            shift_s,
            ..Default::default()
        }];
        let ctx = TagContext {
            track: &track,
            corrections: &corrections,
            settings: &settings,
            overrides: &overrides,
            enrich: rapidlocate_core::tagging::Enrich::default(),
            zones: &[],
        };
        photos
            .iter()
            .filter(|p| tagging::current_assignment(p, &ctx).is_ok())
            .count()
    };
    assert_eq!(place(0), 5000);
    let mut times: Vec<Duration> = (0..100)
        .map(|i| {
            let start = Instant::now();
            std::hint::black_box(place(i * 7));
            start.elapsed()
        })
        .collect();
    times.sort();
    // The frame is 16 ms; IPC and drawing need the larger part of it.
    note(
        "positions-5000-median",
        "5,000 positions (median)",
        times[50],
    );
    within(
        "positions-5000-p95",
        "5,000 positions (p95)",
        times[95],
        Duration::from_millis(4),
    );
}

#[test]
#[ignore = "timing: run in release with --ignored"]
fn writing_1000_sidecars_takes_under_2_s() {
    let dir = tempfile::tempdir().unwrap();
    walk_jpegs(dir.path(), 1000);
    let photos: Vec<Photo> = scan::scan_folder(dir.path(), ScanOptions::default())
        .unwrap()
        .photos;
    let track = walk_track(60);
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

    let start = Instant::now();
    let results = tagging::tag_photos(&photos, &ctx, &TagOptions::default());
    let elapsed = start.elapsed();
    let tagged = results
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Tagged { .. }))
        .count();
    assert_eq!(tagged, 1000);
    within(
        "sidecars-1000-write",
        "1,000 XMP sidecars",
        elapsed,
        Duration::from_secs(2),
    );
}

#[test]
#[ignore = "timing: run in release with --ignored"]
fn a_location_history_over_256_mib_reads_and_cleans_in_under_15_s() {
    use std::io::Write;
    // Takeout Records.json: years at a point a minute, the 256 MiB limit of other formats
    // does not apply.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Records.json");
    let mut file = std::io::BufWriter::new(fs::File::create(&path).unwrap());
    file.write_all(b"{\"locations\":[").unwrap();
    let records = 3_500_000u32;
    for i in 0..records {
        let lat = 387_139_000 + i64::from(i % 5000) * 10;
        write!(
            file,
            "{}{{\"latitudeE7\":{lat},\"longitudeE7\":-91394000,\"accuracy\":{},\"timestamp\":\"{}\"}}",
            if i == 0 { "" } else { "," },
            if i % 50 == 0 { 900 } else { 12 },
            rapidlocate_core::time::from_secs(1_700_000_000 + i64::from(i) * 60)
                .unwrap()
                .strftime("%Y-%m-%dT%H:%M:%S%.3fZ"),
        )
        .unwrap();
    }
    file.write_all(b"]}").unwrap();
    file.into_inner().unwrap().sync_all().unwrap();
    let size = fs::metadata(&path).unwrap().len();
    assert!(size > 256 * 1024 * 1024, "{size} bytes");

    let start = Instant::now();
    let raw = rapidlocate_core::track_io::read_points(&path, SourceId(0)).unwrap();
    let built = rapidlocate_core::processing::build(
        &raw,
        &rapidlocate_core::processing::TrackProcessing::default(),
        &[],
    );
    let (track, stats) = (built.track, built.stats);
    within(
        "google-history-read",
        &format!("Google location history of {} MiB", size >> 20),
        start.elapsed(),
        Duration::from_secs(15),
    );
    assert_eq!(raw.len(), records as usize);
    assert_eq!(stats.inaccurate, records / 50);
    assert_eq!(track.len(), (records - records / 50) as usize);
}

/// A JPEG of `width × height` with noise, so it compresses like a photo, not a gradient.
fn photo_like_jpeg(path: &Path, width: u32, height: u32) {
    let mut seed = 1u32;
    image::RgbImage::from_fn(width, height, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 24) as u8 / 4;
        image::Rgb([
            ((x / 7) % 200) as u8 + noise,
            ((y / 5) % 200) as u8 + noise,
            100 + noise,
        ])
    })
    .save(path)
    .unwrap();
}

/// Resident memory of this process now (Linux), in MiB.
fn resident_mib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()
        .map(|kb| kb / 1024)
}

/// Real cameras embed previews from about 1616 × 1080 (Sony, Canon CR3) to the full sensor
/// size (Canon CR2, Nikon); their decoding is what a preview costs. The map asks for up to
/// 300 previews at once: they must come one per core, the first quickly, without holding
/// 300 decoded images in memory.
#[test]
#[ignore = "timing: run in release with --ignored"]
fn the_map_asking_for_300_full_size_previews_at_once() {
    let dir = tempfile::tempdir().unwrap();
    for (width, height) in [(1616, 1080), (6000, 4000)] {
        let path = dir.path().join(format!("single-{width}.jpg"));
        photo_like_jpeg(&path, width, height);
        let start = Instant::now();
        media::preview_jpeg(&path, 256).unwrap().unwrap();
        note(
            &format!("preview-one-{width}"),
            &format!("one preview from {width} × {height}"),
            start.elapsed(),
        );
    }

    let first = dir.path().join("IMG_00000.jpg");
    photo_like_jpeg(&first, 6000, 4000);
    let paths: Vec<_> = (0..300u32)
        .map(|i| {
            let path = dir.path().join(format!("IMG_{i:05}.jpg"));
            if i > 0 {
                fs::hard_link(&first, &path).unwrap();
            }
            path
        })
        .collect();
    let cache = PreviewCache::new(dir.path().join(".previews"));
    let before = resident_mib();
    let start = Instant::now();
    let finished = std::sync::Mutex::new(Vec::new());
    let (done, most) = (
        std::sync::atomic::AtomicBool::new(false),
        std::sync::atomic::AtomicU64::new(0),
    );
    std::thread::scope(|scope| {
        // Samples the memory while the previews are made.
        scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(now) = resident_mib() {
                    most.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        // As the preview protocol does: every request on its own blocking thread.
        std::thread::scope(|requests| {
            for path in &paths {
                let (cache, finished) = (&cache, &finished);
                requests.spawn(move || {
                    assert!(cache.get(path, 256).unwrap().is_some());
                    finished.lock().unwrap().push(start.elapsed());
                });
            }
        });
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let mut finished = finished.into_inner().unwrap();
    finished.sort();
    within(
        "previews-300-first",
        "first of 300 full-size previews",
        finished[0],
        Duration::from_secs(1),
    );
    note(
        "previews-300-all",
        "all 300 full-size previews",
        finished[finished.len() - 1],
    );
    if let Some(before) = before {
        let grown = most.into_inner().saturating_sub(before);
        let what = "memory growth while making 300 previews";
        record(
            "previews-300-memory",
            what,
            grown as f64,
            "MiB",
            Some(1024.0),
        );
        check(grown < 1024, || format!("memory grew by {grown} MiB"));
    }
}

#[cfg(feature = "services")]
#[test]
#[ignore = "timing: run in release with --ignored"]
fn a_day_of_dawarich_points_loads_in_under_2_s() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use rapidlocate_core::services::{Connection, ServiceConfig, ServiceKind, dawarich};

    const DAY_START: i64 = 1_794_614_400;
    const PER_PAGE: i64 = 10_000;
    const POINTS: i64 = 86_400;
    let pages: Vec<Vec<u8>> = (0..(POINTS + PER_PAGE - 1) / PER_PAGE)
        .map(|page| {
            let points: Vec<String> = (page * PER_PAGE..((page + 1) * PER_PAGE).min(POINTS))
                .map(|i| {
                    let (lat, lon) = (38.7 + i as f64 * 1e-6, -9.14 + i as f64 * 1e-6);
                    format!(
                        r#"{{"id":{i},"battery_status":"unplugged","battery":80,"tracker_id":"phone","topic":"owntracks/me/phone","altitude":12,"latitude":"{lat:.7}","longitude":"{lon:.7}","velocity":"1.2","trigger":"","bssid":null,"ssid":null,"connection":"w","vertical_accuracy":3,"accuracy":5,"timestamp":{},"mode":0,"inrids":[],"in_regions":[],"city":"Lisbon","country":"Portugal","geodata":{{}},"visit_id":null,"reverse_geocoded_at":null,"course":null,"course_accuracy":null,"external_track_id":null,"user_id":1,"country_name":"Portugal"}}"#,
                        DAY_START + i
                    )
                })
                .collect();
            format!("[{}]", points.join(",")).into_bytes()
        })
        .collect();
    let total = pages.len();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&chunk[..n]),
                }
            }
            let line = String::from_utf8_lossy(&request);
            let page: usize = line
                .split(['?', '&', ' '])
                .find_map(|p| p.strip_prefix("page="))
                .and_then(|p| p.parse().ok())
                .unwrap_or(1);
            let body = pages
                .get(page - 1)
                .cloned()
                .unwrap_or_else(|| b"[]".to_vec());
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Total-Pages: {total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    let connection = Connection::new(&ServiceConfig {
        id: "budget".into(),
        kind: ServiceKind::Dawarich,
        url,
        pinned_certificate: None,
        devices: Vec::new(),
    })
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let start = Instant::now();
    let points = runtime
        .block_on(dawarich::fetch_points(
            &connection,
            "key",
            rapidlocate_core::time::from_secs(DAY_START).unwrap(),
            rapidlocate_core::time::from_secs(DAY_START + POINTS).unwrap(),
            SourceId(0),
        ))
        .unwrap();
    assert_eq!(points.len(), POINTS as usize);
    within(
        "dawarich-day-load",
        "a day of Dawarich points (86,400)",
        start.elapsed(),
        Duration::from_secs(2),
    );
}
