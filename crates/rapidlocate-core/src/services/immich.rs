//! Immich (self-hosted photo library): photos with a position as track points – usually the
//! phone's, chosen by device – and photos to place, from an album or a time range, whose
//! positions are written back.
//!
//! - `GET /api/server/version` needs no key; RapidLocate needs Immich 2.0 or newer.
//! - `POST /api/search/metadata` with the key in `x-api-key`; it needs only the `asset.read`
//!   permission, so a key with just that is enough. Up to Immich 3.1 the time range is
//!   `takenAfter`/`takenBefore` and pages go by `page`/`nextPage`; from 3.2, where those are
//!   deprecated, by `filter.takenAt` and `cursor`/`nextCursor`. At most 1,000 per page.
//!   Read from Immich's OpenAPI description (`open-api/immich-openapi-specs.json`).
//! - Times: `exifInfo.dateTimeOriginal` is an instant only where `exifInfo.timeZone` is known;
//!   track photos without a zone are skipped, since Immich then takes their local time for UTC.
//!   Photos to place get `localDateTime` as camera time and, with a zone, its offset.
//! - Albums: `GET /api/albums` (`album.read`); previews: `GET /api/assets/{id}/thumbnail`
//!   (`asset.view`); positions: `GET`/`PUT /api/assets/{id}` (`asset.read`, `asset.update`).
//!   Immich cannot remove a position once set, so undo can only restore earlier ones.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use super::Connection;
use crate::error::CoreError;
use crate::model::{GeoPoint, SourceId, TrackPoint};

/// The oldest Immich RapidLocate talks to.
pub const MIN_VERSION: (u32, u32, u32) = (2, 0, 0);
/// From this version on, searches use `filter` and cursors.
const FILTER_VERSION: (u32, u32, u32) = (3, 2, 0);
const PAGE_SIZE: u32 = 1000;
/// Half a million photos in the time range of one folder: far more than anyone has.
const MAX_PAGES: u32 = 500;
/// A page of 1,000 photos with EXIF is about 2 MB.
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;

/// A photo in Immich with a position and a reliable time.
#[derive(Debug, Clone, PartialEq)]
pub struct PhonePhoto {
    pub time: Timestamp,
    pub pos: GeoPoint,
    /// Camera make and model, e.g. "Apple iPhone 16 Pro"; empty if unknown.
    pub device: String,
}

/// A device with photos in the time range, for choosing which ones count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Device {
    pub name: String,
    pub photos: u32,
}

/// The server's version; refuses servers older than [`MIN_VERSION`].
pub async fn version(connection: &Connection) -> Result<(u32, u32, u32), CoreError> {
    #[derive(Deserialize)]
    struct Version {
        major: u32,
        minor: u32,
        patch: u32,
    }
    let (_, body) = connection
        .get(connection.url("api/server/version")?, None, 64 * 1024)
        .await?;
    let v: Version = serde_json::from_slice(&body)
        .map_err(|_| connection.unavailable("not an Immich server".into()))?;
    let version = (v.major, v.minor, v.patch);
    if version < MIN_VERSION {
        return Err(CoreError::ServiceTooOld {
            service: connection.kind.name(),
            version: format!("{}.{}.{}", v.major, v.minor, v.patch),
            minimum: format!("{}.{}.{}", MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2),
        });
    }
    Ok(version)
}

/// Reaches the server, checks its version and that the key may read photos.
pub async fn check(connection: &Connection, key: &str) -> Result<(), CoreError> {
    let version = version(connection).await?;
    let body = if version >= FILTER_VERSION {
        json!({ "size": 1 })
    } else {
        json!({ "size": 1, "page": 1 })
    };
    search(connection, key, &body).await?;
    Ok(())
}

/// The photos taken between `start` and `end` that have a position and a known time zone.
pub async fn fetch_photos(
    connection: &Connection,
    key: &str,
    start: Timestamp,
    end: Timestamp,
) -> Result<Vec<PhonePhoto>, CoreError> {
    let range = Some((start, end));
    let assets = search_all(connection, key, &Scope { range, album: None }).await?;
    Ok(assets
        .into_iter()
        .filter_map(Asset::into_phone_photo)
        .collect())
}

/// What to search: a time range, an album, or both.
struct Scope<'a> {
    range: Option<(Timestamp, Timestamp)>,
    album: Option<&'a str>,
}

/// All images in `scope`, page by page, in the search style of the server's version.
async fn search_all(
    connection: &Connection,
    key: &str,
    scope: &Scope<'_>,
) -> Result<Vec<Asset>, CoreError> {
    let filtered = version(connection).await? >= FILTER_VERSION;
    let range = scope.range.map(|(a, b)| (iso(a), iso(b)));
    let mut assets = Vec::new();
    let mut page = 1u32;
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut body = json!({ "withExif": true, "size": PAGE_SIZE });
        if filtered {
            let mut filter = json!({ "type": { "eq": "IMAGE" } });
            if let Some((start, end)) = &range {
                filter["takenAt"] = json!({ "gte": start, "lte": end });
            }
            if let Some(album) = scope.album {
                filter["albumIds"] = json!({ "any": [album] });
            }
            body["filter"] = filter;
        } else {
            body["type"] = json!("IMAGE");
            body["page"] = json!(page);
            if let Some((start, end)) = &range {
                body["takenAfter"] = json!(start);
                body["takenBefore"] = json!(end);
            }
            if let Some(album) = scope.album {
                body["albumIds"] = json!([album]);
            }
        }
        if let Some(cursor) = &cursor {
            body["cursor"] = Value::String(cursor.clone());
        }
        let found = search(connection, key, &body).await?;
        assets.extend(found.items);
        if filtered {
            match found.next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => return Ok(assets),
            }
        } else {
            match found.next_page.and_then(|p| p.parse::<u32>().ok()) {
                Some(next) if next > page => page = next,
                _ => return Ok(assets),
            }
        }
    }
    Err(connection.unavailable(format!(
        "more than {} photos in this selection",
        PAGE_SIZE * MAX_PAGES
    )))
}

/// Which Immich photos to open: an album or a time range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum Selection {
    Album { id: String, name: String },
    Range { start: Timestamp, end: Timestamp },
}

/// Photos opened from Immich, the counterpart of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Collection {
    /// The connection's id.
    pub service: String,
    pub selection: Selection,
    /// Only photos without a position.
    pub without_position: bool,
    /// Leave out photos of the devices the connection uses as track (usually the phone).
    pub skip_track_devices: bool,
}

/// Prefix of [`Collection::root`]; never the start of a real path.
pub const ROOT_PREFIX: &str = "immich:";

impl Collection {
    /// The key sessions and write journals keep this collection under, like a folder's path.
    pub fn root(&self) -> std::path::PathBuf {
        let what = match &self.selection {
            Selection::Album { id, .. } => format!("album/{id}"),
            Selection::Range { start, end } => {
                format!("range/{}/{}", start.as_second(), end.as_second())
            }
        };
        format!("{ROOT_PREFIX}{}/{what}", self.service).into()
    }

    /// The name shown for the collection.
    pub fn name(&self) -> String {
        match &self.selection {
            Selection::Album { name, .. } => name.clone(),
            Selection::Range { start, end } => {
                format!(
                    "{} – {}",
                    start.strftime("%Y-%m-%d"),
                    end.strftime("%Y-%m-%d")
                )
            }
        }
    }
}

/// True for the key of an Immich collection rather than a folder.
pub fn is_collection_root(root: &std::path::Path) -> bool {
    root.to_str().is_some_and(|r| r.starts_with(ROOT_PREFIX))
}

/// An album to choose from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub photos: u32,
    pub shared: bool,
}

/// The albums the key may see.
pub async fn albums(connection: &Connection, key: &str) -> Result<Vec<Album>, CoreError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        id: String,
        album_name: String,
        #[serde(default)]
        asset_count: u32,
        #[serde(default)]
        shared: bool,
    }
    let (_, body) = connection
        .get(connection.url("api/albums")?, Some(key), MAX_PAGE_BYTES)
        .await?;
    let raw: Vec<Raw> = serde_json::from_slice(&body)
        .map_err(|e| connection.unavailable(format!("unexpected answer: {e}")))?;
    let mut albums: Vec<Album> = raw
        .into_iter()
        .map(|a| Album {
            id: a.id,
            name: a.album_name,
            photos: a.asset_count,
            shared: a.shared,
        })
        .collect();
    albums.sort_by_key(|a| a.name.to_lowercase());
    Ok(albums)
}

/// The photos of `collection`, as photos to place. `track_devices` are the connection's track
/// devices, left out if the collection asks for it.
pub async fn collection_photos(
    connection: &Connection,
    key: &str,
    collection: &Collection,
    track_devices: &[String],
) -> Result<Vec<crate::model::Photo>, CoreError> {
    let scope = match &collection.selection {
        Selection::Album { id, .. } => Scope {
            range: None,
            album: Some(id),
        },
        Selection::Range { start, end } => Scope {
            range: Some((*start, *end)),
            album: None,
        },
    };
    let mut photos: Vec<crate::model::Photo> = search_all(connection, key, &scope)
        .await?
        .into_iter()
        .filter_map(|asset| asset.into_photo(&collection.service))
        .filter(|p| !(collection.without_position && p.metadata.gps.is_some()))
        .filter(|p| {
            !(collection.skip_track_devices
                && !track_devices.is_empty()
                && p.metadata.camera.as_ref().is_some_and(|c| {
                    track_devices.contains(&device_name(Some(&c.make), Some(&c.model)))
                }))
        })
        .collect();
    photos.sort_by(|a, b| {
        (a.metadata.captured_local, &a.id).cmp(&(b.metadata.captured_local, &b.id))
    });
    Ok(photos)
}

/// A preview of a photo: its bytes and content type. `large` asks for Immich's preview
/// (about 1,440 px), else its thumbnail (about 250 px).
pub async fn thumbnail(
    connection: &Connection,
    key: &str,
    asset: &str,
    large: bool,
) -> Result<(Vec<u8>, String), CoreError> {
    let mut url = connection.url(&format!("api/assets/{}/thumbnail", checked_id(asset)?))?;
    url.query_pairs_mut()
        .append_pair("size", if large { "preview" } else { "thumbnail" });
    let (headers, body) = connection.get(url, Some(key), 32 * 1024 * 1024).await?;
    // Allowlist static raster image types only so active content (such as image/svg+xml)
    // can never be forwarded to the webview through the immich:// protocol.
    let kind = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| {
            matches!(
                v.as_str(),
                "image/jpeg" | "image/png" | "image/webp" | "image/avif" | "image/gif"
            )
        })
        .unwrap_or_else(|| "image/jpeg".to_string());
    Ok((body, kind))
}

/// The position Immich has for a photo now.
pub async fn position(
    connection: &Connection,
    key: &str,
    asset: &str,
) -> Result<Option<GeoPoint>, CoreError> {
    let url = connection.url(&format!("api/assets/{}", checked_id(asset)?))?;
    let (_, body) = connection.get(url, Some(key), 4 * 1024 * 1024).await?;
    let asset: Asset = serde_json::from_slice(&body)
        .map_err(|e| connection.unavailable(format!("unexpected answer: {e}")))?;
    Ok(asset
        .exif_info
        .and_then(|e| GeoPoint::new(e.latitude?, e.longitude?, None)))
}

/// Sets a photo's position in Immich.
pub async fn set_position(
    connection: &Connection,
    key: &str,
    asset: &str,
    pos: &GeoPoint,
) -> Result<(), CoreError> {
    let url = connection.url(&format!("api/assets/{}", checked_id(asset)?))?;
    let body = json!({ "latitude": pos.lat, "longitude": pos.lon });
    connection
        .put_json(url, Some(key), &body, 4 * 1024 * 1024)
        .await?;
    Ok(())
}

/// Asset ids are UUIDs; anything else never goes into a URL.
fn checked_id(asset: &str) -> Result<&str, CoreError> {
    let ok = asset.len() == 36
        && asset.chars().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
    if ok {
        Ok(asset)
    } else {
        Err(CoreError::InvalidInput {
            field: "asset",
            reason: "not an Immich asset id".into(),
        })
    }
}

fn device_name(make: Option<&str>, model: Option<&str>) -> String {
    [make, model]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The devices among `photos`, most photos first.
pub fn devices(photos: &[PhonePhoto]) -> Vec<Device> {
    let mut counts: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
    for p in photos {
        *counts.entry(p.device.as_str()).or_default() += 1;
    }
    let mut list: Vec<Device> = counts
        .into_iter()
        .map(|(name, photos)| Device {
            name: name.to_string(),
            photos,
        })
        .collect();
    list.sort_by(|a, b| b.photos.cmp(&a.photos).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Track points from the photos of the chosen devices (all if none are chosen).
pub fn track_points(
    photos: &[PhonePhoto],
    devices: &[String],
    source: SourceId,
) -> Vec<TrackPoint> {
    photos
        .iter()
        .filter(|p| devices.is_empty() || devices.contains(&p.device))
        .map(|p| TrackPoint {
            time: p.time,
            pos: p.pos,
            accuracy_m: None,
            source,
        })
        .collect()
}

/// `2026-11-14T09:24:05.000Z`, as Immich's search takes it.
fn iso(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S.%3fZ").to_string()
}

async fn search(connection: &Connection, key: &str, body: &Value) -> Result<Page, CoreError> {
    #[derive(Deserialize)]
    struct Answer {
        assets: Page,
    }
    let (_, bytes) = connection
        .post_json(
            connection.url("api/search/metadata")?,
            Some(key),
            body,
            MAX_PAGE_BYTES,
        )
        .await?;
    serde_json::from_slice::<Answer>(&bytes)
        .map(|a| a.assets)
        .map_err(|e| connection.unavailable(format!("unexpected answer: {e}")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    items: Vec<Asset>,
    next_page: Option<String>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asset {
    #[serde(default)]
    id: String,
    #[serde(default)]
    original_file_name: String,
    local_date_time: Option<String>,
    exif_info: Option<Exif>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Exif {
    latitude: Option<f64>,
    longitude: Option<f64>,
    date_time_original: Option<String>,
    time_zone: Option<String>,
    make: Option<String>,
    model: Option<String>,
}

impl Asset {
    /// A track point source: needs a position and a time with a known zone.
    fn into_phone_photo(self) -> Option<PhonePhoto> {
        let exif = self.exif_info?;
        exif.time_zone.as_ref().filter(|z| !z.is_empty())?;
        let time = crate::time::parse_instant(exif.date_time_original.as_deref()?)?;
        let pos = GeoPoint::new(exif.latitude?, exif.longitude?, None)?;
        let device = device_name(exif.make.as_deref(), exif.model.as_deref());
        Some(PhonePhoto { time, pos, device })
    }

    /// A photo to place. Its camera time is Immich's `localDateTime`; the zone offset is the
    /// difference to `dateTimeOriginal`, but only where Immich knows the zone.
    fn into_photo(self, service: &str) -> Option<crate::model::Photo> {
        checked_id(&self.id).ok()?;
        let exif = self.exif_info.unwrap_or(Exif {
            latitude: None,
            longitude: None,
            date_time_original: None,
            time_zone: None,
            make: None,
            model: None,
        });
        // `localDateTime` is the camera's wall time written as if it were UTC.
        let local = self
            .local_date_time
            .as_deref()
            .and_then(crate::time::parse_instant);
        let instant = exif
            .date_time_original
            .as_deref()
            .and_then(crate::time::parse_instant);
        let utc_offset_minutes = match (local, instant, exif.time_zone.as_deref()) {
            (Some(local), Some(instant), Some(zone)) if !zone.is_empty() => {
                i32::try_from((local.as_second() - instant.as_second()) / 60).ok()
            }
            _ => None,
        };
        let local = local.map(|t| t.to_zoned(jiff::tz::TimeZone::UTC).datetime());
        let gps = exif
            .latitude
            .zip(exif.longitude)
            .and_then(|(lat, lon)| GeoPoint::new(lat, lon, None));
        let name = if self.original_file_name.is_empty() {
            self.id.clone()
        } else {
            self.original_file_name
        };
        Some(crate::model::Photo {
            id: crate::model::PhotoId(self.id.clone()),
            source: crate::model::PhotoRef::Immich {
                service: service.to_string(),
                asset: self.id,
                name,
            },
            metadata: crate::media::PhotoMetadata {
                captured_local: local,
                utc_offset_minutes,
                camera: crate::model::CameraId::new(
                    exif.make.as_deref(),
                    exif.model.as_deref(),
                    None,
                ),
                gps,
                gps_time: None,
            },
            sidecar_gps: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(json: &str) -> Option<PhonePhoto> {
        serde_json::from_str::<Asset>(json)
            .unwrap()
            .into_phone_photo()
    }

    const ID: &str = "4a5b6c7d-1234-4abc-8def-0123456789ab";

    #[test]
    fn photos_to_place_keep_camera_time_and_zone() {
        let json = format!(
            r#"{{"id":"{ID}","originalFileName":"DSCF4012.RAF","localDateTime":"2026-11-14T10:24:05.000Z",
                "exifInfo":{{"dateTimeOriginal":"2026-11-14T09:24:05.000Z","timeZone":"Europe/Lisbon",
                "make":"FUJIFILM","model":"X-T5"}}}}"#
        );
        let photo = serde_json::from_str::<Asset>(&json)
            .unwrap()
            .into_photo("svc")
            .unwrap();
        assert_eq!(photo.id.0, ID);
        assert_eq!(photo.source.name(), "DSCF4012.RAF");
        assert_eq!(photo.metadata.utc_offset_minutes, Some(60));
        assert_eq!(
            photo.metadata.captured_local.unwrap().to_string(),
            "2026-11-14T10:24:05"
        );
        assert!(photo.metadata.gps.is_none());

        // A camera without zone: Immich's local time is the camera time, the offset unknown.
        let json = format!(
            r#"{{"id":"{ID}","localDateTime":"2026-11-14T10:24:05.000Z","exifInfo":{{"dateTimeOriginal":"2026-11-14T10:24:05.000Z","timeZone":null}}}}"#
        );
        let photo = serde_json::from_str::<Asset>(&json)
            .unwrap()
            .into_photo("svc")
            .unwrap();
        assert_eq!(photo.metadata.utc_offset_minutes, None);
        assert!(
            serde_json::from_str::<Asset>(r#"{"id":"../x"}"#)
                .unwrap()
                .into_photo("svc")
                .is_none()
        );
    }

    #[test]
    fn collections_have_stable_roots_and_ids_are_checked() {
        let album = Collection {
            service: "immich-1".into(),
            selection: Selection::Album {
                id: ID.into(),
                name: "Lisbon".into(),
            },
            without_position: true,
            skip_track_devices: true,
        };
        let root = album.root();
        assert_eq!(
            root.to_str().unwrap(),
            format!("immich:immich-1/album/{ID}")
        );
        assert!(is_collection_root(&root));
        assert!(!is_collection_root(std::path::Path::new(
            "/home/me/Pictures"
        )));
        assert_eq!(album.name(), "Lisbon");
        assert!(checked_id(ID).is_ok());
        assert!(checked_id("../../api/admin").is_err());
    }

    #[test]
    fn photos_need_a_position_and_a_time_zone() {
        let phone = asset(
            r#"{"id":"a","exifInfo":{"latitude":38.7139,"longitude":-9.1394,"make":"Apple",
                "model":"iPhone 16 Pro","dateTimeOriginal":"2026-11-14T09:24:05.000Z",
                "timeZone":"Europe/Lisbon"}}"#,
        )
        .unwrap();
        assert_eq!(phone.device, "Apple iPhone 16 Pro");
        assert_eq!(phone.time.to_string(), "2026-11-14T09:24:05Z");
        assert!(
            asset(r#"{"exifInfo":{"latitude":1,"longitude":1,"dateTimeOriginal":"2026-11-14T09:24:05.000Z","timeZone":null}}"#)
                .is_none(),
            "without a zone the time is a guess"
        );
        assert!(
            asset(r#"{"exifInfo":{"dateTimeOriginal":"2026-11-14T09:24:05Z","timeZone":"UTC"}}"#)
                .is_none()
        );
        assert!(asset(r#"{"exifInfo":null}"#).is_none());
    }

    #[test]
    fn devices_are_counted_and_filtered() {
        let at = |device: &str| PhonePhoto {
            time: crate::time::from_secs(1_794_648_000).unwrap(),
            pos: GeoPoint::new(38.7, -9.1, None).unwrap(),
            device: device.into(),
        };
        let photos = [
            at("Google Pixel 9"),
            at("Apple iPhone 16 Pro"),
            at("Apple iPhone 16 Pro"),
        ];
        let list = devices(&photos);
        assert_eq!(
            list,
            [
                Device {
                    name: "Apple iPhone 16 Pro".into(),
                    photos: 2
                },
                Device {
                    name: "Google Pixel 9".into(),
                    photos: 1
                }
            ]
        );
        assert_eq!(track_points(&photos, &[], SourceId(2)).len(), 3);
        let mine = track_points(&photos, &["Apple iPhone 16 Pro".into()], SourceId(2));
        assert_eq!(mine.len(), 2);
        assert!(mine.iter().all(|p| p.source == SourceId(2)));
    }
}
