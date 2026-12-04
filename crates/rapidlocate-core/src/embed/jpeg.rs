//! JPEG: the position goes into the TIFF block of the EXIF segment (APP1), which grows by the
//! new GPS block. Offsets inside the block count from its own start, and those of later
//! segments (MPF in APP2) count secondary-image offsets from theirs, while MPF Entry 0's
//! `MPImageSize` is updated by the EXIF growth so multi-picture JPEGs (GainMap / Portrait)
//! stay valid without ExifTool. A JPEG without EXIF gets a new APP1 after SOI and any JFIF
//! segment.

use super::patch::Op;
use super::source::{Refusal, Source, xmp_has_gps};
use super::tiff;
use crate::model::GeoPoint;

const EXIF: &[u8; 6] = b"Exif\0\0";
const XMP_HEADER: &[u8; 29] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_EXT_HEADER: &[u8; 35] = b"http://ns.adobe.com/xmp/extension/\0";
const MPF_HEADER: &[u8; 4] = b"MPF\0";
/// The length field of a segment counts itself: at most 65 535 bytes.
const MAX_SEGMENT: u64 = 65_535;
/// Segments before the image data; real files have a dozen.
const MAX_SEGMENTS: usize = 1024;
/// Consecutive 0xFF fill bytes before one marker.
const MAX_FILL_BYTES: usize = 64;

/// An AFCP trailer (IPTC data some editors append) points at its data with absolute offsets,
/// which a longer EXIF segment would leave wrong. ExifTool corrects them; it gets such files.
fn has_afcp_trailer<S: Source + ?Sized>(src: &S) -> bool {
    src.size() >= 12
        && src
            .read_at(src.size() - 12, 4)
            .is_ok_and(|t| t == b"AXS!" || t == b"AXS*")
}

/// The changes that write `pos` into the JPEG in `src`.
pub(super) fn set_gps<S: Source + ?Sized>(
    src: &S,
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<Vec<Op>, Refusal> {
    if src.size() < 4 || src.read_at(0, 3)? != [0xFF, 0xD8, 0xFF] {
        return Err(Refusal::Format);
    }
    let mut at = 2u64;
    // Where a new EXIF segment goes: after SOI and any APP0 (JFIF) right behind it.
    let mut insert_at = 2u64;
    // (offset of the 2-byte length field, segment length)
    let mut found: Option<(u64, u64)> = None;
    // A new EXIF block states the resolution JFIF gives, as ExifTool does.
    let mut resolution = tiff::Resolution::default();
    let mut jfif_seen = false;
    // MPF segments seen before SOS: (offset of "MPF\0", payload length).
    let mut mpf_segments: Vec<(u64, u64)> = Vec::new();
    let mut reached_scan = false;

    for _ in 0..MAX_SEGMENTS {
        let marker_at = at;
        if src.read_at(at, 1)?[0] != 0xFF {
            return Err(Refusal::Damaged("segment marker expected"));
        }
        at += 1;
        // Consume any 0xFF fill bytes without burning segment budget.
        let mut marker = 0xFF;
        for _ in 0..MAX_FILL_BYTES {
            let b = src.read_at(at, 1)?[0];
            at += 1;
            if b != 0xFF {
                marker = b;
                break;
            }
        }
        if marker == 0xFF {
            return Err(Refusal::Damaged("too many marker fill bytes"));
        }
        match marker {
            // Start of scan or end of image: no more metadata segments before the image data.
            0xDA | 0xD9 => {
                reached_scan = true;
                break;
            }
            // Markers without a length (TEM and RST0..RST7).
            0x01 | 0xD0..=0xD7 => continue,
            0x00 => return Err(Refusal::Damaged("unexpected stuffed byte")),
            _ => {}
        }
        let len_bytes = src.read_at(at, 2)?;
        let len = u64::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
        if len < 2 {
            return Err(Refusal::Damaged("segment too short"));
        }
        let len_at = at;
        let body_at = at + 2;
        let body_len = len - 2;
        let end = at
            .checked_add(len)
            .ok_or(Refusal::Damaged("offset out of range"))?;
        if end > src.size() {
            return Err(Refusal::Damaged("segment past the end"));
        }

        if marker == 0xE1 {
            if body_len >= 6 && src.read_at(body_at, 6)? == EXIF {
                if body_len < 6 + 8 {
                    return Err(Refusal::Layout("short EXIF segment"));
                }
                if found.is_some() {
                    return Err(Refusal::Layout("duplicate EXIF segment"));
                }
                found = Some((len_at, len));
            } else if stand_in
                && ((body_len >= XMP_HEADER.len() as u64
                    && src.read_at(body_at, XMP_HEADER.len())? == XMP_HEADER)
                    || (body_len >= XMP_EXT_HEADER.len() as u64
                        && src.read_at(body_at, XMP_EXT_HEADER.len())? == XMP_EXT_HEADER))
            {
                let xmp = src.read_at(body_at, body_len as usize)?;
                if xmp_has_gps(&xmp) {
                    return Err(Refusal::Layout("embedded XMP holds GPS tags"));
                }
            }
        }
        if marker == 0xE2 && body_len >= 4 && src.read_at(body_at, 4)? == MPF_HEADER {
            mpf_segments.push((body_at, body_len));
        }
        if marker == 0xE0 && insert_at == marker_at {
            insert_at = end;
        }
        if marker == 0xE0 && !jfif_seen && body_len >= 14 {
            let jfif = src.read_at(body_at, 12)?;
            if jfif.starts_with(b"JFIF\0") {
                jfif_seen = true;
                resolution = tiff::Resolution {
                    x: u32::from(u16::from_be_bytes([jfif[8], jfif[9]])),
                    y: u32::from(u16::from_be_bytes([jfif[10], jfif[11]])),
                    unit: u16::from(jfif[7]) + 1,
                };
                if !(1..=3).contains(&resolution.unit) || resolution.x == 0 || resolution.y == 0 {
                    resolution = tiff::Resolution::default();
                }
            }
        }
        at = end;
    }

    if !reached_scan {
        return Err(Refusal::Layout("too many JPEG segments"));
    }
    if has_afcp_trailer(src) {
        return Err(Refusal::Layout("AFCP trailer with absolute offsets"));
    }

    let change_at = found.map_or(insert_at, |(len_at, _)| len_at);
    // Any MPF before the EXIF edit point would have stale secondary-image offsets; multiple
    // MPF segments are also left to ExifTool.
    if mpf_segments.len() > 1 {
        return Err(Refusal::Layout("several MPF segments"));
    }
    if let Some(&(mpf_at, _)) = mpf_segments.first()
        && mpf_at < change_at
    {
        return Err(Refusal::Layout("MPF segment before EXIF"));
    }

    let (mut ops, growth): (Vec<Op>, i64) = match found {
        None => {
            let block = tiff::new_block(pos, resolution)?;
            let new_len = 2 + 6 + block.len() as u64;
            let length = u16::try_from(new_len).map_err(|_| Refusal::Layout("EXIF over 64 KiB"))?;
            let mut bytes = vec![0xFF, 0xE1];
            bytes.extend(length.to_be_bytes());
            bytes.extend(EXIF);
            bytes.extend(block);
            let growth = i64::try_from(bytes.len()).map_err(|_| Refusal::Damaged("odd length"))?;
            (
                vec![Op::Insert {
                    at: insert_at,
                    bytes,
                }],
                growth,
            )
        }
        Some((len_at, len)) => {
            let block_at = len_at + 2 + 6;
            let block_len =
                usize::try_from(len - 2 - 6).map_err(|_| Refusal::Damaged("odd length"))?;
            let block = src.read_at(block_at, block_len)?;
            let edit = tiff::set_gps(&block[..], pos, stand_in)?;
            let mut growth = 0i64;
            for op in &edit.ops {
                let g = op.growth().ok_or(Refusal::Damaged("odd length"))?;
                growth = growth
                    .checked_add(g)
                    .ok_or(Refusal::Damaged("odd length"))?;
            }
            let new_len = len
                .checked_add_signed(growth)
                .ok_or(Refusal::Damaged("odd length"))?;
            if new_len > MAX_SEGMENT {
                return Err(Refusal::Layout("EXIF over 64 KiB"));
            }
            let mut ops = vec![Op::Replace {
                at: len_at,
                old: (len as u16).to_be_bytes().to_vec(),
                new: (new_len as u16).to_be_bytes().to_vec(),
            }];
            for op in edit.ops {
                ops.push(
                    op.shifted(block_at)
                        .ok_or(Refusal::Damaged("offset out of range"))?,
                );
            }
            (ops, growth)
        }
    };

    // Update Entry 0's MPImageSize in a trailing MPF APP2 segment by `growth` so modern
    // GainMap / Portrait JPEGs stay valid without ExifTool.
    if let Some(&(mpf_at, mpf_len)) = mpf_segments.first()
        && let Some(mpf_op) = mpf_primary_size_patch(src, mpf_at, mpf_len, growth)?
    {
        ops.push(mpf_op);
    }

    ops.sort_by_key(Op::at);
    Ok(ops)
}

/// Parses an APP2 `MPF\0` segment located *after* EXIF and produces the 4-byte `Op::Replace`
/// that adjusts Entry 0's `MPImageSize` by `growth`. Secondary image offsets are relative to
/// the MPF TIFF header and stay valid as-is. Any malformed MPF layout is refused so ExifTool
/// can handle it.
fn mpf_primary_size_patch<S: Source + ?Sized>(
    src: &S,
    body_at: u64,
    body_len: u64,
    growth: i64,
) -> Result<Option<Op>, Refusal> {
    const MP_ENTRY_TAG: u16 = 0xB002;
    const UNDEFINED: u16 = 7;

    if !(4 + 8..=MAX_SEGMENT).contains(&body_len) {
        return Err(Refusal::Layout("unusual MPF segment"));
    }
    let tiff_at = body_at + 4;
    let mpf = src.read_at(tiff_at, (body_len - 4) as usize)?;
    let head = tiff::header(&mpf[..]).map_err(|_| Refusal::Layout("unreadable MPF segment"))?;
    let order = head.order;
    let ifd_at = usize::try_from(head.ifd0).map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
    if ifd_at < 8 {
        return Err(Refusal::Layout("unreadable MPF IFD"));
    }
    let count = order
        .u16(&mpf, ifd_at)
        .map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
    if count == 0 || count > 64 {
        return Err(Refusal::Layout("unusual MPF IFD"));
    }
    let mut entries_off: Option<usize> = None;
    for i in 0..usize::from(count) {
        let e = ifd_at
            .checked_add(2)
            .and_then(|s| s.checked_add(12 * i))
            .ok_or(Refusal::Layout("unreadable MPF IFD"))?;
        let tag = order
            .u16(&mpf, e)
            .map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
        if tag != MP_ENTRY_TAG {
            continue;
        }
        let typ = order
            .u16(&mpf, e + 2)
            .map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
        let byte_count = order
            .u32(&mpf, e + 4)
            .map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
        if typ != UNDEFINED || byte_count < 16 || !byte_count.is_multiple_of(16) {
            return Err(Refusal::Layout("unusual MPF entry table"));
        }
        let off = order
            .u32(&mpf, e + 8)
            .map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
        let off_usize = usize::try_from(off).map_err(|_| Refusal::Layout("unreadable MPF IFD"))?;
        let end = off_usize
            .checked_add(byte_count as usize)
            .ok_or(Refusal::Layout("unreadable MPF IFD"))?;
        if end > mpf.len() {
            return Err(Refusal::Layout("truncated MPF entry table"));
        }
        entries_off = Some(off_usize);
        break;
    }
    let off = entries_off.ok_or(Refusal::Layout("MPF without image entries"))?;
    // Entry 0 (primary JPEG): [0..4] attributes, [4..8] MPImageSize, [8..12] MPImageDataOffset.
    let primary_data_offset = order
        .u32(&mpf, off + 8)
        .map_err(|_| Refusal::Layout("unreadable MPF entry"))?;
    if primary_data_offset != 0 {
        return Err(Refusal::Layout("unusual MPF primary offset"));
    }
    let old_size = order
        .u32(&mpf, off + 4)
        .map_err(|_| Refusal::Layout("unreadable MPF entry"))?;
    if old_size == 0 || growth == 0 {
        return Ok(None);
    }
    let new_size = i64::from(old_size)
        .checked_add(growth)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(Refusal::Layout("MPF image size out of range"))?;
    let size_field_at = tiff_at
        .checked_add(off as u64 + 4)
        .ok_or(Refusal::Damaged("offset out of range"))?;
    Ok(Some(Op::Replace {
        at: size_field_at,
        old: order.put_u32(old_size).to_vec(),
        new: order.put_u32(new_size).to_vec(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::patch::apply_to;
    use exif::{In, Reader, Tag};
    use std::io::Cursor;

    fn pos() -> GeoPoint {
        GeoPoint::new(-33.8568, 151.2153, None).unwrap()
    }

    fn jpeg_without_exif() -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(8, 8, image::Rgb([200, 100, 50]))
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    fn position(bytes: &[u8]) -> (f64, f64) {
        let exif = Reader::new()
            .read_from_container(&mut Cursor::new(bytes))
            .unwrap();
        let get = |tag| match &exif.get_field(tag, In::PRIMARY).unwrap().value {
            exif::Value::Rational(v) => {
                v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0
            }
            other => panic!("{other:?}"),
        };
        (get(Tag::GPSLatitude), get(Tag::GPSLongitude))
    }

    #[test]
    fn a_jpeg_without_exif_gets_a_segment_and_keeps_its_pixels() {
        let before = jpeg_without_exif();
        let ops = set_gps(&before[..], &pos(), false).unwrap();
        let after = apply_to(&before, &ops).unwrap();
        let (lat, lon) = position(&after);
        assert!((lat - 33.8568).abs() < 1e-9 && (lon - 151.2153).abs() < 1e-9);
        let a = image::load_from_memory(&before).unwrap().to_rgb8();
        let b = image::load_from_memory(&after).unwrap().to_rgb8();
        assert_eq!(a, b);
        // Written a second time, the segment is found and updated, not added again.
        let ops = set_gps(&after[..], &pos(), false).unwrap();
        assert!(
            matches!(&ops[0], Op::Replace { old, .. } if old.len() == 2),
            "{ops:?}"
        );
    }

    #[test]
    fn handles_two_byte_eoi_and_fill_bytes_before_jfif() {
        // Minimal SOI + EOI (4 bytes total, 2-byte EOI at EOF).
        let tiny = [0xFF, 0xD8, 0xFF, 0xD9];
        let ops = set_gps(&tiny[..], &pos(), false).unwrap();
        let after = apply_to(&tiny, &ops).unwrap();
        let (lat, lon) = position(&after);
        assert!((lat - 33.8568).abs() < 1e-9 && (lon - 151.2153).abs() < 1e-9);

        // Fill byte 0xFF before JFIF: new EXIF still goes AFTER JFIF, not before it.
        let mut with_fill = vec![0xFF, 0xD8, 0xFF];
        let jfif = jpeg_without_exif();
        with_fill.extend(&jfif[2..]);
        let ops = set_gps(&with_fill[..], &pos(), false).unwrap();
        let Op::Insert { at, .. } = ops[0] else {
            panic!("expected Insert, got {ops:?}");
        };
        assert!(at > 3, "EXIF inserted after JFIF, not at {at}");
    }

    #[test]
    fn refuses_duplicate_exif_and_xmp_gps_on_stand_in() {
        let jpeg = jpeg_without_exif();
        let with_exif = apply_to(&jpeg, &set_gps(&jpeg[..], &pos(), false).unwrap()).unwrap();
        // Inject a second APP1 EXIF segment right after the first.
        let block = tiff::new_block(&pos(), tiff::Resolution::default()).unwrap();
        let seg_len = u16::try_from(2 + 6 + block.len()).unwrap();
        let mut extra_exif = vec![0xFF, 0xE1];
        extra_exif.extend(seg_len.to_be_bytes());
        extra_exif.extend(EXIF);
        extra_exif.extend(&block);
        let mut dup = with_exif[..2].to_vec();
        dup.extend(&extra_exif);
        dup.extend(&with_exif[2..]);
        assert!(matches!(
            set_gps(&dup[..], &pos(), false),
            Err(Refusal::Layout("duplicate EXIF segment"))
        ));

        // Inject an APP1 XMP segment carrying GPS coordinates.
        let xmp_body = [
            XMP_HEADER.as_slice(),
            b"<x:xmpmeta><rdf:Description exif:GPSLatitude=\"48,1N\"/></x:xmpmeta>",
        ]
        .concat();
        let mut xmp_seg = vec![0xFF, 0xE1];
        xmp_seg.extend(u16::try_from(2 + xmp_body.len()).unwrap().to_be_bytes());
        xmp_seg.extend(xmp_body);
        let mut with_xmp = with_exif[..2].to_vec();
        with_xmp.extend(&xmp_seg);
        with_xmp.extend(&with_exif[2..]);
        // Normal tagging works; privacy-zone stand-in refuses so embedded XMP GPS cannot leak.
        assert!(set_gps(&with_xmp[..], &pos(), false).is_ok());
        assert!(matches!(
            set_gps(&with_xmp[..], &pos(), true),
            Err(Refusal::Layout("embedded XMP holds GPS tags"))
        ));
    }

    #[test]
    fn not_a_jpeg_is_refused() {
        assert!(matches!(
            set_gps(&b"\x89PNG...."[..], &pos(), false),
            Err(Refusal::Format)
        ));
        let mut cut = jpeg_without_exif();
        cut.truncate(6);
        assert!(set_gps(&cut[..], &pos(), false).is_err());
    }

    #[test]
    fn mpf_before_exif_is_left_to_exiftool() {
        let jpeg = jpeg_without_exif();
        let with_exif = apply_to(&jpeg, &set_gps(&jpeg[..], &pos(), false).unwrap()).unwrap();
        // An MPF segment right after SOI, before the EXIF segment.
        let mut mpf = vec![0xFF, 0xE2, 0x00, 0x0A];
        mpf.extend(b"MPF\0MM\0\x2a");
        let mut odd = with_exif[..2].to_vec();
        odd.extend(mpf);
        odd.extend(&with_exif[2..]);
        assert!(matches!(
            set_gps(&odd[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn mpf_after_exif_updates_primary_image_size() {
        let base = jpeg_without_exif();
        let with_exif = apply_to(&base, &set_gps(&base[..], &pos(), false).unwrap()).unwrap();
        // Find where the first APP1 (EXIF) ends so we insert MPF right after it.
        let exif_at = with_exif
            .windows(2)
            .position(|w| w == [0xFF, 0xE1])
            .unwrap();
        let exif_len =
            u16::from_be_bytes([with_exif[exif_at + 2], with_exif[exif_at + 3]]) as usize;
        let mpf_insert = exif_at + 2 + exif_len;

        // Build a valid big-endian MPF APP2 with 2 images (primary + trailing secondary JPEG).
        let mpf_tiff_len = 8 + 42 + 32;
        let app2_total = 4 + 4 + mpf_tiff_len;
        let primary_len = with_exif.len() + app2_total;
        let mpf_tiff_start = mpf_insert + 8;
        let secondary_offset = (primary_len - mpf_tiff_start) as u32;
        let mut mpf_tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        mpf_tiff.extend(3u16.to_be_bytes());
        mpf_tiff.extend([0xB0, 0x00, 0, 7, 0, 0, 0, 4, b'0', b'1', b'0', b'0']);
        mpf_tiff.extend([0xB0, 0x01, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
        mpf_tiff.extend([0xB0, 0x02, 0, 7, 0, 0, 0, 32, 0, 0, 0, 50]);
        mpf_tiff.extend(0u32.to_be_bytes());
        // Entry 0: primary image size = primary_len, offset = 0
        mpf_tiff.extend(0x0003_0000u32.to_be_bytes());
        mpf_tiff.extend((primary_len as u32).to_be_bytes());
        mpf_tiff.extend(0u32.to_be_bytes());
        mpf_tiff.extend(0u32.to_be_bytes());
        // Entry 1: secondary image
        mpf_tiff.extend(0x0001_0002u32.to_be_bytes());
        mpf_tiff.extend((base.len() as u32).to_be_bytes());
        mpf_tiff.extend(secondary_offset.to_be_bytes());
        mpf_tiff.extend(0u32.to_be_bytes());

        let mut app2 = vec![0xFF, 0xE2];
        app2.extend(u16::try_from(2 + 4 + mpf_tiff.len()).unwrap().to_be_bytes());
        app2.extend(MPF_HEADER);
        app2.extend(&mpf_tiff);

        let mut mpf_jpeg = with_exif[..mpf_insert].to_vec();
        mpf_jpeg.extend(&app2);
        mpf_jpeg.extend(&with_exif[mpf_insert..]);
        mpf_jpeg.extend(&base);

        let new_pos = GeoPoint::new(48.1372, 11.5755, Some(520.0)).unwrap();
        let ops = set_gps(&mpf_jpeg[..], &new_pos, false).unwrap();
        let after = apply_to(&mpf_jpeg, &ops).unwrap();
        let growth = after.len() - mpf_jpeg.len();
        assert!(growth > 0);
        // Locate updated Entry 0 MPImageSize in `after`.
        let new_mpf_pos = after.windows(4).position(|w| w == MPF_HEADER).unwrap() + 4;
        let updated_size = u32::from_be_bytes(
            after[new_mpf_pos + 50 + 4..new_mpf_pos + 50 + 8]
                .try_into()
                .unwrap(),
        );
        assert_eq!(updated_size as usize, primary_len + growth);
        let (lat, lon) = position(&after);
        assert!((lat - 48.1372).abs() < 1e-6 && (lon - 11.5755).abs() < 1e-6);
    }

    #[test]
    fn exif_that_would_grow_past_64_kib_is_refused() {
        let jpeg = jpeg_without_exif();
        let block = tiff::new_block(&pos(), tiff::Resolution::default()).unwrap();
        // An EXIF segment of 65 535 bytes: the block plus padding.
        let mut segment = vec![0xFF, 0xE1, 0xFF, 0xFF];
        segment.extend(EXIF);
        segment.extend(&block);
        segment.resize(2 + 65_535, 0);
        let mut big = jpeg[..2].to_vec();
        big.extend(segment);
        big.extend(&jpeg[2..]);
        assert!(matches!(
            set_gps(&big[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }
}
