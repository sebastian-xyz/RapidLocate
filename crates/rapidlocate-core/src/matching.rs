//! Finding a photo's position on the track: binary search for the two points around the
//! capture time, linear interpolation between them, and limits that refuse guesses across
//! long gaps.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::clock::{self, ClockCorrection, TimeIssue};
use crate::geo;
use crate::media::PhotoMetadata;
use crate::model::{Assignment, Confidence, Origin, TrackFit};
use crate::track::{Bracket, Track};

/// Limits for interpolation. Missing fields in stored sessions take the defaults.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct MatchSettings {
    /// Longest gap between two track points that is interpolated across.
    pub max_gap_s: u32,
    /// Largest distance between two track points that is interpolated across.
    pub max_distance_m: f64,
    /// Two points closer than this count as standing still …
    pub stationary_radius_m: f64,
    /// … and are interpolated across gaps up to this long (a lunch break, a night in a hotel).
    pub max_stationary_gap_s: u32,
    /// How long before the first or after the last point a photo still gets that point.
    pub max_outside_s: u32,
    /// Camera zone for photos that do not store one, in minutes east of UTC.
    /// The app sets the system zone; the CLI leaves it empty and reports "noTimeZone".
    pub fallback_utc_offset_minutes: Option<i32>,
}

impl Default for MatchSettings {
    fn default() -> Self {
        MatchSettings {
            max_gap_s: 30 * 60,
            max_distance_m: 5_000.0,
            stationary_radius_m: 100.0,
            max_stationary_gap_s: 12 * 3600,
            max_outside_s: 120,
            fallback_utc_offset_minutes: None,
        }
    }
}

/// Why a photo got no position from the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NoMatch {
    NoCaptureTime,
    NoTimeZone,
    NoTrack,
    /// Too far before the first or after the last track point.
    OutsideTrack,
    /// The track points around the photo are too far apart in time or space.
    GapTooLarge,
}

impl From<TimeIssue> for NoMatch {
    fn from(issue: TimeIssue) -> Self {
        match issue {
            TimeIssue::NoCaptureTime => NoMatch::NoCaptureTime,
            TimeIssue::NoTimeZone => NoMatch::NoTimeZone,
        }
    }
}

/// The position for a photo: the one already in the file if `keep_existing`, else the track.
pub fn assign(
    meta: &PhotoMetadata,
    track: &Track,
    corrections: &[ClockCorrection],
    settings: &MatchSettings,
    keep_existing: bool,
) -> Result<Assignment, NoMatch> {
    if keep_existing && let Some(pos) = meta.gps {
        return Ok(Assignment {
            pos,
            origin: Origin::Existing,
            confidence: Confidence::High,
        });
    }
    let utc = clock::capture_utc(meta, corrections, settings.fallback_utc_offset_minutes)?;
    locate(track, utc, settings)
}

/// The position on `track` at instant `utc`.
pub fn locate(
    track: &Track,
    utc: Timestamp,
    settings: &MatchSettings,
) -> Result<Assignment, NoMatch> {
    let t = utc.as_millisecond();
    let points = track.points();
    match track.bracket(t) {
        Bracket::Empty => Err(NoMatch::NoTrack),
        Bracket::At(i) => Ok(from_track(points[i].pos, 0, Some(0.0))),
        Bracket::Between(i) => {
            let (a, b) = (&points[i], &points[i + 1]);
            let (ta, tb) = (track.time_ms(i), track.time_ms(i + 1));
            let gap_s = seconds(tb - ta);
            let distance = geo::distance_m(&a.pos, &b.pos);
            let moving_ok = gap_s <= settings.max_gap_s && distance <= settings.max_distance_m;
            let resting_ok =
                distance <= settings.stationary_radius_m && gap_s <= settings.max_stationary_gap_s;
            if !(moving_ok || resting_ok) {
                return Err(NoMatch::GapTooLarge);
            }
            let fraction = (t - ta) as f64 / (tb - ta) as f64;
            Ok(from_track(
                geo::interpolate(&a.pos, &b.pos, fraction),
                gap_s,
                Some(distance),
            ))
        }
        Bracket::Before | Bracket::After => {
            let end = if t < track.time_ms(0) {
                0
            } else {
                points.len() - 1
            };
            let gap_s = seconds((t - track.time_ms(end)).abs());
            if gap_s > settings.max_outside_s {
                return Err(NoMatch::OutsideTrack);
            }
            Ok(from_track(points[end].pos, gap_s, None))
        }
    }
}

fn from_track(pos: crate::model::GeoPoint, gap_s: u32, distance_m: Option<f64>) -> Assignment {
    Assignment {
        pos,
        origin: Origin::Track(TrackFit { gap_s, distance_m }),
        confidence: confidence(gap_s, distance_m),
    }
}

/// Whole seconds, rounded up, saturating.
fn seconds(ms: i64) -> u32 {
    u32::try_from((ms + 999) / 1000).unwrap_or(u32::MAX)
}

/// Close points in time or space pin the photo down; the thresholds are a few GPS
/// accuracies and a few minutes of walking.
fn confidence(gap_s: u32, distance_m: Option<f64>) -> Confidence {
    let near = |limit: f64| distance_m.is_some_and(|d| d <= limit);
    if gap_s <= 15 || near(25.0) {
        Confidence::High
    } else if gap_s <= 120 || near(250.0) {
        Confidence::Medium
    } else {
        Confidence::Low
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{GeoPoint, SourceId, TrackPoint};
    use crate::track::tests::point;
    use proptest::prelude::*;

    fn at(secs: i64) -> Timestamp {
        crate::time::from_secs(secs).unwrap()
    }

    /// Points `step` seconds apart, moving north by `meters_per_step`.
    fn straight_track(n: usize, step: i64, meters_per_step: f64) -> Track {
        let deg = meters_per_step / 111_195.0;
        Track::new(
            (0..n)
                .map(|i| point(i as i64 * step, 10.0 + i as f64 * deg, 0))
                .collect(),
        )
    }

    #[test]
    fn interpolates_between_points() {
        let track = straight_track(3, 10, 20.0);
        let a = locate(&track, at(15), &MatchSettings::default()).unwrap();
        let expected = 10.0 + 1.5 * 20.0 / 111_195.0;
        assert!((a.pos.lat - expected).abs() < 1e-12);
        assert_eq!(a.confidence, Confidence::High);
        assert!(matches!(
            a.origin,
            Origin::Track(TrackFit { gap_s: 10, .. })
        ));
    }

    #[test]
    fn exact_hit_and_ends() {
        let track = straight_track(3, 10, 20.0);
        let s = MatchSettings::default();
        assert_eq!(
            locate(&track, at(10), &s).unwrap().pos,
            track.points()[1].pos
        );
        let before = locate(&track, at(-60), &s).unwrap();
        assert_eq!(before.pos, track.points()[0].pos);
        assert_eq!(before.confidence, Confidence::Medium);
        assert_eq!(locate(&track, at(20 + 121), &s), Err(NoMatch::OutsideTrack));
        assert_eq!(locate(&Track::default(), at(0), &s), Err(NoMatch::NoTrack));
    }

    #[test]
    fn refuses_long_moving_gaps_but_bridges_standing_still() {
        let s = MatchSettings::default();
        // 1 h without points while driving 40 km: no guess.
        let driving = Track::new(vec![point(0, 10.0, 0), point(3600, 10.36, 0)]);
        assert_eq!(locate(&driving, at(1800), &s), Err(NoMatch::GapTooLarge));
        // 3 h at the same café: fine.
        let resting = Track::new(vec![point(0, 10.0, 0), point(3 * 3600, 10.0003, 0)]);
        assert!(locate(&resting, at(3600), &s).is_ok());
    }

    #[test]
    fn confidence_falls_with_gap_and_distance() {
        assert_eq!(confidence(5, Some(900.0)), Confidence::High);
        assert_eq!(confidence(600, Some(10.0)), Confidence::High);
        assert_eq!(confidence(60, Some(900.0)), Confidence::Medium);
        assert_eq!(confidence(600, Some(200.0)), Confidence::Medium);
        assert_eq!(confidence(600, Some(900.0)), Confidence::Low);
        assert_eq!(confidence(600, None), Confidence::Low);
    }

    #[test]
    fn keeps_existing_position_only_when_asked() {
        let track = straight_track(3, 10, 20.0);
        let existing = GeoPoint::new(50.0, 8.0, None).unwrap();
        let meta = PhotoMetadata {
            captured_local: Some(at(15).to_zoned(jiff::tz::TimeZone::UTC).datetime()),
            utc_offset_minutes: Some(0),
            camera: None,
            gps: Some(existing),
            gps_time: None,
        };
        let s = MatchSettings::default();
        let kept = assign(&meta, &track, &[], &s, true).unwrap();
        assert_eq!((kept.pos, kept.origin), (existing, Origin::Existing));
        let replaced = assign(&meta, &track, &[], &s, false).unwrap();
        assert!(matches!(replaced.origin, Origin::Track(_)));
        let no_zone = PhotoMetadata {
            utc_offset_minutes: None,
            ..meta
        };
        assert_eq!(
            assign(&no_zone, &track, &[], &s, false),
            Err(NoMatch::NoTimeZone)
        );
    }

    #[test]
    fn ten_thousand_photos_in_well_under_a_second() {
        // A day at one point per second, photos spread over it.
        let track = straight_track(86_400, 1, 1.5);
        let s = MatchSettings::default();
        let start = std::time::Instant::now();
        let found = (0..10_000)
            .filter(|i| locate(&track, at(i * 8 + 3), &s).is_ok())
            .count();
        assert_eq!(found, 10_000);
        // Generous for unoptimised test builds on slow CI machines; release is far faster.
        assert!(start.elapsed().as_millis() < 1000, "{:?}", start.elapsed());
    }

    proptest! {
        /// The position always lies between the two neighbouring points.
        #[test]
        fn position_lies_between_neighbours(
            lats in prop::collection::vec(-60.0f64..60.0, 2..50),
            step in 1i64..120,
            offset in 0.0f64..1.0,
        ) {
            let points: Vec<TrackPoint> = lats.iter().enumerate().map(|(i, &lat)| TrackPoint {
                time: at(i as i64 * step),
                pos: GeoPoint::new(lat, 5.0 + lat / 10.0, None).unwrap(),
                accuracy_m: None,
                source: SourceId(0),
            }).collect();
            let track = Track::new(points);
            let span_ms = (lats.len() as i64 - 1) * step * 1000;
            let t = (span_ms as f64 * offset) as i64;
            let unlimited = MatchSettings { max_gap_s: u32::MAX, max_distance_m: f64::MAX, ..Default::default() };
            let a = locate(&track, crate::time::from_millis(t).unwrap(), &unlimited).unwrap();
            let i = usize::try_from(t / (step * 1000)).unwrap().min(lats.len() - 2);
            let (lo, hi) = if lats[i] < lats[i + 1] { (lats[i], lats[i + 1]) } else { (lats[i + 1], lats[i]) };
            prop_assert!(a.pos.lat >= lo - 1e-9 && a.pos.lat <= hi + 1e-9, "{} not in {lo}..{hi}", a.pos.lat);
        }
    }
}
