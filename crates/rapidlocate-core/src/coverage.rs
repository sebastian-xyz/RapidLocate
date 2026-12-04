//! When each source has points: stretches without a longer gap than matching bridges. Used to
//! merge sources by priority (a lower source fills only the gaps of the higher ones) and to
//! draw the coverage timeline.

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use ts_rs::TS;

use crate::model::{SourceId, TrackPoint};

/// A stretch of time with points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct Span {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl Span {
    pub fn contains(&self, t: Timestamp) -> bool {
        self.start <= t && t <= self.end
    }
}

/// The spans of points sorted by time, split where two points are more than `max_gap` apart.
pub fn spans(times: impl IntoIterator<Item = Timestamp>, max_gap: SignedDuration) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for t in times {
        match out.last_mut() {
            Some(span) if span.end.duration_until(t) <= max_gap => span.end = span.end.max(t),
            _ => out.push(Span { start: t, end: t }),
        }
    }
    out
}

/// The spans of each source, indexed by source id. `points` must be sorted by source, then
/// time (as [`crate::processing::process`] leaves them).
pub fn by_source(points: &[TrackPoint], sources: usize, max_gap: SignedDuration) -> Vec<Vec<Span>> {
    let mut out = vec![Vec::new(); sources];
    for chunk in points.chunk_by(|a, b| a.source == b.source) {
        if let Some(slot) = out.get_mut(usize::from(chunk[0].source.0)) {
            *slot = spans(chunk.iter().map(|p| p.time), max_gap);
        }
    }
    out
}

/// True if `t` lies in one of `spans` (sorted, not overlapping).
pub fn covers(spans: &[Span], t: Timestamp) -> bool {
    let i = spans.partition_point(|s| s.end < t);
    spans.get(i).is_some_and(|s| s.contains(t))
}

/// Keeps a point only where no source of higher priority (a lower id) covers its time, so
/// sources never interleave into a zigzag: the best source wins, the others fill its gaps.
/// Returns the kept points and how many were left out.
pub fn merge_by_priority(
    points: Vec<TrackPoint>,
    coverage: &[Vec<Span>],
) -> (Vec<TrackPoint>, usize) {
    let before = points.len();
    let kept: Vec<TrackPoint> = points
        .into_iter()
        .filter(|p| {
            let SourceId(id) = p.source;
            !coverage
                .iter()
                .take(usize::from(id))
                .any(|higher| covers(higher, p.time))
        })
        .collect();
    let dropped = before - kept.len();
    (kept, dropped)
}

/// Spans for drawing: neighbours closer than `resolution` are joined, so a year of points
/// stays a few hundred spans however the data is spread.
pub fn simplify(spans: &[Span], resolution: SignedDuration) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for s in spans {
        match out.last_mut() {
            Some(last) if last.end.duration_until(s.start) <= resolution => {
                last.end = last.end.max(s.end)
            }
            _ => out.push(*s),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::GeoPoint;

    fn t(min: i64) -> Timestamp {
        crate::time::from_secs(1_794_640_000 + min * 60).unwrap()
    }

    fn at(min: i64, source: u16) -> TrackPoint {
        TrackPoint {
            time: t(min),
            pos: GeoPoint::new(38.7, -9.1 + f64::from(source) * 0.01, None).unwrap(),
            accuracy_m: None,
            source: SourceId(source),
        }
    }

    #[test]
    fn spans_split_at_long_gaps() {
        let s = spans([0, 10, 20, 80, 90].map(t), SignedDuration::from_mins(30));
        assert_eq!(
            s,
            [
                Span {
                    start: t(0),
                    end: t(20)
                },
                Span {
                    start: t(80),
                    end: t(90)
                }
            ]
        );
        assert!(covers(&s, t(15)) && !covers(&s, t(50)) && covers(&s, t(80)));
        assert!(!covers(&s, t(95)) && !covers(&[], t(0)));
    }

    #[test]
    fn the_higher_source_wins_where_both_have_points() {
        // Source 0: 10:00–10:40 and 12:00–12:30; source 1 all day every 5 min.
        let mut points: Vec<_> = [0, 10, 20, 30, 40, 120, 130].map(|m| at(m, 0)).into();
        points.extend((0..=36).map(|i| at(i * 5, 1)));
        let coverage = by_source(&points, 2, SignedDuration::from_mins(30));
        let (kept, dropped) = merge_by_priority(points, &coverage);
        let from_1: Vec<i64> = kept
            .iter()
            .filter(|p| p.source == SourceId(1))
            .map(|p| t(0).duration_until(p.time).as_mins())
            .collect();
        // Source 0 has a 80-minute gap (40–120): source 1 fills it, and runs on after 130.
        assert_eq!(
            from_1,
            [
                45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 115, 135, 140, 145, 150,
                155, 160, 165, 170, 175, 180
            ]
        );
        assert_eq!(dropped, 37 - from_1.len());
        assert_eq!(kept.iter().filter(|p| p.source == SourceId(0)).count(), 7);
    }

    #[test]
    fn simplified_spans_join_close_neighbours() {
        let s = [
            Span {
                start: t(0),
                end: t(10),
            },
            Span {
                start: t(12),
                end: t(20),
            },
            Span {
                start: t(60),
                end: t(70),
            },
        ];
        assert_eq!(
            simplify(&s, SignedDuration::from_mins(5)),
            [
                Span {
                    start: t(0),
                    end: t(20)
                },
                Span {
                    start: t(60),
                    end: t(70)
                }
            ]
        );
    }
}
