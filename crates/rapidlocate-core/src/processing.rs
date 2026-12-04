//! Cleaning a track before matching: dropping inaccurate points and single jumps, smoothing,
//! and pinning stays to one spot. Each source is processed on its own, so a phone and a
//! watch recorded side by side never count as jumps between each other. The raw points are
//! kept by the caller, so changing the settings never needs the files again.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use jiff::SignedDuration;

use crate::coverage::{self, Span};
use crate::geo::distance_m;
use crate::matching::MatchSettings;
use crate::model::{GeoPoint, SourceId, TrackPoint};
use crate::track::Track;

/// How tracks are cleaned. Every step can be switched off with 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct TrackProcessing {
    /// Points whose reported accuracy is worse than this are dropped (metres). Points without
    /// an accuracy are kept.
    pub max_accuracy_m: u32,
    /// A single point that would need a jump faster than this, there and back, is dropped
    /// (km/h). Steady fast travel, a flight say, is kept.
    pub max_speed_kmh: u32,
    /// Each position becomes the mean of the positions within this many seconds around it.
    pub smoothing_s: u32,
    /// Where the track stays within this radius (metres) for at least [`Self::stay_min_s`],
    /// all its points get the stay's centre, so photos taken there share one position.
    pub stay_radius_m: u32,
    pub stay_min_s: u32,
}

impl Default for TrackProcessing {
    fn default() -> Self {
        TrackProcessing {
            max_accuracy_m: 100,
            max_speed_kmh: 300,
            smoothing_s: 0,
            stay_radius_m: 25,
            stay_min_s: 180,
        }
    }
}

impl TrackProcessing {
    /// Everything off: the points as recorded.
    pub const RAW: TrackProcessing = TrackProcessing {
        max_accuracy_m: 0,
        max_speed_kmh: 0,
        smoothing_s: 0,
        stay_radius_m: 0,
        stay_min_s: 0,
    };

    /// The limits of the settings screen; anything else is refused.
    pub fn is_valid(&self) -> bool {
        self.max_accuracy_m <= 10_000
            && self.max_speed_kmh <= 5_000
            && self.smoothing_s <= 600
            && self.stay_radius_m <= 1_000
            && self.stay_min_s <= 24 * 3600
    }
}

/// What processing changed, for the settings preview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProcessingStats {
    pub inaccurate: u32,
    pub jumps: u32,
    pub stays: u32,
    /// Points moved to the centre of a stay.
    pub stay_points: u32,
    /// Points left out because a source of higher priority covers their time.
    pub overridden: u32,
}

/// The track to match against, and what went into it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Built {
    pub track: Track,
    pub stats: ProcessingStats,
    /// When each source has points (after cleaning), by source id; disabled sources too, so
    /// the timeline can show what switching them on would add.
    pub coverage: Vec<Vec<Span>>,
}

/// Builds the track from raw points: each source cleaned with `settings`, then merged by
/// priority (a lower source id wins where both have points). Sources in `disabled` are
/// cleaned for their coverage but left out of the track.
pub fn build(raw: &[TrackPoint], settings: &TrackProcessing, disabled: &[SourceId]) -> Built {
    let (points, mut stats) = process(raw, settings);
    let sources = raw
        .iter()
        .map(|p| usize::from(p.source.0) + 1)
        .max()
        .unwrap_or(0);
    let max_gap = SignedDuration::from_secs(i64::from(MatchSettings::default().max_gap_s));
    let coverage = coverage::by_source(&points, sources, max_gap);
    let mut enabled = coverage.clone();
    for id in disabled {
        if let Some(c) = enabled.get_mut(usize::from(id.0)) {
            c.clear();
        }
    }
    let points: Vec<TrackPoint> = points
        .into_iter()
        .filter(|p| !disabled.contains(&p.source))
        .collect();
    let (points, overridden) = coverage::merge_by_priority(points, &enabled);
    stats.overridden = count(overridden);
    Built {
        track: Track::new(points),
        stats,
        coverage,
    }
}

/// Cleans the points of every source on its own; the result keeps each source's time order,
/// not the order across sources ([`crate::track::Track::new`] sorts).
pub fn process(
    points: &[TrackPoint],
    settings: &TrackProcessing,
) -> (Vec<TrackPoint>, ProcessingStats) {
    let mut sorted = points.to_vec();
    sorted.sort_by_key(|p| (p.source, p.time));
    let mut stats = ProcessingStats::default();
    let mut out = Vec::with_capacity(sorted.len());
    for source in sorted.chunk_by(|a, b| a.source == b.source) {
        out.extend(process_source(source, settings, &mut stats));
    }
    (out, stats)
}

fn process_source(
    points: &[TrackPoint],
    settings: &TrackProcessing,
    stats: &mut ProcessingStats,
) -> Vec<TrackPoint> {
    let limit = f64::from(settings.max_accuracy_m);
    let accurate: Vec<TrackPoint> = if settings.max_accuracy_m == 0 {
        points.to_vec()
    } else {
        points
            .iter()
            .filter(|p| p.accuracy_m.is_none_or(|a| f64::from(a) <= limit))
            .copied()
            .collect()
    };
    stats.inaccurate += count(points.len() - accurate.len());

    let mut kept = if settings.max_speed_kmh == 0 {
        accurate
    } else {
        let before = accurate.len();
        let kept = drop_jumps(&accurate, f64::from(settings.max_speed_kmh) / 3.6);
        stats.jumps += count(before - kept.len());
        kept
    };
    if settings.smoothing_s > 0 {
        smooth(&mut kept, i64::from(settings.smoothing_s) * 1000);
    }
    if settings.stay_radius_m > 0 && settings.stay_min_s > 0 {
        pin_stays(
            &mut kept,
            f64::from(settings.stay_radius_m),
            i64::from(settings.stay_min_s) * 1000,
            stats,
        );
    }
    kept
}

/// Metres per second between two points; at least one second apart, so points recorded in
/// the same second do not make up enormous speeds.
fn speed(a: &TrackPoint, b: &TrackPoint) -> f64 {
    let ms = crate::time::millis_between(a.time, b.time).abs().max(1000);
    distance_m(&a.pos, &b.pos) / (ms as f64 / 1000.0)
}

/// Drops points that are too fast to reach and too fast to leave, while their neighbours are
/// within reach of each other: the jump of a bad fix, not a journey.
fn drop_jumps(points: &[TrackPoint], max_mps: f64) -> Vec<TrackPoint> {
    let fast = |a: &TrackPoint, b: &TrackPoint| speed(a, b) > max_mps;
    let mut kept: Vec<TrackPoint> = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        let next = points.get(i + 1);
        let jump = match (kept.last(), next) {
            (Some(prev), Some(next)) => fast(prev, p) && fast(p, next) && !fast(prev, next),
            // The first point: the two after it agree with each other but not with it.
            (None, Some(next)) => points
                .get(i + 2)
                .is_some_and(|after| fast(p, next) && fast(p, after) && !fast(next, after)),
            // The last point: it leaves a stretch that was consistent so far.
            (Some(prev), None) => {
                kept.len() >= 2 && fast(prev, p) && !fast(&kept[kept.len() - 2], prev)
            }
            (None, None) => false,
        };
        if !jump {
            kept.push(*p);
        }
    }
    kept
}

/// Replaces each position by the mean of the positions within `window_ms` around it
/// (half before, half after). Times stay. Uses 3D unit-sphere vectors so tracks crossing
/// the antimeridian, opposite meridian or poles smooth cleanly without discontinuity.
fn smooth(points: &mut [TrackPoint], window_ms: i64) {
    if points.is_empty() {
        return;
    }
    let original: Vec<GeoPoint> = points.iter().map(|p| p.pos).collect();
    let unit: Vec<[f64; 3]> = original.iter().map(to_unit).collect();
    let times: Vec<i64> = points.iter().map(|p| p.time.as_millisecond()).collect();
    let half = window_ms / 2;
    let (mut lo, mut hi) = (0, 0);
    let mut sum = [0.0f64; 3];
    let mut ele = 0.0f64;
    let mut ele_n = 0u32;
    for i in 0..points.len() {
        while hi < points.len() && times[hi] <= times[i].saturating_add(half) {
            sum[0] += unit[hi][0];
            sum[1] += unit[hi][1];
            sum[2] += unit[hi][2];
            if let Some(e) = original[hi].ele {
                ele += e;
                ele_n += 1;
            }
            hi += 1;
        }
        while lo < hi && times[lo] < times[i].saturating_sub(half) {
            sum[0] -= unit[lo][0];
            sum[1] -= unit[lo][1];
            sum[2] -= unit[lo][2];
            if let Some(e) = original[lo].ele {
                ele -= e;
                ele_n -= 1;
            }
            lo += 1;
        }
        if lo == hi {
            sum = [0.0; 3];
            ele = 0.0;
            ele_n = 0;
        }
        let r = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
        if r > 1e-12 {
            let lat = (sum[2] / r).clamp(-1.0, 1.0).asin().to_degrees();
            let lon = sum[1].atan2(sum[0]).to_degrees();
            let mean_ele = (ele_n > 0).then(|| ele / f64::from(ele_n));
            if let Some(pos) = GeoPoint::new(lat, lon, mean_ele) {
                points[i].pos = pos;
            }
        }
    }
}

fn to_unit(p: &GeoPoint) -> [f64; 3] {
    let (lat, lon) = (p.lat.to_radians(), p.lon.to_radians());
    let cos_lat = lat.cos();
    [cos_lat * lon.cos(), cos_lat * lon.sin(), lat.sin()]
}

/// Finds stretches that stay within `radius_m` of their centre for at least `min_ms` and moves
/// their points to that centre.
fn pin_stays(points: &mut [TrackPoint], radius_m: f64, min_ms: i64, stats: &mut ProcessingStats) {
    let mut i = 0;
    while i < points.len() {
        let mut mean = Mean::new(points[i].pos.lon);
        mean.add(&points[i].pos);
        let mut end = i + 1;
        while let Some(p) = points.get(end) {
            let inside = mean
                .mean()
                .is_some_and(|c| distance_m(&c, &p.pos) <= radius_m);
            if !inside {
                break;
            }
            mean.add(&p.pos);
            end += 1;
        }
        let duration = crate::time::millis_between(points[i].time, points[end - 1].time);
        match mean.mean() {
            Some(centre) if duration >= min_ms && end - i >= 2 => {
                for p in &mut points[i..end] {
                    p.pos = centre;
                }
                stats.stays += 1;
                stats.stay_points += count(end - i);
                i = end;
            }
            _ => i += 1,
        }
    }
}

/// A running mean of positions that may be taken away again. Longitudes are counted relative
/// to a reference, so a mean across the antimeridian stays on the short side.
struct Mean {
    reference_lon: f64,
    n: u32,
    lat: f64,
    dlon: f64,
    ele_n: u32,
    ele: f64,
}

impl Mean {
    fn new(reference_lon: f64) -> Self {
        Mean {
            reference_lon,
            n: 0,
            lat: 0.0,
            dlon: 0.0,
            ele_n: 0,
            ele: 0.0,
        }
    }

    fn dlon(&self, lon: f64) -> f64 {
        let d = lon - self.reference_lon;
        if d > 180.0 {
            d - 360.0
        } else if d < -180.0 {
            d + 360.0
        } else {
            d
        }
    }

    fn add(&mut self, p: &GeoPoint) {
        self.n += 1;
        self.lat += p.lat;
        self.dlon += self.dlon(p.lon);
        if let Some(e) = p.ele {
            self.ele_n += 1;
            self.ele += e;
        }
    }

    fn mean(&self) -> Option<GeoPoint> {
        if self.n == 0 {
            return None;
        }
        let n = f64::from(self.n);
        let mut lon = self.reference_lon + self.dlon / n;
        if lon > 180.0 {
            lon -= 360.0;
        } else if lon < -180.0 {
            lon += 360.0;
        }
        let ele = (self.ele_n > 0).then(|| self.ele / f64::from(self.ele_n));
        GeoPoint::new((self.lat / n).clamp(-90.0, 90.0), lon, ele)
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceId;
    use jiff::Timestamp;

    /// About 11 m per 0.0001° of latitude.
    fn at(secs: i64, lat: f64, lon: f64) -> TrackPoint {
        TrackPoint {
            time: Timestamp::from_second(1_794_640_000 + secs).unwrap(),
            pos: GeoPoint::new(lat, lon, None).unwrap(),
            accuracy_m: None,
            source: SourceId(0),
        }
    }

    /// A walk north at about 1.1 m/s, a point every 10 s.
    fn walk(n: i64) -> Vec<TrackPoint> {
        (0..n)
            .map(|i| at(i * 10, 38.7 + i as f64 * 0.0001, -9.1))
            .collect()
    }

    fn lats(points: &[TrackPoint]) -> Vec<f64> {
        points
            .iter()
            .map(|p| (p.pos.lat * 1e4).round() / 1e4)
            .collect()
    }

    const JUMPS_ONLY: TrackProcessing = TrackProcessing {
        max_speed_kmh: 300,
        ..TrackProcessing::RAW
    };

    #[test]
    fn raw_settings_change_nothing() {
        let points = walk(20);
        let (out, stats) = process(&points, &TrackProcessing::RAW);
        assert_eq!(out, points);
        assert_eq!(stats, ProcessingStats::default());
    }

    #[test]
    fn drops_inaccurate_points_but_keeps_those_without_accuracy() {
        let mut points = walk(5);
        points[1].accuracy_m = Some(850.0); // a cell tower fix
        points[2].accuracy_m = Some(8.0);
        let settings = TrackProcessing {
            max_accuracy_m: 100,
            ..TrackProcessing::RAW
        };
        let (out, stats) = process(&points, &settings);
        assert_eq!(out.len(), 4);
        assert_eq!(stats.inaccurate, 1);
    }

    #[test]
    fn drops_single_jumps_anywhere_in_the_track() {
        for bad in [0, 4, 9] {
            let mut points = walk(10);
            points[bad].pos.lon = -8.0; // about 95 km east, for one point
            let (out, stats) = process(&points, &JUMPS_ONLY);
            assert_eq!(stats.jumps, 1, "jump at point {bad}");
            assert!(out.iter().all(|p| p.pos.lon == -9.1));
        }
    }

    #[test]
    fn keeps_a_flight_and_a_track_that_moves_on_for_good() {
        // 900 km/h for 10 minutes: every step is fast, but so is the way around each point.
        let flight: Vec<_> = (0..60)
            .map(|i| at(i * 10, 40.0, -9.1 + i as f64 * 0.0295))
            .collect();
        assert_eq!(process(&flight, &JUMPS_ONLY).1.jumps, 0);

        // A logger switched on at home and next in another city: no point is a jump.
        let mut moved = walk(5);
        moved.extend((5..10).map(|i| at(i * 10 + 7200, 41.15, -8.61)));
        assert_eq!(process(&moved, &JUMPS_ONLY).1.jumps, 0);
    }

    #[test]
    fn sources_are_cleaned_apart() {
        // Two loggers 50 km apart (say, two people): each alone is fine.
        let a = walk(6);
        let b: Vec<_> = walk(6)
            .into_iter()
            .map(|mut p| {
                p.source = SourceId(1);
                p.pos.lat += 0.45;
                p.time += SignedDuration::from_secs(5);
                p
            })
            .collect();
        let both: Vec<_> = a.iter().chain(&b).copied().collect();
        let (out, stats) = process(&both, &JUMPS_ONLY);
        assert_eq!((out.len(), stats.jumps), (12, 0));
    }

    #[test]
    fn a_stay_gets_one_position_and_the_walk_around_it_is_left_alone() {
        let mut points = walk(5); // 40 s walking
        // Five minutes at a café, jittering by a few metres.
        let jitter = [0.0, 0.00003, -0.00002, 0.00004, -0.00003, 0.00001];
        points.extend((0..31).map(|i| at(50 + i * 10, 38.7008 + jitter[i as usize % 6], -9.1)));
        points.extend((0..5).map(|i| at(370 + i * 10, 38.7012 + i as f64 * 0.0001, -9.1)));
        let settings = TrackProcessing {
            stay_radius_m: 25,
            stay_min_s: 180,
            ..TrackProcessing::RAW
        };
        let (out, stats) = process(&points, &settings);
        assert_eq!(stats.stays, 1);
        let cafe = &out[5..36];
        assert!(cafe.iter().all(|p| p.pos == cafe[0].pos));
        assert!((cafe[0].pos.lat - 38.7008).abs() < 0.00002);
        assert_eq!(lats(&out[..5]), lats(&points[..5]));
        assert_eq!(lats(&out[36..]), lats(&points[36..]));
    }

    #[test]
    fn a_short_stop_is_not_a_stay() {
        let mut points = walk(3);
        points.extend((0..6).map(|i| at(30 + i * 10, 38.7003, -9.1))); // one minute
        points.extend((0..3).map(|i| at(100 + i * 10, 38.7004 + i as f64 * 0.0001, -9.1)));
        let settings = TrackProcessing {
            stay_radius_m: 25,
            stay_min_s: 180,
            ..TrackProcessing::RAW
        };
        assert_eq!(process(&points, &settings).1.stays, 0);
    }

    #[test]
    fn smoothing_evens_out_zigzag_and_keeps_times() {
        let points: Vec<_> = (0..20)
            .map(|i| at(i, 38.7, if i % 2 == 0 { -9.1 } else { -9.1002 }))
            .collect();
        let settings = TrackProcessing {
            smoothing_s: 4,
            ..TrackProcessing::RAW
        };
        let (out, _) = process(&points, &settings);
        for p in &out[2..18] {
            assert!((p.pos.lon + 9.1001).abs() < 0.00005, "{}", p.pos.lon);
        }
        assert!(out.iter().zip(&points).all(|(a, b)| a.time == b.time));
    }

    #[test]
    fn means_across_the_antimeridian_stay_on_the_short_side() {
        let mut mean = Mean::new(179.9999);
        mean.add(&GeoPoint::new(0.0, 179.9999, None).unwrap());
        mean.add(&GeoPoint::new(0.0, -179.9999, None).unwrap());
        let m = mean.mean().unwrap();
        assert!(m.lon.abs() > 179.99, "{}", m.lon);
    }

    #[test]
    fn build_merges_by_priority_and_leaves_out_disabled_sources() {
        let watch = walk(30); // source 0, 0–290 s
        let phone: Vec<_> = (0..60)
            .map(|i| {
                let mut p = at(i * 10, 38.7 + i as f64 * 0.0001, -9.1001);
                p.source = SourceId(1);
                p
            })
            .collect(); // 0–590 s
        let raw: Vec<_> = watch.iter().chain(&phone).copied().collect();

        let built = build(&raw, &TrackProcessing::RAW, &[]);
        assert_eq!(
            built.stats.overridden, 30,
            "the phone yields where the watch has points"
        );
        assert_eq!(built.track.len(), 60);
        assert_eq!(built.coverage.len(), 2);

        let built = build(&raw, &TrackProcessing::RAW, &[SourceId(0)]);
        assert_eq!(built.stats.overridden, 0);
        assert!(built.track.points().iter().all(|p| p.source == SourceId(1)));
        assert_eq!(
            built.coverage[0].len(),
            1,
            "a disabled source still shows its coverage"
        );
    }

    #[test]
    fn defaults_are_valid_and_limits_hold() {
        assert!(TrackProcessing::default().is_valid());
        assert!(
            !TrackProcessing {
                smoothing_s: 86_400,
                ..Default::default()
            }
            .is_valid()
        );
    }
}
