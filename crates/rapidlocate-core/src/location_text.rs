//! Positions typed or pasted by people: decimal degrees, degrees/minutes(/seconds) with
//! hemisphere letters, and links from Google Maps, Apple Maps and OpenStreetMap or `geo:`
//! URIs – the same formats RapidReady accepts.

use crate::model::GeoPoint;

/// Cap on pasted text length: real map links and coordinate strings are well below this.
const MAX_INPUT_BYTES: usize = 4096;

/// The position in `text`, or `None` if it holds none (or an impossible one).
pub fn parse(text: &str) -> Option<GeoPoint> {
    let text = text.trim();
    if text.len() > MAX_INPUT_BYTES {
        return None;
    }
    from_link(text).or_else(|| from_coordinates(text))
}

fn point(lat: f64, lon: f64) -> Option<GeoPoint> {
    GeoPoint::new(lat, lon, None)
}

/// `lat,lon` starting at the beginning of `s`.
fn pair_at(s: &str, sep: &[char]) -> Option<GeoPoint> {
    let mut nums = s.splitn(3, |c| sep.contains(&c));
    let lat = leading_number(nums.next()?)?;
    let lon = leading_number(nums.next()?.trim_start_matches(['+', ' ']).trim_start())?;
    point(lat, lon)
}

fn leading_number(s: &str) -> Option<f64> {
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+'))))
        .map_or(s.len(), |(i, _)| i);
    s[..end].parse().ok()
}

fn after<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.find(key).map(|i| &s[i + key.len()..])
}

fn from_link(s: &str) -> Option<GeoPoint> {
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("geo:") {
        return pair_at(rest, &[',']);
    }
    if !(lower.starts_with("http") || lower.contains("://") || lower.contains("maps")) {
        return None;
    }
    // Google: …/@38.7139,-9.1394,15z
    if let Some(p) = after(&lower, "/@").and_then(|r| pair_at(r, &[','])) {
        return Some(p);
    }
    // Query parameters: q, ll, query, destination (Google), sll, coordinate (Apple).
    for key in ["q=", "ll=", "query=", "destination=", "sll=", "coordinate="] {
        for (i, _) in lower.match_indices(key) {
            let before = lower[..i].chars().last();
            if matches!(before, Some('?' | '&')) {
                let rest = &lower[i + key.len()..];
                let param = rest.split(['&', '#']).next().unwrap_or(rest);
                if let Some(p) = pair_at(&param.replace("%2c", ","), &[',', ' ', '+']) {
                    return Some(p);
                }
            }
        }
    }
    // OpenStreetMap: ?mlat=…&mlon=… or #map=15/38.7139/-9.1394
    if let (Some(lat), Some(lon)) = (
        after(&lower, "mlat=").and_then(leading_number),
        after(&lower, "mlon=").and_then(leading_number),
    ) {
        return point(lat, lon);
    }
    if let Some(rest) = after(&lower, "#map=") {
        let mut parts = rest.split('/');
        let _zoom = parts.next()?;
        let lat = leading_number(parts.next()?)?;
        let lon = leading_number(parts.next()?)?;
        return point(lat, lon);
    }
    None
}

/// Numbers and hemisphere letters in reading order.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Num(f64),
    Hemi(char),
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    // Decimal commas ("38,7139 -9,1394") only when the text has no decimal points at all.
    let no_points = !text.contains('.');
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let starts_number =
            c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit));
        if starts_number {
            let mut s = String::from(c);
            i += 1;
            while i < chars.len() {
                let d = chars[i];
                let decimal_comma = no_points
                    && d == ','
                    && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                    && chars
                        .get(i.wrapping_sub(1))
                        .is_some_and(char::is_ascii_digit);
                if d.is_ascii_digit() || d == '.' || decimal_comma {
                    s.push(if decimal_comma { '.' } else { d });
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Token::Num(s.parse().ok()?));
            continue;
        }
        match c.to_ascii_uppercase() {
            // O for "Ost" (German east).
            h @ ('N' | 'S' | 'E' | 'W' | 'O') => {
                let next_is_letter = chars.get(i + 1).is_some_and(|n| n.is_alphabetic());
                let prev_is_letter = i > 0 && chars[i - 1].is_alphabetic();
                if next_is_letter || prev_is_letter {
                    return None; // a word, not a hemisphere
                }
                out.push(Token::Hemi(if h == 'O' { 'E' } else { h }));
            }
            _ if c.is_alphabetic() => return None,
            _ => {} // separators: spaces, commas, ° ' " ′ ″ ;
        }
        i += 1;
    }
    Some(out)
}

fn from_coordinates(text: &str) -> Option<GeoPoint> {
    let tokens = tokens(text)?;
    let nums: Vec<f64> = tokens
        .iter()
        .filter_map(|t| {
            if let Token::Num(n) = t {
                Some(*n)
            } else {
                None
            }
        })
        .collect();
    let hemis: Vec<char> = tokens
        .iter()
        .filter_map(|t| {
            if let Token::Hemi(h) = t {
                Some(*h)
            } else {
                None
            }
        })
        .collect();
    let per = match nums.len() {
        2 => 1,
        4 => 2,
        6 => 3,
        _ => return None,
    };
    let value = |part: &[f64]| -> Option<f64> {
        let (deg, rest) = part.split_first()?;
        let mut v = deg.abs();
        for (i, x) in rest.iter().enumerate() {
            if *x < 0.0 || *x >= 60.0 {
                return None;
            }
            v += x / 60f64.powi(i as i32 + 1);
        }
        Some(if deg.is_sign_negative() { -v } else { v })
    };
    let (mut a, mut b) = (value(&nums[..per])?, value(&nums[per..])?);
    match hemis.as_slice() {
        [] => {}
        [h1, h2] => {
            // Letters say which value is which: "9°8'W 38°42'N" works too.
            let lat_first = matches!(h1, 'N' | 'S');
            if lat_first == matches!(h2, 'N' | 'S') {
                return None;
            }
            let sign = |v: f64, h: char| {
                if matches!(h, 'S' | 'W') {
                    -v.abs()
                } else {
                    v.abs()
                }
            };
            if lat_first {
                (a, b) = (sign(a, *h1), sign(b, *h2));
            } else {
                (a, b) = (sign(b, *h2), sign(a, *h1));
            }
        }
        _ => return None,
    }
    point(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ll(text: &str) -> Option<(f64, f64)> {
        parse(text).map(|p| ((p.lat * 1e4).round() / 1e4, (p.lon * 1e4).round() / 1e4))
    }

    #[test]
    fn decimal_degrees_in_common_spellings() {
        assert_eq!(ll("38.7139, -9.1394"), Some((38.7139, -9.1394)));
        assert_eq!(ll("38.7139 -9.1394"), Some((38.7139, -9.1394)));
        assert_eq!(ll("38,7139; -9,1394"), Some((38.7139, -9.1394)));
        assert_eq!(ll("38.7139° N, 9.1394° W"), Some((38.7139, -9.1394)));
        assert_eq!(ll("N 38.7139 W 9.1394"), Some((38.7139, -9.1394)));
    }

    #[test]
    fn degrees_minutes_seconds() {
        assert_eq!(ll("38°42'50.4\"N 9°8'24\"W"), Some((38.714, -9.14)));
        assert_eq!(ll("38° 42.84' N, 9° 8.4' W"), Some((38.714, -9.14)));
        assert_eq!(
            ll("9°8'24\"W 38°42'50.4\"N"),
            Some((38.714, -9.14)),
            "longitude first"
        );
        assert_eq!(
            ll("48°08′N 11°34′O"),
            Some((48.1333, 11.5667)),
            "German O for east"
        );
    }

    #[test]
    fn map_links() {
        assert_eq!(
            ll("https://www.google.com/maps/place/Lisbon/@38.7139,-9.1394,15z/data=x"),
            Some((38.7139, -9.1394))
        );
        assert_eq!(
            ll("https://maps.google.com/?q=38.7139,-9.1394"),
            Some((38.7139, -9.1394))
        );
        assert_eq!(
            ll("https://maps.apple.com/?ll=38.7139,-9.1394&z=15"),
            Some((38.7139, -9.1394))
        );
        assert_eq!(
            ll("https://www.openstreetmap.org/?mlat=38.7139&mlon=-9.1394#map=15/38.7/-9.1"),
            Some((38.7139, -9.1394))
        );
        assert_eq!(
            ll("https://www.openstreetmap.org/#map=17/38.71390/-9.13940"),
            Some((38.7139, -9.1394))
        );
        assert_eq!(ll("geo:38.7139,-9.1394,12"), Some((38.7139, -9.1394)));
    }

    #[test]
    fn refuses_what_is_not_a_position() {
        assert_eq!(ll("Lisbon"), None);
        assert_eq!(ll("12"), None);
        assert_eq!(ll("1 2 3"), None);
        assert_eq!(ll("95, 10"), None, "latitude out of range");
        assert_eq!(ll("38°75'N 9°W"), None, "minutes over 59");
        assert_eq!(ll("38 N 9 N"), None, "two latitudes");
        assert_eq!(ll("https://example.com/page"), None);
    }
}
