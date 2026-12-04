//! NMEA 0183 logs from GPS receivers: `RMC` sentences give time, date and position (only
//! those with status `A`, valid), `GGA` at the same second adds the altitude. Any talker
//! (`GP`, `GN`, `GL`, `GA`, `BD`). A sentence with a wrong checksum is skipped.

use std::collections::HashMap;

use jiff::civil::{Date, Time};

use super::point;
use crate::model::{SourceId, TrackPoint};

pub(super) fn parse(text: &str, source: SourceId) -> Result<Vec<TrackPoint>, String> {
    struct Fix {
        date: Date,
        time: Time,
        lat: f64,
        lon: f64,
    }
    let mut fixes = Vec::new();
    // Altitude by the time of day it was measured (GGA has no date).
    let mut altitudes: HashMap<Time, f64> = HashMap::new();
    let mut sentences = 0usize;
    for line in text.lines() {
        let Some(start) = line.find('$') else {
            continue;
        };
        let Some(fields) = checked(&line[start + 1..]) else {
            continue;
        };
        sentences += 1;
        let kind = fields.first().map_or("", |f| f.get(2..).unwrap_or(""));
        let field = |i: usize| fields.get(i).copied().unwrap_or("");
        match kind {
            "RMC" if field(2) == "A" => {
                let parsed = (|| {
                    Some(Fix {
                        time: time_of_day(field(1))?,
                        lat: coordinate(field(3), field(4))?,
                        lon: coordinate(field(5), field(6))?,
                        date: crate::time::parse_date(field(9), "%d%m%y")?,
                    })
                })();
                fixes.extend(parsed);
            }
            "GGA" if !matches!(field(6), "" | "0") => {
                if let (Some(time), Ok(alt)) = (time_of_day(field(1)), field(9).parse::<f64>()) {
                    altitudes.insert(time, alt);
                }
            }
            _ => {}
        }
    }
    if sentences == 0 {
        return Err("no NMEA sentences".into());
    }
    if fixes.is_empty() && !altitudes.is_empty() {
        return Err("no RMC sentences: positions without a date cannot be used".into());
    }
    Ok(fixes
        .into_iter()
        .filter_map(|f| {
            let ele = altitudes.get(&f.time).copied();
            point(
                f.lat,
                f.lon,
                ele,
                crate::time::as_utc(f.date.to_datetime(f.time))?,
                source,
            )
        })
        .collect())
}

/// The fields of a sentence without `$`, if its checksum (when present) is right.
fn checked(body: &str) -> Option<Vec<&str>> {
    let (data, checksum) = match body.split_once('*') {
        Some((data, sum)) => (data, Some(sum.trim())),
        None => (body.trim_end(), None),
    };
    if let Some(sum) = checksum {
        let expected = u8::from_str_radix(sum.get(..2)?, 16).ok()?;
        if data.bytes().fold(0u8, |x, b| x ^ b) != expected {
            return None;
        }
    }
    Some(data.split(',').collect())
}

/// `hhmmss` or `hhmmss.sss`.
fn time_of_day(text: &str) -> Option<Time> {
    crate::time::parse_time(text, "%H%M%S%.f")
}

/// `ddmm.mmmm` / `dddmm.mmmm` with hemisphere `N`/`S`/`E`/`W`.
fn coordinate(value: &str, hemisphere: &str) -> Option<f64> {
    let dot = value.find('.').unwrap_or(value.len());
    let degrees: f64 = value.get(..dot.checked_sub(2)?)?.parse().ok()?;
    let minutes: f64 = value.get(dot - 2..)?.parse().ok()?;
    if !(0.0..60.0).contains(&minutes) {
        return None;
    }
    let decimal = degrees + minutes / 60.0;
    match hemisphere {
        "N" | "E" => Some(decimal),
        "S" | "W" => Some(-decimal),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Appends the right checksum.
    fn sentence(body: &str) -> String {
        let sum = body.bytes().fold(0u8, |x, b| x ^ b);
        format!("${body}*{sum:02X}")
    }

    #[test]
    fn reads_rmc_with_altitude_from_gga() {
        let log = [
            sentence("GPGGA,092400.00,3842.834,N,00908.364,W,1,08,0.9,11.0,M,46.9,M,,"),
            sentence("GNRMC,092400.00,A,3842.834,N,00908.364,W,0.1,,141126,,,A"),
            sentence("GNRMC,092410.00,V,3842.846,N,00908.340,W,0.1,,141126,,,N"),
            "$GNRMC,092420.00,A,3842.858,N,00908.316,W,0.1,,141126,,,A*00".to_string(),
            sentence("GNRMC,092430,A,3342.858,S,01808.316,E,0.1,,141126,,,A"),
            "garbage line".to_string(),
        ]
        .join("\r\n");
        let points = parse(&log, SourceId(0)).unwrap();
        assert_eq!(
            points.len(),
            2,
            "status V and the wrong checksum are skipped"
        );
        assert!((points[0].pos.lat - 38.7139).abs() < 1e-9);
        assert!((points[0].pos.lon + 9.1394).abs() < 1e-9);
        assert_eq!(points[0].pos.ele, Some(11.0));
        assert_eq!(points[0].time.to_string(), "2026-11-14T09:24:00Z");
        assert!(
            points[1].pos.lat < 0.0 && points[1].pos.lon > 0.0,
            "south and east"
        );
    }

    #[test]
    fn explains_logs_it_cannot_use() {
        let only_gga = sentence("GPGGA,092400,3842.834,N,00908.364,W,1,08,0.9,11.0,M,,M,,");
        assert!(parse(&only_gga, SourceId(0)).unwrap_err().contains("RMC"));
        assert!(parse("no sentences here", SourceId(0)).is_err());
        assert_eq!(coordinate("3860.0", "N"), None, "60 minutes");
        assert_eq!(coordinate("12", "N"), None);
    }
}
