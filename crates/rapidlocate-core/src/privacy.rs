//! Privacy zones: places such as home where photos must not show where they
//! were taken. A photo inside a zone gets the zone's stand-in point, or no position at all.

use std::f64::consts::TAU;

use crate::geo::distance_m;
use crate::model::{GeoPoint, Place, PrivacyMode, PrivacyZone, ZoneAction};

/// Smallest and largest zone radius, metres.
pub const MIN_RADIUS_M: f64 = 50.0;
pub const MAX_RADIUS_M: f64 = 10_000.0;
/// A stand-in lies at least this share of the radius away from the centre.
const STAND_IN_MIN_SHARE: f64 = 0.5;
/// Mean Earth radius (IUGG), metres; as in [`crate::geo`].
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Clamps `radius_m` to the valid range; non-finite values fail closed to [`MIN_RADIUS_M`].
pub fn clamp_radius(radius_m: f64) -> f64 {
    if radius_m.is_finite() {
        radius_m.clamp(MIN_RADIUS_M, MAX_RADIUS_M)
    } else {
        MIN_RADIUS_M
    }
}

/// The zone `pos` lies in, if any. Where zones overlap, any [`ZoneAction::Omit`] zone wins
/// over [`ZoneAction::Replace`] regardless of list order (fail-closed); among zones of the
/// same kind, the first listed wins.
pub fn zone_at<'a>(zones: &'a [PrivacyZone], pos: &GeoPoint) -> Option<&'a PrivacyZone> {
    let mut replace: Option<&'a PrivacyZone> = None;
    for zone in zones {
        let radius = clamp_radius(zone.radius_m);
        if distance_m(&zone.center, pos) <= radius {
            if matches!(zone.action, ZoneAction::Omit) {
                return Some(zone);
            }
            if replace.is_none() {
                replace = Some(zone);
            }
        }
    }
    replace
}

/// A stand-in for a zone: a point between half the radius and the radius from the centre,
/// evenly spread over that ring, so it never gives the centre away yet stays in the
/// neighbourhood. `u` and `v` are random numbers in `[0, 1)`.
pub fn stand_in(center: &GeoPoint, radius_m: f64, u: f64, v: f64) -> GeoPoint {
    let inner = radius_m * STAND_IN_MIN_SHARE;
    let distance =
        (inner * inner + u.clamp(0.0, 1.0) * (radius_m * radius_m - inner * inner)).sqrt();
    destination(center, distance, v.clamp(0.0, 1.0) * TAU)
}

/// Whether `point` can serve as stand-in for a zone at `center` with `radius_m`; not after
/// the place was moved or the radius changed.
pub fn is_stand_in(center: &GeoPoint, radius_m: f64, point: &GeoPoint) -> bool {
    let d = distance_m(center, point);
    // A metre of slack for rounding on the way through JSON.
    d >= radius_m * STAND_IN_MIN_SHARE - 1.0 && d <= radius_m + 1.0
}

/// The point `distance_m` from `start` in direction `bearing` (radians from north).
fn destination(start: &GeoPoint, distance_m: f64, bearing: f64) -> GeoPoint {
    let angle = distance_m / EARTH_RADIUS_M;
    let (lat1, lon1) = (start.lat.to_radians(), start.lon.to_radians());
    let sin_lat2 =
        (lat1.sin() * angle.cos() + lat1.cos() * angle.sin() * bearing.cos()).clamp(-1.0, 1.0);
    let lat2 = sin_lat2.asin();
    let lon2 = lon1
        + (bearing.sin() * angle.sin() * lat1.cos()).atan2(angle.cos() - lat1.sin() * lat2.sin());
    let mut lat = lat2.to_degrees().clamp(-90.0, 90.0);
    let lon = (lon2.to_degrees() + 180.0).rem_euclid(360.0) - 180.0;
    // Avoid exact Null Island (0, 0), which `GeoPoint::new` treats as "no fix".
    if lat == 0.0 && lon == 0.0 {
        lat = 1e-5;
    }
    GeoPoint {
        lat,
        lon,
        ele: None,
    }
}

impl Place {
    /// The place as privacy zone, if it is one. A zone that should write a stand-in but has
    /// none (yet) writes no position: never the real one.
    pub fn zone(&self) -> Option<PrivacyZone> {
        let privacy = self.privacy.as_ref()?;
        let radius_m = clamp_radius(privacy.radius_m);
        let action = match (privacy.mode, privacy.stand_in) {
            (PrivacyMode::Nearby, Some(pos)) if is_stand_in(&self.pos, radius_m, &pos) => {
                ZoneAction::Replace { pos }
            }
            _ => ZoneAction::Omit,
        };
        Some(PrivacyZone {
            center: self.pos,
            radius_m,
            action,
        })
    }

    /// Gives a zone that writes a nearby point a fitting stand-in, from `random` (two numbers
    /// in `[0, 1)`) where it has none or the place moved; drops it where none is needed.
    /// Without random numbers (`None`) it keeps none, and the zone writes no position.
    pub fn complete(&mut self, random: impl FnOnce() -> Option<(f64, f64)>) {
        let center = self.pos;
        let Some(privacy) = self.privacy.as_mut() else {
            return;
        };
        privacy.radius_m = clamp_radius(privacy.radius_m);
        match privacy.mode {
            PrivacyMode::Omit => privacy.stand_in = None,
            PrivacyMode::Nearby => {
                let fits = privacy
                    .stand_in
                    .is_some_and(|p| is_stand_in(&center, privacy.radius_m, &p));
                if !fits {
                    privacy.stand_in =
                        random().map(|(u, v)| stand_in(&center, privacy.radius_m, u, v));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PlacePrivacy;

    fn p(lat: f64, lon: f64) -> GeoPoint {
        GeoPoint::new(lat, lon, None).unwrap()
    }

    #[test]
    fn stand_ins_stay_in_the_ring() {
        let home = p(38.7223, -9.1393);
        for (u, v) in [(0.0, 0.0), (0.999, 0.25), (0.5, 0.5), (0.3, 0.999)] {
            let point = stand_in(&home, 400.0, u, v);
            let d = distance_m(&home, &point);
            assert!((199.0..=401.0).contains(&d), "{d} m");
            assert!(is_stand_in(&home, 400.0, &point));
        }
        // Near the antimeridian and the pole the point stays valid.
        let east = stand_in(&p(10.0, 179.999), 1000.0, 1.0, 0.25);
        assert!(east.lon < -179.0 && GeoPoint::new(east.lat, east.lon, None).is_some());
        let north = stand_in(&p(89.9999, 0.0), 1000.0, 1.0, 0.0);
        assert!(GeoPoint::new(north.lat, north.lon, None).is_some());
    }

    #[test]
    fn photos_in_a_zone_are_found_first_zone_first() {
        let zones = [
            PrivacyZone {
                center: p(38.7223, -9.1393),
                radius_m: 300.0,
                action: ZoneAction::Omit,
            },
            PrivacyZone {
                center: p(38.7223, -9.1393),
                radius_m: 3000.0,
                action: ZoneAction::Replace {
                    pos: p(38.74, -9.14),
                },
            },
        ];
        assert_eq!(
            zone_at(&zones, &p(38.7240, -9.1393)).map(|z| z.radius_m),
            Some(300.0)
        );
        assert_eq!(
            zone_at(&zones, &p(38.7400, -9.1393)).map(|z| z.radius_m),
            Some(3000.0)
        );
        assert!(zone_at(&zones, &p(38.80, -9.1393)).is_none());
    }

    #[test]
    fn a_place_gets_a_stand_in_and_never_writes_the_real_position() {
        let mut home = Place {
            name: "Home".into(),
            pos: p(38.7223, -9.1393),
            privacy: Some(PlacePrivacy {
                radius_m: 20.0,
                mode: PrivacyMode::Nearby,
                stand_in: None,
            }),
        };
        // Without a stand-in: no position rather than the real one.
        assert_eq!(home.zone().unwrap().action, ZoneAction::Omit);
        home.complete(|| Some((0.5, 0.5)));
        let privacy = home.privacy.clone().unwrap();
        assert_eq!(
            privacy.radius_m, MIN_RADIUS_M,
            "too small a zone is widened"
        );
        let first = privacy.stand_in.unwrap();
        assert!(matches!(home.zone().unwrap().action, ZoneAction::Replace { pos } if pos == first));
        // Kept while it fits, made again after a move.
        home.complete(|| unreachable!());
        home.pos = p(38.75, -9.10);
        assert_eq!(home.zone().unwrap().action, ZoneAction::Omit);
        home.complete(|| None);
        assert_eq!(home.zone().unwrap().action, ZoneAction::Omit);
        home.complete(|| Some((0.1, 0.9)));
        assert_ne!(home.privacy.as_ref().unwrap().stand_in, Some(first));
        home.privacy.as_mut().unwrap().mode = PrivacyMode::Omit;
        home.complete(|| unreachable!());
        assert_eq!(home.privacy.unwrap().stand_in, None);
    }

    #[test]
    fn omit_wins_over_overlapping_replace_regardless_of_order() {
        let zones = [
            PrivacyZone {
                center: p(38.7223, -9.1393),
                radius_m: 3000.0,
                action: ZoneAction::Replace {
                    pos: p(38.74, -9.14),
                },
            },
            PrivacyZone {
                center: p(38.7223, -9.1393),
                radius_m: 300.0,
                action: ZoneAction::Omit,
            },
        ];
        assert_eq!(
            zone_at(&zones, &p(38.7240, -9.1393)).map(|z| z.action),
            Some(ZoneAction::Omit)
        );
        assert!(matches!(
            zone_at(&zones, &p(38.7400, -9.1393)).map(|z| z.action),
            Some(ZoneAction::Replace { .. })
        ));
    }

    #[test]
    fn non_finite_or_zero_radius_clamps_instead_of_disabling_zone() {
        let mut place = Place {
            name: "Home".into(),
            pos: p(38.7223, -9.1393),
            privacy: Some(PlacePrivacy {
                radius_m: f64::NAN,
                mode: PrivacyMode::Omit,
                stand_in: None,
            }),
        };
        assert_eq!(place.zone().unwrap().radius_m, MIN_RADIUS_M);
        place.complete(|| None);
        assert_eq!(place.privacy.as_ref().unwrap().radius_m, MIN_RADIUS_M);
        let z = place.zone().unwrap();
        assert!(zone_at(&[z], &p(38.7223, -9.1393)).is_some());
    }
}
