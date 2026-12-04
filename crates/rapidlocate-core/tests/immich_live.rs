//! The Immich client against a real Immich. Ignored by default: it needs a running,
//! empty Immich, which the nightly workflow starts in containers for each supported version:
//!
//! ```sh
//! IMMICH_VERSION=v3.4.0 docker compose -f e2e/immich/compose.yml up -d
//! RAPIDLOCATE_IMMICH_URL=http://localhost:2283 \
//!   cargo test -p rapidlocate-core --features services --test immich_live -- --ignored --nocapture
//! ```
//!
//! The setup (admin, keys, uploads, album) uses Immich's API directly; the checks use only
//! RapidLocate's client, with keys that have just the permissions it documents.

#![cfg(feature = "services")]
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use jiff::Timestamp;
use rapidlocate_core::ErrorCode;
use rapidlocate_core::model::GeoPoint;
use rapidlocate_core::services::immich::{self, Collection, Selection};
use rapidlocate_core::services::{Connection, ServiceConfig, ServiceKind};
use rapidlocate_testkit::{self as kit, SAMPLE, Sample};
use serde_json::{Value, json};

const EMAIL: &str = "e2e@rapidlocate.test";
const PASSWORD: &str = "rapidlocate-e2e-only";

/// Immich's API as an admin, for the setup.
struct Admin {
    http: reqwest::Client,
    base: String,
    token: String,
    major: u64,
}

impl Admin {
    async fn sign_in(base: &str) -> Admin {
        let http = reqwest::Client::new();
        let started = Instant::now();
        while http
            .get(format!("{base}/api/server/ping"))
            .send()
            .await
            .map_or(true, |r| !r.status().is_success())
        {
            assert!(
                started.elapsed() < Duration::from_secs(300),
                "Immich did not come up"
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        // Fails harmlessly if the admin exists (a second run against the same server).
        let _ = http
            .post(format!("{base}/api/auth/admin-sign-up"))
            .header("content-type", "application/json")
            .body(
                json!({ "email": EMAIL, "name": "RapidLocate", "password": PASSWORD }).to_string(),
            )
            .send()
            .await;
        let login: Value = json_of(
            http.post(format!("{base}/api/auth/login"))
                .header("content-type", "application/json")
                .body(json!({ "email": EMAIL, "password": PASSWORD }).to_string()),
        )
        .await;
        let version: Value = json_of(http.get(format!("{base}/api/server/version"))).await;
        Admin {
            base: base.to_string(),
            token: login["accessToken"].as_str().unwrap().to_string(),
            major: version["major"].as_u64().unwrap(),
            http,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}/api{path}", self.base))
            .bearer_auth(&self.token)
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        json_of(
            self.request(reqwest::Method::POST, path)
                .header("content-type", "application/json")
                .body(body.to_string()),
        )
        .await
    }

    /// A key with exactly these permissions.
    async fn key(&self, permissions: &[&str]) -> String {
        let created = self
            .post(
                "/api-keys",
                json!({ "name": "rapidlocate-e2e", "permissions": permissions }),
            )
            .await;
        created["secret"].as_str().unwrap().to_string()
    }

    /// Uploads a JPEG; returns its asset id once Immich has read its metadata.
    async fn upload(&self, name: &str, jpeg: Vec<u8>) -> String {
        let boundary = "rapidlocate-e2e-boundary";
        let mut body = Vec::new();
        let mut field = |key: &str, value: &str| {
            body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n").bytes());
        };
        let now = Timestamp::now().to_string();
        field("fileCreatedAt", &now);
        field("fileModifiedAt", &now);
        field("filename", name);
        if self.major < 3 {
            // Required before Immich 3, removed since.
            field("deviceAssetId", name);
            field("deviceId", "rapidlocate-e2e");
        }
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"assetData\"; filename=\"{name}\"\r\nContent-Type: image/jpeg\r\n\r\n"
            )
            .bytes(),
        );
        body.extend(jpeg);
        body.extend(format!("\r\n--{boundary}--\r\n").bytes());
        let uploaded = json_of(
            self.request(reqwest::Method::POST, "/assets")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body),
        )
        .await;
        let id = uploaded["id"].as_str().unwrap().to_string();
        // Metadata is extracted in the background.
        let started = Instant::now();
        loop {
            let asset = json_of(self.request(reqwest::Method::GET, &format!("/assets/{id}"))).await;
            if !asset["exifInfo"]["dateTimeOriginal"].is_null() {
                return id;
            }
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "no metadata for {name}"
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

async fn json_of(request: reqwest::RequestBuilder) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {text}");
    serde_json::from_str(&text).unwrap()
}

fn photo(
    make: &'static str,
    model: &'static str,
    taken: &'static str,
    offset: &'static str,
    position: Option<(f64, f64)>,
) -> Vec<u8> {
    kit::jpeg(Some(&Sample {
        make,
        model,
        taken,
        offset,
        gps: position.is_some(),
        position,
        ..SAMPLE
    }))
}

fn connection(base: &str) -> Connection {
    Connection::new(&ServiceConfig {
        id: "live".into(),
        kind: ServiceKind::Immich,
        url: base.into(),
        pinned_certificate: None,
        devices: Vec::new(),
    })
    .unwrap()
}

#[test]
#[ignore = "needs a running Immich: RAPIDLOCATE_IMMICH_URL=http://localhost:2283"]
fn reads_and_writes_a_real_immich() {
    let base = std::env::var("RAPIDLOCATE_IMMICH_URL")
        .expect("RAPIDLOCATE_IMMICH_URL, e.g. http://localhost:2283");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(live(base.trim_end_matches('/')));
}

async fn live(base: &str) {
    let admin = Admin::sign_in(base).await;
    println!("Immich {}", admin.major);
    let first = admin
        .upload(
            "DSCF7001.JPG",
            photo("FUJIFILM", "X-T5", "2026:11:14 10:20:00", "", None),
        )
        .await;
    let second = admin
        .upload(
            "DSCF7002.JPG",
            photo("FUJIFILM", "X-T5", "2026:11:14 10:30:00", "", None),
        )
        .await;
    admin
        .upload(
            "PXL_0001.jpg",
            photo(
                "Google",
                "Pixel 9",
                "2026:11:14 10:25:00",
                "+01:00",
                Some((38.7139, -9.1394)),
            ),
        )
        .await;
    let album = admin
        .post(
            "/albums",
            json!({ "albumName": "RapidLocate e2e", "assetIds": [first, second] }),
        )
        .await;
    let album_id = album["id"].as_str().unwrap().to_string();

    let immich = connection(base);
    // A key for tracks needs only asset.read.
    let track_key = admin.key(&["asset.read"]).await;
    immich::check(&immich, &track_key).await.unwrap();
    let day = |h: i64| Timestamp::from_second(1_794_614_400 + h * 3600).unwrap(); // 2026-11-14
    let phone = immich::fetch_photos(&immich, &track_key, day(0), day(24))
        .await
        .unwrap();
    assert_eq!(
        phone.len(),
        1,
        "only the phone photo has a position: {phone:?}"
    );
    assert_eq!(phone[0].device, "Google Pixel 9");
    assert!((phone[0].pos.lat - 38.7139).abs() < 1e-4);
    assert_eq!(phone[0].time, day(9) + jiff::SignedDuration::from_mins(25));
    assert_eq!(
        immich::albums(&immich, &track_key)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::ServiceRejected,
        "albums need album.read"
    );

    // Opening and placing need album.read, asset.view and asset.update besides.
    let key = admin
        .key(&["asset.read", "asset.view", "asset.update", "album.read"])
        .await;
    let albums = immich::albums(&immich, &key).await.unwrap();
    assert!(
        albums.iter().any(|a| a.id == album_id && a.photos == 2),
        "{albums:?}"
    );
    let collection = Collection {
        service: "live".into(),
        selection: Selection::Album {
            id: album_id,
            name: "RapidLocate e2e".into(),
        },
        without_position: true,
        skip_track_devices: true,
    };
    let photos = immich::collection_photos(&immich, &key, &collection, &["Google Pixel 9".into()])
        .await
        .unwrap();
    assert_eq!(
        photos.iter().map(|p| p.source.name()).collect::<Vec<_>>(),
        ["DSCF7001.JPG", "DSCF7002.JPG"]
    );
    assert_eq!(
        photos[0].metadata.captured_local.unwrap().to_string(),
        "2026-11-14T10:20:00",
        "the camera time as the camera showed it"
    );

    // The preview is made in the background too.
    let started = Instant::now();
    let (bytes, kind) = loop {
        match immich::thumbnail(&immich, &key, &first, false).await {
            Ok(found) => break found,
            Err(err) => {
                assert!(
                    started.elapsed() < Duration::from_secs(120),
                    "no preview: {err:?}"
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    };
    assert!(!bytes.is_empty() && kind.starts_with("image/"));

    assert_eq!(immich::position(&immich, &key, &first).await.unwrap(), None);
    let pos = GeoPoint::new(38.7223, -9.1393, None).unwrap();
    immich::set_position(&immich, &key, &first, &pos)
        .await
        .unwrap();
    let now = immich::position(&immich, &key, &first)
        .await
        .unwrap()
        .unwrap();
    assert!((now.lat - pos.lat).abs() < 1e-6 && (now.lon - pos.lon).abs() < 1e-6);
    // The track key may not write.
    assert_eq!(
        immich::set_position(&immich, &track_key, &second, &pos)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::ServiceRejected
    );
}
