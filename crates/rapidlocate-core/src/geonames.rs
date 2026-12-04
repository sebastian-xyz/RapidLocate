//! Place names offline, from GeoNames (<https://www.geonames.org>, CC BY 4.0): the nearest
//! populated place to a position, with its region and country, and the neighbourhood if one is
//! close. The app downloads the data once on request; nothing is looked up online.
//!
//! Files, as published at `https://download.geonames.org/export/dump/`:
//! - `cities500.zip` with `cities500.txt`: places with 500 inhabitants or more, tab-separated
//!   (id, name, ascii name, alternate names, latitude, longitude, feature class, feature code,
//!   country code, cc2, admin1 code, …).
//! - `admin1CodesASCII.txt`: `PT.14<TAB>Lisbon<TAB>Lisbon<TAB>2267056`.
//! - `countryInfo.txt`: `#` comments, then ISO code in column 0 and the name in column 4.
//!
//! Lookups use two k-d trees over points on the unit sphere (places and neighbourhoods), so
//! distances are right everywhere, the poles and the antimeridian included.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;
use ts_rs::TS;

use crate::error::CoreError;
use crate::model::GeoPoint;

pub const CITIES_FILE: &str = "cities500.zip";
pub const ADMIN1_FILE: &str = "admin1CodesASCII.txt";
pub const COUNTRIES_FILE: &str = "countryInfo.txt";
/// Where the files come from.
pub const DOWNLOAD_BASE: &str = "https://download.geonames.org/export/dump/";
/// What the files are allowed to weigh, at most: far above their real size.
pub const MAX_ZIP_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CITIES_BYTES: u64 = 256 * 1024 * 1024;

/// Farther than this from any place, a position gets no place name (open sea, wilderness).
const MAX_CITY_KM: f64 = 50.0;
/// A neighbourhood counts only this close.
const MAX_SUBLOCATION_KM: f64 = 2.0;
const EARTH_RADIUS_KM: f64 = 6371.0;

/// The names written for a position (IPTC Core).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PlaceName {
    pub city: String,
    /// Region (GeoNames' first-level division: state, province, Land).
    pub state: Option<String>,
    pub country: String,
    /// ISO 3166-1 alpha-2.
    pub country_code: String,
    /// Neighbourhood, if one is close.
    pub sublocation: Option<String>,
}

struct Entry {
    name: Box<str>,
    country: [u8; 2],
    admin1: Box<str>,
}

/// The loaded place names.
pub struct Gazetteer {
    places: Vec<Entry>,
    place_tree: KdTree,
    sections: Vec<Entry>,
    section_tree: KdTree,
    regions: HashMap<String, String>,
    countries: HashMap<String, String>,
}

impl std::fmt::Debug for Gazetteer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gazetteer")
            .field("places", &self.places.len())
            .field("sections", &self.sections.len())
            .finish_non_exhaustive()
    }
}

impl Gazetteer {
    /// Reads the three files from `dir`.
    pub fn load(dir: &Path) -> Result<Self, CoreError> {
        let unreadable = |path: &Path, detail: String| CoreError::UnreadableTrack {
            path: path.to_path_buf(),
            detail,
        };
        let zip_path = dir.join(CITIES_FILE);
        let zip = crate::fsutil::read_limited(&zip_path, MAX_ZIP_BYTES)?;
        let cities = crate::zip::entry(&zip, |name| name.ends_with(".txt"), MAX_CITIES_BYTES)
            .map_err(|e| unreadable(&zip_path, e))?;
        let text = |file: &str| -> Result<String, CoreError> {
            let path = dir.join(file);
            let bytes = crate::fsutil::read_limited(&path, MAX_TEXT_BYTES)?;
            String::from_utf8(bytes).map_err(|e| unreadable(&path, e.to_string()))
        };
        let cities = String::from_utf8(cities).map_err(|e| unreadable(&zip_path, e.to_string()))?;
        Self::parse(&cities, &text(ADMIN1_FILE)?, &text(COUNTRIES_FILE)?)
            .map_err(|e| unreadable(&zip_path, e))
    }

    /// Builds the index from the files' contents. Lines that do not fit are skipped; a file
    /// without a single place is an error.
    pub fn parse(cities: &str, admin1: &str, countries: &str) -> Result<Self, String> {
        let mut places = Vec::new();
        let mut place_points = Vec::new();
        let mut sections = Vec::new();
        let mut section_points = Vec::new();
        for line in cities.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let (
                Some(name),
                Some(lat),
                Some(lon),
                Some(class),
                Some(code),
                Some(country),
                Some(admin),
            ) = (
                f.get(1),
                f.get(4).and_then(|v| v.parse::<f64>().ok()),
                f.get(5).and_then(|v| v.parse::<f64>().ok()),
                f.get(6),
                f.get(7),
                f.get(8),
                f.get(10),
            )
            else {
                continue;
            };
            let Some(pos) = GeoPoint::new(lat, lon, None) else {
                continue;
            };
            let country: [u8; 2] = match country.as_bytes() {
                [a, b] => [*a, *b],
                _ => continue,
            };
            if *class != "P" || name.is_empty() {
                continue;
            }
            let entry = Entry {
                name: (*name).into(),
                country,
                admin1: (*admin).into(),
            };
            // Sections of a place (PPLX) are neighbourhoods; historical places (PPLH, PPLQ,
            // PPLW) no longer exist.
            match *code {
                "PPLX" => {
                    sections.push(entry);
                    section_points.push(unit(&pos));
                }
                "PPLH" | "PPLQ" | "PPLW" => {}
                _ => {
                    places.push(entry);
                    place_points.push(unit(&pos));
                }
            }
        }
        if places.is_empty() {
            return Err("no places in the GeoNames file".into());
        }
        let regions = admin1
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Some((f.next()?.to_string(), f.next()?.to_string()))
            })
            .collect();
        let countries = countries
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let f: Vec<&str> = line.split('\t').collect();
                Some((f.first()?.to_string(), f.get(4)?.to_string()))
            })
            .filter(|(code, name)| code.len() == 2 && !name.is_empty())
            .collect();
        Ok(Gazetteer {
            place_tree: KdTree::new(place_points),
            places,
            section_tree: KdTree::new(section_points),
            sections,
            regions,
            countries,
        })
    }

    /// The place name for `pos`; `None` far from any place.
    pub fn name_at(&self, pos: &GeoPoint) -> Option<PlaceName> {
        let point = unit(pos);
        let (index, chord) = self.place_tree.nearest(&point)?;
        if chord_km(chord) > MAX_CITY_KM {
            return None;
        }
        let place = &self.places[index];
        let code = String::from_utf8_lossy(&place.country).into_owned();
        let sublocation = self
            .section_tree
            .nearest(&point)
            .filter(|(_, chord)| chord_km(*chord) <= MAX_SUBLOCATION_KM)
            .map(|(i, _)| &self.sections[i])
            .filter(|s| s.country == place.country)
            .map(|s| s.name.to_string());
        Some(PlaceName {
            city: place.name.to_string(),
            state: self
                .regions
                .get(&format!("{code}.{}", place.admin1))
                .cloned(),
            country: self
                .countries
                .get(&code)
                .cloned()
                .unwrap_or_else(|| code.clone()),
            country_code: code,
            sublocation,
        })
    }

    /// Places in the index, for the status shown to the user.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

/// The point on the unit sphere for a position.
fn unit(pos: &GeoPoint) -> [f64; 3] {
    let (lat, lon) = (pos.lat.to_radians(), pos.lon.to_radians());
    [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
}

/// Kilometres along the surface for a squared chord between unit vectors.
fn chord_km(chord_squared: f64) -> f64 {
    2.0 * EARTH_RADIUS_KM * (chord_squared.sqrt() / 2.0).min(1.0).asin()
}

/// A static k-d tree: the points reordered so that every subrange's middle splits it on
/// one axis (depth modulo 3).
struct KdTree {
    points: Vec<[f64; 3]>,
    /// `index[i]` is the original index of `points[i]`.
    index: Vec<usize>,
}

impl KdTree {
    fn new(points: Vec<[f64; 3]>) -> Self {
        let mut items: Vec<(usize, [f64; 3])> = points.into_iter().enumerate().collect();
        build(&mut items, 0);
        let (index, points) = items.into_iter().unzip();
        KdTree { points, index }
    }

    /// The nearest point's original index and squared distance.
    fn nearest(&self, target: &[f64; 3]) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        search(&self.points, 0, self.points.len(), 0, target, &mut best);
        best.map(|(i, d)| (self.index[i], d))
    }
}

fn build(items: &mut [(usize, [f64; 3])], depth: usize) {
    if items.len() <= 1 {
        return;
    }
    let axis = depth % 3;
    let mid = items.len() / 2;
    items.select_nth_unstable_by(mid, |a, b| a.1[axis].total_cmp(&b.1[axis]));
    let (left, right) = items.split_at_mut(mid);
    build(left, depth + 1);
    build(&mut right[1..], depth + 1);
}

fn search(
    points: &[[f64; 3]],
    start: usize,
    end: usize,
    depth: usize,
    target: &[f64; 3],
    best: &mut Option<(usize, f64)>,
) {
    if start >= end {
        return;
    }
    let mid = start + (end - start) / 2;
    let p = &points[mid];
    let d = (p[0] - target[0]).powi(2) + (p[1] - target[1]).powi(2) + (p[2] - target[2]).powi(2);
    if best.is_none_or(|(_, b)| d < b) {
        *best = Some((mid, d));
    }
    let axis = depth % 3;
    let diff = target[axis] - p[axis];
    let (near, far) = if diff < 0.0 {
        ((start, mid), (mid + 1, end))
    } else {
        ((mid + 1, end), (start, mid))
    };
    search(points, near.0, near.1, depth + 1, target, best);
    if best.is_none_or(|(_, b)| diff * diff < b) {
        search(points, far.0, far.1, depth + 1, target, best);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few lines in the format of `cities500.txt`.
    pub(crate) const CITIES: &str = "\
2267057\tLisbon\tLisbon\tLisboa\t38.71667\t-9.13333\tP\tPPLC\tPT\t\t14\t1106\t\t\t517802\t\t45\tEurope/Lisbon\t2024-01-01
2264508\tAlfama\tAlfama\t\t38.71139\t-9.12972\tP\tPPLX\tPT\t\t14\t1106\t\t\t0\t\t50\tEurope/Lisbon\t2024-01-01
2268339\tFaro\tFaro\t\t37.01869\t-7.92716\tP\tPPLA\tPT\t\t02\t0805\t\t\t41355\t\t15\tEurope/Lisbon\t2024-01-01
2950159\tBerlin\tBerlin\t\t52.52437\t13.41053\tP\tPPLC\tDE\t\t16\t00\t\t\t3426354\t\t74\tEurope/Berlin\t2024-01-01
4031637\tSuva-ish\tSuva\t\t-16.0\t179.99\tP\tPPL\tFJ\t\t01\t\t\t\t1000\t\t1\tPacific/Fiji\t2024-01-01
9999999\tOld Town\tOld Town\t\t38.7\t-9.1\tP\tPPLH\tPT\t\t14\t\t\t\t0\t\t1\tEurope/Lisbon\t2024-01-01
broken line
";
    pub(crate) const ADMIN1: &str = "PT.14\tLisbon\tLisbon\t2267056\nPT.02\tFaro\tFaro\t2268337\nDE.16\tBerlin\tBerlin\t2950157\n";
    pub(crate) const COUNTRIES: &str = "#ISO\tISO3\tISO-Numeric\tfips\tCountry\n\
PT\tPRT\t620\tPO\tPortugal\tLisbon\nDE\tDEU\t276\tGM\tGermany\tBerlin\nFJ\tFJI\t242\tFJ\tFiji\tSuva\n";

    fn gazetteer() -> Gazetteer {
        Gazetteer::parse(CITIES, ADMIN1, COUNTRIES).unwrap()
    }

    #[test]
    fn names_the_nearest_place_with_region_country_and_neighbourhood() {
        let g = gazetteer();
        let name = g
            .name_at(&GeoPoint::new(38.7114, -9.1300, None).unwrap())
            .unwrap();
        assert_eq!(
            name,
            PlaceName {
                city: "Lisbon".into(),
                state: Some("Lisbon".into()),
                country: "Portugal".into(),
                country_code: "PT".into(),
                sublocation: Some("Alfama".into()),
            }
        );
        // Farther out of town: no neighbourhood, and the historical place is never named.
        let name = g
            .name_at(&GeoPoint::new(38.70, -9.10, None).unwrap())
            .unwrap();
        assert_eq!((name.city.as_str(), name.sublocation), ("Lisbon", None));
        assert_eq!(
            g.name_at(&GeoPoint::new(52.5, 13.4, None).unwrap())
                .unwrap()
                .country,
            "Germany"
        );
    }

    #[test]
    fn far_from_any_place_there_is_no_name_and_the_antimeridian_is_no_wall() {
        let g = gazetteer();
        assert_eq!(g.name_at(&GeoPoint::new(30.0, -40.0, None).unwrap()), None);
        let across = g
            .name_at(&GeoPoint::new(-16.0, -179.99, None).unwrap())
            .unwrap();
        assert_eq!(across.city, "Suva-ish");
        assert_eq!(g.len(), 4);
    }

    #[test]
    fn the_tree_finds_what_a_full_scan_finds() {
        // A pseudo-random cloud, checked against brute force.
        let mut seed = 42u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let points: Vec<[f64; 3]> = (0..2000)
            .map(|_| {
                unit(&GeoPoint::new(next() * 170.0 - 85.0, next() * 359.0 - 179.5, None).unwrap())
            })
            .collect();
        let tree = KdTree::new(points.clone());
        for _ in 0..200 {
            let q =
                unit(&GeoPoint::new(next() * 170.0 - 85.0, next() * 359.0 - 179.5, None).unwrap());
            let brute = points
                .iter()
                .map(|p| (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2))
                .fold(f64::MAX, f64::min);
            assert!((tree.nearest(&q).unwrap().1 - brute).abs() < 1e-12);
        }
    }

    #[test]
    fn files_without_places_are_refused() {
        assert!(Gazetteer::parse("garbage\n", ADMIN1, COUNTRIES).is_err());
    }
}
