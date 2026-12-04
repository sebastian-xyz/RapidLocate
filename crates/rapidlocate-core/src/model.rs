//! Shared domain types: photos, track points, assignments and the settings that refer to places.
//!
//! All instants are UTC. The camera's local time is kept only as the raw value read from the
//! file (see [`crate::media::PhotoMetadata`]); [`crate::clock`] turns it into UTC.

use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

use crate::media::PhotoMetadata;

/// A position in WGS 84 degrees; `ele` is metres above sea level.
///
/// Always valid: deserialising rejects out-of-range coordinates, like [`GeoPoint::new`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
    pub ele: Option<f64>,
}

impl GeoPoint {
    /// A point with valid coordinates, or `None`. Cameras without a fix often write 0/0,
    /// which is treated as "no position".
    pub fn new(lat: f64, lon: f64, ele: Option<f64>) -> Option<Self> {
        let valid = lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0;
        let no_fix = lat == 0.0 && lon == 0.0;
        (valid && !no_fix).then_some(GeoPoint {
            lat,
            lon,
            ele: ele.filter(|e| e.is_finite()),
        })
    }
}

impl<'de> Deserialize<'de> for GeoPoint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            lat: f64,
            lon: f64,
            ele: Option<f64>,
        }
        let raw = Raw::deserialize(deserializer)?;
        GeoPoint::new(raw.lat, raw.lon, raw.ele)
            .ok_or_else(|| serde::de::Error::custom("invalid coordinates"))
    }
}

/// One camera body. The serial number tells two bodies of the same model apart,
/// which matters because each body's clock is wrong in its own way.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CameraId {
    pub make: String,
    pub model: String,
    pub serial: Option<String>,
}

impl CameraId {
    /// Builds an id from raw EXIF strings; `None` when neither make nor model is known.
    pub fn new(make: Option<&str>, model: Option<&str>, serial: Option<&str>) -> Option<Self> {
        let clean = |s: Option<&str>| {
            s.map(|s| {
                s.trim_matches(|c: char| c == '\0' || c.is_whitespace())
                    .to_string()
            })
        };
        let make = clean(make).unwrap_or_default();
        let model = clean(model).unwrap_or_default();
        if make.is_empty() && model.is_empty() {
            return None;
        }
        let serial = clean(serial).filter(|s| !s.is_empty());
        Some(CameraId {
            make,
            model,
            serial,
        })
    }
}

/// Stable id of a photo within a session: its path relative to the session folder, with `/`
/// as separator (it survives a rescan and a moved or renamed parent folder), or its Immich
/// asset id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhotoId(pub String);

/// Where a photo lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum PhotoRef {
    File {
        path: PathBuf,
    },
    /// A photo in Immich, read and written through its API; `service` is the connection's id.
    Immich {
        service: String,
        asset: String,
        /// Its original file name, for lists.
        name: String,
    },
}

impl PhotoRef {
    /// The file, for photos on disk.
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            PhotoRef::File { path } => Some(path),
            PhotoRef::Immich { .. } => None,
        }
    }

    /// The name lists show: the file name.
    pub fn name(&self) -> String {
        match self {
            PhotoRef::File { path } => path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            PhotoRef::Immich { name, .. } => name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Photo {
    pub id: PhotoId,
    pub source: PhotoRef,
    #[serde(flatten)]
    #[ts(flatten)]
    pub metadata: PhotoMetadata,
    /// Position in the photo's XMP sidecar, e.g. from an earlier run or another app.
    pub sidecar_gps: Option<GeoPoint>,
}

impl Photo {
    /// The position the photo already has: in its sidecar (newer) or in the file.
    pub fn known_position(&self) -> Option<GeoPoint> {
        self.sidecar_gps.or(self.metadata.gps)
    }
}

/// Index of a track source within a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SourceId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TrackPoint {
    pub time: Timestamp,
    pub pos: GeoPoint,
    /// Horizontal accuracy in metres, where the source reports it.
    pub accuracy_m: Option<f32>,
    pub source: SourceId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TrackFormat {
    Gpx,
    Kml,
    Kmz,
    Fit,
    GeoJson,
    GoogleTimeline,
    Nmea,
    Csv,
}

/// Where track points come from: a file, a folder of photos with positions, or an online service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum SourceKind {
    File {
        path: PathBuf,
        format: TrackFormat,
    },
    /// Photos with a position (usually from a phone); each one is a track point.
    PhotoFolder {
        path: PathBuf,
    },
    /// An online service set up in the app; read for the photos' time range. `label` is what
    /// lists show ("Dawarich · home.example.org").
    Service {
        id: String,
        service: ServiceKind,
        label: String,
    },
}

/// The online services RapidLocate reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ServiceKind {
    /// Self-hosted location history.
    Dawarich,
    /// Self-hosted photo library; its phone photos with positions are track points.
    Immich,
}

impl ServiceKind {
    pub fn name(self) -> &'static str {
        match self {
            ServiceKind::Dawarich => "Dawarich",
            ServiceKind::Immich => "Immich",
        }
    }
}

impl SourceKind {
    /// The file or folder, for local sources.
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            SourceKind::File { path, .. } | SourceKind::PhotoFolder { path } => Some(path),
            SourceKind::Service { .. } => None,
        }
    }

    /// What tells two sources apart: the path, or the service id.
    pub fn key(&self) -> String {
        match self {
            SourceKind::Service { id, .. } => format!("service:{id}"),
            other => other
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        }
    }

    /// Photos with positions rather than a recorded track: their times show how far a camera
    /// clock is off ([`crate::shift_suggest`]).
    pub fn is_photos(&self) -> bool {
        matches!(
            self,
            SourceKind::PhotoFolder { .. }
                | SourceKind::Service {
                    service: ServiceKind::Immich,
                    ..
                }
        )
    }

    /// A short name for lists: the file or folder name, or the service's label.
    pub fn label(&self) -> String {
        match self {
            SourceKind::Service { label, .. } => label.clone(),
            other => other
                .path()
                .and_then(|p| p.file_name())
                .map_or_else(|| self.key(), |n| n.to_string_lossy().into_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TrackSource {
    pub id: SourceId,
    pub kind: SourceKind,
    /// Switched off by the user: kept, but not part of the track.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

/// How sure an assignment is; drives filters and pin colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// How well the track around a photo's time pins it down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TrackFit {
    /// Seconds between the two track points around the photo, or to the nearest end of the track.
    pub gap_s: u32,
    /// Metres between those two points; `None` before the first or after the last point.
    pub distance_m: Option<f64>,
}

/// Where an assignment comes from.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum Origin {
    Track(TrackFit),
    /// Placed by hand on the map or by pasted coordinates.
    Manual,
    /// Given the shared position of a lasso selection.
    Merged,
    /// The position already stored in the photo.
    Existing,
}

/// A position for a photo – never just a coordinate, always with origin and confidence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Assignment {
    pub pos: GeoPoint,
    pub origin: Origin,
    pub confidence: Confidence,
}

/// A place the user saved: offered when placing photos by hand, and optionally a privacy zone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Place {
    pub name: String,
    pub pos: GeoPoint,
    #[serde(default)]
    pub privacy: Option<PlacePrivacy>,
}

/// How a place protects the photos taken around it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PlacePrivacy {
    pub radius_m: f64,
    pub mode: PrivacyMode,
    /// The point written instead (mode `nearby`), made once by the app at random and kept, so
    /// all photos of the zone share it. `None` until then.
    #[serde(default)]
    pub stand_in: Option<GeoPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrivacyMode {
    /// Write a point elsewhere in the zone.
    Nearby,
    /// Write no position.
    Omit,
}

/// What happens to photos inside a privacy zone.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum ZoneAction {
    /// Write this point instead: one random point per zone, never one per photo.
    Replace { pos: GeoPoint },
    /// Write no position at all.
    Omit,
}

/// A privacy zone as writing uses it (see [`Place::zone`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrivacyZone {
    pub center: GeoPoint,
    pub radius_m: f64,
    pub action: ZoneAction,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo_point_rejects_invalid_and_no_fix_positions() {
        assert!(GeoPoint::new(38.7, -9.1, None).is_some());
        assert!(GeoPoint::new(0.0, 0.0, None).is_none());
        assert!(GeoPoint::new(91.0, 0.0, None).is_none());
        assert!(GeoPoint::new(f64::NAN, 1.0, None).is_none());
        assert_eq!(
            GeoPoint::new(1.0, 1.0, Some(f64::INFINITY)).unwrap().ele,
            None
        );
    }

    #[test]
    fn geo_point_deserialisation_validates() {
        let ok: GeoPoint = serde_json::from_str(r#"{"lat":38.7,"lon":-9.1,"ele":null}"#).unwrap();
        assert_eq!(ok.lat, 38.7);
        assert!(serde_json::from_str::<GeoPoint>(r#"{"lat":123,"lon":0,"ele":null}"#).is_err());
    }

    #[test]
    fn camera_id_trims_exif_padding() {
        let id = CameraId::new(Some("FUJIFILM\0 "), Some(" X-T5"), Some("  ")).unwrap();
        assert_eq!(
            (id.make.as_str(), id.model.as_str(), id.serial),
            ("FUJIFILM", "X-T5", None)
        );
        assert!(CameraId::new(Some(""), None, Some("123")).is_none());
    }

    #[test]
    fn assignment_wire_format_is_tagged_and_camel_case() {
        let a = Assignment {
            pos: GeoPoint::new(1.0, 2.0, None).unwrap(),
            origin: Origin::Track(TrackFit {
                gap_s: 12,
                distance_m: Some(30.5),
            }),
            confidence: Confidence::High,
        };
        let json = serde_json::to_value(a).unwrap();
        assert_eq!(json["origin"]["kind"], "track");
        assert_eq!(json["origin"]["gapS"], 12);
        assert_eq!(json["confidence"], "high");
        assert_eq!(serde_json::from_value::<Assignment>(json).unwrap(), a);
    }
}
