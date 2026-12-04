//! A suggestion for the camera clock shift, from photos taken with two devices.
//!
//! People photograph the same moments with the camera and the phone. Without a clock error
//! those photos sit seconds apart; with one, they sit apart by that error. For every candidate
//! shift, each camera photo scores by how close its nearest reference photo (phone, or any
//! device with a correct clock) is – full within a second, nothing beyond 20 s. The best
//! shift is searched in 5-second steps, then refined to the second; the best shift more than
//! ten minutes away shows what chance alone reaches, and so how clear the winner is. No positions are needed – only times.

use jiff::Timestamp;
use serde::Serialize;
use ts_rs::TS;

use crate::clock::{self, ClockCorrection, ShiftScope};
use crate::model::{Confidence, Photo};
use crate::track_io::photos::device_time;

/// How far suggestions search: wrong time zones are whole hours, up to half a day.
pub const SEARCH_RANGE_S: i64 = 12 * 3600;

/// Camera and reference photo this close count as the same moment.
const TOLERANCE_S: i64 = 20;
const COARSE_STEP_S: i64 = 5;
/// A second-best shift must be this far away to count as an alternative.
const ALTERNATIVE_DISTANCE_S: i64 = 10 * 60;
/// Camera photos used for the search; more are thinned out evenly (all count in the end).
const MAX_SEARCH_PHOTOS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ShiftSuggestion {
    /// Seconds to add to the camera clock (the time slider's value).
    pub shift_s: i32,
    /// Camera photos with a reference photo within 20 s at that shift.
    pub pairs: u32,
    /// The same count for the best shift more than ten minutes away.
    pub runner_up: u32,
    pub confidence: Confidence,
}

/// The suggestion for the photos in `scope`. Photos with an EXIF position come from a device
/// that knew where it was, usually a phone, and serve as reference (all of them, whatever the
/// scope) with `extra_reference` (e.g. a phone folder); the others in `scope` are the
/// camera's. `corrections` give the camera's time zone if it is known (their shifts are
/// ignored: finding the shift is the point).
pub fn suggest_for_photos(
    photos: &[Photo],
    scope: &ShiftScope,
    extra_reference: &[Timestamp],
    corrections: &[ClockCorrection],
    fallback_offset_minutes: Option<i32>,
) -> Option<ShiftSuggestion> {
    let unshifted: Vec<ClockCorrection> = corrections
        .iter()
        .map(|c| ClockCorrection {
            shift_s: 0,
            per_day: Default::default(),
            ..c.clone()
        })
        .collect();
    let (with_position, camera): (Vec<&Photo>, Vec<&Photo>) =
        photos.iter().partition(|p| p.metadata.gps.is_some());
    let camera: Vec<Timestamp> = camera
        .iter()
        .filter(|p| {
            let meta = &p.metadata;
            scope.contains(meta.camera.as_ref(), meta.captured_local.map(|t| t.date()))
        })
        .filter_map(|p| clock::capture_utc(&p.metadata, &unshifted, fallback_offset_minutes).ok())
        .collect();
    let mut reference: Vec<Timestamp> = with_position
        .iter()
        .filter_map(|p| device_time(p))
        .collect();
    reference.extend_from_slice(extra_reference);
    suggest_shift(&camera, &reference, SEARCH_RANGE_S)
}

/// The likeliest shift within `±max_shift_s`, or `None` without at least two agreeing pairs.
/// `camera` are capture times as the camera states them (unshifted), `reference` the times of
/// photos from a device with a correct clock.
pub fn suggest_shift(
    camera: &[Timestamp],
    reference: &[Timestamp],
    max_shift_s: i64,
) -> Option<ShiftSuggestion> {
    let mut reference: Vec<i64> = reference.iter().map(|t| t.as_second()).collect();
    reference.sort_unstable();
    let camera: Vec<i64> = camera.iter().map(|t| t.as_second()).collect();
    if camera.is_empty() || reference.is_empty() {
        return None;
    }
    let stride = camera.len().div_ceil(MAX_SEARCH_PHOTOS);
    let sample: Vec<i64> = camera.iter().step_by(stride).copied().collect();

    let coarse: Vec<(i64, f64)> = (-max_shift_s / COARSE_STEP_S..=max_shift_s / COARSE_STEP_S)
        .map(|k| {
            let shift = k * COARSE_STEP_S;
            (shift, score(&sample, &reference, shift))
        })
        .collect();
    let (rough, _) = best(coarse.iter().copied())?;
    let (shift, _) = best(
        (rough - COARSE_STEP_S..=rough + COARSE_STEP_S).map(|s| (s, score(&camera, &reference, s))),
    )?;
    let pairs = matches(&camera, &reference, shift);
    if pairs < 2 {
        return None;
    }
    // The strongest alternative, counted on all photos like the winner.
    let runner_up = best(
        coarse
            .iter()
            .copied()
            .filter(|(s, _)| (s - shift).abs() > ALTERNATIVE_DISTANCE_S),
    )
    .map_or(0, |(s, _)| matches(&camera, &reference, s));

    // How far the winner stands above what chance gives elsewhere: in standard deviations of
    // that chance count (dense series reach high chance counts, where a ratio undersells
    // thousands of agreeing pairs), or as a ratio (few photos, where the deviation is coarse).
    let z = (f64::from(pairs) - f64::from(runner_up)) / f64::from(runner_up + 1).sqrt();
    let ratio = f64::from(pairs) / f64::from(runner_up.max(1));
    let confidence = if pairs >= 5 && (z >= 4.0 || ratio >= 3.0) {
        Confidence::High
    } else if pairs >= 3 && (z >= 2.0 || ratio >= 2.0) {
        Confidence::Medium
    } else {
        Confidence::Low
    };
    Some(ShiftSuggestion {
        shift_s: i32::try_from(shift).ok()?,
        pairs,
        runner_up,
        confidence,
    })
}

/// The highest score; at equal scores the smaller shift.
fn best(candidates: impl Iterator<Item = (i64, f64)>) -> Option<(i64, f64)> {
    candidates.max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.abs().cmp(&a.0.abs())))
}

/// Seconds from `t` to the nearest reference time.
fn nearest(reference: &[i64], t: i64) -> i64 {
    let i = reference.partition_point(|&r| r < t);
    let after = reference.get(i).map(|r| r - t);
    let before = i
        .checked_sub(1)
        .and_then(|j| reference.get(j))
        .map(|r| t - r);
    after.into_iter().chain(before).min().unwrap_or(i64::MAX)
}

fn score(camera: &[i64], reference: &[i64], shift: i64) -> f64 {
    camera
        .iter()
        .map(|&c| {
            let d = nearest(reference, c + shift);
            (1.0 - d.saturating_sub(1) as f64 / TOLERANCE_S as f64).max(0.0)
        })
        .sum()
}

fn matches(camera: &[i64], reference: &[i64], shift: i64) -> u32 {
    let n = camera
        .iter()
        .filter(|&&c| nearest(reference, c + shift) <= TOLERANCE_S)
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    /// Irregular moments like a real day out: gaps of 30 s to 40 min (a fixed pseudo-random
    /// sequence, so the test is repeatable).
    fn moments(count: usize) -> Vec<i64> {
        let mut x: u64 = 12_345;
        let mut t = 0;
        (0..count)
            .map(|_| {
                x = x
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                t += 30 + (x >> 33) as i64 % 2400;
                t
            })
            .collect()
    }

    fn at(s: i64) -> Timestamp {
        crate::time::from_secs(1_794_640_000 + s).unwrap()
    }

    /// A day out: the phone takes photos at `moments`; the camera at most of them too, but
    /// its clock is `error` seconds off (plus a few seconds of human delay).
    fn day(moments: &[i64], error: i64) -> (Vec<Timestamp>, Vec<Timestamp>) {
        let phone: Vec<_> = moments.iter().map(|&m| at(m)).collect();
        let camera = moments
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 4 != 3) // not every moment with both devices
            .map(|(i, &m)| at(m + error) + SignedDuration::from_secs((i % 5) as i64 * 3))
            .collect();
        (camera, phone)
    }

    #[test]
    fn finds_a_camera_clock_that_runs_fast() {
        let (camera, phone) = day(&moments(30), 757);
        let s = suggest_shift(&camera, &phone, 2 * 3600).unwrap();
        assert!((s.shift_s + 757).abs() <= 6, "shift {}", s.shift_s);
        assert_eq!(s.confidence, Confidence::High);
        assert!(s.pairs >= 20);
    }

    #[test]
    fn finds_a_wrong_time_zone() {
        let (camera, phone) = day(&moments(12), -3600);
        let s = suggest_shift(&camera, &phone, 14 * 3600).unwrap();
        assert!((s.shift_s - 3600).abs() <= 6);
    }

    #[test]
    fn stays_modest_without_evidence() {
        assert_eq!(
            suggest_shift(&[at(0)], &[at(10)], 3600),
            None,
            "one pair is no pattern"
        );
        assert_eq!(suggest_shift(&[], &[at(10)], 3600), None);
        // Photos at regular intervals fit many shifts equally well.
        let regular: Vec<_> = (0..10).map(|i| at(i * 1200)).collect();
        let s = suggest_shift(&regular, &regular, 2 * 3600).unwrap();
        assert_ne!(s.confidence, Confidence::High);
    }

    #[test]
    fn many_photos_stay_fast() {
        // A long trip: thousands of photos, many close together.
        let dense: Vec<i64> = moments(5000).iter().map(|m| m / 20).collect();
        let (camera, phone) = day(&dense, 300);
        let start = std::time::Instant::now();
        let s = suggest_shift(&camera, &phone, 2 * 3600).unwrap();
        assert!((s.shift_s + 300).abs() <= 6);
        assert_eq!(s.confidence, Confidence::High, "{s:?}");
        assert!(start.elapsed().as_secs_f64() < 5.0, "{:?}", start.elapsed());
    }

    #[test]
    fn each_camera_gets_its_own_suggestion() {
        use crate::media::PhotoMetadata;
        use crate::model::{CameraId, PhotoId, PhotoRef};
        let photo = |n: usize, t: Timestamp, model: &str| Photo {
            id: PhotoId(format!("{model}{n}")),
            source: PhotoRef::File {
                path: format!("{model}{n}.jpg").into(),
            },
            metadata: PhotoMetadata {
                captured_local: Some(t.to_zoned(jiff::tz::TimeZone::UTC).datetime()),
                utc_offset_minutes: Some(0),
                camera: CameraId::new(Some("Make"), Some(model), None),
                ..Default::default()
            },
            sidecar_gps: None,
        };
        let moments = moments(40);
        let (fast, phone) = day(&moments[..20], 120);
        let (slow, more_phone) = day(&moments[20..], -600);
        let photos: Vec<Photo> = (fast.iter().map(|&t| (t, "A")))
            .chain(slow.iter().map(|&t| (t, "B")))
            .enumerate()
            .map(|(n, (t, model))| photo(n, t, model))
            .collect();
        let reference = [phone, more_phone].concat();
        let suggest = |model: &str| {
            let camera = CameraId::new(Some("Make"), Some(model), None).unwrap();
            suggest_for_photos(
                &photos,
                &ShiftScope::Camera { camera },
                &reference,
                &[],
                None,
            )
            .unwrap()
            .shift_s
        };
        assert!((suggest("A") + 120).abs() <= 6);
        assert!((suggest("B") - 600).abs() <= 6);
    }
}
