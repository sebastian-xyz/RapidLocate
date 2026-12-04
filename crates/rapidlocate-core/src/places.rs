//! Place search: checking what is sent and reading what comes back. The request itself is
//! made by the app (the core has no network access); the service is OpenStreetMap's
//! Nominatim, whose answers are untrusted input like any file.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::CoreError;
use crate::model::GeoPoint;

/// Longer queries are not place names; they are refused before anything is sent.
pub const MAX_QUERY_CHARS: usize = 200;
/// Results shown at most.
pub const MAX_RESULTS: usize = 8;
/// An answer larger than this is not a list of eight places.
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_TEXT_CHARS: usize = 300;

/// A place found by name.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct PlaceHit {
    /// Short name ("Lisboa"); falls back to the first part of `label`.
    pub name: String,
    /// Full description ("Lisboa, Grande Lisboa, Portugal").
    pub label: String,
    pub pos: GeoPoint,
    /// `[west, south, east, north]` in degrees, for zooming to the whole place.
    pub bounds: Option<[f64; 4]>,
}

/// The trimmed query, or why it is not sent.
pub fn check_query(query: &str) -> Result<&str, CoreError> {
    let query = query.trim();
    let invalid = |reason: &str| CoreError::InvalidInput {
        field: "query",
        reason: reason.into(),
    };
    if query.is_empty() {
        return Err(invalid("empty"));
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(invalid("too long"));
    }
    if query.chars().any(char::is_control) {
        return Err(invalid("contains control characters"));
    }
    Ok(query)
}

/// Query parameters for Nominatim's `/search` (format `jsonv2`).
pub fn nominatim_params<'a>(query: &'a str, language: &'a str) -> [(&'static str, &'a str); 4] {
    [
        ("q", query),
        ("format", "jsonv2"),
        ("limit", "8"),
        ("accept-language", language),
    ]
}

#[derive(Deserialize)]
struct NominatimPlace {
    lat: String,
    lon: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    /// `[south, north, west, east]` as strings.
    #[serde(default)]
    boundingbox: Option<[String; 4]>,
}

/// Reads a Nominatim `jsonv2` answer. Entries with impossible coordinates are dropped; texts
/// are shortened. The error is a technical detail for the log.
pub fn parse_nominatim(bytes: &[u8]) -> Result<Vec<PlaceHit>, String> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err("answer too large".into());
    }
    let places: Vec<NominatimPlace> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok(places
        .into_iter()
        .filter_map(|p| {
            let pos = GeoPoint::new(p.lat.parse().ok()?, p.lon.parse().ok()?, None)?;
            let label = shorten(p.display_name.unwrap_or_default());
            let name = match p.name.map(shorten).filter(|n| !n.is_empty()) {
                Some(name) => name,
                None => label
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            };
            Some(PlaceHit {
                name,
                label,
                pos,
                bounds: p.boundingbox.and_then(|b| bounds(&b)),
            })
        })
        .take(MAX_RESULTS)
        .collect())
}

fn bounds([south, north, west, east]: &[String; 4]) -> Option<[f64; 4]> {
    let [s, n, w, e] = [south, north, west, east].map(|v| v.parse::<f64>().ok());
    let (s, n, w, e) = (s?, n?, w?, e?);
    let valid = (-90.0..=90.0).contains(&s)
        && (-90.0..=90.0).contains(&n)
        && (-180.0..=180.0).contains(&w)
        && (-180.0..=180.0).contains(&e)
        && s <= n;
    valid.then_some([w, s, e, n])
}

fn shorten(text: String) -> String {
    if text.chars().count() <= MAX_TEXT_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(MAX_TEXT_CHARS - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    const LISBON: &str = r#"[
      {"place_id":1,"lat":"38.7077507","lon":"-9.1365919","category":"boundary",
       "type":"administrative","name":"Lisboa","display_name":"Lisboa, Grande Lisboa, Portugal",
       "boundingbox":["38.6913994","38.7967584","-9.2298356","-9.0863328"]},
      {"place_id":2,"lat":"95","lon":"0","name":"Broken","display_name":"Broken"},
      {"place_id":3,"lat":"38.71","lon":"-9.13","display_name":"Rua Augusta, Baixa, Lisboa",
       "boundingbox":["x","38.8","-9.2","-9.1"]}
    ]"#;

    #[test]
    fn reads_places_and_drops_impossible_ones() {
        let hits = parse_nominatim(LISBON.as_bytes()).unwrap();
        assert_eq!(hits.len(), 2, "latitude 95 is dropped");
        assert_eq!(hits[0].name, "Lisboa");
        assert_eq!(hits[0].label, "Lisboa, Grande Lisboa, Portugal");
        assert_eq!(hits[0].pos.lat, 38.7077507);
        assert_eq!(
            hits[0].bounds,
            Some([-9.2298356, 38.6913994, -9.0863328, 38.7967584])
        );
        assert_eq!(hits[1].name, "Rua Augusta", "first part of the label");
        assert_eq!(
            hits[1].bounds, None,
            "a broken box is left out, not the place"
        );
    }

    #[test]
    fn refuses_odd_answers() {
        assert!(parse_nominatim(b"{\"error\":\"rate limited\"}").is_err());
        assert!(parse_nominatim(&vec![b' '; MAX_RESPONSE_BYTES + 1]).is_err());
        let long = format!(
            r#"[{{"lat":"1","lon":"2","display_name":"{}"}}]"#,
            "x".repeat(5000)
        );
        let hits = parse_nominatim(long.as_bytes()).unwrap();
        assert_eq!(hits[0].label.chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn checks_queries_before_sending() {
        assert_eq!(check_query("  Lisboa ").unwrap(), "Lisboa");
        for bad in ["", "   ", "a\u{7}b", &"x".repeat(MAX_QUERY_CHARS + 1)] {
            assert_eq!(
                check_query(bad).unwrap_err().code(),
                ErrorCode::InvalidInput
            );
        }
        let params = nominatim_params("Lisboa", "de");
        assert!(params.contains(&("accept-language", "de")));
    }
}
