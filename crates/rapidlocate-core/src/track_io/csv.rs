//! CSV exports of loggers and apps. Columns are found by their header (case and units
//! ignored): latitude (`lat`, `latitude`), longitude (`lon`, `lng`, `long`, `longitude`),
//! elevation (`ele`, `alt`, `altitude`, `elevation`, `height`) and either one time column
//! (`time`, `timestamp`, `datetime`, `utc`, …) or separate `date` and `time` columns.
//!
//! Separators `,`, `;` and tab; with `;` or tab a decimal comma is accepted. Coordinates may
//! carry a hemisphere letter (`22.643103N`, Columbus loggers). Times: ISO 8601, `YYYY/MM/DD`,
//! `DD.MM.YYYY`, `YYMMDD` + `HHMMSS`, or Unix seconds/milliseconds. A time without zone is
//! UTC, as GPS loggers record it.

use jiff::Timestamp;
use jiff::civil::{Date, Time};

use super::{parse_time, point};
use crate::model::{SourceId, TrackPoint};

#[derive(Default)]
struct Columns {
    lat: Option<usize>,
    lon: Option<usize>,
    ele: Option<usize>,
    datetime: Option<usize>,
    date: Option<usize>,
    time: Option<usize>,
}

pub(super) fn parse(text: &str, source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = lines.next().ok_or("empty file")?;
    let delimiter = [',', ';', '\t']
        .into_iter()
        .max_by_key(|d| header.matches(*d).count())
        .unwrap_or(',');
    let columns = columns(&split(header, delimiter));
    let (Some(lat), Some(lon)) = (columns.lat, columns.lon) else {
        return Err("no latitude and longitude columns found in the header".into());
    };
    if columns.datetime.is_none() && columns.time.is_none() {
        return Err("no time column found in the header".into());
    }
    let decimal_comma = delimiter != ',';
    let number = |text: &str| -> Option<f64> {
        let text = text.trim();
        if decimal_comma {
            text.replace(',', ".").parse().ok()
        } else {
            text.parse().ok()
        }
    };

    Ok(lines
        .filter_map(|line| {
            let fields = split(line, delimiter);
            let get = |i: Option<usize>| i.and_then(|i| fields.get(i)).map(String::as_str);
            let time = match (get(columns.datetime), get(columns.date), get(columns.time)) {
                (Some(dt), _, _) => datetime(dt)?,
                (None, Some(d), Some(t)) => {
                    crate::time::as_utc(date(d)?.to_datetime(time_of_day(t)?))?
                }
                (None, None, Some(t)) => datetime(t)?,
                _ => return None,
            };
            let lat = coordinate(get(Some(lat))?, ['N', 'S'], &number)?;
            let lon = coordinate(get(Some(lon))?, ['E', 'W'], &number)?;
            let ele = get(columns.ele).and_then(&number);
            point(lat, lon, ele, time, source)
        })
        .collect())
}

fn columns(header: &[String]) -> Columns {
    let mut c = Columns::default();
    for (i, raw) in header.iter().enumerate() {
        // "Latitude (deg)" → "latitude", "LATITUDE N/S" → "latitude n", "Höhe" stays "höhe"
        let name = raw.to_lowercase();
        let name = name.split(['(', '[', '/']).next().unwrap_or("");
        let words: Vec<&str> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let any = |list: &[&str]| words.iter().any(|w| list.contains(w));
        let is_date = any(&["date", "datum"]);
        let is_time = any(&["time", "zeit"]) || words.iter().any(|w| w.ends_with("time"));
        let slot = if any(&["datetime", "timestamp", "utc", "recorded"]) || (is_date && is_time) {
            &mut c.datetime
        } else if is_date {
            &mut c.date
        } else if is_time {
            &mut c.time
        } else if any(&["lat", "latitude", "breite", "breitengrad"]) {
            &mut c.lat
        } else if any(&[
            "lon",
            "lng",
            "long",
            "longitude",
            "länge",
            "laenge",
            "längengrad",
        ]) {
            &mut c.lon
        } else if any(&[
            "ele",
            "elevation",
            "alt",
            "altitude",
            "height",
            "höhe",
            "hoehe",
        ]) {
            &mut c.ele
        } else {
            continue;
        };
        slot.get_or_insert(i);
    }
    c
}

/// Fields of one line; double quotes group, `""` inside quotes is a quote.
fn split(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                if let Some(f) = fields.last_mut() {
                    f.push('"');
                }
            }
            '"' => quoted = !quoted,
            c if c == delimiter && !quoted => fields.push(String::new()),
            c => {
                if let Some(f) = fields.last_mut() {
                    f.push(c);
                }
            }
        }
    }
    fields.iter_mut().for_each(|f| *f = f.trim().to_string());
    fields
}

/// A number, optionally with a hemisphere letter in front or behind.
fn coordinate(
    text: &str,
    [plus, minus]: [char; 2],
    number: &dyn Fn(&str) -> Option<f64>,
) -> Option<f64> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    for (letter, sign) in [(plus, 1.0), (minus, -1.0)] {
        if let Some(rest) = upper
            .strip_suffix(letter)
            .or_else(|| upper.strip_prefix(letter))
        {
            return number(rest).map(|v| sign * v.abs());
        }
    }
    number(text)
}

fn datetime(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    if let Some(t) = parse_time(text) {
        return Some(t);
    }
    if let Ok(n) = text.parse::<f64>()
        && n.is_finite()
    {
        let ms = if n.abs() >= 1e11 { n } else { n * 1000.0 };
        if ms.is_finite() && ms >= i64::MIN as f64 && ms <= i64::MAX as f64 {
            return crate::time::from_millis(ms as i64);
        }
        return None;
    }
    // "14.11.2026 09:24:00"
    let (d, t) = text.split_once(' ')?;
    crate::time::as_utc(date(d)?.to_datetime(time_of_day(t)?))
}

fn date(text: &str) -> Option<Date> {
    let text = text.trim();
    ["%Y-%m-%d", "%Y/%m/%d", "%d.%m.%Y", "%y%m%d"]
        .iter()
        .find_map(|f| crate::time::parse_date(text, f))
}

fn time_of_day(text: &str) -> Option<Time> {
    let text = text.trim();
    ["%H:%M:%S%.f", "%H%M%S%.f", "%H:%M"]
        .iter()
        .find_map(|f| crate::time::parse_time(text, f))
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
    fn reads_a_plain_export() {
        let csv = "time,latitude,longitude,altitude (m)\n\
                   2026-11-14T09:24:00Z,38.7139,-9.1394,11\n\
                   2026-11-14 09:24:10,38.7141,-9.1390,\n\
                   not a time,38.7143,-9.1386,14\n";
        let points = parse(csv, SourceId(0)).unwrap();
        assert_eq!(times(&points), ["09:24:00", "09:24:10"]);
        assert_eq!(points[0].pos.ele, Some(11.0));
        assert_eq!(points[1].pos.ele, None);
    }

    #[test]
    fn reads_columbus_loggers() {
        let csv = "INDEX,TAG,DATE,TIME,LATITUDE N/S,LONGITUDE E/W,HEIGHT,SPEED,HEADING\n\
                   1,T,261114,092400,38.713900N,009.139400W,11,0,0\n\
                   2,T,261114,092410,38.714100N,009.139000W,13,4,90\n";
        let points = parse(csv, SourceId(0)).unwrap();
        assert_eq!(times(&points), ["09:24:00", "09:24:10"]);
        assert_eq!((points[0].pos.lat, points[0].pos.lon), (38.7139, -9.1394));
        assert_eq!(
            points[0].time.strftime("%Y-%m-%d").to_string(),
            "2026-11-14"
        );
    }

    #[test]
    fn reads_semicolons_decimal_commas_quotes_and_unix_times() {
        let csv = "\"Zeit; UTC\";Lat;Lng;Höhe\n\
                   1794648240;38,7139;-9,1394;11,5\n\
                   1794648250000;38,7141;-9,1390;12\n";
        let points = parse(csv, SourceId(0)).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].pos.lat, 38.7139);
        assert_eq!(
            points[0].time,
            points[1].time - jiff::SignedDuration::from_secs(10)
        );
    }

    #[test]
    fn explains_missing_columns() {
        assert!(
            parse("a,b,c\n1,2,3", SourceId(0))
                .unwrap_err()
                .contains("latitude")
        );
        assert!(
            parse("lat,lon\n1,2", SourceId(0))
                .unwrap_err()
                .contains("time")
        );
        assert!(parse("", SourceId(0)).is_err());
    }
}
