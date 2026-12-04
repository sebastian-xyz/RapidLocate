//! Bounded reads for the built-in writer: from a file or from bytes already in memory. Every
//! read is checked against the length before memory is reserved – inputs are untrusted.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::CoreError;

/// No single structure the writer reads (an IFD, a box, an EXIF block) is larger.
pub(super) const MAX_READ: usize = 4 * 1024 * 1024;

/// Why the built-in writer does not write a file.
#[derive(Debug)]
pub(super) enum Refusal {
    /// Not the kind of file its name says.
    Format,
    /// A kind of file the writer knows, laid out in a way it does not write.
    Layout(&'static str),
    /// Offsets or lengths that do not fit the file.
    Damaged(&'static str),
    Io(std::io::Error),
}

impl Refusal {
    pub(super) fn into_error(self, path: &Path) -> CoreError {
        let path = path.to_path_buf();
        match self {
            Refusal::Format => CoreError::UnsupportedFormat { path },
            Refusal::Layout(detail) => CoreError::UnsupportedLayout {
                path,
                detail: detail.into(),
            },
            Refusal::Damaged(detail) => CoreError::UnreadableMetadata {
                path,
                detail: detail.into(),
            },
            Refusal::Io(source) => CoreError::from_io(path, source),
        }
    }
}

/// Bytes that can be read at any offset.
pub(super) trait Source {
    fn size(&self) -> u64;

    /// Exactly `len` bytes at `at`; an error if they are not all there.
    fn read_at(&self, at: u64, len: usize) -> Result<Vec<u8>, Refusal>;
}

impl Source for [u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, at: u64, len: usize) -> Result<Vec<u8>, Refusal> {
        let start = usize::try_from(at).map_err(|_| Refusal::Damaged("offset out of range"))?;
        let end = start
            .checked_add(len)
            .ok_or(Refusal::Damaged("offset out of range"))?;
        self.get(start..end)
            .map(<[u8]>::to_vec)
            .ok_or(Refusal::Damaged("points past the end"))
    }
}

/// A file read in pieces; one reader at a time.
pub(super) struct FileSource {
    file: RefCell<File>,
    size: u64,
}

impl std::fmt::Debug for FileSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSource")
            .field("size", &self.size)
            .finish()
    }
}

impl FileSource {
    pub(super) fn open(path: &Path) -> Result<Self, CoreError> {
        let file = File::open(path).map_err(|e| CoreError::from_io(path, e))?;
        let meta = file.metadata().map_err(|e| CoreError::from_io(path, e))?;
        if !meta.is_file() {
            return Err(CoreError::InvalidInput {
                field: "file",
                reason: "not a regular file".into(),
            });
        }
        Ok(Self {
            file: RefCell::new(file),
            size: meta.len(),
        })
    }

    /// Returns the underlying open file handle (rewound to offset 0) so the caller can stream
    /// it without reopening the path.
    pub(super) fn into_file(self) -> std::io::Result<File> {
        let mut file = self.file.into_inner();
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    }
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, at: u64, len: usize) -> Result<Vec<u8>, Refusal> {
        if len > MAX_READ {
            return Err(Refusal::Damaged("structure too large"));
        }
        let end = at
            .checked_add(len as u64)
            .ok_or(Refusal::Damaged("offset out of range"))?;
        if end > self.size {
            return Err(Refusal::Damaged("points past the end"));
        }
        let mut file = self.file.borrow_mut();
        file.seek(SeekFrom::Start(at)).map_err(Refusal::Io)?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf).map_err(Refusal::Io)?;
        Ok(buf)
    }
}

/// Byte order of a TIFF block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    Little,
    Big,
}

impl Order {
    pub(super) fn u16(self, b: &[u8], at: usize) -> Result<u16, Refusal> {
        let bytes: [u8; 2] = take(b, at)?;
        Ok(match self {
            Order::Little => u16::from_le_bytes(bytes),
            Order::Big => u16::from_be_bytes(bytes),
        })
    }

    pub(super) fn u32(self, b: &[u8], at: usize) -> Result<u32, Refusal> {
        let bytes: [u8; 4] = take(b, at)?;
        Ok(match self {
            Order::Little => u32::from_le_bytes(bytes),
            Order::Big => u32::from_be_bytes(bytes),
        })
    }

    pub(super) fn put_u16(self, v: u16) -> [u8; 2] {
        match self {
            Order::Little => v.to_le_bytes(),
            Order::Big => v.to_be_bytes(),
        }
    }

    pub(super) fn put_u32(self, v: u32) -> [u8; 4] {
        match self {
            Order::Little => v.to_le_bytes(),
            Order::Big => v.to_be_bytes(),
        }
    }
}

/// `N` bytes of `b` at `at`.
pub(super) fn take<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], Refusal> {
    at.checked_add(N)
        .and_then(|end| b.get(at..end))
        .and_then(|s| s.try_into().ok())
        .ok_or(Refusal::Damaged("structure cut short"))
}

/// A big-endian unsigned number of `n` bytes (0, 2, 4 or 8; ISO-BMFF field sizes).
pub(super) fn be_uint(b: &[u8], at: usize, n: usize) -> Result<u64, Refusal> {
    match n {
        0 => Ok(0),
        2 => Ok(u64::from(u16::from_be_bytes(take(b, at)?))),
        4 => Ok(u64::from(u32::from_be_bytes(take(b, at)?))),
        8 => Ok(u64::from_be_bytes(take(b, at)?)),
        _ => Err(Refusal::Layout("unusual field size")),
    }
}

/// `v` as a big-endian number of `n` bytes, if it fits.
pub(super) fn put_be_uint(v: u64, n: usize) -> Option<Vec<u8>> {
    match n {
        4 => u32::try_from(v).ok().map(|v| v.to_be_bytes().to_vec()),
        8 => Some(v.to_be_bytes().to_vec()),
        _ => None,
    }
}

/// Whether raw embedded XMP bytes appear to carry GPS metadata. Used when writing a
/// privacy-zone stand-in so the built-in writer refuses instead of leaving real coordinates
/// behind in embedded XMP.
pub(super) fn xmp_has_gps(bytes: &[u8]) -> bool {
    const NEEDLES: [&[u8]; 9] = [
        b":gps",
        b"gpslatitude",
        b"gpslongitude",
        b"gpsaltitude",
        b"gpsposition",
        b"gpscoordinates",
        b"gpsimgdirection",
        b"gpsdestlatitude",
        b"gpsdestlongitude",
    ];
    NEEDLES.iter().any(|needle| {
        bytes
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_bounded() {
        let bytes: &[u8] = &[1, 2, 3, 4];
        assert_eq!(bytes.read_at(1, 2).unwrap(), vec![2, 3]);
        assert!(bytes.read_at(3, 2).is_err());
        assert!(bytes.read_at(u64::MAX, 1).is_err());
        assert!(take::<4>(bytes, 1).is_err());
        assert_eq!(Order::Big.u16(bytes, 0).unwrap(), 0x0102);
        assert_eq!(Order::Little.u32(bytes, 0).unwrap(), 0x0403_0201);
    }

    #[test]
    fn file_reads_are_bounded_and_refuse_directories() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            FileSource::open(dir.path()).unwrap_err().code(),
            crate::ErrorCode::InvalidInput
        );
        let path = dir.path().join("f");
        std::fs::write(&path, [0u8; 16]).unwrap();
        let src = FileSource::open(&path).unwrap();
        assert_eq!(src.read_at(8, 8).unwrap().len(), 8);
        assert!(src.read_at(9, 8).is_err());
        assert!(src.read_at(0, MAX_READ + 1).is_err());
    }

    #[test]
    fn field_sizes() {
        let b = [0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 9];
        assert_eq!(be_uint(&b, 0, 4).unwrap(), 7);
        assert_eq!(be_uint(&b, 4, 8).unwrap(), 9);
        assert_eq!(be_uint(&b, 0, 0).unwrap(), 0);
        assert!(be_uint(&b, 0, 3).is_err());
        assert_eq!(put_be_uint(7, 4).unwrap(), vec![0, 0, 0, 7]);
        assert!(put_be_uint(u64::MAX, 4).is_none());
    }

    #[test]
    fn xmp_gps_detection() {
        assert!(xmp_has_gps(
            b"<rdf:Description exif:GPSLatitude=\"48,1N\"/>"
        ));
        assert!(xmp_has_gps(b"GPSLongitude>11.5</"));
        assert!(!xmp_has_gps(b"<rdf:Description xmp:CreatorTool=\"Test\"/>"));
    }
}
