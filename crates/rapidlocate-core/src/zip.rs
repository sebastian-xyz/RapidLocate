//! A deliberately small ZIP reader instead of a general ZIP library: it finds one entry and
//! inflates it in memory – nothing is ever written to disk, so entry names like `../x` cannot
//! do harm. Everything is bounds-checked; ZIP64, encryption and methods other than stored and
//! deflate are refused; the inflated size is capped and must match the archive's own record,
//! and so must the CRC-32. Used for KMZ tracks and GeoNames downloads.

use std::io::Read;

use flate2::Crc;
use flate2::read::DeflateDecoder;

const MAX_ENTRIES: usize = 10_000;
const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
pub(crate) const CENTRAL_FILE_HEADER: u32 = 0x0201_4b50;
const LOCAL_FILE_HEADER: u32 = 0x0403_4b50;

struct Entry<'a> {
    name: &'a [u8],
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u32,
    size: u32,
    local_header: u32,
}

/// The error when no entry fits.
pub(crate) const NO_ENTRY: &str = "the archive holds no such entry";

/// The entry with the lowest `rank` (entries ranked `None` are not wanted), inflated; at most
/// `max_bytes`.
pub(crate) fn entry_ranked(
    zip: &[u8],
    rank: impl Fn(&str) -> Option<u32>,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let entries = central_directory(zip)?;
    let entry = entries
        .iter()
        .filter_map(|e| Some((rank(std::str::from_utf8(e.name).ok()?)?, e)))
        .min_by_key(|(r, _)| *r)
        .map(|(_, e)| e)
        .ok_or(NO_ENTRY)?;
    extract(zip, entry, max_bytes)
}

/// The first entry whose name `wanted` accepts, inflated; at most `max_bytes`.
pub(crate) fn entry(
    zip: &[u8],
    wanted: impl Fn(&str) -> bool,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    entry_ranked(zip, |name| wanted(name).then_some(0), max_bytes)
}

fn central_directory(zip: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    // The end record is 22 bytes plus a comment of up to 65,535 bytes, at the very end.
    let search_from = zip.len().saturating_sub(22 + 65_535);
    let end = (search_from..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(zip, i) == Some(END_OF_CENTRAL_DIRECTORY))
        .ok_or("not a ZIP archive")?;
    let count = usize::from(u16_at(zip, end + 10).ok_or("truncated")?);
    let mut offset = u32_at(zip, end + 16).ok_or("truncated")? as usize;
    if count == 0xffff || offset == 0xffff_ffff {
        return Err("ZIP64 archives are not supported".into());
    }
    if count > MAX_ENTRIES {
        return Err("too many entries".into());
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(zip, offset) != Some(CENTRAL_FILE_HEADER) {
            return Err("damaged central directory".into());
        }
        let field = |at: usize| {
            offset
                .checked_add(at)
                .and_then(|pos| u16_at(zip, pos))
                .ok_or("truncated")
        };
        let long = |at: usize| {
            offset
                .checked_add(at)
                .and_then(|pos| u32_at(zip, pos))
                .ok_or("truncated")
        };
        let name_len = usize::from(field(28)?);
        let skip = usize::from(field(30)?) + usize::from(field(32)?);
        let name_start = offset.checked_add(46).ok_or("truncated")?;
        let name_end = name_start.checked_add(name_len).ok_or("truncated")?;
        let name = zip.get(name_start..name_end).ok_or("truncated")?;
        entries.push(Entry {
            name,
            flags: field(8)?,
            method: field(10)?,
            crc: long(16)?,
            compressed: long(20)?,
            size: long(24)?,
            local_header: long(42)?,
        });
        offset = name_end.checked_add(skip).ok_or("truncated")?;
    }
    Ok(entries)
}

fn extract(zip: &[u8], entry: &Entry, max_bytes: u64) -> Result<Vec<u8>, String> {
    if entry.flags & 1 != 0 {
        return Err("encrypted archive".into());
    }
    if entry.size == u32::MAX || entry.compressed == u32::MAX || entry.local_header == u32::MAX {
        return Err("ZIP64 archives are not supported".into());
    }
    if u64::from(entry.size) > max_bytes {
        return Err("entry too large".into());
    }
    if entry.method == 0 && entry.compressed != entry.size {
        return Err("entry size does not match the archive".into());
    }
    let local = usize::try_from(entry.local_header).map_err(|_| "truncated entry")?;
    if u32_at(zip, local) != Some(LOCAL_FILE_HEADER) {
        return Err("damaged local header".into());
    }
    let name_len = usize::from(
        local
            .checked_add(26)
            .and_then(|pos| u16_at(zip, pos))
            .ok_or("truncated")?,
    );
    let extra_len = usize::from(
        local
            .checked_add(28)
            .and_then(|pos| u16_at(zip, pos))
            .ok_or("truncated")?,
    );
    let start = local
        .checked_add(30)
        .and_then(|n| n.checked_add(name_len))
        .and_then(|n| n.checked_add(extra_len))
        .ok_or("truncated entry")?;
    let comp_len = usize::try_from(entry.compressed).map_err(|_| "truncated entry")?;
    let end = start.checked_add(comp_len).ok_or("truncated entry")?;
    let data = zip.get(start..end).ok_or("truncated entry")?;
    let mut out = Vec::new();
    match entry.method {
        0 => out.extend_from_slice(data),
        8 => {
            // Read up to the declared size, then probe for one extra byte so a lying size
            // record is caught without doubling a large buffer's capacity.
            let mut decoder = DeflateDecoder::new(data);
            decoder
                .by_ref()
                .take(u64::from(entry.size))
                .read_to_end(&mut out)
                .map_err(|e| format!("damaged entry: {e}"))?;
            let mut extra = [0u8; 1];
            if decoder
                .read(&mut extra)
                .map_err(|e| format!("damaged entry: {e}"))?
                > 0
            {
                return Err("entry size does not match the archive".into());
            }
        }
        other => return Err(format!("compression method {other} not supported")),
    }
    if out.len() != entry.size as usize {
        return Err("entry size does not match the archive".into());
    }
    let mut crc = Crc::new();
    crc.update(&out);
    if crc.sum() != entry.crc {
        return Err("checksum mismatch".into());
    }
    Ok(out)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(2)?;
    Some(u16::from_le_bytes(bytes.get(at..end)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    Some(u32::from_le_bytes(bytes.get(at..end)?.try_into().ok()?))
}
