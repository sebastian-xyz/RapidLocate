//! The time zone at a position, offline: zone boundaries from timezone-boundary-builder
//! (ODbL-1.0, bundled through tzf-rs), offsets from the IANA database (bundled with jiff). Used to
//! write capture times with the zone of the place where the photo was taken.

use std::sync::OnceLock;

use jiff::Timestamp;
use jiff::Zoned;
use jiff::tz::TimeZone;

use crate::model::GeoPoint;

/// Loaded on first use (some 60 ms), then kept.
fn finder() -> &'static tzf_rs::DefaultFinder {
    static FINDER: OnceLock<tzf_rs::DefaultFinder> = OnceLock::new();
    FINDER.get_or_init(tzf_rs::DefaultFinder::new)
}

/// The IANA zone at `pos`, e.g. `Europe/Lisbon`; at sea the nautical zones (`Etc/GMT+1`).
pub fn zone_at(pos: &GeoPoint) -> Option<TimeZone> {
    let name = finder().get_tz_name(pos.lon, pos.lat);
    if name.is_empty() {
        return None;
    }
    TimeZone::get(name).ok()
}

/// The local time at `pos` at the instant `utc`, with its offset.
pub fn local_time(pos: &GeoPoint, utc: Timestamp) -> Option<Zoned> {
    Some(utc.to_zoned(zone_at(pos)?))
}

/// `2026-11-14T10:24:05+00:00`, as XMP dates are written.
pub fn xmp_date(time: &Zoned) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(lat: f64, lon: f64) -> GeoPoint {
        GeoPoint::new(lat, lon, None).unwrap()
    }

    #[test]
    fn finds_zones_and_their_offsets_with_daylight_saving() {
        let name = |pos| zone_at(&pos).and_then(|z: TimeZone| z.iana_name().map(str::to_string));
        assert_eq!(name(at(38.71, -9.14)).as_deref(), Some("Europe/Lisbon"));
        assert_eq!(name(at(52.52, 13.40)).as_deref(), Some("Europe/Berlin"));
        let winter = Timestamp::from_second(1_794_648_000).unwrap(); // 14 Nov 2026
        let summer = Timestamp::from_second(1_784_000_000).unwrap(); // July 2026
        let berlin = at(52.52, 13.40);
        assert_eq!(
            xmp_date(&local_time(&berlin, winter).unwrap()),
            "2026-11-14T10:20:00+01:00"
        );
        let offset = |pos: &GeoPoint, t| local_time(pos, t).unwrap().offset().seconds();
        assert_eq!(offset(&berlin, summer), 7200);
        assert_eq!(
            offset(&at(-33.87, 151.21), winter),
            11 * 3600,
            "Sydney in its summer"
        );
    }

    #[test]
    fn the_open_sea_has_nautical_zones() {
        let mid_atlantic = zone_at(&at(30.0, -40.0)).unwrap();
        let name = mid_atlantic.iana_name().unwrap_or_default();
        assert!(name.starts_with("Etc/GMT"), "{name}");
    }
}
