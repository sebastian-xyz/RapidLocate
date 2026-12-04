//! GeoJSON tracks. GeoJSON has no times of its own; these conventions are read:
//! lines with `properties.coordTimes` or `properties.coordinateProperties.times` (what
//! togeojson and many tools write when converting GPX), and points with a `time`,
//! `timestamp`, `datetime` or `when` property (an RFC 3339 string or Unix seconds or
//! milliseconds).

use jiff::Timestamp;
use serde_json::Value;

use super::{parse_time, point};
use crate::model::{SourceId, TrackPoint};

pub(super) fn parse(bytes: &[u8], source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    let features: Vec<&Value> = match root.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => root
            .get("features")
            .and_then(Value::as_array)
            .ok_or("FeatureCollection without features")?
            .iter()
            .collect(),
        Some("Feature") => vec![&root],
        _ => return Err("not GeoJSON (no FeatureCollection or Feature)".into()),
    };
    let mut points = Vec::new();
    for feature in features {
        let properties = feature.get("properties").unwrap_or(&Value::Null);
        let Some(geometry) = feature.get("geometry") else {
            continue;
        };
        let coordinates = geometry.get("coordinates");
        match geometry.get("type").and_then(Value::as_str) {
            Some("Point") => {
                let time = ["time", "timestamp", "datetime", "when"]
                    .iter()
                    .find_map(|k| properties.get(*k).and_then(time_value));
                if let (Some(time), Some(c)) = (time, coordinates.and_then(position)) {
                    points.extend(point(c.1, c.0, c.2, time, source));
                }
            }
            Some("LineString") => {
                let times = line_times(properties);
                let line = coordinates.and_then(Value::as_array);
                if let (Some(line), Some(times)) = (line, times) {
                    collect(line, times, source, &mut points);
                }
            }
            Some("MultiLineString") => {
                let times = line_times(properties);
                let lines = coordinates.and_then(Value::as_array);
                if let (Some(lines), Some(times)) = (lines, times) {
                    for (line, times) in lines.iter().zip(times) {
                        if let (Some(line), Some(times)) = (line.as_array(), times.as_array()) {
                            collect(line, times, source, &mut points);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(points)
}

/// Times along a line: one per coordinate (for a MultiLineString one array per line).
fn line_times(properties: &Value) -> Option<&Vec<Value>> {
    properties
        .get("coordTimes")
        .or_else(|| properties.get("coordinateProperties")?.get("times"))
        .and_then(Value::as_array)
}

fn collect(line: &[Value], times: &[Value], source: SourceId, points: &mut Vec<TrackPoint>) {
    points.extend(line.iter().zip(times).filter_map(|(c, t)| {
        let (lon, lat, ele) = position(c)?;
        point(lat, lon, ele, time_value(t)?, source)
    }));
}

/// `[lon, lat, ele?]`.
fn position(value: &Value) -> Option<(f64, f64, Option<f64>)> {
    let c = value.as_array()?;
    Some((
        c.first()?.as_f64()?,
        c.get(1)?.as_f64()?,
        c.get(2).and_then(Value::as_f64),
    ))
}

/// An RFC 3339 string, or Unix time in seconds (or milliseconds from about 1973 on).
fn time_value(value: &Value) -> Option<Timestamp> {
    match value {
        Value::String(s) => parse_time(s),
        Value::Number(n) => {
            let n = n.as_f64()?;
            let ms = if n.abs() >= 1e11 { n } else { n * 1000.0 };
            crate::time::from_millis(ms as i64)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_converted_gpx_lines_and_timed_points() {
        let json = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"coordTimes":["2026-11-14T09:24:00Z","2026-11-14T09:24:10Z"]},
           "geometry":{"type":"LineString","coordinates":[[-9.1394,38.7139,11],[-9.1390,38.7141]]}},
          {"type":"Feature","properties":{"coordinateProperties":{"times":[["2026-11-14T09:24:20Z"],[]]}},
           "geometry":{"type":"MultiLineString","coordinates":[[[-9.1386,38.7143]],[[0,0]]]}},
          {"type":"Feature","properties":{"timestamp":1794648270},
           "geometry":{"type":"Point","coordinates":[-9.1382,38.7145]}},
          {"type":"Feature","properties":{"time":1794648280000},
           "geometry":{"type":"Point","coordinates":[-9.1378,38.7147]}},
          {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,1]}},
          {"type":"Feature","properties":{"coordTimes":["x"]},"geometry":{"type":"Polygon","coordinates":[]}}
        ]}"#;
        let points = parse(json.as_bytes(), SourceId(0)).unwrap();
        assert_eq!(points.len(), 5);
        assert_eq!(points[0].pos.ele, Some(11.0));
        assert_eq!(points[2].pos.lon, -9.1386);
        assert_eq!(
            points[3].time.to_string(),
            "2026-11-14T09:24:30Z",
            "Unix seconds"
        );
        assert_eq!(
            points[4].time.to_string(),
            "2026-11-14T09:24:40Z",
            "Unix milliseconds"
        );
    }

    #[test]
    fn refuses_json_that_is_not_geojson() {
        assert!(parse(b"[1,2,3]", SourceId(0)).is_err());
        assert!(parse(b"{\"type\":\"Topology\"}", SourceId(0)).is_err());
        assert!(parse(b"{\"type\":\"FeatureCollection\"", SourceId(0)).is_err());
    }
}
