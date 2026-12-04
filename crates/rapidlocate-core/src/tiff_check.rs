//! A look at the TIFF structure of a RAW file before rawler reads it.
//!
//! rawler 0.8 allocates the memory a TIFF entry claims to hold before reading it. A damaged or
//! crafted entry can claim gigabytes; the allocation then fails and the process aborts, which
//! no `catch_unwind` can stop (found by tests/robustness.rs, see SECURITY.md).
//! Most RAW formats are TIFF inside, so the entries rawler reads first – the IFD chain with its
//! sub-, EXIF and GPS IFDs – are checked here: none may claim more bytes than the file has.
//! Containers that are not TIFF (CR3, RAF, CRW, MRW) are not checked.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// IFDs that hold further IFDs: SubIFDs, EXIF, GPS, interoperability.
const NESTED: [u16; 4] = [0x014A, 0x8769, 0x8825, 0xA005];
/// Limits against loops and absurd files; real RAWs stay far below.
const MAX_IFDS: usize = 64;
const MAX_ENTRIES: u16 = 4096;
const MAX_DEPTH: u8 = 4;
/// Maximum bytes any single entry (or the whole TIFF metadata tree) may claim.
const MAX_CLAIMED_BYTES: u64 = 512 * 1024 * 1024;

/// `Err` with a reason when an entry claims more bytes than the file has. Files that are not
/// TIFF pass (rawler checks their magic itself), and so do directories that cannot be read:
/// rawler skips or refuses those without allocating.
pub(crate) fn check(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    let len = meta.len();
    let mut reader = Reader {
        inner: BufReader::with_capacity(16 * 1024, file),
        big_endian: false,
        len,
        claimed: 0,
    };
    let mut header = [0u8; 8];
    if reader.inner.read_exact(&mut header).is_err() {
        return Ok(());
    }
    reader.big_endian = match &header[..2] {
        b"II" => false,
        b"MM" => true,
        _ => return Ok(()),
    };
    // 42: TIFF and DNG, NEF, CR2, ARW, PEF …; ORF and RW2 use their own numbers.
    if !matches!(reader.u16_from(&header[2..4]), 42 | 0x4F52 | 0x5352 | 0x55) {
        return Ok(());
    }
    let first = reader.u32_from(&header[4..8]);
    let mut seen = HashSet::new();
    reader.chain(first, 0, &mut seen)
}

/// Why checking stopped.
enum Stop {
    /// The structure points past the end of the file: nothing to fear there.
    Unreadable,
    /// An entry claims more than the file has.
    TooLarge(String),
}

struct Reader<R> {
    inner: R,
    big_endian: bool,
    len: u64,
    claimed: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn u16_from(&self, b: &[u8]) -> u16 {
        let b = [b[0], b[1]];
        if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    }

    fn u32_from(&self, b: &[u8]) -> u32 {
        let b = [b[0], b[1], b[2], b[3]];
        if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), Stop> {
        self.inner
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.inner.read_exact(buf))
            .map_err(|_| Stop::Unreadable)
    }

    /// An IFD and the ones chained after it.
    fn chain(&mut self, mut offset: u32, depth: u8, seen: &mut HashSet<u32>) -> Result<(), String> {
        while offset != 0 {
            if !seen.insert(offset) {
                return Ok(()); // a loop; rawler stops there too
            }
            if seen.len() > MAX_IFDS {
                return Err(format!("TIFF has more than {MAX_IFDS} directories"));
            }
            offset = match self.ifd(offset, depth, seen) {
                Ok(next) => next,
                Err(Stop::Unreadable) => return Ok(()),
                Err(Stop::TooLarge(reason)) => return Err(reason),
            };
        }
        Ok(())
    }

    /// Checks one IFD and what it nests; returns the offset of the next one.
    fn ifd(&mut self, offset: u32, depth: u8, seen: &mut HashSet<u32>) -> Result<u32, Stop> {
        let mut count = [0u8; 2];
        self.read_at(u64::from(offset), &mut count)?;
        let entries = self.u16_from(&count);
        if entries > MAX_ENTRIES {
            return Err(Stop::TooLarge(format!(
                "TIFF directory with {entries} entries"
            )));
        }
        // A directory cut off by the end of the file is checked as far as it goes: rawler
        // reads (and allocates) entry by entry until it hits the end.
        let start = u64::from(offset) + 2;
        let wanted = usize::from(entries) * 12 + 4;
        let available = usize::try_from(self.len.saturating_sub(start)).unwrap_or(usize::MAX);
        let mut raw = vec![0u8; wanted.min(available)];
        self.read_at(start, &mut raw)?;
        let complete = raw.len() == wanted;
        let mut nested = Vec::new();
        let entry_cap = self.len.min(MAX_CLAIMED_BYTES);
        for entry in raw[..raw.len().min(usize::from(entries) * 12)]
            .as_chunks::<12>()
            .0
        {
            let tag = self.u16_from(&entry[0..2]);
            let kind = self.u16_from(&entry[2..4]);
            let count = u64::from(self.u32_from(&entry[4..8]));
            let size = count.saturating_mul(type_size(kind));
            if size > entry_cap {
                return Err(Stop::TooLarge(format!(
                    "TIFF entry {tag:#06x} claims {size} bytes in a file of {}",
                    self.len
                )));
            }
            self.claimed = self.claimed.saturating_add(size);
            if self.claimed > MAX_CLAIMED_BYTES {
                return Err(Stop::TooLarge(format!(
                    "TIFF directories claim more than {MAX_CLAIMED_BYTES} bytes in total"
                )));
            }
            if NESTED.contains(&tag) {
                if depth >= MAX_DEPTH {
                    return Err(Stop::TooLarge(format!(
                        "TIFF directories nested deeper than {MAX_DEPTH}"
                    )));
                }
                if count > MAX_IFDS as u64 {
                    return Err(Stop::TooLarge(format!(
                        "TIFF nested directory entry {tag:#06x} has {count} offsets"
                    )));
                }
                // Unreadable offsets are skipped, as rawler skips such sub-IFDs.
                nested.extend(self.offsets(entry, count, size).unwrap_or_default());
            }
        }
        for sub in nested {
            self.chain(sub, depth + 1, seen).map_err(Stop::TooLarge)?;
        }
        Ok(if complete {
            self.u32_from(&raw[raw.len() - 4..])
        } else {
            0
        })
    }

    /// The IFD offsets an entry holds: inline when they fit into four bytes.
    fn offsets(&mut self, entry: &[u8], count: u64, size: u64) -> Result<Vec<u32>, Stop> {
        let count = count.min(MAX_IFDS as u64) as usize;
        if size <= 4 {
            return Ok(if count == 0 {
                Vec::new()
            } else {
                vec![self.u32_from(&entry[8..12])]
            });
        }
        let mut data = vec![0u8; count * 4];
        let at = u64::from(self.u32_from(&entry[8..12]));
        self.read_at(at, &mut data)?;
        Ok(data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| self.u32_from(b))
            .collect())
    }
}

/// Bytes per value of a TIFF type; unknown types count as bytes, as in rawler.
fn type_size(kind: u16) -> u64 {
    match kind {
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiff(entries: &[(u16, u16, u32, u32)]) -> Vec<u8> {
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, kind, count, value) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    fn checked(bytes: &[u8]) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.dng");
        std::fs::write(&path, bytes).unwrap();
        check(&path)
    }

    #[test]
    fn accepts_sane_files_and_what_is_not_tiff() {
        assert_eq!(
            checked(&tiff(&[(0x0100, 4, 1, 64), (0x010F, 2, 4, 0)])),
            Ok(())
        );
        assert_eq!(checked(b"FUJIFILMCCD-RAW 0201"), Ok(()));
        assert_eq!(checked(b""), Ok(()));
        let dng = rapidlocate_testkit::dng(&rapidlocate_testkit::SAMPLE, true);
        assert_eq!(checked(&dng), Ok(()));
    }

    #[test]
    fn refuses_entries_larger_than_the_file() {
        // 0x40000000 LONGs = 4 GiB, the kind of claim that made rawler abort.
        let err = checked(&tiff(&[(0x0111, 4, 0x4000_0000, 8)])).unwrap_err();
        assert!(err.contains("claims"), "{err}");
    }

    #[test]
    fn checks_directories_cut_off_by_the_end_of_the_file() {
        // Says 271 entries, holds two; the second claims 11 GB (found by fuzzing).
        let mut cut = tiff(&[(0x0100, 4, 1, 64), (0x0002, 12, 0x57D8_0000, 0)]);
        cut[8..10].copy_from_slice(&271u16.to_le_bytes());
        cut.truncate(cut.len() - 4);
        assert!(checked(&cut).is_err());
    }

    #[test]
    fn follows_nested_directories_and_survives_loops() {
        // EXIF IFD pointing back to IFD0: no endless loop.
        assert_eq!(checked(&tiff(&[(0x8769, 4, 1, 8)])), Ok(()));
        // EXIF IFD pointing past the end: rawler skips it, so do we.
        assert_eq!(checked(&tiff(&[(0x8769, 4, 1, 4096)])), Ok(()));
        // A huge claim inside a nested IFD is found.
        let mut nested = tiff(&[(0x8769, 4, 1, 26)]);
        nested.extend_from_slice(&1u16.to_le_bytes());
        nested.extend_from_slice(&0x0111u16.to_le_bytes());
        nested.extend_from_slice(&4u16.to_le_bytes());
        nested.extend_from_slice(&0x4000_0000u32.to_le_bytes());
        nested.extend_from_slice(&8u32.to_le_bytes());
        nested.extend_from_slice(&0u32.to_le_bytes());
        assert!(checked(&nested).is_err());
    }
}
