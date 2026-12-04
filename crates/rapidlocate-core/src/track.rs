//! A track: points from one or more sources, sorted by time, one point per instant.

use jiff::Timestamp;

use crate::model::TrackPoint;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    points: Vec<TrackPoint>,
    /// Point times in milliseconds, kept apart for cache-friendly binary search.
    times_ms: Vec<i64>,
}

/// Where an instant falls relative to the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bracket {
    Empty,
    /// Exactly on point `i`.
    At(usize),
    /// Between points `i` and `i + 1`.
    Between(usize),
    Before,
    After,
}

impl Track {
    /// Sorts the points by time and keeps the first point of every instant, so the order of the
    /// input decides which source wins (the sources come in order of priority).
    pub fn new(mut points: Vec<TrackPoint>) -> Self {
        points.sort_by_key(|p| p.time); // stable: equal times keep their input order
        points.dedup_by_key(|p| p.time);
        let times_ms = points.iter().map(|p| p.time.as_millisecond()).collect();
        Track { points, times_ms }
    }

    pub fn points(&self) -> &[TrackPoint] {
        &self.points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// First and last instant.
    pub fn time_range(&self) -> Option<(Timestamp, Timestamp)> {
        Some((self.points.first()?.time, self.points.last()?.time))
    }

    pub(crate) fn time_ms(&self, i: usize) -> i64 {
        self.times_ms[i]
    }

    pub(crate) fn bracket(&self, t_ms: i64) -> Bracket {
        let (Some(&first), Some(&last)) = (self.times_ms.first(), self.times_ms.last()) else {
            return Bracket::Empty;
        };
        if t_ms < first {
            return Bracket::Before;
        }
        if t_ms > last {
            return Bracket::After;
        }
        // Index of the first point at or after t; it exists because t <= last.
        let i = self.times_ms.partition_point(|&p| p < t_ms);
        if self.times_ms[i] == t_ms {
            Bracket::At(i)
        } else {
            Bracket::Between(i - 1) // i > 0 because t > first
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{GeoPoint, SourceId};

    pub(crate) fn point(secs: i64, lat: f64, source: u16) -> TrackPoint {
        TrackPoint {
            time: crate::time::from_secs(secs).unwrap(),
            pos: GeoPoint::new(lat, 1.0, None).unwrap(),
            accuracy_m: None,
            source: SourceId(source),
        }
    }

    #[test]
    fn sorts_and_keeps_first_point_per_instant() {
        let track = Track::new(vec![
            point(20, 2.0, 0),
            point(10, 1.0, 0),
            point(20, 9.0, 1),
        ]);
        let lats: Vec<f64> = track.points().iter().map(|p| p.pos.lat).collect();
        assert_eq!(lats, [1.0, 2.0]);
    }

    #[test]
    fn brackets_instants() {
        let track = Track::new(vec![
            point(10, 1.0, 0),
            point(20, 2.0, 0),
            point(30, 3.0, 0),
        ]);
        assert_eq!(track.bracket(5_000), Bracket::Before);
        assert_eq!(track.bracket(10_000), Bracket::At(0));
        assert_eq!(track.bracket(15_000), Bracket::Between(0));
        assert_eq!(track.bracket(20_000), Bracket::At(1));
        assert_eq!(track.bracket(29_999), Bracket::Between(1));
        assert_eq!(track.bracket(30_000), Bracket::At(2));
        assert_eq!(track.bracket(30_001), Bracket::After);
        assert_eq!(Track::default().bracket(0), Bracket::Empty);
    }
}
