//! Dates and times with jiff (chrono is no longer maintained): the few
//! conversions the readers share.

use jiff::civil::{Date, DateTime, Time};
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// `text` in `format` (strftime syntax, `%.f` for optional fractions) as a date and time
/// without zone; the whole text must match.
pub fn parse_civil(text: &str, format: &str) -> Option<DateTime> {
    strtime::parse(format, text).ok()?.to_datetime().ok()
}

pub fn parse_date(text: &str, format: &str) -> Option<Date> {
    strtime::parse(format, text).ok()?.to_date().ok()
}

pub fn parse_time(text: &str, format: &str) -> Option<Time> {
    strtime::parse(format, text).ok()?.to_time().ok()
}

/// A date and time without zone taken as UTC.
pub fn as_utc(time: DateTime) -> Option<Timestamp> {
    time.to_zoned(TimeZone::UTC).ok().map(|z| z.timestamp())
}

/// An RFC 3339 / ISO 8601 instant with offset (`Z`, `+01:00`).
pub fn parse_instant(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

pub fn from_secs(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

pub fn from_millis(millis: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(millis).ok()
}

/// `to - from` in milliseconds.
pub fn millis_between(from: Timestamp, to: Timestamp) -> i64 {
    to.as_millisecond() - from.as_millisecond()
}

/// `time` moved by `delta`, `None` past the representable range.
pub fn shifted(time: Timestamp, delta: SignedDuration) -> Option<Timestamp> {
    time.checked_add(delta).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_formats_the_readers_use() {
        let t = parse_civil("2026-11-14T09:24:05.250", "%Y-%m-%dT%H:%M:%S%.f").unwrap();
        assert_eq!(t.to_string(), "2026-11-14T09:24:05.25");
        assert!(parse_civil("2026-11-14T09:24:05", "%Y-%m-%dT%H:%M:%S%.f").is_some());
        assert!(parse_civil("2026-11-14T09:24:05 trailing", "%Y-%m-%dT%H:%M:%S").is_none());
        assert_eq!(
            parse_date("14.11.2026", "%d.%m.%Y").unwrap().to_string(),
            "2026-11-14"
        );
        assert_eq!(
            parse_time("092405.5", "%H%M%S%.f").unwrap().to_string(),
            "09:24:05.5"
        );
        assert_eq!(as_utc(t).unwrap().to_string(), "2026-11-14T09:24:05.25Z");
        assert_eq!(
            parse_instant("2026-11-14T10:24:05+01:00").unwrap(),
            parse_instant("2026-11-14T09:24:05Z").unwrap()
        );
        assert_eq!(
            from_secs(1_794_648_000).unwrap().to_string(),
            "2026-11-14T09:20:00Z"
        );
    }
}
