//! The GPS block of a TIFF structure: TIFF, DNG and the TIFF-based raw formats (ARW, NEF,
//! NRW, CR2) as whole files, and the EXIF block inside JPEG, HEIF and CR3.
//!
//! Nothing is moved. The new GPS block goes after the end of the block and only the pointer
//! to it changes, so every other offset – in maker notes too – stays valid. Where IFD0 has no
//! GPS pointer yet, IFD0 is copied to the end with one more entry and the header points there.
//! The old GPS block is overwritten with zeros, so a privacy zone's stand-in does not leave
//! the real position in the file.

use std::collections::HashSet;

use super::patch::Op;
use super::source::{MAX_READ, Order, Refusal, Source, take, xmp_has_gps};
use crate::model::GeoPoint;

pub(super) const GPS_INFO: u16 = 0x8825;
const EXIF_IFD: u16 = 0x8769;
const INTEROP_IFD: u16 = 0xA005;
const SUB_IFDS: u16 = 0x014A;
const STRIP_OFFSETS: u16 = 0x0111;
const STRIP_BYTE_COUNTS: u16 = 0x0117;
const TILE_OFFSETS: u16 = 0x0144;
const TILE_BYTE_COUNTS: u16 = 0x0145;
const JPEG_INTERCHANGE_FORMAT: u16 = 0x0201;
const JPEG_INTERCHANGE_FORMAT_LENGTH: u16 = 0x0202;
const XMP_TAG: u16 = 0x02BC;

/// Limits against loops and absurd files; real files stay far below (as in `tiff_check`).
const MAX_IFDS: usize = 64;
const MAX_QUEUE: usize = 256;
const MAX_ENTRIES: u16 = 4096;
const MAX_DEPTH: u8 = 4;
const MAX_SUB_IFDS: u32 = 64;
const MAX_EXTENT_LIST: u32 = 65_536;
/// Cumulative byte cap for zero-wiping an old GPS block so crafted files cannot cause OOM.
const MAX_GPS_WIPE: u64 = 1024 * 1024;
/// The camera direction stays with a new position, as in sidecars
/// ([`crate::xmp::DIRECTION_PROPERTIES`]): GPSImgDirectionRef, GPSImgDirection.
const GPS_IMG_DIRECTION_REF: u16 = 0x0010;
const GPS_IMG_DIRECTION: u16 = 0x0011;
const MAX_KEPT_VALUE: usize = 64;

const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;
const IFD: u16 = 13;

/// The 8-byte TIFF header.
#[derive(Debug, Clone, Copy)]
pub(super) struct Header {
    pub order: Order,
    pub ifd0: u32,
}

pub(super) fn header<S: Source + ?Sized>(src: &S) -> Result<Header, Refusal> {
    if src.size() < 8 {
        return Err(Refusal::Format);
    }
    let h = src.read_at(0, 8)?;
    let order = match &h[..2] {
        b"II" => Order::Little,
        b"MM" => Order::Big,
        _ => return Err(Refusal::Format),
    };
    match order.u16(&h, 2)? {
        42 => {}
        43 => return Err(Refusal::Layout("BigTIFF")),
        _ => return Err(Refusal::Format),
    }
    Ok(Header {
        order,
        ifd0: order.u32(&h, 4)?,
    })
}

/// One directory entry as stored.
#[derive(Debug, Clone)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    /// The value itself, or the offset of a value longer than 4 bytes.
    value: [u8; 4],
    /// Where the entry is.
    at: u64,
}

impl Entry {
    fn data_len(&self) -> Option<u64> {
        let size: u64 = match self.typ {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        size.checked_mul(u64::from(self.count))
    }

    /// Offset and length of a value stored outside the entry.
    fn outside(&self, order: Order) -> Option<(u64, u64)> {
        let len = self.data_len()?;
        if len <= 4 {
            return None;
        }
        Some((u64::from(order.u32(&self.value, 0).ok()?), len))
    }

    /// The value's bytes, if its type is known and it is small.
    fn data<S: Source + ?Sized>(&self, src: &S, order: Order) -> Option<Vec<u8>> {
        let len = usize::try_from(self.data_len()?).ok()?;
        if len > MAX_KEPT_VALUE {
            return None;
        }
        match self.outside(order) {
            Some((at, _)) => src.read_at(at, len).ok(),
            None => self.value.get(..len).map(<[u8]>::to_vec),
        }
    }

    /// Reads an array of SHORT/LONG/IFD unsigned integers (up to `max_count`).
    /// Returns `None` if the entry has an unsupported type, exceeds `max_count`, or cannot be read.
    fn uint_list<S: Source + ?Sized>(
        &self,
        src: &S,
        order: Order,
        max_count: u32,
    ) -> Option<Vec<u64>> {
        let elem = match self.typ {
            SHORT => 2usize,
            LONG | IFD => 4usize,
            _ => return None,
        };
        if self.count == 0 || self.count > max_count {
            return None;
        }
        let byte_len = elem.checked_mul(self.count as usize)?;
        let bytes = if byte_len <= 4 {
            self.value[..byte_len].to_vec()
        } else {
            let at = u64::from(order.u32(&self.value, 0).ok()?);
            src.read_at(at, byte_len).ok()?
        };
        let mut out = Vec::with_capacity(self.count as usize);
        for i in 0..self.count as usize {
            let v = if elem == 2 {
                u64::from(order.u16(&bytes, 2 * i).ok()?)
            } else {
                u64::from(order.u32(&bytes, 4 * i).ok()?)
            };
            out.push(v);
        }
        Some(out)
    }

    /// The directories a pointer entry names. Returns `(pointers, ok)` where `ok` is false if
    /// the pointer entry could not be decoded cleanly.
    fn pointers<S: Source + ?Sized>(&self, src: &S, order: Order) -> (Vec<u64>, bool) {
        if !matches!(self.typ, LONG | IFD) || self.count == 0 || self.count > MAX_SUB_IFDS {
            return (Vec::new(), false);
        }
        let bytes = match self.outside(order) {
            None => self.value.to_vec(),
            Some((at, len)) => match usize::try_from(len).map(|len| src.read_at(at, len)) {
                Ok(Ok(bytes)) => bytes,
                _ => return (Vec::new(), false),
            },
        };
        let mut out = Vec::with_capacity(self.count as usize);
        for i in 0..self.count as usize {
            let Ok(p) = order.u32(&bytes, 4 * i) else {
                return (Vec::new(), false);
            };
            if p != 0 {
                out.push(u64::from(p));
            }
        }
        (out, true)
    }
}

#[derive(Debug, Clone)]
struct Ifd {
    at: u64,
    entries: Vec<Entry>,
    next: u32,
}

impl Ifd {
    fn table_len(&self) -> u64 {
        2 + 12 * self.entries.len() as u64 + 4
    }

    fn find(&self, tag: u16) -> Option<&Entry> {
        self.entries.iter().find(|e| e.tag == tag)
    }
}

fn read_ifd<S: Source + ?Sized>(src: &S, order: Order, at: u64) -> Result<Ifd, Refusal> {
    if at < 8 {
        return Err(Refusal::Damaged("directory overlaps header"));
    }
    let count = order.u16(&src.read_at(at, 2)?, 0)?;
    if count == 0 || count > MAX_ENTRIES {
        return Err(Refusal::Damaged("implausible directory"));
    }
    let start = at
        .checked_add(2)
        .ok_or(Refusal::Damaged("offset out of range"))?;
    let table = src.read_at(start, 12 * usize::from(count) + 4)?;
    let entries = (0..usize::from(count))
        .map(|i| {
            let o = 12 * i;
            Ok(Entry {
                tag: order.u16(&table, o)?,
                typ: order.u16(&table, o + 2)?,
                count: order.u32(&table, o + 4)?,
                value: take(&table, o + 8)?,
                at: start + o as u64,
            })
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    Ok(Ifd {
        at,
        next: order.u32(&table, 12 * usize::from(count))?,
        entries,
    })
}

/// Result of walking the block's non-GPS directories.
struct KnownScan {
    /// Sorted, merged half-open `[start, end)` intervals occupied by headers, IFDs, values, and
    /// image/thumbnail payloads.
    intervals: Vec<(u64, u64)>,
    /// True if any directory, pointer list, or payload extent could not be completely mapped.
    incomplete: bool,
    /// True if a directory other than IFD0 contains a `GPS_INFO` pointer.
    has_other_gps: bool,
    /// True (only checked when `check_xmp` is true) if embedded XMP holds GPS tags or cannot be
    /// inspected safely.
    has_xmp_gps: bool,
}

/// Everything the block's other directories occupy (tables, values, strip/tile/thumbnail image
/// data, and CR2 header), plus checks for secondary GPS pointers and embedded XMP GPS tags.
fn scan_known<S: Source + ?Sized>(src: &S, order: Order, ifd0: &Ifd, check_xmp: bool) -> KnownScan {
    let mut raw: Vec<(u64, u64)> = vec![(0, 8)];
    // Canon CR2 files place an 8-byte header ("CR\x02\x00" + RAW IFD offset) right at 8..16.
    if src.size() >= 16 && src.read_at(8, 2).ok().as_deref() == Some(b"CR") {
        raw.push((8, 8));
    }
    let mut seen = HashSet::new();
    let mut queue = vec![(ifd0.at, 0u8)];
    let mut incomplete = false;
    let mut has_other_gps = false;
    let mut has_xmp_gps = false;

    while let Some((at, depth)) = queue.pop() {
        if !seen.insert(at) {
            continue;
        }
        if seen.len() > MAX_IFDS {
            incomplete = true;
            break;
        }
        let ifd = if at == ifd0.at {
            ifd0.clone()
        } else {
            match read_ifd(src, order, at) {
                Ok(ifd) => ifd,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            }
        };
        raw.push((ifd.at, ifd.table_len()));
        if at != ifd0.at && ifd.find(GPS_INFO).is_some() {
            has_other_gps = true;
        }

        for entry in &ifd.entries {
            if let Some(region) = entry.outside(order) {
                raw.push(region);
            }
            if check_xmp && entry.tag == XMP_TAG {
                if !matches!(entry.typ, BYTE | ASCII | UNDEFINED) {
                    has_xmp_gps = true;
                } else if let Some(len) = entry.data_len() {
                    let bytes = match entry.outside(order) {
                        Some((off, _)) => usize::try_from(len)
                            .ok()
                            .filter(|&l| l <= MAX_READ)
                            .and_then(|l| src.read_at(off, l).ok()),
                        None => usize::try_from(len)
                            .ok()
                            .and_then(|l| entry.value.get(..l).map(<[u8]>::to_vec)),
                    };
                    match bytes {
                        Some(b) if !xmp_has_gps(&b) => {}
                        _ => has_xmp_gps = true,
                    }
                } else {
                    has_xmp_gps = true;
                }
            }
            if matches!(entry.tag, EXIF_IFD | INTEROP_IFD | SUB_IFDS) {
                if depth >= MAX_DEPTH {
                    incomplete = true;
                } else {
                    let (ptrs, ok) = entry.pointers(src, order);
                    if !ok {
                        incomplete = true;
                    }
                    for p in ptrs {
                        if !seen.contains(&p) {
                            if queue.len() < MAX_QUEUE {
                                queue.push((p, depth + 1));
                            } else {
                                incomplete = true;
                            }
                        }
                    }
                }
            }
        }

        // Protect image strip, tile, and JPEG thumbnail payloads so wipes can never touch them.
        for (off_tag, len_tag) in [
            (STRIP_OFFSETS, STRIP_BYTE_COUNTS),
            (TILE_OFFSETS, TILE_BYTE_COUNTS),
            (JPEG_INTERCHANGE_FORMAT, JPEG_INTERCHANGE_FORMAT_LENGTH),
        ] {
            match (ifd.find(off_tag), ifd.find(len_tag)) {
                (Some(off_e), Some(len_e)) => {
                    match (
                        off_e.uint_list(src, order, MAX_EXTENT_LIST),
                        len_e.uint_list(src, order, MAX_EXTENT_LIST),
                    ) {
                        (Some(offs), Some(lens)) if offs.len() == lens.len() => {
                            for (o, l) in offs.into_iter().zip(lens) {
                                if o != 0 && l != 0 {
                                    raw.push((o, l));
                                }
                            }
                        }
                        _ => incomplete = true,
                    }
                }
                (Some(_), None) => incomplete = true,
                _ => {}
            }
        }

        if ifd.next != 0 {
            let next = u64::from(ifd.next);
            if !seen.contains(&next) {
                if queue.len() < MAX_QUEUE {
                    queue.push((next, depth));
                } else {
                    incomplete = true;
                }
            }
        }
    }

    let intervals = merge_half_open(raw);
    KnownScan {
        intervals,
        incomplete,
        has_other_gps,
        has_xmp_gps,
    }
}

/// Converts `(at, len)` pairs into sorted, disjoint half-open `[start, end)` intervals.
fn merge_half_open(regions: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = regions
        .into_iter()
        .filter(|&(_, len)| len > 0)
        .map(|(at, len)| (at, at.saturating_add(len)))
        .collect();
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some((_, last_end)) if start <= *last_end => {
                *last_end = (*last_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Whether `[start, end)` overlaps any sorted disjoint half-open interval in `known`.
fn overlaps_sorted(known: &[(u64, u64)], start: u64, end: u64) -> bool {
    let idx = known.partition_point(|&(_, k_end)| k_end <= start);
    known.get(idx).is_some_and(|&(k_start, _)| k_start < end)
}

/// A GPS entry carried over into the new block.
#[derive(Debug, Clone)]
struct Field {
    tag: u16,
    typ: u16,
    count: u32,
    data: Vec<u8>,
}

/// Carries over the camera direction only when both `GPSImgDirectionRef` (ASCII `"T\0"`/`"M\0"`)
/// and `GPSImgDirection` (single RATIONAL) are present and valid.
fn kept_direction<S: Source + ?Sized>(src: &S, order: Order, gps: &Ifd) -> Vec<Field> {
    let Some(ref_e) = gps.find(GPS_IMG_DIRECTION_REF) else {
        return Vec::new();
    };
    let Some(dir_e) = gps.find(GPS_IMG_DIRECTION) else {
        return Vec::new();
    };
    if ref_e.typ != ASCII || ref_e.count != 2 || dir_e.typ != RATIONAL || dir_e.count != 1 {
        return Vec::new();
    }
    let Some(ref_data) = ref_e.data(src, order) else {
        return Vec::new();
    };
    if !matches!(ref_data.as_slice(), b"T\0" | b"M\0") {
        return Vec::new();
    }
    let Some(dir_data) = dir_e.data(src, order) else {
        return Vec::new();
    };
    if dir_data.len() != 8 {
        return Vec::new();
    }
    vec![
        Field {
            tag: GPS_IMG_DIRECTION_REF,
            typ: ASCII,
            count: 2,
            data: ref_data,
        },
        Field {
            tag: GPS_IMG_DIRECTION,
            typ: RATIONAL,
            count: 1,
            data: dir_data,
        },
    ]
}

/// Degrees, minutes and seconds (to a millionth of a second) of the absolute value.
fn dms(value: f64) -> [(u32, u32); 3] {
    const PER_DEGREE: u64 = 3_600_000_000; // millionths of a second
    let total = (value.abs() * PER_DEGREE as f64).round() as u64;
    let degrees = total / PER_DEGREE;
    let rest = total % PER_DEGREE;
    let minutes = rest / 60_000_000;
    let micros = rest % 60_000_000;
    [
        (degrees as u32, 1),
        (minutes as u32, 1),
        (micros as u32, 1_000_000),
    ]
}

/// The GPS directory for `pos`, to be stored at `at` (even), with its values after it.
fn gps_ifd(order: Order, at: u64, pos: &GeoPoint, kept: &[Field]) -> Result<Vec<u8>, Refusal> {
    let rationals = |values: &[(u32, u32)]| {
        values
            .iter()
            .flat_map(|&(n, d)| [order.put_u32(n), order.put_u32(d)])
            .flatten()
            .collect::<Vec<u8>>()
    };
    let ascii = |c: &str| format!("{c}\0").into_bytes();
    let mut fields = vec![
        Field {
            tag: 0x0000, // GPSVersionID: 2.3.0.0, as ExifTool writes it
            typ: BYTE,
            count: 4,
            data: vec![2, 3, 0, 0],
        },
        Field {
            tag: 0x0001,
            typ: ASCII,
            count: 2,
            data: ascii(if pos.lat < 0.0 { "S" } else { "N" }),
        },
        Field {
            tag: 0x0002,
            typ: RATIONAL,
            count: 3,
            data: rationals(&dms(pos.lat)),
        },
        Field {
            tag: 0x0003,
            typ: ASCII,
            count: 2,
            data: ascii(if pos.lon < 0.0 { "W" } else { "E" }),
        },
        Field {
            tag: 0x0004,
            typ: RATIONAL,
            count: 3,
            data: rationals(&dms(pos.lon)),
        },
    ];
    if let Some(ele) = pos.ele.filter(|e| e.is_finite()) {
        let cm = (ele.abs() * 100.0).round().min(f64::from(u32::MAX)) as u32;
        fields.push(Field {
            tag: 0x0005,
            typ: BYTE,
            count: 1,
            data: vec![u8::from(ele < 0.0)],
        });
        fields.push(Field {
            tag: 0x0006,
            typ: RATIONAL,
            count: 1,
            data: rationals(&[(cm, 100)]),
        });
    }
    fields.extend(kept.iter().cloned());
    fields.sort_by_key(|f| f.tag);
    fields.dedup_by_key(|f| f.tag);

    let count = u16::try_from(fields.len()).map_err(|_| Refusal::Layout("too many GPS tags"))?;
    let mut data_at = at + 2 + 12 * u64::from(count) + 4;
    let mut table = order.put_u16(count).to_vec();
    let mut data = Vec::new();
    for field in &fields {
        table.extend(order.put_u16(field.tag));
        table.extend(order.put_u16(field.typ));
        table.extend(order.put_u32(field.count));
        if field.data.len() <= 4 {
            let mut value = field.data.clone();
            value.resize(4, 0);
            table.extend(value);
        } else {
            let offset = u32::try_from(data_at).map_err(|_| Refusal::Layout("file too large"))?;
            table.extend(order.put_u32(offset));
            data.extend(&field.data);
            if field.data.len() % 2 == 1 {
                data.push(0);
            }
            data_at = at + 2 + 12 * u64::from(count) + 4 + data.len() as u64;
        }
    }
    table.extend(order.put_u32(0)); // no next directory
    table.extend(data);
    Ok(table)
}

/// What gives a TIFF block its new GPS block: all changes, relative to the block's start, and
/// among them those that wipe the old block (HEIF also wipes the copy it leaves behind).
#[derive(Debug, Clone)]
pub(super) struct GpsEdit {
    pub ops: Vec<Op>,
    pub wipes: Vec<Op>,
}

/// The changes that give the TIFF block in `src` the GPS block for `pos`. `stand_in`: a
/// privacy zone's position, which keeps nothing of the old block, the direction included.
pub(super) fn set_gps<S: Source + ?Sized>(
    src: &S,
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<GpsEdit, Refusal> {
    let head = header(src)?;
    let order = head.order;
    let size = src.size();
    let ifd0 = read_ifd(src, order, u64::from(head.ifd0))?;

    let gps_entries: Vec<&Entry> = ifd0.entries.iter().filter(|e| e.tag == GPS_INFO).collect();
    if gps_entries.len() > 1 {
        return Err(Refusal::Layout("duplicate GPS pointer"));
    }
    let pointer = gps_entries.first().copied();
    let old_gps = match pointer {
        Some(entry) => {
            if !matches!(entry.typ, LONG | IFD) || entry.count != 1 {
                return Err(Refusal::Layout("unusual GPS pointer"));
            }
            let gps_offset = order.u32(&entry.value, 0)?;
            if gps_offset == 0 {
                None
            } else {
                let gps = read_ifd(src, order, u64::from(gps_offset))
                    .map_err(|_| Refusal::Layout("unreadable GPS block"))?;
                if gps.next != 0 {
                    return Err(Refusal::Layout("chained GPS directory"));
                }
                Some(gps)
            }
        }
        None => None,
    };

    let scan = scan_known(src, order, &ifd0, stand_in);
    if scan.has_other_gps {
        return Err(Refusal::Layout("GPS pointer in another directory"));
    }
    if scan.has_xmp_gps {
        return Err(Refusal::Layout("embedded XMP holds GPS tags"));
    }

    let kept = match (&old_gps, stand_in) {
        (Some(gps), false) => kept_direction(src, order, gps),
        _ => Vec::new(),
    };

    let mut ops = Vec::new();
    // Appended after the block, from an even offset.
    let mut tail = vec![0u8; usize::from(size % 2 == 1)];
    let end = size + tail.len() as u64;
    let offset = |at: u64| u32::try_from(at).map_err(|_| Refusal::Layout("file too large"));
    let gps_at = match pointer {
        Some(entry) => {
            ops.push(Op::Replace {
                at: entry.at + 8,
                old: entry.value.to_vec(),
                new: order.put_u32(offset(end)?).to_vec(),
            });
            end
        }
        None => {
            // IFD0 again, with the GPS pointer, at the end; the header points there.
            let gps_at = end + ifd0.table_len() + 12;
            let mut entries = ifd0.entries.clone();
            entries.push(Entry {
                tag: GPS_INFO,
                typ: LONG,
                count: 1,
                value: order.put_u32(offset(gps_at)?),
                at: 0,
            });
            entries.sort_by_key(|e| e.tag);
            let count =
                u16::try_from(entries.len()).map_err(|_| Refusal::Layout("too many entries"))?;
            tail.extend(order.put_u16(count));
            for e in &entries {
                tail.extend(order.put_u16(e.tag));
                tail.extend(order.put_u16(e.typ));
                tail.extend(order.put_u32(e.count));
                tail.extend(e.value);
            }
            tail.extend(order.put_u32(ifd0.next));
            ops.push(Op::Replace {
                at: 4,
                old: order.put_u32(head.ifd0).to_vec(),
                new: order.put_u32(offset(end)?).to_vec(),
            });
            gps_at
        }
    };
    tail.extend(gps_ifd(order, gps_at, pos, &kept)?);
    offset(size + tail.len() as u64)?;

    let wipes = match &old_gps {
        Some(gps) => wipes(src, order, &scan, gps)?,
        None => Vec::new(),
    };
    ops.extend(wipes.iter().cloned());
    ops.push(Op::Insert {
        at: size,
        bytes: tail,
    });
    ops.sort_by_key(Op::at);
    Ok(GpsEdit { ops, wipes })
}

/// Zeros over the old GPS block and its values. A block that cannot be wiped completely – one
/// that shares bytes with other structures, extends past the end, holds values of unknown size,
/// or sits in a file whose other directories could not be fully scanned – is left to ExifTool,
/// so no old position stays behind in the file.
fn wipes<S: Source + ?Sized>(
    src: &S,
    order: Order,
    scan: &KnownScan,
    gps: &Ifd,
) -> Result<Vec<Op>, Refusal> {
    if scan.incomplete {
        return Err(Refusal::Layout("incomplete directory scan"));
    }
    if gps.entries.iter().any(|e| e.data_len().is_none()) {
        return Err(Refusal::Layout("GPS value of unknown type"));
    }
    let mut regions = Vec::with_capacity(1 + gps.entries.len());
    regions.push((gps.at, gps.table_len()));
    for entry in &gps.entries {
        if let Some((at, len)) = entry.outside(order) {
            let end = at
                .checked_add(len)
                .ok_or(Refusal::Layout("GPS value out of range"))?;
            if end > src.size() {
                return Err(Refusal::Layout("GPS value extends past end"));
            }
            regions.push((at, len));
        }
    }
    let merged = merge_half_open(regions);
    let mut total_wiped = 0u64;
    let mut ops = Vec::new();
    for (start, end) in merged {
        let len = end - start;
        total_wiped = total_wiped.saturating_add(len);
        if total_wiped > MAX_GPS_WIPE {
            return Err(Refusal::Layout("GPS block too large"));
        }
        if overlaps_sorted(&scan.intervals, start, end) {
            return Err(Refusal::Layout("GPS block shares bytes with other data"));
        }
        let len = usize::try_from(len).map_err(|_| Refusal::Layout("GPS block too large"))?;
        let old = src.read_at(start, len)?;
        if old.iter().any(|b| *b != 0) {
            ops.push(Op::Replace {
                at: start,
                new: vec![0; old.len()],
                old,
            });
        }
    }
    Ok(ops)
}

/// The resolution IFD0 of a new EXIF block states: horizontal and vertical, and the unit as
/// EXIF counts it (1 none, 2 inches, 3 centimetres).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Resolution {
    pub x: u32,
    pub y: u32,
    pub unit: u16,
}

impl Default for Resolution {
    /// What EXIF assumes without other information: 72 dpi.
    fn default() -> Self {
        Self {
            x: 72,
            y: 72,
            unit: 2,
        }
    }
}

/// A new big-endian TIFF block for a JPEG without EXIF: IFD0 with the tags EXIF requires of
/// it – the resolution, centred chroma samples – and the GPS block for `pos`, as ExifTool
/// writes it.
pub(super) fn new_block(pos: &GeoPoint, res: Resolution) -> Result<Vec<u8>, Refusal> {
    let order = Order::Big;
    let mut block = b"MM\0\x2a\0\0\0\x08".to_vec();
    let entry = |block: &mut Vec<u8>, tag: u16, typ: u16, value: [u8; 4]| {
        block.extend(order.put_u16(tag));
        block.extend(order.put_u16(typ));
        block.extend(order.put_u32(1));
        block.extend(value);
    };
    // IFD0 at 8 (5 entries: 66 bytes), the two resolutions at 74 and 82, GPS at 90.
    block.extend(order.put_u16(5));
    entry(&mut block, 0x011A, RATIONAL, order.put_u32(74)); // XResolution
    entry(&mut block, 0x011B, RATIONAL, order.put_u32(82)); // YResolution
    let unit = order.put_u16(res.unit);
    entry(&mut block, 0x0128, SHORT, [unit[0], unit[1], 0, 0]); // ResolutionUnit
    entry(&mut block, 0x0213, SHORT, [0, 1, 0, 0]); // YCbCrPositioning: centred
    entry(&mut block, GPS_INFO, LONG, order.put_u32(90));
    block.extend(order.put_u32(0));
    for value in [res.x, res.y] {
        block.extend(order.put_u32(value));
        block.extend(order.put_u32(1));
    }
    block.extend(gps_ifd(order, 90, pos, &[])?);
    Ok(block)
}

/// A block whose first directory is the GPS block itself (CR3 `CMT4`), for `pos`, in the
/// byte order of `old` and with its camera direction unless `stand_in`.
pub(super) fn gps_only_block(
    old: &[u8],
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<Vec<u8>, Refusal> {
    let head = header(old)?;
    let kept = match (stand_in, read_ifd(old, head.order, u64::from(head.ifd0))) {
        (false, Ok(gps)) => kept_direction(old, head.order, &gps),
        _ => Vec::new(),
    };
    let mut block = old.get(..4).ok_or(Refusal::Format)?.to_vec();
    block.extend(head.order.put_u32(8));
    block.extend(gps_ifd(head.order, 8, pos, &kept)?);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::patch::apply_to;
    use exif::{In, Reader, Tag, Value};

    fn pos() -> GeoPoint {
        GeoPoint::new(38.7139, -9.1394, Some(12.5)).unwrap()
    }

    /// A little TIFF: IFD0 with Make and, if `gps`, a GPS block with a position, a time and a
    /// direction; an EXIF block with a maker note that points at absolute offsets.
    fn tiff(order: Order, gps: bool) -> Vec<u8> {
        let mut b = match order {
            Order::Little => b"II\x2a\0".to_vec(),
            Order::Big => b"MM\0\x2a".to_vec(),
        };
        b.extend(order.put_u32(8));
        let entry = |b: &mut Vec<u8>, tag: u16, typ: u16, count: u32, value: [u8; 4]| {
            b.extend(order.put_u16(tag));
            b.extend(order.put_u16(typ));
            b.extend(order.put_u32(count));
            b.extend(value);
        };
        // IFD0 at 8: Make (outside, at 200), Exif pointer (300), GPS pointer (400).
        let n = if gps { 3 } else { 2 };
        b.extend(order.put_u16(n));
        entry(&mut b, 0x010F, ASCII, 6, order.put_u32(200));
        entry(&mut b, EXIF_IFD, LONG, 1, order.put_u32(300));
        if gps {
            entry(&mut b, GPS_INFO, LONG, 1, order.put_u32(400));
        }
        b.extend(order.put_u32(0));
        b.resize(200, 0);
        b.extend(b"Maker\0");
        b.resize(300, 0);
        // Exif IFD: MakerNote, 8 bytes at 350, which hold an absolute offset (360).
        b.extend(order.put_u16(1));
        entry(&mut b, 0x927C, 7, 8, order.put_u32(350));
        b.extend(order.put_u32(0));
        b.resize(350, 0);
        b.extend(order.put_u32(360));
        b.extend(order.put_u32(0));
        b.extend(b"note");
        b.resize(400, 0);
        if gps {
            // GPS: LatitudeRef, Latitude (at 480), TimeStamp (504), ImgDirectionRef,
            // ImgDirection (528).
            b.extend(order.put_u16(5));
            entry(&mut b, 0x0001, ASCII, 2, *b"N\0\0\0");
            entry(&mut b, 0x0002, RATIONAL, 3, order.put_u32(480));
            entry(&mut b, 0x0007, RATIONAL, 3, order.put_u32(504));
            entry(&mut b, 0x0010, ASCII, 2, *b"T\0\0\0");
            entry(&mut b, 0x0011, RATIONAL, 1, order.put_u32(528));
            b.extend(order.put_u32(0));
            b.resize(480, 0);
            for v in [
                (40, 1),
                (11, 1),
                (2, 1),
                (10, 1),
                (24, 1),
                (5, 1),
                (1234, 10),
            ] {
                b.extend(order.put_u32(v.0));
                b.extend(order.put_u32(v.1));
            }
        }
        b
    }

    fn read(block: &[u8]) -> exif::Exif {
        Reader::new().read_raw(block.to_vec()).unwrap()
    }

    fn degrees(exif: &exif::Exif, tag: Tag) -> f64 {
        match &exif.get_field(tag, In::PRIMARY).unwrap().value {
            Value::Rational(v) => v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0,
            other => panic!("{other:?}"),
        }
    }

    fn ascii(exif: &exif::Exif, tag: Tag) -> String {
        match &exif.get_field(tag, In::PRIMARY).unwrap().value {
            Value::Ascii(v) => String::from_utf8(v[0].clone()).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn rational(exif: &exif::Exif, tag: Tag) -> f64 {
        match &exif.get_field(tag, In::PRIMARY).unwrap().value {
            Value::Rational(v) => v[0].to_f64(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn writes_a_gps_block_where_there_was_none() {
        for order in [Order::Little, Order::Big] {
            let before = tiff(order, false);
            let edit = set_gps(&before[..], &pos(), false).unwrap();
            let after = apply_to(&before, &edit.ops).unwrap();
            let exif = read(&after);
            assert!((degrees(&exif, Tag::GPSLatitude) - 38.7139).abs() < 1e-9);
            assert!((degrees(&exif, Tag::GPSLongitude) - 9.1394).abs() < 1e-9);
            assert_eq!(ascii(&exif, Tag::GPSLongitudeRef), "W");
            assert_eq!(rational(&exif, Tag::GPSAltitude), 12.5);
            // Everything before the old end is where it was but the header's IFD0 offset.
            assert_eq!(after[8..before.len()], before[8..]);
            assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
            assert!(exif.get_field(Tag::MakerNote, In::PRIMARY).is_some());
        }
    }

    #[test]
    fn replaces_an_old_gps_block_keeps_the_direction_and_wipes_the_rest() {
        let before = tiff(Order::Little, true);
        let edit = set_gps(&before[..], &pos(), false).unwrap();
        let after = apply_to(&before, &edit.ops).unwrap();
        let exif = read(&after);
        assert!((degrees(&exif, Tag::GPSLatitude) - 38.7139).abs() < 1e-9);
        assert!(exif.get_field(Tag::GPSTimeStamp, In::PRIMARY).is_none());
        assert_eq!(rational(&exif, Tag::GPSImgDirection), 123.4);
        assert_eq!(ascii(&exif, Tag::GPSImgDirectionRef), "T");
        // The old block and its values are zeros now; the maker note is untouched.
        assert!(after[400..536].iter().all(|b| *b == 0));
        assert_eq!(after[300..400], before[300..400]);
        assert_eq!(edit.wipes.len(), 2, "table and values: {:?}", edit.wipes);

        // A stand-in keeps nothing of the old block.
        let edit = set_gps(&before[..], &pos(), true).unwrap();
        let exif = read(&apply_to(&before, &edit.ops).unwrap());
        assert!(exif.get_field(Tag::GPSImgDirection, In::PRIMARY).is_none());
    }

    #[test]
    fn a_gps_block_that_cannot_be_wiped_is_left_to_exiftool() {
        // The latitude points into the maker note: wiping it would damage the maker note,
        // keeping it would leave the old position behind.
        let mut shared = tiff(Order::Little, true);
        let lat_entry = 400 + 2 + 12 + 8; // second GPS entry's value offset
        shared[lat_entry..lat_entry + 4].copy_from_slice(&350u32.to_le_bytes());
        assert!(matches!(
            set_gps(&shared[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
        let mut unknown = tiff(Order::Little, true);
        unknown[400 + 2 + 2] = 99; // first GPS entry of an unknown type
        assert!(matches!(
            set_gps(&unknown[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn refuses_unreadable_chained_duplicate_and_overhanging_gps_structures() {
        // Unreadable GPS IFD (points past end): must be refused instead of silently skipped.
        let mut bad_ptr = tiff(Order::Little, true);
        let gps_ptr = 8 + 2 + 24 + 8;
        bad_ptr[gps_ptr..gps_ptr + 4].copy_from_slice(&9999u32.to_le_bytes());
        assert!(matches!(
            set_gps(&bad_ptr[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));

        // Chained GPS IFD (gps.next != 0): refused.
        let mut chained = tiff(Order::Little, true);
        let gps_next = 400 + 2 + 5 * 12;
        chained[gps_next..gps_next + 4].copy_from_slice(&400u32.to_le_bytes());
        assert!(matches!(
            set_gps(&chained[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));

        // GPS outside value extending past EOF: refused.
        let mut overhang = tiff(Order::Little, true);
        let lat_entry = 400 + 2 + 12 + 8;
        let past = (overhang.len() as u32) - 4;
        overhang[lat_entry..lat_entry + 4].copy_from_slice(&past.to_le_bytes());
        assert!(matches!(
            set_gps(&overhang[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn refuses_embedded_xmp_with_gps_for_privacy_stand_in() {
        let mut b = b"II\x2a\0\x08\0\0\0".to_vec();
        let xmp = b"<x:xmpmeta><rdf:Description exif:GPSLatitude=\"48,1N\"/></x:xmpmeta>";
        b.extend(1u16.to_le_bytes());
        b.extend(XMP_TAG.to_le_bytes());
        b.extend(BYTE.to_le_bytes());
        b.extend((xmp.len() as u32).to_le_bytes());
        b.extend(30u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.resize(30, 0);
        b.extend(xmp);
        // Normal tagging succeeds; privacy-zone stand-in refuses so real XMP GPS cannot leak.
        assert!(set_gps(&b[..], &pos(), false).is_ok());
        assert!(matches!(
            set_gps(&b[..], &pos(), true),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn protects_strip_image_payload_from_gps_wipe() {
        let mut b = b"II\x2a\0\x08\0\0\0".to_vec();
        let entry = |b: &mut Vec<u8>, tag: u16, typ: u16, count: u32, value: [u8; 4]| {
            b.extend(tag.to_le_bytes());
            b.extend(typ.to_le_bytes());
            b.extend(count.to_le_bytes());
            b.extend(value);
        };
        // IFD0: StripOffsets (300), StripByteCounts (32), GPS_INFO (200).
        b.extend(3u16.to_le_bytes());
        entry(&mut b, STRIP_OFFSETS, LONG, 1, 300u32.to_le_bytes());
        entry(&mut b, STRIP_BYTE_COUNTS, LONG, 1, 32u32.to_le_bytes());
        entry(&mut b, GPS_INFO, LONG, 1, 200u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.resize(200, 0);
        // GPS IFD whose latitude value points into the image strip at 300.
        b.extend(1u16.to_le_bytes());
        entry(&mut b, 0x0002, RATIONAL, 3, 300u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.resize(332, 0xAA);
        assert!(matches!(
            set_gps(&b[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }

    #[test]
    fn appends_from_an_even_offset() {
        let mut before = tiff(Order::Big, false);
        before.push(0xEE);
        let edit = set_gps(&before[..], &pos(), false).unwrap();
        let after = apply_to(&before, &edit.ops).unwrap();
        assert_eq!(after[before.len()], 0);
        read(&after);
    }

    #[test]
    fn coordinates_round_to_a_millionth_of_a_second() {
        assert_eq!(dms(38.5), [(38, 1), (30, 1), (0, 1_000_000)]);
        assert_eq!(dms(-0.000_000_01), [(0, 1), (0, 1), (36, 1_000_000)]);
        // 59.9999999 s carries over instead of becoming 60 s.
        assert_eq!(dms(1.0 - 1e-11), [(1, 1), (0, 1), (0, 1_000_000)]);
        assert_eq!(dms(180.0), [(180, 1), (0, 1), (0, 1_000_000)]);
    }

    #[test]
    fn new_blocks_read_back() {
        let exif = read(&new_block(&pos(), Resolution::default()).unwrap());
        assert!((degrees(&exif, Tag::GPSLatitude) - 38.7139).abs() < 1e-9);
        let old = tiff(Order::Little, true);
        // CMT4 style: the GPS directory first.
        let mut cmt4 = b"II\x2a\0\x08\0\0\0".to_vec();
        cmt4.extend(&old[400..]);
        // Values at the offsets of the whole test file: move them to the CMT4 block.
        let block = gps_only_block(&cmt4, &pos(), false).unwrap();
        assert_eq!(&block[..4], b"II\x2a\0");
        let gps = read_ifd(&block[..], Order::Little, 8).unwrap();
        assert!(gps.find(0x0002).is_some());
    }

    #[test]
    fn odd_files_are_refused_not_written() {
        assert!(matches!(
            set_gps(&b"II\x2b\0"[..], &pos(), false),
            Err(Refusal::Format)
        ));
        let big = b"II\x2b\0\x08\0\0\0".to_vec();
        assert!(matches!(
            set_gps(&big[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
        let mut loose = tiff(Order::Little, false);
        loose[4] = 0xF0; // IFD0 past the end
        assert!(set_gps(&loose[..], &pos(), false).is_err());
        let mut odd = tiff(Order::Little, true);
        odd[8 + 2 + 24 + 4] = 3; // GPS pointer as SHORT
        assert!(matches!(
            set_gps(&odd[..], &pos(), false),
            Err(Refusal::Layout(_))
        ));
    }
}
