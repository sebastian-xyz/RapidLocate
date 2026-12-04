//! GPX 1.0/1.1 tracks.
//!
//! Track files are untrusted input: the size is limited, entities are never expanded (quick-xml
//! does not process DTDs) and malformed XML is an error, not a partial result.

use jiff::Timestamp;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::{parse_time, point};
use crate::model::{SourceId, TrackPoint};

/// Parses GPX from memory; the error is a technical detail for the message.
pub fn parse_gpx(bytes: &[u8], source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut points = Vec::new();
    let mut current: Option<Pending> = None;
    let mut field = Field::None;
    let mut seen_gpx = false;
    let mut depth: usize = 0;
    let mut trkpt_depth: Option<usize> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("invalid XML at byte {}: {e}", reader.error_position()))?;
        match event {
            Event::Start(e) => {
                depth += 1;
                let name = e.local_name();
                match name.as_ref() {
                    "gpx" => seen_gpx = true,
                    "trkpt" | "rtept" => {
                        current = Some(Pending::from_start(&e)?);
                        trkpt_depth = Some(depth);
                    }
                    "ele" if trkpt_depth == Some(depth - 1) => field = Field::Ele,
                    "time" if trkpt_depth == Some(depth - 1) => field = Field::Time,
                    _ => field = Field::None,
                }
            }
            Event::Empty(e) if e.local_name().as_ref() == "gpx" => seen_gpx = true,
            // An empty <trkpt/> has no time, so it is skipped like any point without one.
            Event::Text(t) => {
                if let Some(p) = current.as_mut() {
                    let value = t.xml10_content();
                    match field {
                        Field::Ele => p.ele = value.trim().parse().ok(),
                        Field::Time => p.time = parse_time(value.trim()),
                        Field::None => {}
                    }
                }
            }
            Event::End(e) => {
                field = Field::None;
                if matches!(e.local_name().as_ref(), "trkpt" | "rtept")
                    && trkpt_depth == Some(depth)
                {
                    trkpt_depth = None;
                    if let Some(p) = current.take()
                        && let Some(point) = p.finish(source)
                    {
                        points.push(point);
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 {
        return Err("truncated XML: unclosed element".into());
    }
    if !seen_gpx {
        return Err("not a GPX file".into());
    }
    if points.is_empty() {
        return Err("no track points with a time".into());
    }
    Ok(points)
}

#[derive(Clone, Copy)]
enum Field {
    None,
    Ele,
    Time,
}

struct Pending {
    lat: f64,
    lon: f64,
    ele: Option<f64>,
    time: Option<Timestamp>,
}

impl Pending {
    fn from_start(e: &BytesStart) -> Result<Self, String> {
        let coord = |name: &str| -> Result<f64, String> {
            let attr = e
                .try_get_attribute(name)
                .map_err(|err| err.to_string())?
                .ok_or_else(|| format!("track point without {name}"))?;
            attr.value
                .trim()
                .parse()
                .map_err(|_| format!("invalid {name}: {}", attr.value))
        };
        Ok(Pending {
            lat: coord("lat")?,
            lon: coord("lon")?,
            ele: None,
            time: None,
        })
    }

    fn finish(self, source: SourceId) -> Option<TrackPoint> {
        point(self.lat, self.lon, self.ele, self.time?, source)
    }
}

#[cfg(test)]
pub(in crate::track_io) mod tests {
    use super::*;

    pub(in crate::track_io) const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <metadata><time>2020-01-01T00:00:00Z</time></metadata>
  <wpt lat="1" lon="1"><time>2020-01-01T00:00:00Z</time></wpt>
  <trk><name>Lisbon &amp; back</name><trkseg>
    <trkpt lat="38.7139" lon="-9.1394"><ele>12.5</ele><time>2026-11-14T09:24:00Z</time></trkpt>
    <trkpt lat="38.7141" lon="-9.1390"><time>2026-11-14T10:24:10+01:00</time><ele>13</ele></trkpt>
    <trkpt lat="38.7143" lon="-9.1386"><ele>14</ele></trkpt>
    <trkpt lat="38.7145" lon="-9.1382"><time>2026-11-14T09:24:20.500</time></trkpt>
    <trkpt lat="0" lon="0"><time>2026-11-14T09:24:30Z</time></trkpt>
  </trkseg></trk>
</gpx>"#;

    #[test]
    fn reads_timestamped_track_points() {
        let points = parse_gpx(SAMPLE.as_bytes(), SourceId(3)).unwrap();
        // The waypoint, the point without time and the 0/0 point are not part of the track.
        assert_eq!(points.len(), 3);
        assert_eq!(points[0].pos.ele, Some(12.5));
        assert_eq!(points[0].time.to_string(), "2026-11-14T09:24:00Z");
        assert_eq!(points[1].time.to_string(), "2026-11-14T09:24:10Z");
        assert_eq!(points[1].pos.ele, Some(13.0));
        assert_eq!(points[2].time.subsec_millisecond(), 500);
        assert_eq!(points[2].pos.ele, None);
        assert!(points.iter().all(|p| p.source == SourceId(3)));
    }

    #[test]
    fn accepts_prefixed_gpx_10_and_a_bom() {
        let gpx = "\u{feff}<g:gpx xmlns:g=\"http://www.topografix.com/GPX/1/0\"><g:trk><g:trkseg>\
                   <g:trkpt lat=\"1.5\" lon=\"2.5\"><g:time>2026-01-01T00:00:00Z</g:time></g:trkpt>\
                   </g:trkseg></g:trk></g:gpx>";
        assert_eq!(parse_gpx(gpx.as_bytes(), SourceId(0)).unwrap().len(), 1);
    }

    #[test]
    fn rejects_broken_or_foreign_files() {
        assert!(
            parse_gpx(
                b"<gpx><trk><trkseg><trkpt lat=\"1\" lon=\"2\">",
                SourceId(0)
            )
            .is_err()
        );
        assert!(
            parse_gpx(b"<kml/>", SourceId(0))
                .unwrap_err()
                .contains("not a GPX")
        );
        assert!(
            parse_gpx(b"<gpx/>", SourceId(0))
                .unwrap_err()
                .contains("no track points")
        );
        assert!(parse_gpx(b"<gpx><trkpt lat=\"x\" lon=\"2\"/></gpx>", SourceId(0)).is_err());
        assert!(parse_gpx(&[0xff, 0xfe, 0x00], SourceId(0)).is_err());
    }

    #[test]
    fn never_expands_entities() {
        // A classic "billion laughs" and an external entity: neither may be expanded.
        let gpx = r#"<?xml version="1.0"?>
<!DOCTYPE gpx [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
  <!ENTITY ext SYSTEM "file:///etc/passwd">]>
<gpx><trk><trkseg><trkpt lat="1" lon="2"><name>&b;&ext;</name><time>2026-01-01T00:00:00Z</time></trkpt></trkseg></trk></gpx>"#;
        let points = parse_gpx(gpx.as_bytes(), SourceId(0)).unwrap();
        assert_eq!(points.len(), 1);
    }

    #[test]
    fn truncated_input_never_panics() {
        for len in 0..SAMPLE.len() {
            if SAMPLE.is_char_boundary(len) {
                let _ = parse_gpx(&SAMPLE.as_bytes()[..len], SourceId(0));
            }
        }
    }
}
