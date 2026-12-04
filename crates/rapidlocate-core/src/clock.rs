//! From the camera clock to UTC.
//!
//! `utc = camera time + shift − zone offset`, where the shift corrects a wrong camera clock and
//! the zone is the one the camera was set to. Camera clocks rarely follow daylight saving time,
//! so a fixed offset per camera (plus per-day shifts) is the right model.

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::media::PhotoMetadata;
use crate::model::CameraId;

/// How one camera's clock maps to UTC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClockCorrection {
    /// The camera this applies to; `None` applies to every photo without a correction of its own.
    pub camera: Option<CameraId>,
    /// Zone the camera clock was set to, in minutes east of UTC. `None`: the offset stored in
    /// each photo (`OffsetTimeOriginal`).
    pub utc_offset_minutes: Option<i32>,
    /// Seconds to add to the camera time, i.e. how far the camera clock was behind.
    pub shift_s: i32,
    /// Shifts for single days (camera date) that differ, e.g. after the clock was reset mid-trip.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_day: BTreeMap<Date, i32>,
}

/// Which photos a clock shift applies to. The most specific scope wins: a day of one camera,
/// then the camera, then all photos.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum ShiftScope {
    All,
    Camera {
        camera: CameraId,
    },
    /// One camera on one day of its own clock, e.g. after the clock was reset mid-trip.
    Day {
        camera: CameraId,
        day: Date,
    },
}

impl ShiftScope {
    /// The scope this one falls back to when it has no shift of its own.
    pub fn parent(&self) -> Option<ShiftScope> {
        match self {
            ShiftScope::All => None,
            ShiftScope::Camera { .. } => Some(ShiftScope::All),
            ShiftScope::Day { camera, .. } => Some(ShiftScope::Camera {
                camera: camera.clone(),
            }),
        }
    }

    /// Whether a photo taken with `camera` on `day` (camera date) is in this scope.
    pub fn contains(&self, camera: Option<&CameraId>, day: Option<Date>) -> bool {
        match self {
            ShiftScope::All => true,
            ShiftScope::Camera { camera: c } => camera == Some(c),
            ShiftScope::Day { camera: c, day: d } => camera == Some(c) && day == Some(*d),
        }
    }

    /// The narrowest scope of a photo that has shifts of its own.
    fn of_photo(camera: Option<&CameraId>, day: Option<Date>) -> ShiftScope {
        match (camera, day) {
            (Some(camera), Some(day)) => ShiftScope::Day {
                camera: camera.clone(),
                day,
            },
            (Some(camera), None) => ShiftScope::Camera {
                camera: camera.clone(),
            },
            (None, _) => ShiftScope::All,
        }
    }
}

/// One clock shift and the photos it applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ScopedShift {
    pub scope: ShiftScope,
    /// Seconds to add to the camera time.
    pub shift_s: i32,
}

/// The clock shifts set by the user, by scope. A scope without a shift of its own takes the
/// one of its parent; all photos default to no shift.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClockShifts(BTreeMap<ShiftScope, i32>);

impl ClockShifts {
    /// The shift set for exactly this scope.
    pub fn get(&self, scope: &ShiftScope) -> Option<i32> {
        self.0.get(scope).copied()
    }

    /// The shift that applies within `scope`: its own, else its parent's.
    pub fn effective(&self, scope: &ShiftScope) -> i32 {
        let mut current = Some(scope.clone());
        while let Some(scope) = current {
            if let Some(shift) = self.get(&scope) {
                return shift;
            }
            current = scope.parent();
        }
        0
    }

    /// The shift for a photo taken with `camera` on `day` (camera date).
    pub fn for_photo(&self, camera: Option<&CameraId>, day: Option<Date>) -> i32 {
        self.effective(&ShiftScope::of_photo(camera, day))
    }

    /// Sets the shift of `scope`; `None` lets it follow its parent again (for all photos: 0).
    pub fn set(&mut self, scope: ShiftScope, shift_s: Option<i32>) {
        match shift_s {
            Some(0) if scope == ShiftScope::All => self.0.remove(&scope),
            Some(shift) => self.0.insert(scope, shift),
            None => self.0.remove(&scope),
        };
    }

    pub fn entries(&self) -> Vec<ScopedShift> {
        self.0
            .iter()
            .map(|(scope, &shift_s)| ScopedShift {
                scope: scope.clone(),
                shift_s,
            })
            .collect()
    }

    pub fn from_entries(entries: impl IntoIterator<Item = ScopedShift>) -> Self {
        let mut shifts = ClockShifts::default();
        for e in entries {
            shifts.set(e.scope, Some(e.shift_s));
        }
        shifts
    }

    /// As corrections for matching: one for all photos and one per camera with shifts of
    /// its own. The zone stays with each photo (`utc_offset_minutes: None`).
    pub fn corrections(&self) -> Vec<ClockCorrection> {
        let all = self.get(&ShiftScope::All).unwrap_or(0);
        let mut by_camera: BTreeMap<&CameraId, ClockCorrection> = BTreeMap::new();
        for (scope, &shift) in &self.0 {
            let (camera, day) = match scope {
                ShiftScope::All => continue,
                ShiftScope::Camera { camera } => (camera, None),
                ShiftScope::Day { camera, day } => (camera, Some(*day)),
            };
            let entry = by_camera.entry(camera).or_insert_with(|| ClockCorrection {
                camera: Some(camera.clone()),
                shift_s: self
                    .get(&ShiftScope::Camera {
                        camera: camera.clone(),
                    })
                    .unwrap_or(all),
                ..Default::default()
            });
            if let Some(day) = day {
                entry.per_day.insert(day, shift);
            }
        }
        let catch_all = ClockCorrection {
            shift_s: all,
            ..Default::default()
        };
        std::iter::once(catch_all)
            .chain(by_camera.into_values())
            .collect()
    }

    /// Back from corrections (a saved session). A camera shift equal to the one for all
    /// photos, and a day shift equal to its camera's, are taken as following their parent –
    /// [`ClockShifts::corrections`] cannot tell the two apart. Zones and per-day shifts of
    /// the catch-all correction are not shifts set in the app and are left out.
    pub fn from_corrections(corrections: &[ClockCorrection]) -> Self {
        let mut shifts = ClockShifts::default();
        let all = corrections
            .iter()
            .find(|c| c.camera.is_none())
            .map_or(0, |c| c.shift_s);
        shifts.set(ShiftScope::All, Some(all));
        for c in corrections {
            let Some(camera) = &c.camera else { continue };
            if c.shift_s != all {
                shifts.set(
                    ShiftScope::Camera {
                        camera: camera.clone(),
                    },
                    Some(c.shift_s),
                );
            }
            for (&day, &shift) in &c.per_day {
                if shift != c.shift_s {
                    shifts.set(
                        ShiftScope::Day {
                            camera: camera.clone(),
                            day,
                        },
                        Some(shift),
                    );
                }
            }
        }
        shifts
    }
}

/// Why a photo has no UTC capture time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TimeIssue {
    NoCaptureTime,
    /// Neither the photo nor the correction says which time zone the camera was set to.
    NoTimeZone,
}

/// An offset as EXIF writes it, `+01:00` or `-05:30`, in minutes east of UTC.
pub fn parse_utc_offset(text: &str) -> Option<i32> {
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    let (hours, minutes): (i32, i32) = (hours.parse().ok()?, minutes.parse().ok()?);
    ((0..=14).contains(&hours) && (0..60).contains(&minutes))
        .then_some(sign * (hours * 60 + minutes))
}

/// The correction for `camera`: its own, else the catch-all one, else none.
pub fn correction_for<'a>(
    corrections: &'a [ClockCorrection],
    camera: Option<&CameraId>,
) -> Option<&'a ClockCorrection> {
    corrections
        .iter()
        .find(|c| c.camera.is_some() && c.camera.as_ref() == camera)
        .or_else(|| corrections.iter().find(|c| c.camera.is_none()))
}

/// The capture time of a photo in UTC. The zone comes from the camera's correction, else
/// from the photo, else `fallback_offset_minutes` (the app passes the system zone).
pub fn capture_utc(
    meta: &PhotoMetadata,
    corrections: &[ClockCorrection],
    fallback_offset_minutes: Option<i32>,
) -> Result<Timestamp, TimeIssue> {
    let local = meta.captured_local.ok_or(TimeIssue::NoCaptureTime)?;
    let correction = correction_for(corrections, meta.camera.as_ref());
    let offset_minutes = correction
        .and_then(|c| c.utc_offset_minutes)
        .or(meta.utc_offset_minutes)
        .or(fallback_offset_minutes)
        .ok_or(TimeIssue::NoTimeZone)?;
    let shift_s = correction.map_or(0, |c| {
        c.per_day.get(&local.date()).copied().unwrap_or(c.shift_s)
    });
    let delta = SignedDuration::from_secs(i64::from(shift_s) - i64::from(offset_minutes) * 60);
    local
        .checked_add(delta)
        .ok()
        .and_then(crate::time::as_utc)
        .ok_or(TimeIssue::NoCaptureTime)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(local: &str, offset: Option<i32>, camera: Option<&str>) -> PhotoMetadata {
        PhotoMetadata {
            captured_local: Some(crate::time::parse_civil(local, "%Y-%m-%d %H:%M:%S").unwrap()),
            utc_offset_minutes: offset,
            camera: camera.and_then(|m| CameraId::new(Some("Make"), Some(m), None)),
            gps: None,
            gps_time: None,
        }
    }

    fn utc(s: &str) -> Timestamp {
        crate::time::as_utc(crate::time::parse_civil(s, "%Y-%m-%d %H:%M:%S").unwrap()).unwrap()
    }

    #[test]
    fn parses_offsets() {
        assert_eq!(parse_utc_offset("+01:00"), Some(60));
        assert_eq!(parse_utc_offset("-05:30"), Some(-330));
        assert_eq!(parse_utc_offset("+00:00\0"), Some(0));
        assert_eq!(parse_utc_offset("+25:00"), None);
        assert_eq!(parse_utc_offset("+-1:00"), None);
        assert_eq!(parse_utc_offset("01:00"), None);
    }

    #[test]
    fn uses_the_offset_stored_in_the_photo() {
        let m = meta("2026-11-14 10:24:05", Some(60), None);
        assert_eq!(capture_utc(&m, &[], None), Ok(utc("2026-11-14 09:24:05")));
    }

    #[test]
    fn falls_back_to_the_given_zone_only_when_nothing_else_says() {
        let no_zone = meta("2026-11-14 10:00:00", None, None);
        assert_eq!(
            capture_utc(&no_zone, &[], Some(120)),
            Ok(utc("2026-11-14 08:00:00"))
        );
        let with_zone = meta("2026-11-14 10:00:00", Some(60), None);
        assert_eq!(
            capture_utc(&with_zone, &[], Some(120)),
            Ok(utc("2026-11-14 09:00:00"))
        );
    }

    #[test]
    fn needs_a_time_zone_and_a_time() {
        assert_eq!(
            capture_utc(&meta("2026-11-14 10:24:05", None, None), &[], None),
            Err(TimeIssue::NoTimeZone)
        );
        assert_eq!(
            capture_utc(&PhotoMetadata::default(), &[], None),
            Err(TimeIssue::NoCaptureTime)
        );
    }

    #[test]
    fn camera_correction_wins_over_catch_all_and_photo_offset() {
        let corrections = [
            ClockCorrection {
                utc_offset_minutes: Some(0),
                shift_s: 10,
                ..Default::default()
            },
            ClockCorrection {
                camera: CameraId::new(Some("Make"), Some("X-T5"), None),
                utc_offset_minutes: Some(120),
                shift_s: -30,
                per_day: BTreeMap::from([(jiff::civil::date(2026, 11, 15), 90)]),
            },
        ];
        // Own correction: zone +02:00, clock 30 s ahead.
        let xt5 = meta("2026-11-14 12:00:30", Some(60), Some("X-T5"));
        assert_eq!(
            capture_utc(&xt5, &corrections, None),
            Ok(utc("2026-11-14 10:00:00"))
        );
        // A different shift on one day.
        let next_day = meta("2026-11-15 12:00:00", None, Some("X-T5"));
        assert_eq!(
            capture_utc(&next_day, &corrections, None),
            Ok(utc("2026-11-15 10:01:30"))
        );
        // Other cameras fall back to the catch-all correction.
        let other = meta("2026-11-14 12:00:00", Some(60), Some("Z 8"));
        assert_eq!(
            capture_utc(&other, &corrections, None),
            Ok(utc("2026-11-14 12:00:10"))
        );
    }

    fn cam(model: &str) -> CameraId {
        CameraId::new(Some("Make"), Some(model), None).unwrap()
    }

    fn date(d: u8) -> Date {
        jiff::civil::date(2026, 11, d as i8)
    }

    #[test]
    fn the_most_specific_shift_wins() {
        let (a, b) = (cam("A"), cam("B"));
        let mut shifts = ClockShifts::default();
        shifts.set(ShiftScope::All, Some(10));
        shifts.set(ShiftScope::Camera { camera: a.clone() }, Some(-60));
        shifts.set(
            ShiftScope::Day {
                camera: a.clone(),
                day: date(15),
            },
            Some(3600),
        );
        assert_eq!(shifts.for_photo(Some(&a), Some(date(14))), -60);
        assert_eq!(shifts.for_photo(Some(&a), Some(date(15))), 3600);
        assert_eq!(shifts.for_photo(Some(&b), Some(date(15))), 10);
        assert_eq!(shifts.for_photo(None, None), 10);

        // Following the parent again.
        shifts.set(ShiftScope::Camera { camera: a.clone() }, None);
        assert_eq!(shifts.for_photo(Some(&a), Some(date(14))), 10);
        shifts.set(ShiftScope::All, Some(0));
        assert_eq!(
            shifts.entries().len(),
            1,
            "a zero shift for all is no entry"
        );
    }

    #[test]
    fn corrections_give_the_same_times_and_survive_a_round_trip() {
        let (a, b) = (cam("A"), cam("B"));
        let shifts = ClockShifts::from_entries([
            ScopedShift {
                scope: ShiftScope::All,
                shift_s: 10,
            },
            ScopedShift {
                scope: ShiftScope::Day {
                    camera: a.clone(),
                    day: date(15),
                },
                shift_s: 90,
            },
            ScopedShift {
                scope: ShiftScope::Camera { camera: b.clone() },
                shift_s: -30,
            },
        ]);
        let corrections = shifts.corrections();
        for (camera, model) in [(&a, "A"), (&b, "B")] {
            for day in [14, 15] {
                let m = meta(&format!("2026-11-{day} 12:00:00"), Some(0), Some(model));
                let expected = shifts.for_photo(Some(camera), Some(date(day)));
                assert_eq!(
                    capture_utc(&m, &corrections, None),
                    Ok(utc(&format!("2026-11-{day} 12:00:00"))
                        + SignedDuration::from_secs(expected.into())),
                    "{model} on day {day}"
                );
            }
        }
        assert_eq!(ClockShifts::from_corrections(&corrections), shifts);
    }
}
