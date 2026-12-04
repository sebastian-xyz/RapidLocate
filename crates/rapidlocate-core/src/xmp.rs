//! GPS in XMP packets: written in the form the XMP specification and Lightroom use
//! (`exif:GPSLatitude="38,42.84000000N"`), read in that form and in the decimal form
//! RapidReady writes. Optionally also place names (IPTC Core: `photoshop:City`,
//! `photoshop:State`, `photoshop:Country`, `Iptc4xmpCore:CountryCode`,
//! `Iptc4xmpCore:Location`) and the capture time with its zone (`exif:DateTimeOriginal`,
//! `photoshop:DateCreated`).
//!
//! Updating an existing packet streams it through unchanged except for the properties written:
//! every `exif:GPS*` attribute and element is removed – but for the camera direction when a
//! real position is written –, and the place or time properties when new ones are written; the
//! new values are added to the first `rdf:Description`. Namespaces
//! are resolved properly, so prefixes other than `exif` and `rdf` work. A packet that is not
//! well-formed is refused, never "repaired".

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, QName, ResolveResult};
use quick_xml::{NsReader, Writer, XmlVersion};

use crate::geonames::PlaceName;
use crate::model::GeoPoint;

pub const EXIF_NS: &str = "http://ns.adobe.com/exif/1.0/";
pub const PHOTOSHOP_NS: &str = "http://ns.adobe.com/photoshop/1.0/";
pub const IPTC_CORE_NS: &str = "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/";
const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// What is written besides the position, each only if given.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Extras<'a> {
    pub place: Option<&'a PlaceName>,
    /// Capture time with zone, `2026-11-14T10:24:05+01:00`.
    pub taken: Option<&'a str>,
    /// The position is a privacy zone's stand-in, not where the photo was taken: the camera
    /// direction goes too, as it belongs to the real spot.
    pub stand_in: bool,
}

/// Where the camera pointed, from its compass: true of the photo whatever position is
/// written, so kept with a new real position. Everything else in `exif:GPS*` (fix time, speed,
/// direction of travel, precision, destination) belongs to the old position and goes.
pub const DIRECTION_PROPERTIES: [&str; 2] = ["GPSImgDirection", "GPSImgDirectionRef"];

const PLACE_PROPERTIES: [(&str, &str); 5] = [
    (PHOTOSHOP_NS, "City"),
    (PHOTOSHOP_NS, "State"),
    (PHOTOSHOP_NS, "Country"),
    (IPTC_CORE_NS, "CountryCode"),
    (IPTC_CORE_NS, "Location"),
];
const TIME_PROPERTIES: [(&str, &str); 2] =
    [(EXIF_NS, "DateTimeOriginal"), (PHOTOSHOP_NS, "DateCreated")];

impl Extras<'_> {
    /// True for the properties this write replaces; `keep_direction` spares the camera
    /// direction.
    fn owns(&self, ns: Option<&str>, local: &str, keep_direction: bool) -> bool {
        let Some(ns) = ns else {
            return false;
        };
        let gps = ns == EXIF_NS
            && local.starts_with("GPS")
            && !(keep_direction && DIRECTION_PROPERTIES.contains(&local));
        gps || ((self.place.is_some() || self.stand_in) && PLACE_PROPERTIES.contains(&(ns, local)))
            || (self.taken.is_some() && TIME_PROPERTIES.contains(&(ns, local)))
    }
}

/// A new XMP packet that holds only `pos`.
pub fn new_packet(pos: &GeoPoint) -> String {
    new_packet_with(pos, &Extras::default())
}

/// A new XMP packet that holds `pos` and `extras`.
pub fn new_packet_with(pos: &GeoPoint, extras: &Extras) -> String {
    let skeleton = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"RapidLocate {}\">\n \
         <rdf:RDF xmlns:rdf=\"{RDF_NS}\">\n  \
         <rdf:Description rdf:about=\"\"\n    xmlns:exif=\"{EXIF_NS}\"/>\n \
         </rdf:RDF>\n\
         </x:xmpmeta>\n\
         <?xpacket end=\"w\"?>\n",
        crate::VERSION
    );
    // The skeleton is ours and well-formed, so this cannot fail; fall back to it regardless.
    set_location(&skeleton, Some(pos), extras).unwrap_or(skeleton)
}

/// `xmp` with `pos` written, or with all GPS properties removed for `None`. A real position
/// keeps the camera direction ([`DIRECTION_PROPERTIES`]); the other GPS properties go.
/// The error is a technical detail for the message.
pub fn set_gps(xmp: &str, pos: Option<&GeoPoint>) -> Result<String, String> {
    set_location(xmp, pos, &Extras::default())
}

/// Like [`set_gps`], and also replaces the place or time properties given in `extras`.
pub fn set_location(xmp: &str, pos: Option<&GeoPoint>, extras: &Extras) -> Result<String, String> {
    let mut reader = NsReader::from_str(xmp);
    let mut writer = Writer::new(Vec::with_capacity(xmp.len() + 256));
    let mut placed = pos.is_none();
    let keep_direction = pos.is_some() && !extras.stand_in;
    let mut skip_depth = 0usize; // > 0 while inside an old GPS element
    let mut held_space: Option<Event> = None; // indentation before the next element
    let mut depth = 0usize; // open elements; a truncated file must not pass as complete

    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("invalid XML at byte {}: {e}", reader.error_position()))?;
        if skip_depth > 0 {
            match event {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                Event::Eof => return Err("unexpected end inside a GPS element".into()),
                _ => {}
            }
            continue;
        }
        let kind = match &event {
            Event::Text(t) if t.trim().is_empty() => Kind::Space,
            Event::Start(e) | Event::Empty(e) => {
                let ns = element_ns(&reader, e);
                let local = e.local_name();
                if extras.owns(ns, local.as_ref(), keep_direction) {
                    Kind::OldGps
                } else if ns == Some(RDF_NS) && local.as_ref() == "Description" {
                    Kind::Description
                } else {
                    Kind::Other
                }
            }
            Event::Eof if depth == 0 => break,
            Event::Eof => return Err("unexpected end of file".into()),
            _ => Kind::Other,
        };
        match (&kind, &event) {
            (Kind::OldGps, _) => {}
            (_, Event::Start(_)) => depth += 1,
            (_, Event::End(_)) => depth = depth.checked_sub(1).ok_or("unbalanced end tag")?,
            _ => {}
        }
        match kind {
            Kind::Space => {
                if let Some(space) = held_space.replace(event) {
                    write(&mut writer, space)?;
                }
            }
            Kind::OldGps => {
                held_space = None; // drop the line the old element stood on
                skip_depth = usize::from(matches!(event, Event::Start(_)));
            }
            Kind::Description => {
                let add = if placed { None } else { pos };
                placed = true;
                let event = match event {
                    Event::Start(e) => Event::Start(rebuild_description(
                        &reader,
                        &e,
                        add,
                        extras,
                        keep_direction,
                    )?),
                    Event::Empty(e) => Event::Empty(rebuild_description(
                        &reader,
                        &e,
                        add,
                        extras,
                        keep_direction,
                    )?),
                    other => other,
                };
                flush(&mut writer, &mut held_space)?;
                write(&mut writer, event)?;
            }
            Kind::Other => {
                flush(&mut writer, &mut held_space)?;
                write(&mut writer, event)?;
            }
        }
    }
    flush(&mut writer, &mut held_space)?;
    if !placed {
        return Err("no rdf:Description to hold the position".into());
    }
    let mut out = String::from_utf8(writer.into_inner()).map_err(|e| e.to_string())?;
    // A byte order mark the file had stays.
    if xmp.starts_with('\u{feff}') && !out.starts_with('\u{feff}') {
        out.insert(0, '\u{feff}');
    }
    // Belt and braces: what we write must parse and read back as what we meant to write.
    let back = read_gps(&out)?;
    let same = match (back, pos) {
        (None, None) => true,
        (Some(a), Some(b)) => (a.lat - b.lat).abs() < 1e-6 && (a.lon - b.lon).abs() < 1e-6,
        _ => false,
    };
    if !same {
        return Err("written position does not read back".into());
    }
    Ok(out)
}

enum Kind {
    Space,
    OldGps,
    Description,
    Other,
}

fn write(writer: &mut Writer<Vec<u8>>, event: Event) -> Result<(), String> {
    writer.write_event(event).map_err(|e| e.to_string())
}

fn flush(writer: &mut Writer<Vec<u8>>, held: &mut Option<Event>) -> Result<(), String> {
    match held.take() {
        Some(space) => write(writer, space),
        None => Ok(()),
    }
}

/// The position stored in `xmp`, if any.
pub fn read_gps(xmp: &str) -> Result<Option<GeoPoint>, String> {
    let mut reader = NsReader::from_str(xmp);
    let mut values = GpsValues::default();
    let mut current: Option<GpsField> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("invalid XML at byte {}: {e}", reader.error_position()))?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let ns = element_ns(&reader, e);
                if ns == Some(RDF_NS) && e.local_name().as_ref() == "Description" {
                    for attr in e.attributes() {
                        let attr = attr.map_err(|e| e.to_string())?;
                        let (attr_ns, local) = reader.resolver().resolve_attribute(attr.key);
                        if namespace_of(attr_ns) == Some(EXIF_NS)
                            && let Some(field) = GpsField::from_name(local.as_ref())
                        {
                            let value = attr
                                .normalized_value(XmlVersion::Implicit1_0)
                                .map_err(|e| e.to_string())?;
                            values.set(field, &value);
                        }
                    }
                }
                current = match event {
                    Event::Start(_) if ns == Some(EXIF_NS) => {
                        GpsField::from_name(e.local_name().as_ref())
                    }
                    _ => None,
                };
            }
            Event::Text(t) => {
                if let Some(field) = current {
                    values.set(field, &t.xml10_content());
                }
            }
            Event::End(_) => current = None,
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(values.point())
}

fn element_ns<'r>(reader: &'r NsReader<&[u8]>, e: &BytesStart) -> Option<&'r str> {
    namespace_of(reader.resolver().resolve_element(e.name()).0)
}

fn namespace_of(ns: ResolveResult<'_>) -> Option<&str> {
    match ns {
        ResolveResult::Bound(Namespace(uri)) => Some(uri),
        _ => None,
    }
}

/// The `rdf:Description` start tag without the properties replaced, plus `pos` and `extras`
/// if given.
fn rebuild_description(
    reader: &NsReader<&[u8]>,
    e: &BytesStart,
    pos: Option<&GeoPoint>,
    extras: &Extras,
    keep_direction: bool,
) -> Result<BytesStart<'static>, String> {
    let resolver = reader.resolver();
    let name = e.name();
    let raw = e.attributes_raw();
    // Keep the file's layout: what stands before the first attribute, and between the others
    // (on their own lines if they were, with the file's line ends). Restrict to XML 1.0
    // whitespace so Unicode spaces inside attribute values are never copied into separators.
    let xml_ws = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let first = match &raw[..raw.len() - raw.trim_start_matches(xml_ws).len()] {
        "" => " ",
        leading => leading,
    };
    let separator = match raw.rfind('\n') {
        Some(i) => {
            let start = if raw[..i].ends_with('\r') { i - 1 } else { i };
            &raw[start..raw.len() - raw[i..].trim_start_matches(xml_ws).len()]
        }
        None => " ",
    };
    let mut content = String::from(name.as_ref());
    let mut kept = 0;
    for attr in e.attributes() {
        let attr = attr.map_err(|e| e.to_string())?;
        let (ns, local) = resolver.resolve_attribute(attr.key);
        if extras.owns(namespace_of(ns), local.as_ref(), keep_direction) {
            continue;
        }
        // Raw values stay escaped; a single-quoted value may hold `"`, which needs escaping
        // inside the double quotes used here.
        content.push_str(next(&mut kept, first, separator));
        content.push_str(attr.key.as_ref());
        content.push_str("=\"");
        content.push_str(&attr.value.replace('"', "&quot;"));
        content.push('"');
    }
    let mut properties: Vec<(&str, &str, String)> = Vec::new();
    if let Some(pos) = pos {
        properties.extend(
            gps_properties(pos)
                .into_iter()
                .map(|(k, v)| (EXIF_NS, k, v)),
        );
        properties.extend(extra_properties(extras));
    }
    // One prefix per namespace: the one the packet binds it to, else the usual one, or a
    // fresh one if the usual prefix means something else here.
    let mut prefixes: Vec<(&str, String)> = Vec::new();
    for (ns, key, value) in properties {
        let prefix = match prefixes.iter().find(|(n, _)| *n == ns) {
            Some((_, p)) => p.clone(),
            None => {
                let usual = usual_prefix(ns);
                let mut chosen: Option<String> = None;
                let mut candidate = usual.to_string();
                let mut suffix = 0u32;
                while chosen.is_none() {
                    let probe = format!("{candidate}:x");
                    match resolver.resolve_attribute(QName(&probe)).0 {
                        ResolveResult::Bound(Namespace(uri)) if uri == ns => {
                            chosen = Some(candidate.clone());
                        }
                        ResolveResult::Bound(_) => {
                            candidate = if suffix == 0 {
                                format!("rl{usual}")
                            } else {
                                format!("rl{usual}{suffix}")
                            };
                            suffix += 1;
                        }
                        _ => {
                            let sep = next(&mut kept, first, separator);
                            push_attr(&mut content, sep, &format!("xmlns:{candidate}"), ns);
                            chosen = Some(candidate.clone());
                        }
                    }
                }
                let prefix = chosen.unwrap_or_else(|| usual.to_string());
                prefixes.push((ns, prefix.clone()));
                prefix
            }
        };
        let clean: String = value
            .chars()
            .filter(|&c| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'))
            .collect();
        push_attr(
            &mut content,
            next(&mut kept, first, separator),
            &format!("{prefix}:{key}"),
            &quick_xml::escape::escape(clean.as_str()),
        );
    }
    let name_len = name.as_ref().len();
    Ok(BytesStart::from_content(content, name_len))
}

/// What goes before the next attribute: the leading space for the first, else the separator.
fn next<'s>(count: &mut usize, first: &'s str, separator: &'s str) -> &'s str {
    *count += 1;
    if *count == 1 { first } else { separator }
}

fn push_attr(content: &mut String, separator: &str, key: &str, value: &str) {
    content.push_str(separator);
    content.push_str(key);
    content.push_str("=\"");
    content.push_str(value);
    content.push('"');
}

fn usual_prefix(ns: &str) -> &'static str {
    match ns {
        PHOTOSHOP_NS => "photoshop",
        IPTC_CORE_NS => "Iptc4xmpCore",
        _ => "exif",
    }
}

/// Place names and capture time, as (namespace, name, value).
fn extra_properties(extras: &Extras) -> Vec<(&'static str, &'static str, String)> {
    let mut props = Vec::new();
    if let Some(place) = extras.place {
        props.push((PHOTOSHOP_NS, "City", place.city.clone()));
        if let Some(state) = &place.state {
            props.push((PHOTOSHOP_NS, "State", state.clone()));
        }
        props.push((PHOTOSHOP_NS, "Country", place.country.clone()));
        props.push((IPTC_CORE_NS, "CountryCode", place.country_code.clone()));
        if let Some(sublocation) = &place.sublocation {
            props.push((IPTC_CORE_NS, "Location", sublocation.clone()));
        }
    }
    if let Some(taken) = extras.taken {
        props.push((EXIF_NS, "DateTimeOriginal", taken.to_string()));
        props.push((PHOTOSHOP_NS, "DateCreated", taken.to_string()));
    }
    props
}

/// The properties written for a position, in this order.
fn gps_properties(pos: &GeoPoint) -> Vec<(&'static str, String)> {
    let mut props = vec![
        ("GPSLatitude", format_coordinate(pos.lat, 'N', 'S')),
        ("GPSLongitude", format_coordinate(pos.lon, 'E', 'W')),
    ];
    if let Some(ele) = pos.ele {
        let ref_ = if ele < 0.0 { "1" } else { "0" };
        props.push(("GPSAltitudeRef", ref_.to_string()));
        props.push((
            "GPSAltitude",
            format!("{}/100", (ele.abs() * 100.0).round() as u64),
        ));
    }
    props
}

/// `DDD,MM.mmmmmmmmK` as in the XMP specification (8 decimals of a minute ≈ 0.02 mm).
fn format_coordinate(value: f64, positive: char, negative: char) -> String {
    const UNITS_PER_MINUTE: u64 = 100_000_000;
    let hemisphere = if value < 0.0 { negative } else { positive };
    let units = (value.abs() * 60.0 * UNITS_PER_MINUTE as f64).round() as u64;
    let degrees = units / (60 * UNITS_PER_MINUTE);
    let rest = units % (60 * UNITS_PER_MINUTE);
    format!(
        "{degrees},{}.{:08}{hemisphere}",
        rest / UNITS_PER_MINUTE,
        rest % UNITS_PER_MINUTE
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpsField {
    Latitude,
    LatitudeRef,
    Longitude,
    LongitudeRef,
    Altitude,
    AltitudeRef,
}

impl GpsField {
    fn from_name(local: &str) -> Option<Self> {
        Some(match local {
            "GPSLatitude" => GpsField::Latitude,
            "GPSLatitudeRef" => GpsField::LatitudeRef, // not in the spec; RapidReady writes it
            "GPSLongitude" => GpsField::Longitude,
            "GPSLongitudeRef" => GpsField::LongitudeRef,
            "GPSAltitude" => GpsField::Altitude,
            "GPSAltitudeRef" => GpsField::AltitudeRef,
            _ => return None,
        })
    }
}

#[derive(Debug, Default)]
struct GpsValues {
    lat: Option<String>,
    lat_ref: Option<String>,
    lon: Option<String>,
    lon_ref: Option<String>,
    alt: Option<String>,
    alt_ref: Option<String>,
}

impl GpsValues {
    fn set(&mut self, field: GpsField, value: &str) {
        let slot = match field {
            GpsField::Latitude => &mut self.lat,
            GpsField::LatitudeRef => &mut self.lat_ref,
            GpsField::Longitude => &mut self.lon,
            GpsField::LongitudeRef => &mut self.lon_ref,
            GpsField::Altitude => &mut self.alt,
            GpsField::AltitudeRef => &mut self.alt_ref,
        };
        slot.get_or_insert_with(|| value.trim().to_string());
    }

    fn point(&self) -> Option<GeoPoint> {
        let lat = parse_coordinate(self.lat.as_deref()?, self.lat_ref.as_deref())?;
        let lon = parse_coordinate(self.lon.as_deref()?, self.lon_ref.as_deref())?;
        let ele = self.alt.as_deref().and_then(parse_number).map(|a| {
            if self.alt_ref.as_deref() == Some("1") {
                -a.abs()
            } else {
                a
            }
        });
        GeoPoint::new(lat, lon, ele)
    }
}

/// `DDD,MM,SSK`, `DDD,MM.mmK` or decimal degrees with or without hemisphere letter.
fn parse_coordinate(text: &str, reference: Option<&str>) -> Option<f64> {
    let text = text.trim();
    let (number, hemisphere) = match text.chars().last()? {
        c @ ('N' | 'S' | 'E' | 'W' | 'n' | 's' | 'e' | 'w') => {
            (&text[..text.len() - 1], Some(c.to_ascii_uppercase()))
        }
        _ => (
            text,
            reference
                .and_then(|r| r.trim().chars().next())
                .map(|c| c.to_ascii_uppercase()),
        ),
    };
    let parts: Vec<f64> = number
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    if parts.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let (value, signed_negative) = match parts.as_slice() {
        [d] => (d.abs(), d.is_sign_negative()),
        [d, m] if *m >= 0.0 && *m < 60.0 => (d.abs() + m / 60.0, d.is_sign_negative()),
        [d, m, s] if *m >= 0.0 && *m < 60.0 && *s >= 0.0 && *s < 60.0 => {
            (d.abs() + m / 60.0 + s / 3600.0, d.is_sign_negative())
        }
        _ => return None,
    };
    let negative = match hemisphere {
        Some('S' | 'W') => true,
        Some('N' | 'E') => false,
        _ => signed_negative,
    };
    Some(if negative { -value } else { value })
}

/// A rational `a/b` or a decimal number.
fn parse_number(text: &str) -> Option<f64> {
    match text.split_once('/') {
        Some((n, d)) => {
            let (n, d): (f64, f64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
            (d != 0.0).then(|| n / d)
        }
        None => text.trim().parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lisbon() -> GeoPoint {
        GeoPoint::new(38.714, -9.14, Some(12.5)).unwrap()
    }

    #[test]
    fn keeps_line_ends_layout_and_byte_order_mark() {
        let crlf = "\u{feff}<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\r\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\r\n  <rdf:Description rdf:about=\"\"\r\n    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\r\n    xmp:Rating=\"3\"/>\r\n </rdf:RDF>\r\n</x:xmpmeta>\r\n";
        let out = set_gps(crlf, Some(&lisbon())).unwrap();
        assert!(out.starts_with('\u{feff}'), "byte order mark kept");
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "only CRLF line ends:\n{out}"
        );
        assert!(
            out.contains("<rdf:Description rdf:about=\"\"\r\n    xmlns:xmp="),
            "{out}"
        );
        assert!(
            out.contains("\r\n    exif:GPSLatitude=\"38,42.84000000N\""),
            "{out}"
        );
        // Taking the position out again gives the original back.
        assert_eq!(
            set_gps(&out, None)
                .unwrap()
                .replace("\r\n    xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"", ""),
            crlf
        );
    }

    #[test]
    fn formats_coordinates_like_the_spec() {
        assert_eq!(format_coordinate(38.714, 'N', 'S'), "38,42.84000000N");
        assert_eq!(format_coordinate(-9.14, 'E', 'W'), "9,8.40000000W");
        assert_eq!(format_coordinate(-0.5, 'N', 'S'), "0,30.00000000S");
        // Rounding up to the next degree must not produce 60 minutes.
        assert_eq!(
            format_coordinate(47.9999999999999, 'N', 'S'),
            "48,0.00000000N"
        );
    }

    #[test]
    fn parses_spec_and_decimal_forms() {
        assert_eq!(parse_coordinate("38,42.84N", None), Some(38.714));
        assert_eq!(
            parse_coordinate("38,42,50.4N", None).map(|v| (v * 1e6).round()),
            Some(38_714_000.0)
        );
        assert_eq!(parse_coordinate("9.140000W", None), Some(-9.14));
        assert_eq!(parse_coordinate("9.14", Some("W")), Some(-9.14));
        assert_eq!(parse_coordinate("abc", None), None);
        assert_eq!(parse_number("1250/100"), Some(12.5));
        assert_eq!(parse_number("12.5"), Some(12.5));
        assert_eq!(parse_number("1/0"), None);
    }

    #[test]
    fn new_packet_reads_back() {
        let xmp = new_packet(&lisbon());
        assert!(xmp.starts_with("<?xpacket begin="));
        assert!(xmp.contains("exif:GPSLatitude=\"38,42.84000000N\""));
        assert!(xmp.contains("exif:GPSAltitude=\"1250/100\""));
        let back = read_gps(&xmp).unwrap().unwrap();
        assert!((back.lat - 38.714).abs() < 1e-9 && (back.lon + 9.14).abs() < 1e-9);
        assert_eq!(back.ele, Some(12.5));
    }

    #[test]
    fn replaces_attributes_and_elements_and_keeps_everything_else() {
        let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmp:Rating="4"
    xmp:Label='say "hi"'
    exif:GPSLatitude="1.000000N"
    exif:GPSLatitudeRef="N">
   <exif:GPSLongitude>2,0.0E</exif:GPSLongitude>
   <exif:GPSTimeStamp>2020-01-01T00:00:00Z</exif:GPSTimeStamp>
   <dc:subject><rdf:Bag><rdf:li>Tom &amp; Jerry</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        assert_eq!(
            read_gps(old).unwrap().map(|p| (p.lat, p.lon)),
            Some((1.0, 2.0))
        );
        let new = set_gps(old, Some(&lisbon())).unwrap();
        assert!(
            !new.contains("GPSTimeStamp")
                && !new.contains("GPSLatitudeRef")
                && !new.contains("2,0.0E")
        );
        assert!(new.contains("xmp:Rating=\"4\""));
        assert!(new.contains("xmp:Label=\"say &quot;hi&quot;\""));
        assert!(new.contains("<rdf:li>Tom &amp; Jerry</rdf:li>"));
        assert_eq!(new.matches("xmlns:exif=").count(), 1);
        assert!((read_gps(&new).unwrap().unwrap().lat - 38.714).abs() < 1e-9);

        let cleared = set_gps(&new, None).unwrap();
        assert_eq!(read_gps(&cleared).unwrap(), None);
        assert!(cleared.contains("xmp:Rating=\"4\""));
    }

    #[test]
    fn a_real_position_keeps_the_camera_direction_a_stand_in_does_not() {
        let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/"
  exif:GPSLatitude="1,0.0N" exif:GPSLongitude="2,0.0E" exif:GPSSpeed="3/1"
  exif:GPSImgDirectionRef="T">
  <exif:GPSImgDirection>1234/10</exif:GPSImgDirection>
  <exif:GPSTimeStamp>2020-01-01T00:00:00Z</exif:GPSTimeStamp>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let real = set_gps(old, Some(&lisbon())).unwrap();
        assert!(real.contains(r#"exif:GPSImgDirectionRef="T""#), "{real}");
        assert!(real.contains("<exif:GPSImgDirection>1234/10</exif:GPSImgDirection>"));
        assert!(
            !real.contains("GPSSpeed") && !real.contains("GPSTimeStamp"),
            "{real}"
        );

        let zone = Extras {
            stand_in: true,
            ..Extras::default()
        };
        let stand_in = set_location(old, Some(&lisbon()), &zone).unwrap();
        assert!(!stand_in.contains("GPSImgDirection"), "{stand_in}");

        let removed = set_gps(&real, None).unwrap();
        assert!(!removed.contains("GPS"), "{removed}");
    }

    #[test]
    fn resolves_namespaces_not_prefixes() {
        // GPS under another prefix is found and replaced; a foreign "exif" prefix is left alone.
        let odd = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
            xmlns:e="http://ns.adobe.com/exif/1.0/" xmlns:exif="urn:not-exif"
            e:GPSLatitude="1,0N" e:GPSLongitude="2,0E" exif:GPSLatitude="keep"/></rdf:RDF>"#;
        let new = set_gps(odd, Some(&lisbon())).unwrap();
        assert!(new.contains("exif:GPSLatitude=\"keep\""));
        assert!(new.contains("xmlns:rlexif=\"http://ns.adobe.com/exif/1.0/\""));
        assert!(!new.contains("e:GPSLatitude"));
        assert!((read_gps(&new).unwrap().unwrap().lon + 9.14).abs() < 1e-9);
    }

    #[test]
    fn refuses_broken_or_unsuitable_packets() {
        assert!(
            set_gps(
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF>",
                Some(&lisbon())
            )
            .is_err()
        );
        assert!(set_gps("<a><b></a>", None).is_err());
        assert!(set_gps("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>", Some(&lisbon())).is_err());
        // Cut off after the description: refused instead of written back incomplete.
        let cut = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\">";
        assert!(set_gps(cut, Some(&lisbon())).is_err());
    }

    #[test]
    fn writes_place_names_and_capture_time_and_replaces_old_ones() {
        let place = PlaceName {
            city: "São Paulo & Co".into(),
            state: None,
            country: "Brazil".into(),
            country_code: "BR".into(),
            sublocation: Some("Sé".into()),
        };
        let extras = Extras {
            place: Some(&place),
            taken: Some("2026-11-14T10:24:05-03:00"),
            ..Extras::default()
        };
        let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
  photoshop:State="Old State" xmp:Rating="4">
  <photoshop:City>Old City</photoshop:City>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let pos = GeoPoint::new(-23.55, -46.63, None).unwrap();
        let out = set_location(old, Some(&pos), &extras).unwrap();
        assert!(
            out.contains(r#"photoshop:City="São Paulo &amp; Co""#),
            "{out}"
        );
        assert!(out.contains(r#"Iptc4xmpCore:CountryCode="BR""#));
        assert!(
            out.contains(r#"xmlns:Iptc4xmpCore="http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/""#)
        );
        assert!(out.contains(r#"exif:DateTimeOriginal="2026-11-14T10:24:05-03:00""#));
        assert!(out.contains(r#"photoshop:DateCreated="2026-11-14T10:24:05-03:00""#));
        assert!(out.contains(r#"xmp:Rating="4""#), "the rest stays");
        assert!(
            !out.contains("Old City") && !out.contains("Old State"),
            "{out}"
        );
        assert_eq!(read_gps(&out).unwrap(), Some(pos));

        // Without place names, existing ones are left alone.
        let again = set_gps(&out, Some(&pos)).unwrap();
        assert!(again.contains("São Paulo &amp; Co"));
        let fresh = new_packet_with(&pos, &extras);
        assert!(fresh.contains(r#"Iptc4xmpCore:Location="Sé""#));
    }
}
