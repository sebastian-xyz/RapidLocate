//! Google location history ("Timeline") in the export formats seen so far:
//!
//! - Takeout `Records.json`: `locations` with `latitudeE7`, `longitudeE7` and a time.
//! - Takeout "Semantic Location History" (monthly files): `timelineObjects` with
//!   `activitySegment` (`simplifiedRawPath` points) and `placeVisit` (place and duration).
//! - The on-device export since 2024 (`Timeline.json`): `semanticSegments` with
//!   `timelinePath` and `visit`, and `rawSignals` with positions; on iOS a plain array of
//!   segments with `geo:` positions and minute offsets.
//!
//! A visit becomes two points at the place, at its start and end, so photos taken during the
//! stay get its location. Read as a stream into typed structures, not a JSON tree; the long
//! lists (`locations`, `rawSignals`) go straight into track points element by element, so
//! a history of several gigabytes never exists in memory as text or records.

use std::io::BufRead;
use std::marker::PhantomData;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde::de::{Deserializer, SeqAccess, Visitor};

use super::{parse_time, point};
use crate::model::{SourceId, TrackPoint};

/// Which export a file is, from its first bytes.
pub(super) fn looks_like(head: &[u8]) -> bool {
    const KEYS: [&[u8]; 6] = [
        b"\"latitudeE7\"",
        b"\"timelineObjects\"",
        b"\"semanticSegments\"",
        b"\"rawSignals\"",
        b"\"timelinePath\"",
        b"\"placeLocation\"",
    ];
    KEYS.iter().any(|k| head.windows(k.len()).any(|w| w == *k))
}

/// Reads any of the exports from a stream.
pub(super) fn read(mut reader: impl BufRead, source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let json = |e: serde_json::Error| format!("invalid location history: {e}");
    let mut out = Points::default();
    if first_byte(&mut reader)? == Some(b'[') {
        let segments: Vec<IosSegment> = serde_json::from_reader(reader).map_err(json)?;
        segments.iter().for_each(|s| out.ios_segment(s));
        return Ok(out.into_points(source));
    }
    let export: Export = serde_json::from_reader(reader).map_err(json)?;
    out.points.extend(export.locations.points);
    for object in &export.timeline_objects {
        if let Some(path) = object
            .activity_segment
            .as_ref()
            .and_then(|a| a.simplified_raw_path.as_ref())
        {
            for p in &path.points {
                out.push(
                    e7(p.lat_e7),
                    e7(p.lng_e7),
                    None,
                    time(&p.timestamp, &p.timestamp_ms),
                    p.accuracy_meters,
                );
            }
        }
        if let Some(visit) = &object.place_visit {
            let lat = e7(visit
                .location
                .as_ref()
                .and_then(|l| l.latitude_e7)
                .or(visit.center_lat_e7));
            let lon = e7(visit
                .location
                .as_ref()
                .and_then(|l| l.longitude_e7)
                .or(visit.center_lng_e7));
            if let Some(d) = &visit.duration {
                out.push(
                    lat,
                    lon,
                    None,
                    time(&d.start_timestamp, &d.start_timestamp_ms),
                    None,
                );
                out.push(
                    lat,
                    lon,
                    None,
                    time(&d.end_timestamp, &d.end_timestamp_ms),
                    None,
                );
            }
        }
    }
    for segment in &export.semantic_segments {
        for p in &segment.timeline_path {
            let (lat, lon) = lat_lng(&p.point).unzip();
            out.push(lat, lon, None, p.time.as_deref().and_then(parse_time), None);
        }
        if let Some(place) = segment
            .visit
            .as_ref()
            .and_then(|v| v.top_candidate.as_ref())
            .and_then(|c| c.place_location.as_ref())
        {
            let (lat, lon) = place.lat_lng.as_deref().and_then(lat_lng).unzip();
            for t in [&segment.start_time, &segment.end_time] {
                out.push(lat, lon, None, t.as_deref().and_then(parse_time), None);
            }
        }
    }
    out.points.extend(export.raw_signals.points);
    Ok(out.into_points(source))
}

/// The first byte that is not white space, without taking it from the stream.
fn first_byte(reader: &mut impl BufRead) -> Result<Option<u8>, String> {
    loop {
        let buf = reader.fill_buf().map_err(|e| e.to_string())?;
        if buf.is_empty() {
            return Ok(None);
        }
        match buf.iter().position(|b| !b.is_ascii_whitespace()) {
            Some(i) => {
                let first = buf[i];
                reader.consume(i);
                return Ok(Some(first));
            }
            None => {
                let n = buf.len();
                reader.consume(n);
            }
        }
    }
}

/// A track point from the parts an export has; `None` if one is missing or impossible.
/// The source is set once the whole file is read.
fn make(
    lat: Option<f64>,
    lon: Option<f64>,
    ele: Option<f64>,
    time: Option<Timestamp>,
    accuracy: Option<f64>,
) -> Option<TrackPoint> {
    let mut p = point(lat?, lon?, ele, time?, SourceId(0))?;
    p.accuracy_m = accuracy
        .map(|a| a as f32)
        .filter(|a| a.is_finite() && *a >= 0.0);
    Some(p)
}

/// An element of a long list that becomes at most one track point.
trait IntoPoint {
    fn into_point(self) -> Option<TrackPoint>;
}

/// A JSON array read element by element straight into track points.
struct Streamed<T> {
    points: Vec<TrackPoint>,
    element: PhantomData<T>,
}

impl<T> Default for Streamed<T> {
    fn default() -> Self {
        Streamed {
            points: Vec::new(),
            element: PhantomData,
        }
    }
}

impl<'de, T: Deserialize<'de> + IntoPoint> Deserialize<'de> for Streamed<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Elements<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de> + IntoPoint> Visitor<'de> for Elements<T> {
            type Value = Vec<TrackPoint>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut points = Vec::new();
                while let Some(element) = seq.next_element::<T>()? {
                    points.extend(element.into_point());
                }
                Ok(points)
            }
        }
        deserializer
            .deserialize_seq(Elements::<T>(PhantomData))
            .map(|points| Streamed {
                points,
                element: PhantomData,
            })
    }
}

impl IntoPoint for Record {
    fn into_point(self) -> Option<TrackPoint> {
        make(
            e7(self.latitude_e7),
            e7(self.longitude_e7),
            self.altitude,
            time(&self.timestamp, &self.timestamp_ms),
            self.accuracy,
        )
    }
}

impl IntoPoint for RawSignal {
    fn into_point(self) -> Option<TrackPoint> {
        let p = self.position?;
        let (lat, lon) = lat_lng(&p.lat_lng).unzip();
        make(
            lat,
            lon,
            p.altitude_meters,
            p.timestamp.as_deref().and_then(parse_time),
            p.accuracy_meters,
        )
    }
}

#[derive(Default)]
struct Points {
    points: Vec<TrackPoint>,
}

impl Points {
    fn push(
        &mut self,
        lat: Option<f64>,
        lon: Option<f64>,
        ele: Option<f64>,
        time: Option<Timestamp>,
        accuracy: Option<f64>,
    ) {
        self.points.extend(make(lat, lon, ele, time, accuracy));
    }

    fn into_points(mut self, source: SourceId) -> Vec<TrackPoint> {
        for p in &mut self.points {
            p.source = source;
        }
        self.points
    }

    fn ios_segment(&mut self, s: &IosSegment) {
        let start = s.start_time.as_deref().and_then(parse_time);
        if let Some(place) = s
            .visit
            .as_ref()
            .and_then(|v| v.top_candidate.as_ref())
            .and_then(|c| c.place_location.as_deref())
        {
            let (lat, lon) = lat_lng(place).unzip();
            self.push(lat, lon, None, start, None);
            self.push(
                lat,
                lon,
                None,
                s.end_time.as_deref().and_then(parse_time),
                None,
            );
        }
        for p in &s.timeline_path {
            let offset = p
                .duration_minutes_offset_from_start_time
                .as_deref()
                .and_then(|m| m.parse::<i64>().ok());
            let time = start.zip(offset).and_then(|(t, m)| {
                let secs = m.checked_mul(60)?;
                crate::time::shifted(t, SignedDuration::from_secs(secs))
            });
            let (lat, lon) = lat_lng(&p.point).unzip();
            self.push(lat, lon, None, time, None);
        }
    }
}

/// `"38.7139°, -9.1394°"` (Android) or `"geo:38.7139,-9.1394"` (iOS).
fn lat_lng(text: &str) -> Option<(f64, f64)> {
    let text = text.trim().strip_prefix("geo:").unwrap_or(text.trim());
    let (lat, lon) = text.split_once(',')?;
    let number = |s: &str| s.trim().trim_end_matches('°').trim().parse::<f64>().ok();
    Some((number(lat)?, number(lon)?))
}

fn e7(value: Option<i64>) -> Option<f64> {
    value.map(|v| v as f64 / 1e7)
}

/// An RFC 3339 `timestamp`, or `timestampMs` (milliseconds as a string).
fn time(iso: &Option<String>, ms: &Option<String>) -> Option<Timestamp> {
    iso.as_deref()
        .and_then(parse_time)
        .or_else(|| crate::time::from_millis(ms.as_deref()?.parse().ok()?))
}

// ---- The exports' shapes; unknown fields are ignored. ----

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Export {
    locations: Streamed<Record>,
    timeline_objects: Vec<TimelineObject>,
    semantic_segments: Vec<Segment>,
    raw_signals: Streamed<RawSignal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(rename = "latitudeE7")]
    latitude_e7: Option<i64>,
    #[serde(rename = "longitudeE7")]
    longitude_e7: Option<i64>,
    altitude: Option<f64>,
    accuracy: Option<f64>,
    timestamp: Option<String>,
    timestamp_ms: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineObject {
    activity_segment: Option<ActivitySegment>,
    place_visit: Option<PlaceVisit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivitySegment {
    simplified_raw_path: Option<RawPath>,
}

#[derive(Deserialize)]
struct RawPath {
    #[serde(default)]
    points: Vec<RawPoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPoint {
    #[serde(rename = "latE7")]
    lat_e7: Option<i64>,
    #[serde(rename = "lngE7")]
    lng_e7: Option<i64>,
    timestamp: Option<String>,
    timestamp_ms: Option<String>,
    accuracy_meters: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaceVisit {
    location: Option<VisitLocation>,
    #[serde(rename = "centerLatE7")]
    center_lat_e7: Option<i64>,
    #[serde(rename = "centerLngE7")]
    center_lng_e7: Option<i64>,
    duration: Option<Duration>,
}

#[derive(Deserialize)]
struct VisitLocation {
    #[serde(rename = "latitudeE7")]
    latitude_e7: Option<i64>,
    #[serde(rename = "longitudeE7")]
    longitude_e7: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Duration {
    start_timestamp: Option<String>,
    start_timestamp_ms: Option<String>,
    end_timestamp: Option<String>,
    end_timestamp_ms: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Segment {
    start_time: Option<String>,
    end_time: Option<String>,
    #[serde(default)]
    timeline_path: Vec<PathPoint>,
    visit: Option<Visit>,
}

#[derive(Deserialize)]
struct PathPoint {
    point: String,
    time: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Visit {
    top_candidate: Option<Candidate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    place_location: Option<PlaceLocation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaceLocation {
    lat_lng: Option<String>,
}

#[derive(Deserialize)]
struct RawSignal {
    position: Option<Position>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Position {
    #[serde(rename = "LatLng")]
    lat_lng: String,
    accuracy_meters: Option<f64>,
    altitude_meters: Option<f64>,
    timestamp: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IosSegment {
    start_time: Option<String>,
    end_time: Option<String>,
    visit: Option<IosVisit>,
    #[serde(default)]
    timeline_path: Vec<IosPathPoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IosVisit {
    top_candidate: Option<IosCandidate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IosCandidate {
    place_location: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IosPathPoint {
    point: String,
    duration_minutes_offset_from_start_time: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(points: &[TrackPoint]) -> Vec<String> {
        points
            .iter()
            .map(|p| p.time.strftime("%H:%M:%S").to_string())
            .collect()
    }

    #[test]
    fn reads_takeout_records() {
        let json = br#"{"locations":[
          {"latitudeE7":387139000,"longitudeE7":-91394000,"accuracy":12,"altitude":11,"timestamp":"2026-11-14T09:24:00.000Z"},
          {"latitudeE7":387141000,"longitudeE7":-91390000,"timestampMs":"1794648250000"},
          {"latitudeE7":387143000,"longitudeE7":-91386000}
        ]}"#;
        let points = read(&json[..], SourceId(0)).unwrap();
        assert_eq!(times(&points), ["09:24:00", "09:24:10"]);
        assert_eq!(
            (points[0].pos.lat, points[0].pos.lon, points[0].pos.ele),
            (38.7139, -9.1394, Some(11.0))
        );
        assert_eq!(points[0].accuracy_m, Some(12.0));
    }

    #[test]
    fn reads_semantic_history_with_visits() {
        let json = br#"{"timelineObjects":[
          {"activitySegment":{"simplifiedRawPath":{"points":[
            {"latE7":387139000,"lngE7":-91394000,"timestamp":"2026-11-14T09:24:00Z","accuracyMeters":8}]}}},
          {"placeVisit":{"location":{"latitudeE7":387143000,"longitudeE7":-91386000,"name":"Cafe"},
            "duration":{"startTimestamp":"2026-11-14T09:30:00Z","endTimestamp":"2026-11-14T10:15:00Z"}}}
        ]}"#;
        let points = read(&json[..], SourceId(0)).unwrap();
        assert_eq!(times(&points), ["09:24:00", "09:30:00", "10:15:00"]);
        assert_eq!(
            points[2].pos.lat, 38.7143,
            "the visit ends where it started"
        );
    }

    #[test]
    fn reads_the_on_device_export() {
        let json = r#"{"semanticSegments":[
            {"startTime":"2026-11-14T10:24:00.000+01:00","endTime":"2026-11-14T10:30:00.000+01:00",
             "timelinePath":[{"point":"38.7139°, -9.1394°","time":"2026-11-14T10:24:00.000+01:00"}]},
            {"startTime":"2026-11-14T10:30:00.000+01:00","endTime":"2026-11-14T11:00:00.000+01:00",
             "visit":{"topCandidate":{"placeLocation":{"latLng":"38.7143°, -9.1386°"}}}}],
          "rawSignals":[{"position":{"LatLng":"38.7141°, -9.1390°","accuracyMeters":5,
             "altitudeMeters":13.0,"timestamp":"2026-11-14T10:24:10.000+01:00"}},{"wifiScan":{}}]}"#;
        let points = read(json.as_bytes(), SourceId(0)).unwrap();
        let mut got = times(&points);
        got.sort();
        assert_eq!(got, ["09:24:00", "09:24:10", "09:30:00", "10:00:00"]);
    }

    #[test]
    fn reads_the_ios_export() {
        let json = br#"[
          {"startTime":"2026-11-14T10:24:00.000+01:00","endTime":"2026-11-14T10:30:00.000+01:00",
           "timelinePath":[{"point":"geo:38.713900,-9.139400","durationMinutesOffsetFromStartTime":"0"},
                           {"point":"geo:38.714100,-9.139000","durationMinutesOffsetFromStartTime":"5"}]},
          {"startTime":"2026-11-14T10:30:00.000+01:00","endTime":"2026-11-14T11:00:00.000+01:00",
           "visit":{"topCandidate":{"placeLocation":"geo:38.714300,-9.138600"}}}
        ]"#;
        let points = read(&json[..], SourceId(0)).unwrap();
        assert_eq!(
            times(&points),
            ["09:24:00", "09:29:00", "09:30:00", "10:00:00"]
        );
    }

    #[test]
    fn recognises_exports_but_not_geojson() {
        assert!(looks_like(br#"{"locations":[{"latitudeE7":1"#));
        assert!(looks_like(br#"[{"endTime":"x","timelinePath":[]}]"#));
        assert!(!looks_like(
            br#"{"type":"FeatureCollection","features":[]}"#
        ));
        assert!(read(&b"{\"locations\":12}"[..], SourceId(0)).is_err());
    }
}
