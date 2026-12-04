//! ISO base media files: HEIF (HEIC, HIF) from phones and cameras, and Canon CR3.
//!
//! HEIF keeps EXIF as an item whose place `iloc` records. The item is written again, with the
//! new GPS block, at the end of the file – into the media data box that ends the file, which
//! grows, or else a new one – and `iloc` points there; the old copy stays where it was, its GPS
//! block wiped (only after verifying containment in `mdat` and disjointness from all other
//! items). CR3 keeps the GPS block as a TIFF block of its own (`CMT4`) that Canon cameras write
//! with room to spare: it is overwritten in place, so nothing moves. Where it would not fit, the
//! file is left to ExifTool.

use super::patch::{Op, apply_to};
use super::source::{MAX_READ, Refusal, Source, be_uint, put_be_uint, xmp_has_gps};
use super::tiff;
use crate::model::GeoPoint;

/// Brands of HEIF still images (ISO/IEC 23008-12), as phones and cameras write them.
const HEIF_BRANDS: [&[u8; 4]; 9] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"mif2",
];
const CR3_BRAND: &[u8; 4] = b"crx ";
/// The box Canon keeps CR3 metadata in.
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
/// Standard ISO-BMFF XMP UUID box (used by Canon CR3 for embedded XMP).
const XMP_UUID: [u8; 16] = [
    0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac,
];
/// Limits against loops and absurd files.
const MAX_BOXES: usize = 4096;
const MAX_BRANDS: u64 = 64;
const MAX_ITEMS: u64 = 65_535;
const MAX_EXTENTS: usize = 65_536;

#[derive(Debug, Clone, Copy)]
struct BoxHead {
    at: u64,
    size: u64,
    header: u64,
    typ: [u8; 4],
    /// Size 0: the box runs to the end of the file.
    to_end: bool,
}

impl BoxHead {
    fn body(&self) -> u64 {
        self.at + self.header
    }

    fn end(&self) -> u64 {
        self.at + self.size
    }

    fn body_len(&self) -> Result<usize, Refusal> {
        usize::try_from(self.size - self.header).map_err(|_| Refusal::Layout("box too large"))
    }
}

/// The boxes between `start` and `end`.
fn boxes<S: Source + ?Sized>(src: &S, start: u64, end: u64) -> Result<Vec<BoxHead>, Refusal> {
    let mut out = Vec::new();
    let mut at = start;
    while at < end {
        if out.len() >= MAX_BOXES {
            return Err(Refusal::Layout("too many boxes"));
        }
        if end - at < 8 {
            return Err(Refusal::Damaged("box cut short"));
        }
        let head = src.read_at(at, 8)?;
        let mut typ = [0u8; 4];
        typ.copy_from_slice(&head[4..8]);
        let (size, header, to_end) = match be_uint(&head, 0, 4)? {
            1 => {
                if end - at < 16 {
                    return Err(Refusal::Damaged("64-bit box header cut short"));
                }
                (be_uint(&src.read_at(at + 8, 8)?, 0, 8)?, 16, false)
            }
            0 => (end - at, 8, true),
            n => (n, 8, false),
        };
        if size < header || at.checked_add(size).is_none_or(|e| e > end) {
            return Err(Refusal::Damaged("box size does not fit"));
        }
        out.push(BoxHead {
            at,
            size,
            header,
            typ,
            to_end,
        });
        at += size;
    }
    Ok(out)
}

fn find(list: &[BoxHead], typ: &[u8; 4]) -> Option<BoxHead> {
    list.iter().find(|b| &b.typ == typ).copied()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Brand {
    Heif,
    Cr3,
}

/// What the `ftyp` box at the start says the file is.
fn brand<S: Source + ?Sized>(src: &S) -> Result<Brand, Refusal> {
    if src.size() < 16 || src.read_at(4, 4)? != b"ftyp" {
        return Err(Refusal::Format);
    }
    let first = boxes_at_start(src)?;
    let count = ((first.size - first.header).saturating_sub(8) / 4).min(MAX_BRANDS);
    let body = src.read_at(first.body(), 8 + 4 * count as usize)?;
    let major = &body[0..4];
    if major == CR3_BRAND {
        return Ok(Brand::Cr3);
    }
    let (compatible, _) = body[8..].as_chunks::<4>();
    if std::iter::once(major)
        .chain(compatible.iter().map(|b| b.as_slice()))
        .any(|b| HEIF_BRANDS.iter().any(|h| h.as_slice() == b))
    {
        return Ok(Brand::Heif);
    }
    Err(Refusal::Format)
}

fn boxes_at_start<S: Source + ?Sized>(src: &S) -> Result<BoxHead, Refusal> {
    let head = src.read_at(0, 8)?;
    let size = be_uint(&head, 0, 4)?;
    if !(16..=8 + 4 * (2 + MAX_BRANDS)).contains(&size) || size > src.size() {
        return Err(Refusal::Damaged("ftyp box size"));
    }
    Ok(BoxHead {
        at: 0,
        size,
        header: 8,
        typ: *b"ftyp",
        to_end: false,
    })
}

/// The changes that write `pos` into the HEIF file in `src`.
pub(super) fn heif_set_gps<S: Source + ?Sized>(
    src: &S,
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<Vec<Op>, Refusal> {
    if brand(src)? != Brand::Heif {
        return Err(Refusal::Format);
    }
    let size = src.size();
    let top = boxes(src, 0, size)?;
    let last = top.last().copied().ok_or(Refusal::Format)?;
    if last.to_end && &last.typ != b"mdat" {
        return Err(Refusal::Layout("a box runs to the end of the file"));
    }
    let meta = find(&top, b"meta").ok_or(Refusal::Layout("no meta box"))?;
    // `meta` is a full box: 4 bytes of version and flags before its child boxes.
    if meta.body_len()? < 4 {
        return Err(Refusal::Damaged("meta box cut short"));
    }
    let inside = boxes(src, meta.body() + 4, meta.end())?;
    let iinf = find(&inside, b"iinf").ok_or(Refusal::Layout("no item list"))?;
    let iloc = find(&inside, b"iloc").ok_or(Refusal::Layout("no item locations"))?;
    let items = inspect_items(src, &iinf, stand_in)?;
    let id = items.exif.ok_or(Refusal::Layout("no EXIF item"))?;
    let located = locate(src, &iloc, id, &items.xmp)?;
    let loc = located.exif;

    let blob_at = loc
        .base
        .checked_add(loc.offset)
        .ok_or(Refusal::Damaged("EXIF item past the end"))?;
    let blob_len = usize::try_from(loc.length).map_err(|_| Refusal::Layout("EXIF too large"))?;
    if !(4 + 8..=MAX_READ).contains(&blob_len) {
        return Err(Refusal::Layout("EXIF item of unusual size"));
    }
    let blob_end = blob_at
        .checked_add(loc.length)
        .ok_or(Refusal::Damaged("EXIF item past the end"))?;
    if blob_end > size {
        return Err(Refusal::Damaged("EXIF item past the end"));
    }
    // Verify the EXIF item sits cleanly inside an `mdat` body and does not overlap any other
    // file-stored item, so wiping the old GPS block cannot touch box headers or other items.
    let in_mdat = top
        .iter()
        .any(|b| &b.typ == b"mdat" && blob_at >= b.body() && blob_end <= b.end());
    if !in_mdat {
        return Err(Refusal::Layout("EXIF item outside mdat"));
    }
    if located
        .other_extents
        .iter()
        .any(|&(s, e)| blob_at < e && s < blob_end)
    {
        return Err(Refusal::Layout("EXIF item overlaps another item"));
    }

    // For privacy-zone stand-ins, ensure no embedded XMP item leaks real GPS coordinates.
    if stand_in {
        for xmp_loc in &located.xmp {
            if xmp_loc.len > MAX_READ as u64 {
                return Err(Refusal::Layout("embedded XMP item too large"));
            }
            let xmp_bytes = src.read_at(xmp_loc.at, xmp_loc.len as usize)?;
            if xmp_has_gps(&xmp_bytes) {
                return Err(Refusal::Layout("embedded XMP holds GPS tags"));
            }
        }
    }

    let blob = src.read_at(blob_at, blob_len)?;
    // The item starts with the offset of the TIFF header behind this field ("Exif\0\0").
    let tiff_at = usize::try_from(be_uint(&blob, 0, 4)?)
        .ok()
        .and_then(|n| 4usize.checked_add(n))
        .ok_or(Refusal::Damaged("EXIF item header"))?;
    let block = blob
        .get(tiff_at..)
        .filter(|b| b.len() >= 8)
        .ok_or(Refusal::Damaged("EXIF item header"))?;
    let edit = tiff::set_gps(block, pos, stand_in)?;
    let new_block = apply_to(block, &edit.ops).map_err(|_| Refusal::Damaged("EXIF block"))?;
    let mut new_blob = blob[..tiff_at].to_vec();
    new_blob.extend(new_block);

    // The media data box that ends the file grows by it, or a new one holds it.
    let mut ops = Vec::new();
    let mut tail = Vec::new();
    let grown = match &last.typ {
        b"mdat" => grow(src, &last, new_blob.len() as u64)?,
        _ => None,
    };
    match grown {
        Some(size_change) => ops.extend(size_change),
        None => {
            let mdat_size = 8usize
                .checked_add(new_blob.len())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(Refusal::Layout("EXIF too large"))?;
            tail.extend(mdat_size.to_be_bytes());
            tail.extend(b"mdat");
        }
    }
    let new_offset = size
        .checked_add(tail.len() as u64)
        .and_then(|v| v.checked_sub(loc.base))
        .ok_or(Refusal::Layout("unusual base offset"))?;
    let field = |(at, n): (u64, usize), value: u64| -> Result<Op, Refusal> {
        Ok(Op::Replace {
            at,
            old: src.read_at(at, n)?,
            new: put_be_uint(value, n).ok_or(Refusal::Layout("file too large for its offsets"))?,
        })
    };
    ops.push(field(loc.offset_field, new_offset)?);
    ops.push(field(loc.length_field, new_blob.len() as u64)?);
    let wipe_base = blob_at
        .checked_add(tiff_at as u64)
        .ok_or(Refusal::Damaged("offset out of range"))?;
    for wipe in edit.wipes {
        ops.push(
            wipe.shifted(wipe_base)
                .ok_or(Refusal::Damaged("offset out of range"))?,
        );
    }
    tail.extend(new_blob);
    ops.push(Op::Insert {
        at: size,
        bytes: tail,
    });
    ops.sort_by_key(Op::at);
    Ok(ops)
}

/// The changes that make the box `last`, which ends the file, `by` bytes longer (none for a
/// box that runs to the end anyway); `None` where its size field cannot hold the new size.
fn grow<S: Source + ?Sized>(src: &S, last: &BoxHead, by: u64) -> Result<Option<Vec<Op>>, Refusal> {
    if last.to_end {
        return Ok(Some(Vec::new()));
    }
    let (at, n) = if last.header == 16 {
        (last.at + 8, 8)
    } else {
        (last.at, 4)
    };
    let Some(new) = last.size.checked_add(by).and_then(|s| put_be_uint(s, n)) else {
        return Ok(None);
    };
    Ok(Some(vec![Op::Replace {
        at,
        old: src.read_at(at, n)?,
        new,
    }]))
}

struct MetaItems {
    exif: Option<u32>,
    xmp: Vec<u32>,
}

/// Finds the `Exif` item (refusing protected or multiple EXIF items) and, when `collect_xmp` is
/// true, any `mime` (`application/rdf+xml`) items so privacy-zone stand-ins can check them.
fn inspect_items<S: Source + ?Sized>(
    src: &S,
    iinf: &BoxHead,
    collect_xmp: bool,
) -> Result<MetaItems, Refusal> {
    let iinf_len = iinf.body_len()?;
    if iinf_len < 6 {
        return Err(Refusal::Damaged("item list cut short"));
    }
    let version = src.read_at(iinf.body(), 1)?[0];
    let header_len: usize = match version {
        0 => 6,
        1 => 8,
        _ => return Err(Refusal::Layout("unknown item list version")),
    };
    if iinf_len < header_len {
        return Err(Refusal::Damaged("item list cut short"));
    }
    let entries = iinf.body() + header_len as u64;
    let mut exif = None;
    let mut xmp = Vec::new();
    for infe in boxes(src, entries, iinf.end())? {
        if &infe.typ != b"infe" {
            continue;
        }
        // Version 2: 16-bit item id, version 3: 32-bit; then 16-bit protection index and type.
        let body = src.read_at(infe.body(), infe.body_len()?.min(256))?;
        let (id, prot_at, typ_at) = match body.first() {
            Some(2) => (be_uint(&body, 4, 2)?, 6, 8),
            Some(3) => (be_uint(&body, 4, 4)?, 8, 10),
            _ => continue,
        };
        let protection = be_uint(&body, prot_at, 2)?;
        let item_type = body.get(typ_at..typ_at + 4);
        if item_type == Some(b"Exif".as_slice()) {
            if protection != 0 {
                return Err(Refusal::Layout("protected EXIF item"));
            }
            if exif.is_some() {
                return Err(Refusal::Layout("several EXIF items"));
            }
            exif = Some(u32::try_from(id).map_err(|_| Refusal::Damaged("item id"))?);
        } else if collect_xmp && item_type == Some(b"mime".as_slice()) {
            let rest = body.get(typ_at + 4..).unwrap_or(&[]);
            // item_name\0content_type\0
            let after_name = rest.iter().position(|&b| b == 0).map(|i| &rest[i + 1..]);
            let content_type = after_name.map(|s| {
                let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
                &s[..end]
            });
            if content_type.is_some_and(|ct| ct.eq_ignore_ascii_case(b"application/rdf+xml")) {
                if protection != 0 {
                    return Err(Refusal::Layout("protected XMP item"));
                }
                xmp.push(u32::try_from(id).map_err(|_| Refusal::Damaged("item id"))?);
            }
        }
    }
    Ok(MetaItems { exif, xmp })
}

/// Where an item is, and where its offset and length are recorded.
#[derive(Debug)]
struct Location {
    base: u64,
    offset: u64,
    length: u64,
    offset_field: (u64, usize),
    length_field: (u64, usize),
}

#[derive(Debug)]
struct Span {
    at: u64,
    len: u64,
}

struct LocatedItems {
    exif: Location,
    /// Half-open `[start, end)` file extents of all other file-stored (`method == 0`,
    /// `data_ref == 0`) items, used to verify the EXIF item shares no bytes with them.
    other_extents: Vec<(u64, u64)>,
    /// File extents of any requested XMP items.
    xmp: Vec<Span>,
}

fn locate<S: Source + ?Sized>(
    src: &S,
    iloc: &BoxHead,
    id: u32,
    xmp_ids: &[u32],
) -> Result<LocatedItems, Refusal> {
    let iloc_len = iloc.body_len()?;
    if iloc_len > MAX_READ {
        return Err(Refusal::Layout("item locations too large"));
    }
    let b = src.read_at(iloc.body(), iloc_len)?;
    let byte = |i: usize| {
        b.get(i)
            .copied()
            .ok_or(Refusal::Damaged("item locations cut short"))
    };
    let version = byte(0)?;
    if version > 2 {
        return Err(Refusal::Layout("unknown item location version"));
    }
    let offset_size = usize::from(byte(4)? >> 4);
    let length_size = usize::from(byte(4)? & 0x0F);
    let base_size = usize::from(byte(5)? >> 4);
    let index_size = if version >= 1 {
        usize::from(byte(5)? & 0x0F)
    } else {
        0
    };
    if [offset_size, length_size, base_size, index_size]
        .iter()
        .any(|n| ![0, 4, 8].contains(n))
    {
        return Err(Refusal::Layout("unusual field size"));
    }
    let mut p = 6usize;
    let wide = if version < 2 { 2 } else { 4 };
    let count = be_uint(&b, p, wide)?;
    p += wide;
    if count > MAX_ITEMS {
        return Err(Refusal::Layout("too many items"));
    }
    let mut found: Option<Location> = None;
    let mut other_extents = Vec::new();
    let mut xmp_spans = Vec::new();
    let mut seen_extents = 0usize;
    for _ in 0..count {
        let item = be_uint(&b, p, wide)?;
        p += wide;
        let method = if version >= 1 {
            let m = be_uint(&b, p, 2)? & 0x0F;
            p += 2;
            m
        } else {
            0
        };
        let data_ref = be_uint(&b, p, 2)?;
        p += 2;
        let base = be_uint(&b, p, base_size)?;
        p += base_size;
        let extents = usize::try_from(be_uint(&b, p, 2)?).unwrap_or(usize::MAX);
        p += 2;
        let is_exif = item == u64::from(id);
        let is_xmp = !is_exif && xmp_ids.iter().any(|&x| u64::from(x) == item);
        let mut first = None;
        for _ in 0..extents {
            seen_extents += 1;
            if seen_extents > MAX_EXTENTS {
                return Err(Refusal::Layout("too many item pieces"));
            }
            p = p
                .checked_add(index_size)
                .filter(|&np| np <= b.len())
                .ok_or(Refusal::Damaged("item locations cut short"))?;
            let offset_field = (iloc.body() + p as u64, offset_size);
            let offset = be_uint(&b, p, offset_size)?;
            p += offset_size;
            let length_field = (iloc.body() + p as u64, length_size);
            let length = be_uint(&b, p, length_size)?;
            p += length_size;
            // Length 0: the item runs to the end of the file, and would grow with what is
            // appended there.
            if method == 0 && length == 0 {
                return Err(Refusal::Layout("an item runs to the end of the file"));
            }
            if !is_exif && method == 0 && data_ref == 0 && length > 0 {
                let start = base
                    .checked_add(offset)
                    .ok_or(Refusal::Damaged("item extent out of range"))?;
                let end = start
                    .checked_add(length)
                    .ok_or(Refusal::Damaged("item extent out of range"))?;
                other_extents.push((start, end));
                if is_xmp {
                    xmp_spans.push(Span {
                        at: start,
                        len: length,
                    });
                }
            } else if is_xmp {
                // XMP stored via idat/external ref: cannot inspect safely for stand-in.
                return Err(Refusal::Layout("embedded XMP item not stored in file data"));
            }
            first.get_or_insert((offset, offset_field, length, length_field));
        }
        if is_exif {
            if found.is_some() {
                return Err(Refusal::Layout("duplicate EXIF item location"));
            }
            if method != 0 || data_ref != 0 {
                return Err(Refusal::Layout("EXIF not stored in the file's data"));
            }
            if extents != 1 || offset_size == 0 || length_size == 0 {
                return Err(Refusal::Layout("EXIF in several pieces"));
            }
            let (offset, offset_field, length, length_field) =
                first.ok_or(Refusal::Damaged("item locations"))?;
            found = Some(Location {
                base,
                offset,
                length,
                offset_field,
                length_field,
            });
        }
    }
    let exif = found.ok_or(Refusal::Layout("EXIF item without location"))?;
    Ok(LocatedItems {
        exif,
        other_extents,
        xmp: xmp_spans,
    })
}

/// The change that writes `pos` into the CR3 file in `src`.
pub(super) fn cr3_set_gps<S: Source + ?Sized>(
    src: &S,
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<Vec<Op>, Refusal> {
    if brand(src)? != Brand::Cr3 {
        return Err(Refusal::Format);
    }
    let top = boxes(src, 0, src.size())?;
    // For a privacy-zone stand-in, check any top-level XMP UUID box for embedded GPS tags.
    if stand_in {
        for b in &top {
            if &b.typ == b"uuid" && b.body_len()? >= 16 && src.read_at(b.body(), 16)? == XMP_UUID {
                let xmp_len = b.body_len()? - 16;
                if xmp_len > MAX_READ {
                    return Err(Refusal::Layout("embedded XMP box too large"));
                }
                let xmp = src.read_at(b.body() + 16, xmp_len)?;
                if xmp_has_gps(&xmp) {
                    return Err(Refusal::Layout("embedded XMP holds GPS tags"));
                }
            }
        }
    }
    let moov = find(&top, b"moov").ok_or(Refusal::Layout("no movie box"))?;
    let mut canons = boxes(src, moov.body(), moov.end())?
        .into_iter()
        .filter(|b| {
            &b.typ == b"uuid"
                && b.body_len().is_ok_and(|l| l >= 16)
                && src.read_at(b.body(), 16).is_ok_and(|u| u == CANON_UUID)
        });
    let canon = canons
        .next()
        .ok_or(Refusal::Layout("no Canon metadata box"))?;
    if canons.next().is_some() {
        return Err(Refusal::Layout("several Canon metadata boxes"));
    }
    let inside = boxes(src, canon.body() + 16, canon.end())?;
    let mut cmt4s = inside.into_iter().filter(|b| &b.typ == b"CMT4");
    let cmt4 = cmt4s.next().ok_or(Refusal::Layout("no GPS block (CMT4)"))?;
    if cmt4s.next().is_some() {
        return Err(Refusal::Layout("several CMT4 boxes"));
    }
    let old = src.read_at(cmt4.body(), cmt4.body_len()?)?;
    let mut new = tiff::gps_only_block(&old, pos, stand_in).map_err(|e| match e {
        Refusal::Format => Refusal::Layout("uninitialized CMT4 block"),
        other => other,
    })?;
    if new.len() > old.len() {
        return Err(Refusal::Layout("no room for the GPS block"));
    }
    new.resize(old.len(), 0);
    Ok(vec![Op::Replace {
        at: cmt4.body(),
        old,
        new,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos() -> GeoPoint {
        GeoPoint::new(48.8584, 2.2945, Some(35.0)).unwrap()
    }

    fn bx(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = u32::try_from(8 + body.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        b.extend(typ);
        b.extend(body);
        b
    }

    /// A minimal HEIF structure: ftyp, meta (iinf with an Exif item, iloc), mdat with the item.
    fn heif(iloc_version: u8) -> Vec<u8> {
        let tiff = tiff::new_block(
            &GeoPoint::new(12.3456, 1.0, None).unwrap(),
            tiff::Resolution::default(),
        )
        .unwrap();
        let mut item = vec![0, 0, 0, 6];
        item.extend(b"Exif\0\0");
        item.extend(&tiff);
        let ftyp = bx(
            b"ftyp",
            &[b"heic".as_slice(), &[0, 0, 0, 0], b"mif1", b"heic"].concat(),
        );
        let mut infe = vec![2, 0, 0, 0, 0, 1, 0, 0];
        infe.extend(b"Exif");
        infe.push(0);
        let infe = bx(b"infe", &infe);
        let iinf = bx(b"iinf", &[&[0, 0, 0, 0, 0, 1][..], &infe].concat());
        // iloc: offset and length of 4 bytes, no base; offset filled in below.
        let wide = usize::from(iloc_version == 2) * 2 + 2;
        let mut loc = vec![iloc_version, 0, 0, 0, 0x44, 0x00];
        loc.extend(&[0u8; 4][4 - wide..]);
        *loc.last_mut().unwrap() = 1; // one item
        loc.extend(&[0u8; 4][4 - wide..]);
        *loc.last_mut().unwrap() = 1; // its id
        if iloc_version >= 1 {
            loc.extend([0, 0]); // construction method 0
        }
        loc.extend([0, 0, 0, 1]); // data reference 0, one extent
        let offset_at = loc.len();
        loc.extend([0, 0, 0, 0]);
        loc.extend((item.len() as u32).to_be_bytes());
        let iloc_box_len = 8 + loc.len();
        let meta_len = 8 + 4 + iinf.len() + iloc_box_len;
        let data_at = ftyp.len() + meta_len + 8;
        loc[offset_at..offset_at + 4].copy_from_slice(&(data_at as u32).to_be_bytes());
        let meta = bx(
            b"meta",
            &[&[0, 0, 0, 0][..], &iinf, &bx(b"iloc", &loc)].concat(),
        );
        [ftyp, meta, bx(b"mdat", &item)].concat()
    }

    fn exif_position(file: &[u8]) -> (f64, f64) {
        let exif = exif::Reader::new()
            .read_from_container(&mut std::io::Cursor::new(file))
            .unwrap();
        let get = |tag| match &exif.get_field(tag, exif::In::PRIMARY).unwrap().value {
            exif::Value::Rational(v) => {
                v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0
            }
            other => panic!("{other:?}"),
        };
        (get(exif::Tag::GPSLatitude), get(exif::Tag::GPSLongitude))
    }

    #[test]
    fn heif_gets_its_exif_item_again_at_the_end() {
        for version in [0, 1, 2] {
            let before = heif(version);
            assert!((exif_position(&before).0 - 12.3456).abs() < 1e-9);
            let ops = heif_set_gps(&before[..], &pos(), false).unwrap();
            let after = apply_to(&before, &ops).unwrap();
            let (lat, lon) = exif_position(&after);
            assert!((lat - 48.8584).abs() < 1e-9 && (lon - 2.2945).abs() < 1e-9);
            // The old copy no longer holds its coordinates: 12° 20' 44.16".
            let old_lat = [44_160_000u32.to_be_bytes(), 1_000_000u32.to_be_bytes()].concat();
            assert!(before.windows(8).any(|w| w == old_lat));
            assert!(
                !after[..before.len()].windows(8).any(|w| w == old_lat),
                "version {version}"
            );
        }
    }

    #[test]
    fn heif_with_exif_elsewhere_is_left_to_exiftool() {
        let mut idat = heif(1);
        // Construction method 1 (idat) for the Exif item.
        let at = idat.windows(4).position(|w| w == b"iloc").unwrap() + 4 + 6 + 2 + 2;
        idat[at + 1] = 1;
        assert!(matches!(
            heif_set_gps(&idat[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn heif_refuses_exif_outside_mdat_or_overlapping_other_item() {
        // Point Exif iloc offset at byte 0 (into ftyp, outside mdat).
        let mut outside = heif(0);
        let body = outside.windows(4).position(|w| w == b"iloc").unwrap() + 4;
        let offset_pos = body + 4 + 2 + 2 + 2 + 2 + 2;
        outside[offset_pos..offset_pos + 4].copy_from_slice(&0u32.to_be_bytes());
        assert!(matches!(
            heif_set_gps(&outside[..], &pos(), false),
            Err(Refusal::Layout("EXIF item outside mdat"))
        ));

        // Build a HEIF with a second item whose extent overlaps the EXIF item.
        let tiff = tiff::new_block(&pos(), tiff::Resolution::default()).unwrap();
        let mut item = vec![0, 0, 0, 6];
        item.extend(b"Exif\0\0");
        item.extend(&tiff);
        let ftyp = bx(
            b"ftyp",
            &[b"heic".as_slice(), &[0, 0, 0, 0], b"mif1", b"heic"].concat(),
        );
        let infe1 = bx(
            b"infe",
            &[2, 0, 0, 0, 0, 1, 0, 0, b'E', b'x', b'i', b'f', 0],
        );
        let infe2 = bx(
            b"infe",
            &[2, 0, 0, 0, 0, 2, 0, 0, b'h', b'v', b'c', b'1', 0],
        );
        let iinf = bx(b"iinf", &[&[0, 0, 0, 0, 0, 2][..], &infe1, &infe2].concat());
        let mut loc = vec![0, 0, 0, 0, 0x44, 0x00, 0, 2];
        // Item 1 (Exif)
        loc.extend([0, 1, 0, 0, 0, 1]);
        let off1_at = loc.len();
        loc.extend([0, 0, 0, 0]);
        loc.extend((item.len() as u32).to_be_bytes());
        // Item 2 overlapping Item 1
        loc.extend([0, 2, 0, 0, 0, 1]);
        let off2_at = loc.len();
        loc.extend([0, 0, 0, 0]);
        loc.extend(16u32.to_be_bytes());
        let data_at = ftyp.len() + 8 + 4 + iinf.len() + 8 + loc.len() + 8;
        loc[off1_at..off1_at + 4].copy_from_slice(&(data_at as u32).to_be_bytes());
        loc[off2_at..off2_at + 4].copy_from_slice(&((data_at + 4) as u32).to_be_bytes());
        let meta = bx(
            b"meta",
            &[&[0, 0, 0, 0][..], &iinf, &bx(b"iloc", &loc)].concat(),
        );
        let overlap = [ftyp, meta, bx(b"mdat", &item)].concat();
        assert!(matches!(
            heif_set_gps(&overlap[..], &pos(), false),
            Err(Refusal::Layout("EXIF item overlaps another item"))
        ));
    }

    #[test]
    fn heif_and_cr3_refuse_embedded_xmp_with_gps_for_stand_in() {
        // HEIF with a mime application/rdf+xml item holding GPS coordinates.
        let tiff = tiff::new_block(&pos(), tiff::Resolution::default()).unwrap();
        let mut exif_item = vec![0, 0, 0, 6];
        exif_item.extend(b"Exif\0\0");
        exif_item.extend(&tiff);
        let xmp_item = b"<x:xmpmeta><rdf:Description exif:GPSLatitude=\"48,1N\"/></x:xmpmeta>";
        let ftyp = bx(
            b"ftyp",
            &[b"heic".as_slice(), &[0, 0, 0, 0], b"mif1", b"heic"].concat(),
        );
        let infe1 = bx(
            b"infe",
            &[2, 0, 0, 0, 0, 1, 0, 0, b'E', b'x', b'i', b'f', 0],
        );
        let mut infe2_body = vec![2, 0, 0, 0, 0, 2, 0, 0];
        infe2_body.extend(b"mime\0application/rdf+xml\0");
        let infe2 = bx(b"infe", &infe2_body);
        let iinf = bx(b"iinf", &[&[0, 0, 0, 0, 0, 2][..], &infe1, &infe2].concat());
        let mut loc = vec![0, 0, 0, 0, 0x44, 0x00, 0, 2];
        loc.extend([0, 1, 0, 0, 0, 1]);
        let off1_at = loc.len();
        loc.extend([0, 0, 0, 0]);
        loc.extend((exif_item.len() as u32).to_be_bytes());
        loc.extend([0, 2, 0, 0, 0, 1]);
        let off2_at = loc.len();
        loc.extend([0, 0, 0, 0]);
        loc.extend((xmp_item.len() as u32).to_be_bytes());
        let data_at = ftyp.len() + 8 + 4 + iinf.len() + 8 + loc.len() + 8;
        loc[off1_at..off1_at + 4].copy_from_slice(&(data_at as u32).to_be_bytes());
        loc[off2_at..off2_at + 4]
            .copy_from_slice(&((data_at + exif_item.len()) as u32).to_be_bytes());
        let meta = bx(
            b"meta",
            &[&[0, 0, 0, 0][..], &iinf, &bx(b"iloc", &loc)].concat(),
        );
        let mdat = bx(
            b"mdat",
            &[exif_item.as_slice(), xmp_item.as_slice()].concat(),
        );
        let heif_xmp = [ftyp, meta, mdat].concat();
        assert!(heif_set_gps(&heif_xmp[..], &pos(), false).is_ok());
        assert!(matches!(
            heif_set_gps(&heif_xmp[..], &pos(), true),
            Err(Refusal::Layout("embedded XMP holds GPS tags"))
        ));

        // CR3 with a top-level XMP UUID box carrying GPS coordinates.
        let mut cr3_xmp = cr3(1808);
        cr3_xmp.extend(bx(
            b"uuid",
            &[XMP_UUID.as_slice(), xmp_item.as_slice()].concat(),
        ));
        assert!(cr3_set_gps(&cr3_xmp[..], &pos(), false).is_ok());
        assert!(matches!(
            cr3_set_gps(&cr3_xmp[..], &pos(), true),
            Err(Refusal::Layout("embedded XMP holds GPS tags"))
        ));
    }

    #[test]
    fn heif_with_several_exif_items_is_left_to_exiftool() {
        let mut two = heif(0);
        // The iinf box with a second Exif item: count 2, the first infe twice (sizes grow).
        let iinf_at = two.windows(4).position(|w| w == b"iinf").unwrap() - 4;
        let iinf_len = u32::from_be_bytes(two[iinf_at..iinf_at + 4].try_into().unwrap()) as usize;
        let infe = two[iinf_at + 14..iinf_at + iinf_len].to_vec();
        two.splice(iinf_at + iinf_len..iinf_at + iinf_len, infe.iter().copied());
        two[iinf_at + 13] = 2;
        let grown = u32::try_from(iinf_len + infe.len()).unwrap();
        two[iinf_at..iinf_at + 4].copy_from_slice(&grown.to_be_bytes());
        let meta_at = two.windows(4).position(|w| w == b"meta").unwrap() - 4;
        let meta_len = u32::from_be_bytes(two[meta_at..meta_at + 4].try_into().unwrap());
        let meta_len = meta_len + u32::try_from(infe.len()).unwrap();
        two[meta_at..meta_at + 4].copy_from_slice(&meta_len.to_be_bytes());
        assert!(matches!(
            heif_set_gps(&two[..], &pos(), false),
            Err(Refusal::Layout("several EXIF items"))
        ));
    }

    #[test]
    fn heif_with_an_item_to_the_end_of_the_file_is_left_to_exiftool() {
        let mut open_ended = heif(0);
        // iloc version 0: version and flags, sizes, count, id, data reference, extent count,
        // offset – then the length, set to 0.
        let body = open_ended.windows(4).position(|w| w == b"iloc").unwrap() + 4;
        let length = body + 4 + 2 + 2 + 2 + 2 + 2 + 4;
        open_ended[length..length + 4].copy_from_slice(&[0; 4]);
        assert!(matches!(
            heif_set_gps(&open_ended[..], &pos(), false),
            Err(Refusal::Layout("an item runs to the end of the file"))
        ));
    }

    #[test]
    fn other_files_are_refused() {
        assert!(matches!(
            heif_set_gps(&b"not a heif file"[..], &pos(), false),
            Err(Refusal::Format)
        ));
        let avif = bx(b"ftyp", b"avif\0\0\0\0avif");
        assert!(matches!(
            heif_set_gps(&avif[..], &pos(), false),
            Err(Refusal::Format)
        ));
        assert!(matches!(
            cr3_set_gps(&heif(0)[..], &pos(), false),
            Err(Refusal::Format)
        ));
    }

    /// A minimal CR3 structure: ftyp `crx `, moov with Canon's uuid box holding CMT4.
    fn cr3(room: usize) -> Vec<u8> {
        let mut cmt4 = b"II\x2a\0\x08\0\0\0\x01\0\0\0\x01\0\x04\0\0\0\x02\x03\0\0\0\0\0\0".to_vec();
        cmt4.resize(room, 0);
        let uuid = bx(b"uuid", &[&CANON_UUID[..], &bx(b"CMT4", &cmt4)].concat());
        let moov = bx(b"moov", &uuid);
        [
            bx(b"ftyp", b"crx \0\0\0\x01crx isom"),
            moov,
            bx(b"mdat", b"raw"),
        ]
        .concat()
    }

    proptest::proptest! {
        /// Damaged HEIF and CR3 structures: changes or a refusal, never a panic; changes
        /// that apply to the damaged file and keep it readable as a box structure.
        #[test]
        fn damaged_structures(
            cr3_file in proptest::bool::ANY,
            flips in proptest::collection::vec((proptest::num::usize::ANY, proptest::num::u8::ANY), 1..6),
            cut in proptest::option::of(proptest::num::usize::ANY),
        ) {
            let mut bytes = if cr3_file { cr3(1808) } else { heif(1) };
            for (at, b) in flips {
                let i = at % bytes.len();
                bytes[i] = b;
            }
            if let Some(cut) = cut {
                bytes.truncate(cut % bytes.len());
            }
            let ops = if cr3_file {
                cr3_set_gps(&bytes[..], &pos(), false)
            } else {
                heif_set_gps(&bytes[..], &pos(), false)
            };
            if let Ok(ops) = ops {
                let after = apply_to(&bytes, &ops).unwrap();
                proptest::prop_assert!(boxes(&after[..], 0, after.len() as u64).is_ok());
            }
        }
    }

    #[test]
    fn cr3_gets_its_gps_block_in_place() {
        let before = cr3(1808);
        let ops = cr3_set_gps(&before[..], &pos(), false).unwrap();
        let after = apply_to(&before, &ops).unwrap();
        assert_eq!(after.len(), before.len());
        let at = after.windows(4).position(|w| w == b"CMT4").unwrap() + 4;
        let block = &after[at..at + 1808];
        let exif = exif::Reader::new().read_raw(block.to_vec()).unwrap();
        // The GPS directory is the block's first: kamadak-exif reads it as IFD0.
        assert!(exif.fields().count() >= 5);
        assert!(matches!(
            cr3_set_gps(&cr3(64)[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }
}
