//! Small geodesy helpers. Distances between neighbouring track points are short, so the
//! spherical model is accurate enough (error well below GPS accuracy).

use crate::model::GeoPoint;

/// Mean Earth radius (IUGG), metres.
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Great-circle distance in metres (haversine).
pub fn distance_m(a: &GeoPoint, b: &GeoPoint) -> f64 {
    let (lat1, lat2) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lat2 - lat1;
    let dlon = (b.lon - a.lon).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

/// The point at fraction `t` (0..=1) of the way from `a` to `b`, taking the short way across
/// the antimeridian. Elevation is interpolated when both ends have one, else taken from the
/// nearer end.
pub fn interpolate(a: &GeoPoint, b: &GeoPoint, t: f64) -> GeoPoint {
    let t = t.clamp(0.0, 1.0);
    let mut dlon = b.lon - a.lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let mut lon = a.lon + dlon * t;
    if lon > 180.0 {
        lon -= 360.0;
    } else if lon < -180.0 {
        lon += 360.0;
    }
    let ele = match (a.ele, b.ele) {
        (Some(ea), Some(eb)) => Some(ea + (eb - ea) * t),
        _ if t < 0.5 => a.ele,
        _ => b.ele,
    };
    GeoPoint {
        lat: a.lat + (b.lat - a.lat) * t,
        lon,
        ele,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> GeoPoint {
        GeoPoint::new(lat, lon, None).unwrap()
    }

    #[test]
    fn distance_matches_known_values() {
        // One degree of latitude is about 111.2 km.
        assert!((distance_m(&p(10.0, 5.0), &p(11.0, 5.0)) - 111_195.0).abs() < 10.0);
        // Lisbon – Porto, about 274 km.
        let d = distance_m(&p(38.7223, -9.1393), &p(41.1579, -8.6291));
        assert!((d - 274_000.0).abs() < 2_000.0, "{d}");
        assert_eq!(distance_m(&p(1.0, 1.0), &p(1.0, 1.0)), 0.0);
    }

    #[test]
    fn interpolates_across_the_antimeridian() {
        let m = interpolate(&p(0.0, 179.0), &p(2.0, -179.0), 0.5);
        assert!((m.lat - 1.0).abs() < 1e-12);
        assert!((m.lon.abs() - 180.0).abs() < 1e-12);
        let q = interpolate(&p(0.0, 179.0), &p(0.0, -179.0), 0.75);
        assert!((q.lon + 179.5).abs() < 1e-12);
    }

    #[test]
    fn elevation_from_both_or_nearer_end() {
        let a = GeoPoint::new(1.0, 1.0, Some(100.0)).unwrap();
        let b = GeoPoint::new(2.0, 2.0, Some(200.0)).unwrap();
        assert_eq!(interpolate(&a, &b, 0.25).ele, Some(125.0));
        let c = p(2.0, 2.0);
        assert_eq!(interpolate(&a, &c, 0.25).ele, Some(100.0));
        assert_eq!(interpolate(&a, &c, 0.75).ele, None);
    }
}
