//! Dawarich (self-hosted location history): the points of a time range, page by page.
//!
//! `GET /api/v1/points?start_at=…&end_at=…&page=…&per_page=…&order=asc` with the API key as
//! bearer token; pages are announced in `X-Total-Pages`. `GET /api/v1/health` needs no key.
//! Read from Dawarich's source (`Api::V1::PointsController`, `Api::PointSerializer`):
//! latitude and longitude come as strings, `timestamp` in Unix seconds, at most 10,000 points
//! per page.

use jiff::Timestamp;
use serde::Deserialize;

use super::Connection;
use crate::error::CoreError;
use crate::model::{GeoPoint, SourceId, TrackPoint};

const PER_PAGE: u32 = 10_000;
/// Two million points – years of one point every few seconds.
const MAX_PAGES: u32 = 200;
/// Concurrent page requests after page 1 reveals `X-Total-Pages`.
const PARALLEL_PAGES: usize = 4;
/// A page of 10,000 points is about 5 MB; anything far beyond is not a page.
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;

/// Reaches the server and checks the key, without scanning the full history.
pub async fn check(connection: &Connection, key: &str) -> Result<(), CoreError> {
    connection
        .get(connection.url("api/v1/health")?, None, 64 * 1024)
        .await?;
    let mut url = connection.url("api/v1/points")?;
    url.query_pairs_mut()
        .append_pair("start_at", "0")
        .append_pair("end_at", "0")
        .append_pair("per_page", "1")
        .append_pair("slim", "true");
    connection.get(url, Some(key), MAX_PAGE_BYTES).await?;
    Ok(())
}

async fn fetch_page(
    connection: &Connection,
    key: &str,
    start: Timestamp,
    end: Timestamp,
    page: u32,
    source: SourceId,
) -> Result<(reqwest::header::HeaderMap, Vec<TrackPoint>), CoreError> {
    let mut url = connection.url("api/v1/points")?;
    url.query_pairs_mut()
        .append_pair("start_at", &start.as_second().to_string())
        .append_pair("end_at", &end.as_second().to_string())
        .append_pair("page", &page.to_string())
        .append_pair("per_page", &PER_PAGE.to_string())
        .append_pair("order", "asc");
    let (headers, body) = connection.get(url, Some(key), MAX_PAGE_BYTES).await?;
    let read = parse_points(&body, source).map_err(|detail| connection.unavailable(detail))?;
    Ok((headers, read))
}

/// The points recorded between `start` and `end`.
pub async fn fetch_points(
    connection: &Connection,
    key: &str,
    start: Timestamp,
    end: Timestamp,
    source: SourceId,
) -> Result<Vec<TrackPoint>, CoreError> {
    let (headers, mut points) = fetch_page(connection, key, start, end, 1, source).await?;
    let total = headers
        .get("x-total-pages")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(1);
    if points.is_empty() || total <= 1 {
        return Ok(points);
    }
    if total > MAX_PAGES {
        return Err(connection.unavailable(format!(
            "more than {} points in this time range",
            PER_PAGE * MAX_PAGES
        )));
    }
    let remaining: Vec<u32> = (2..=total).collect();
    for chunk in remaining.chunks(PARALLEL_PAGES) {
        let p0 = fetch_page(connection, key, start, end, chunk[0], source);
        let p1 = async {
            if let Some(&page) = chunk.get(1) {
                Some(fetch_page(connection, key, start, end, page, source).await)
            } else {
                None
            }
        };
        let p2 = async {
            if let Some(&page) = chunk.get(2) {
                Some(fetch_page(connection, key, start, end, page, source).await)
            } else {
                None
            }
        };
        let p3 = async {
            if let Some(&page) = chunk.get(3) {
                Some(fetch_page(connection, key, start, end, page, source).await)
            } else {
                None
            }
        };
        let (r0, r1, r2, r3) = tokio::join!(p0, p1, p2, p3);
        let mut saw_empty = false;
        for res in [Some(r0), r1, r2, r3].into_iter().flatten() {
            let (_, read) = res?;
            if read.is_empty() {
                saw_empty = true;
            }
            points.extend(read);
        }
        if saw_empty {
            break;
        }
    }
    Ok(points)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Number {
    Float(f64),
    Text(String),
}

impl Number {
    fn value(&self) -> Option<f64> {
        match self {
            Number::Float(v) => Some(*v),
            Number::Text(t) => t.trim().parse().ok(),
        }
    }
}

#[derive(Deserialize)]
struct Point {
    latitude: Option<Number>,
    longitude: Option<Number>,
    timestamp: Option<i64>,
    altitude: Option<f64>,
    accuracy: Option<f64>,
}

/// One page of points; entries without position or time are skipped.
pub fn parse_points(bytes: &[u8], source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let points: Vec<Point> =
        serde_json::from_slice(bytes).map_err(|e| format!("unexpected answer: {e}"))?;
    Ok(points
        .into_iter()
        .filter_map(|p| {
            let lat = p.latitude?.value()?;
            let lon = p.longitude?.value()?;
            Some(TrackPoint {
                time: crate::time::from_secs(p.timestamp?)?,
                pos: GeoPoint::new(lat, lon, p.altitude.filter(|a| a.is_finite()))?,
                accuracy_m: p
                    .accuracy
                    .filter(|a| a.is_finite() && *a >= 0.0)
                    .map(|a| a as f32),
                source,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_points_as_dawarich_serialises_them() {
        let page = br#"[
          {"id":1,"latitude":"38.7139","longitude":"-9.1394","timestamp":1794648240,"altitude":11,
           "accuracy":5,"velocity":"1.2","battery":80,"country_name":"Portugal"},
          {"id":2,"latitude":38.7141,"longitude":-9.139,"timestamp":1794648250,"altitude":null},
          {"id":3,"latitude":null,"longitude":"-9.1386","timestamp":1794648260},
          {"id":4,"latitude":"95","longitude":"0","timestamp":1794648270}
        ]"#;
        let points = parse_points(page, SourceId(1)).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(
            (points[0].pos.lat, points[0].pos.ele, points[0].accuracy_m),
            (38.7139, Some(11.0), Some(5.0))
        );
        assert_eq!(points[1].time.to_string(), "2026-11-14T09:24:10Z");
        assert!(parse_points(b"{\"error\":\"x\"}", SourceId(0)).is_err());
    }
}
