//! The service layer against local servers: plain HTTP on localhost for Dawarich's API, and
//! TLS with a self-signed certificate for trust and pinning.

#![cfg(feature = "services")]
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use rapidlocate_core::model::SourceId;
use rapidlocate_core::services::{
    Connection, Fingerprint, ServiceConfig, ServiceKind, dawarich, immich,
};
use rapidlocate_core::{CoreError, ErrorCode};

const KEY: &str = "secret-key-123";

/// What a Dawarich server answers; records the request lines it saw.
fn answer(request: &str, log: &Mutex<Vec<String>>) -> Vec<u8> {
    let line = request.lines().next().unwrap_or("").to_string();
    log.lock().unwrap().push(request.to_string());
    let authorised = request.contains(&format!("authorization: Bearer {KEY}"))
        || request.contains(&format!("Authorization: Bearer {KEY}"));
    if line.starts_with("GET /moved/") {
        // Somewhere else; a client following it would send the key there.
        return b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/api/v1/points\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    }
    if line.starts_with("GET /same-host/api/v1/health ") {
        return b"HTTP/1.1 301 Moved Permanently\r\nLocation: /api/v1/health\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    }
    if line.starts_with("GET /same-host/api/v1/points") {
        return b"HTTP/1.1 301 Moved Permanently\r\nLocation: /api/v1/points?per_page=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    }
    if line.starts_with("GET /gzip/api/v1/points") && authorised {
        let json = br#"[{"latitude":"38.7139","longitude":"-9.1394","timestamp":1794648240}]"#;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(json).unwrap();
        let gz = enc.finish().unwrap();
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nX-Total-Pages: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            gz.len()
        )
        .into_bytes();
        resp.extend_from_slice(&gz);
        return resp;
    }
    let (status, pages, body) = if line.starts_with("GET /api/v1/health ") {
        ("200 OK", 1, r#"{"status":"ok"}"#.to_string())
    } else if !authorised {
        (
            "401 Unauthorized",
            1,
            r#"{"error":"api key is invalid"}"#.to_string(),
        )
    } else if line.contains("page=2") {
        (
            "200 OK",
            2,
            r#"[{"latitude":"38.7141","longitude":"-9.1390","timestamp":1794648250}]"#.to_string(),
        )
    } else {
        ("200 OK", 2, r#"[{"latitude":"38.7139","longitude":"-9.1394","timestamp":1794648240,"altitude":11}]"#.to_string())
    };
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nX-Total-Pages: {pages}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn read_request(stream: &mut impl Read) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn plain_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            if let Some(request) = read_request(&mut stream) {
                let _ = stream.write_all(&answer(&request, &seen));
            }
        }
    });
    (url, log)
}

/// An HTTPS server with a fresh self-signed certificate for "localhost".
fn tls_server() -> (String, Fingerprint) {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let der = certified.cert.der().clone();
    let fingerprint = Fingerprint::of(&der);
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der], key)
        .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let log = Mutex::new(Vec::new());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let connection = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, stream);
            // A client that rejects the certificate ends the handshake: no request.
            if let Some(request) = read_request(&mut tls) {
                let _ = tls.write_all(&answer(&request, &log));
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        }
    });
    (url, fingerprint)
}

fn connection(url: &str, pinned: Option<String>) -> Connection {
    connect(ServiceKind::Dawarich, url, pinned)
}

fn connect(kind: ServiceKind, url: &str, pinned: Option<String>) -> Connection {
    Connection::new(&ServiceConfig {
        id: "test".into(),
        kind,
        url: url.into(),
        pinned_certificate: pinned,
        devices: Vec::new(),
    })
    .unwrap()
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn loads_all_pages_with_the_key_in_the_header_only() {
    let (url, log) = plain_server();
    let dawarich_ = connection(&url, None);
    let start = rapidlocate_core::time::from_secs(1_794_640_000).unwrap();
    let end = rapidlocate_core::time::from_secs(1_794_660_000).unwrap();
    let points = run(dawarich::fetch_points(
        &dawarich_,
        KEY,
        start,
        end,
        SourceId(3),
    ))
    .unwrap();
    assert_eq!(points.len(), 2, "both pages");
    assert_eq!(points[0].pos.ele, Some(11.0));
    assert!(points.iter().all(|p| p.source == SourceId(3)));

    let requests = log.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = requests[0].lines().next().unwrap();
    assert!(
        first.contains("start_at=1794640000") && first.contains("end_at=1794660000"),
        "{first}"
    );
    assert!(first.contains("order=asc") && first.contains("per_page=10000"));
    assert!(
        requests
            .iter()
            .all(|r| !r.contains("api_key") && !r.lines().next().unwrap().contains(KEY))
    );
    assert!(
        requests
            .iter()
            .all(|r| r.to_lowercase().contains("user-agent: rapidlocate/"))
    );
}

#[test]
fn a_wrong_key_is_reported_as_such() {
    let (url, _) = plain_server();
    let err = run(dawarich::check(&connection(&url, None), "wrong")).unwrap_err();
    assert_eq!(err.code(), ErrorCode::ServiceRejected);
    run(dawarich::check(&connection(&url, None), KEY)).unwrap();
}

#[test]
fn an_unknown_certificate_needs_confirming_and_then_only_that_one_passes() {
    let (url, fingerprint) = tls_server();
    let err = run(dawarich::check(&connection(&url, None), KEY)).unwrap_err();
    match err {
        CoreError::UntrustedCertificate {
            fingerprint: shown, ..
        } => assert_eq!(shown, fingerprint.to_string()),
        other => panic!("expected an untrusted certificate, got {other:?}"),
    }

    // The user confirmed it: now it connects.
    run(dawarich::check(
        &connection(&url, Some(fingerprint.to_string())),
        KEY,
    ))
    .unwrap();

    // Another fingerprint pinned (a different server answering): refused again.
    let other = Fingerprint::of(b"some other certificate").to_string();
    let err = run(dawarich::check(&connection(&url, Some(other)), KEY)).unwrap_err();
    assert_eq!(err.code(), ErrorCode::UntrustedCertificate);
}

#[test]
fn redirects_are_not_followed() {
    let (url, log) = plain_server();
    let moved = format!("{url}moved/");
    let start = rapidlocate_core::time::from_secs(1_794_640_000).unwrap();
    let err = run(dawarich::fetch_points(
        &connection(&moved, None),
        KEY,
        start,
        start + SignedDuration::from_hours(1),
        SourceId(0),
    ))
    .unwrap_err();
    assert_eq!(err.code(), ErrorCode::ServiceUnavailable);
    assert_eq!(
        log.lock().unwrap().len(),
        1,
        "only the first request was sent"
    );
}

#[test]
fn same_host_redirects_are_followed() {
    let (url, _) = plain_server();
    let base = format!("{url}same-host/");
    run(dawarich::check(&connection(&base, None), KEY)).unwrap();
}

#[test]
fn gzip_responses_are_decoded() {
    let (url, _) = plain_server();
    let base = format!("{url}gzip/");
    let start = rapidlocate_core::time::from_secs(1_794_640_000).unwrap();
    let end = rapidlocate_core::time::from_secs(1_794_660_000).unwrap();
    let points = run(dawarich::fetch_points(
        &connection(&base, None),
        KEY,
        start,
        end,
        SourceId(1),
    ))
    .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].pos.lat, 38.7139);
}

#[test]
fn nothing_listening_is_unavailable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    drop(listener);
    let err = run(dawarich::check(&connection(&url, None), KEY)).unwrap_err();
    assert_eq!(err.code(), ErrorCode::ServiceUnavailable);
}

// ---- Immich ----

/// Reads a request with its body (by `Content-Length`).
fn read_with_body(stream: &mut impl Read) -> Option<String> {
    let mut text = read_request(stream)?;
    let length: usize = text
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().to_string())
        })
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let have = text.len() - text.find("\r\n\r\n").map_or(text.len(), |i| i + 4);
    let mut rest = vec![0u8; length.saturating_sub(have)];
    stream.read_exact(&mut rest).ok()?;
    text.push_str(&String::from_utf8_lossy(&rest));
    Some(text)
}

const IMMICH_PHOTO: &str = r#"{"id":"x","exifInfo":{"latitude":38.7139,"longitude":-9.1394,"make":"Apple","model":"iPhone 16 Pro","dateTimeOriginal":"2026-11-14T09:24:05.000Z","timeZone":"Europe/Lisbon"}}"#;
const OTHER_PHONE: &str = r#"{"id":"y","exifInfo":{"latitude":38.7141,"longitude":-9.1390,"make":"Google","model":"Pixel 9","dateTimeOriginal":"2026-11-14T09:30:00.000Z","timeZone":"UTC"}}"#;
const NO_ZONE: &str = r#"{"id":"z","exifInfo":{"latitude":38.7,"longitude":-9.1,"dateTimeOriginal":"2026-11-14T09:40:00.000Z","timeZone":null}}"#;

/// An Immich of the given version: two pages of photos, by page numbers before 3.2 and by
/// cursor from then on. Records every request.
fn immich_server(version: (u32, u32, u32)) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let Some(request) = read_with_body(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(request.clone());
            let authorised = request
                .to_ascii_lowercase()
                .contains(&format!("x-api-key: {KEY}"));
            let cursors = version >= (3, 2, 0);
            let (status, body) = if request.starts_with("GET /api/server/version ") {
                (
                    "200 OK",
                    format!(
                        r#"{{"major":{},"minor":{},"patch":{}}}"#,
                        version.0, version.1, version.2
                    ),
                )
            } else if !request.starts_with("POST /api/search/metadata ") {
                ("404 Not Found", "{}".to_string())
            } else if !authorised {
                (
                    "401 Unauthorized",
                    r#"{"message":"Invalid API key"}"#.to_string(),
                )
            } else if request.contains(r#""size":1,"#) || request.ends_with(r#""size":1}"#) {
                (
                    "200 OK",
                    format!(r#"{{"assets":{{"items":[{IMMICH_PHOTO}],"nextPage":null}}}}"#),
                )
            } else if (cursors && request.contains(r#""cursor":"c2""#))
                || (!cursors && request.contains(r#""page":2"#))
            {
                (
                    "200 OK",
                    format!(
                        r#"{{"assets":{{"items":[{NO_ZONE}],"nextPage":null,"nextCursor":null}}}}"#
                    ),
                )
            } else if cursors {
                (
                    "200 OK",
                    format!(
                        r#"{{"assets":{{"items":[{IMMICH_PHOTO},{OTHER_PHONE}],"nextCursor":"c2"}}}}"#
                    ),
                )
            } else {
                (
                    "200 OK",
                    format!(
                        r#"{{"assets":{{"items":[{IMMICH_PHOTO},{OTHER_PHONE}],"nextPage":"2"}}}}"#
                    ),
                )
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (url, log)
}

#[test]
fn immich_photos_are_read_page_by_page_in_both_search_styles() {
    let start = rapidlocate_core::time::from_secs(1_794_640_000).unwrap();
    let end = rapidlocate_core::time::from_secs(1_794_660_000).unwrap();
    for version in [(2, 4, 1), (3, 2, 0)] {
        let (url, log) = immich_server(version);
        let immich = connect(ServiceKind::Immich, &url, None);
        run(immich::check(&immich, KEY)).unwrap();
        let photos = run(immich::fetch_photos(&immich, KEY, start, end)).unwrap();
        // The photo without a time zone is left out.
        assert_eq!(photos.len(), 2, "Immich {version:?}");
        assert_eq!(
            immich::devices(&photos)
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["Apple iPhone 16 Pro", "Google Pixel 9"]
        );
        let log = log.lock().unwrap();
        let searches: Vec<&String> = log
            .iter()
            .filter(|r| r.contains("search/metadata"))
            .collect();
        assert_eq!(searches.len(), 3, "a check and two pages");
        let first = searches[1];
        if version >= (3, 2, 0) {
            assert!(
                first.contains(r#""takenAt":{"gte":"2026-11-14T"#) && !first.contains("takenAfter")
            );
        } else {
            assert!(
                first.contains(r#""takenAfter":"2026-11-14T"#) && first.contains(r#""page":1"#)
            );
        }
        assert!(log.iter().all(|r| !r.contains(&format!("{KEY}&"))
            && !r.split_whitespace().nth(1).unwrap_or("").contains(KEY)));
    }
}

#[test]
fn immich_refuses_old_servers_and_wrong_keys() {
    let (url, _) = immich_server((1, 132, 3));
    let err = run(immich::check(
        &connect(ServiceKind::Immich, &url, None),
        KEY,
    ))
    .unwrap_err();
    assert_eq!(err.code(), ErrorCode::ServiceTooOld);
    assert_eq!(err.params()["version"], "1.132.3");

    let (url, _) = immich_server((2, 5, 0));
    let err = run(immich::check(
        &connect(ServiceKind::Immich, &url, None),
        "wrong",
    ))
    .unwrap_err();
    assert_eq!(err.code(), ErrorCode::ServiceRejected);
}

const ASSET: &str = "4a5b6c7d-1234-4abc-8def-0123456789ab";

/// An Immich 3.2 with one album of two camera photos and one phone photo, which keeps the
/// position written to the first camera photo.
fn immich_library() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        let mut position: Option<(f64, f64)> = None;
        for mut stream in listener.incoming().flatten() {
            let Some(request) = read_with_body(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(request.clone());
            let line = request.lines().next().unwrap_or("").to_string();
            let camera = |id: &str, name: &str, local: &str, gps: Option<(f64, f64)>| {
                let gps = gps.map_or(String::new(), |(lat, lon)| {
                    format!(r#""latitude":{lat},"longitude":{lon},"#)
                });
                format!(
                    r#"{{"id":"{id}","originalFileName":"{name}","localDateTime":"{local}","exifInfo":{{{gps}"make":"FUJIFILM","model":"X-T5","dateTimeOriginal":"{local}","timeZone":null}}}}"#
                )
            };
            let body = if line.starts_with("GET /api/server/version ") {
                r#"{"major":3,"minor":2,"patch":0}"#.to_string()
            } else if line.starts_with("GET /api/albums ") {
                r#"[{"id":"al-1","albumName":"Lisbon","assetCount":3,"shared":false},{"id":"al-2","albumName":"archive","assetCount":0}]"#.to_string()
            } else if line.starts_with("POST /api/search/metadata ") {
                assert!(
                    request.contains(r#""albumIds":{"any":["al-1"]}"#),
                    "{request}"
                );
                format!(
                    r#"{{"assets":{{"items":[{},{},{IMMICH_PHOTO_WITH_ID}],"nextCursor":null}}}}"#,
                    camera(ASSET, "DSCF0002.RAF", "2026-11-14T10:30:00.000Z", None),
                    camera(
                        "5a5b6c7d-1234-4abc-8def-0123456789ab",
                        "DSCF0001.RAF",
                        "2026-11-14T10:20:00.000Z",
                        Some((38.71, -9.13))
                    ),
                )
            } else if line.starts_with(&format!("PUT /api/assets/{ASSET} ")) {
                let json: serde_json::Value =
                    serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
                position = Some((
                    json["latitude"].as_f64().unwrap(),
                    json["longitude"].as_f64().unwrap(),
                ));
                "{}".to_string()
            } else if line.starts_with(&format!("GET /api/assets/{ASSET} ")) {
                camera(ASSET, "DSCF0002.RAF", "2026-11-14T10:30:00.000Z", position)
            } else {
                "{}".to_string()
            };
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (url, log)
}

const IMMICH_PHOTO_WITH_ID: &str = r#"{"id":"6a5b6c7d-1234-4abc-8def-0123456789ab","originalFileName":"PXL_1.jpg","localDateTime":"2026-11-14T10:24:05.000Z","exifInfo":{"latitude":38.7139,"longitude":-9.1394,"make":"Google","model":"Pixel 9","dateTimeOriginal":"2026-11-14T09:24:05.000Z","timeZone":"Europe/Lisbon"}}"#;

#[test]
fn immich_albums_open_as_photos_and_positions_are_written_back() {
    let (url, _) = immich_library();
    let immich = connect(ServiceKind::Immich, &url, None);
    let albums = run(immich::albums(&immich, KEY)).unwrap();
    assert_eq!(
        albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["archive", "Lisbon"]
    );

    let mut collection = immich::Collection {
        service: "svc".into(),
        selection: immich::Selection::Album {
            id: "al-1".into(),
            name: "Lisbon".into(),
        },
        without_position: false,
        skip_track_devices: true,
    };
    let phone = ["Google Pixel 9".to_string()];
    let photos = run(immich::collection_photos(&immich, KEY, &collection, &phone)).unwrap();
    // The phone's photo is a track device: left out; the rest sorted by time.
    assert_eq!(
        photos.iter().map(|p| p.source.name()).collect::<Vec<_>>(),
        ["DSCF0001.RAF", "DSCF0002.RAF"]
    );
    collection.without_position = true;
    let photos = run(immich::collection_photos(&immich, KEY, &collection, &phone)).unwrap();
    assert_eq!(photos.len(), 1);
    assert_eq!(photos[0].id.0, ASSET);

    assert_eq!(run(immich::position(&immich, KEY, ASSET)).unwrap(), None);
    let pos = rapidlocate_core::model::GeoPoint::new(38.714, -9.1392, None).unwrap();
    run(immich::set_position(&immich, KEY, ASSET, &pos)).unwrap();
    assert_eq!(
        run(immich::position(&immich, KEY, ASSET)).unwrap(),
        Some(pos)
    );
    assert!(run(immich::set_position(&immich, KEY, "../server", &pos)).is_err());
}
