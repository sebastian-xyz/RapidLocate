//! KML 2.2: `gx:Track` (Google Earth, Google location history, many apps) with `when` and
//! `gx:coord` pairs, and placemarks with a `TimeStamp` and a `Point`. Lines without times
//! (`LineString`) cannot be matched to photos and are ignored.

use jiff::Timestamp;
use quick_xml::Reader;
use quick_xml::events::Event;

use super::{parse_time, point};
use crate::model::{SourceId, TrackPoint};

/// Longitude, latitude, altitude.
type Coord = (f64, f64, Option<f64>);
/// The times and coordinates of a `gx:Track`, in document order.
type GxTrack = (Vec<Option<Timestamp>>, Vec<Option<Coord>>);

#[derive(Clone, Copy, PartialEq)]
enum Field {
    None,
    When,
    TrackCoord,
    PointCoordinates,
}

#[derive(Default)]
struct Placemark {
    in_timestamp: bool,
    in_point: bool,
    when: Option<Timestamp>,
    coord: Option<Coord>,
}

pub(super) fn parse(text: &str, source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut points = Vec::new();
    let mut seen_kml = false;
    let mut field = Field::None;
    // Inside a gx:Track: its times and coordinates, paired up at its end.
    let mut track: Option<GxTrack> = None;
    let mut placemark: Option<Placemark> = None;
    let mut depth: usize = 0;

    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("invalid XML at byte {}: {e}", reader.error_position()))?;
        match event {
            Event::Start(e) => {
                depth += 1;
                let name = e.local_name();
                field = match name.as_ref() {
                    "kml" => {
                        seen_kml = true;
                        Field::None
                    }
                    "Track" => {
                        track = Some((Vec::new(), Vec::new()));
                        Field::None
                    }
                    "Placemark" => {
                        placemark = Some(Placemark::default());
                        Field::None
                    }
                    "TimeStamp" => {
                        if let Some(p) = placemark.as_mut() {
                            p.in_timestamp = true;
                        }
                        Field::None
                    }
                    "Point" => {
                        if let Some(p) = placemark.as_mut() {
                            p.in_point = true;
                        }
                        Field::None
                    }
                    "when" if track.is_some() => {
                        if let Some((whens, _)) = track.as_mut() {
                            whens.push(None);
                        }
                        Field::When
                    }
                    "when" if placemark.as_ref().is_some_and(|p| p.in_timestamp) => Field::When,
                    "coord" if track.is_some() => {
                        if let Some((_, coords)) = track.as_mut() {
                            coords.push(None);
                        }
                        Field::TrackCoord
                    }
                    "coordinates" if placemark.as_ref().is_some_and(|p| p.in_point) => {
                        Field::PointCoordinates
                    }
                    _ => Field::None,
                };
            }
            Event::Empty(e) => match e.local_name().as_ref() {
                "kml" => seen_kml = true,
                // Keep positional alignment in gx:Track when a timestamp or coordinate is empty.
                "when" => {
                    if let Some((whens, _)) = track.as_mut() {
                        whens.push(None);
                    }
                }
                "coord" => {
                    if let Some((_, coords)) = track.as_mut() {
                        coords.push(None);
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                let value = t.xml10_content();
                let value = value.trim();
                match (field, track.as_mut()) {
                    (Field::When, Some((whens, _))) => {
                        if let Some(slot) = whens.last_mut() {
                            *slot = parse_time(value);
                        }
                    }
                    (Field::TrackCoord, Some((_, coords))) => {
                        if let Some(slot) = coords.last_mut() {
                            *slot = track_coord(value);
                        }
                    }
                    (Field::When, None) => {
                        if let Some(p) = placemark.as_mut() {
                            p.when = parse_time(value);
                        }
                    }
                    (Field::PointCoordinates, _) => {
                        if let Some(p) = placemark.as_mut() {
                            p.coord = point_coordinates(value);
                        }
                    }
                    _ => {}
                }
            }
            Event::End(e) => {
                depth = depth.saturating_sub(1);
                field = Field::None;
                match e.local_name().as_ref() {
                    "Track" => {
                        if let Some((whens, coords)) = track.take() {
                            points.extend(whens.into_iter().zip(coords).filter_map(
                                |(when, coord)| {
                                    let (lon, lat, ele) = coord?;
                                    point(lat, lon, ele, when?, source)
                                },
                            ));
                        }
                    }
                    "TimeStamp" => {
                        if let Some(p) = placemark.as_mut() {
                            p.in_timestamp = false;
                        }
                    }
                    "Point" => {
                        if let Some(p) = placemark.as_mut() {
                            p.in_point = false;
                        }
                    }
                    "Placemark" => {
                        if let Some(Placemark {
                            when: Some(when),
                            coord: Some((lon, lat, ele)),
                            ..
                        }) = placemark.take()
                        {
                            points.extend(point(lat, lon, ele, when, source));
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 {
        return Err("truncated XML: unclosed element".into());
    }
    if !seen_kml {
        return Err("not a KML file".into());
    }
    Ok(points)
}

/// `gx:coord`: "lon lat [alt]", separated by spaces.
fn track_coord(text: &str) -> Option<Coord> {
    let mut parts = text.split_whitespace();
    let lon = parts.next()?.parse().ok()?;
    let lat = parts.next()?.parse().ok()?;
    Some((lon, lat, parts.next().and_then(|a| a.parse().ok())))
}

/// `coordinates` of a Point: "lon,lat[,alt]"; only the first tuple counts.
fn point_coordinates(text: &str) -> Option<Coord> {
    let tuple = text.split_whitespace().next()?;
    let mut parts = tuple.split(',');
    let lon = parts.next()?.trim().parse().ok()?;
    let lat = parts.next()?.trim().parse().ok()?;
    Some((lon, lat, parts.next().and_then(|a| a.trim().parse().ok())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_google_tracks_and_timestamped_placemarks() {
        let kml = r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2" xmlns:gx="http://www.google.com/kml/ext/2.2">
<Document>
  <Placemark><name>Line without times</name>
    <LineString><coordinates>1,1 2,2</coordinates></LineString></Placemark>
  <Placemark><gx:Track>
    <when>2026-11-14T09:24:00Z</when><when>2026-11-14T09:24:10Z</when><when>bad</when>
    <gx:coord>-9.1394 38.7139 11</gx:coord><gx:coord>-9.1390 38.7141 13</gx:coord>
    <gx:coord>-9.1386 38.7143</gx:coord>
  </gx:Track></Placemark>
  <Placemark><TimeStamp><when>2026-11-14T10:24:20+01:00</when></TimeStamp>
    <Point><coordinates>-9.1386,38.7143,14</coordinates></Point></Placemark>
  <Placemark><Point><coordinates>0,0</coordinates></Point></Placemark>
</Document></kml>"#;
        let points = parse(kml, SourceId(1)).unwrap();
        assert_eq!(
            points.len(),
            3,
            "the bad time and the placemark without one are skipped"
        );
        assert_eq!(
            (points[0].pos.lat, points[0].pos.lon, points[0].pos.ele),
            (38.7139, -9.1394, Some(11.0))
        );
        assert_eq!(points[2].time.to_string(), "2026-11-14T09:24:20Z");
        assert_eq!(points[2].pos.ele, Some(14.0));
    }

    #[test]
    fn refuses_other_xml() {
        assert!(parse("<gpx/>", SourceId(0)).is_err());
        assert!(parse("<html><body/></html>", SourceId(0)).is_err());
        let unclosed = parse("<kml><Placemark>", SourceId(0));
        assert!(unclosed.is_err() || unclosed.unwrap().is_empty());
    }
}
