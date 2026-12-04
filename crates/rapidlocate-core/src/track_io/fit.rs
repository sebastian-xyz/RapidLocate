//! FIT activities from sports watches and bike computers (Garmin, Wahoo, Coros, Suunto, …):
//! `record` messages with a timestamp and a position. Decoded by `fitparser`, which checks
//! both FIT checksums; a panic in the decoder becomes an error for this file.

use fitparser::Value;
use fitparser::profile::MesgNum;
use jiff::Timestamp;

use super::point;
use crate::guard::catch_panics;
use crate::model::{SourceId, TrackPoint};

pub(super) fn parse(bytes: &[u8], source: SourceId) -> Result<Vec<TrackPoint>, String> {
    let records = catch_panics(|| fitparser::from_bytes(bytes))?.map_err(|e| e.to_string())?;
    Ok(records
        .iter()
        .filter(|r| r.kind() == MesgNum::Record)
        .filter_map(|record| {
            let (mut time, mut lat, mut lon, mut altitude, mut enhanced) =
                (None, None, None, None, None);
            for field in record.fields() {
                let value = field.value();
                match field.name() {
                    "timestamp" => time = timestamp(value),
                    "position_lat" => lat = number(value).map(semicircles),
                    "position_long" => lon = number(value).map(semicircles),
                    "altitude" => altitude = number(value),
                    "enhanced_altitude" => enhanced = number(value),
                    _ => {}
                }
            }
            point(lat?, lon?, enhanced.or(altitude), time?, source)
        })
        .collect())
}

fn timestamp(value: &Value) -> Option<Timestamp> {
    match value {
        // fitparser's chrono value, read through its accessors (chrono is not ours to name).
        Value::Timestamp(t) => Timestamp::new(
            t.timestamp(),
            i32::try_from(t.timestamp_subsec_nanos()).ok()?,
        )
        .ok(),
        _ => None,
    }
}

fn number(value: &Value) -> Option<f64> {
    Some(match *value {
        Value::SInt8(v) => v.into(),
        Value::UInt8(v) | Value::UInt8z(v) | Value::Byte(v) => v.into(),
        Value::SInt16(v) => v.into(),
        Value::UInt16(v) | Value::UInt16z(v) => v.into(),
        Value::SInt32(v) => v.into(),
        Value::UInt32(v) | Value::UInt32z(v) => v.into(),
        Value::Float32(v) => v.into(),
        Value::Float64(v) => v,
        _ => return None,
    })
}

/// FIT stores angles as 2³¹ semicircles per 180°.
fn semicircles(value: f64) -> f64 {
    value * 180.0 / f64::from(1u32 << 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_records_with_position() {
        let fit = rapidlocate_testkit::fit(&[
            (1_794_648_240, 38.7139, -9.1394, Some(11.0)),
            (1_794_648_250, 38.7141, -9.1390, None),
        ]);
        let points = parse(&fit, SourceId(2)).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].time.to_string(), "2026-11-14T09:24:00Z");
        // Semicircles resolve to about 1 cm.
        assert!((points[0].pos.lat - 38.7139).abs() < 1e-7);
        assert!((points[1].pos.lon + 9.1390).abs() < 1e-7);
        assert_eq!(points[0].pos.ele, Some(11.0));
        assert_eq!(points[1].pos.ele, None, "invalid altitude means none");
    }

    #[test]
    fn refuses_damaged_files() {
        let mut fit = rapidlocate_testkit::fit(&[(1_794_648_240, 38.7139, -9.1394, Some(11.0))]);
        let last = fit.len() - 3;
        fit[last] ^= 0x55;
        assert!(parse(&fit, SourceId(0)).is_err(), "checksum");
        assert!(parse(b"\x0e\x20not a fit file", SourceId(0)).is_err());
    }
}
