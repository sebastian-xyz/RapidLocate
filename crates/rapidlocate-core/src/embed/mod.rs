//! Writing positions into the image files themselves.
//!
//! The built-in writer ([`native`]) takes JPEG, HEIF, TIFF and DNG and – where the user allows
//! raw files – Sony ARW, Nikon NEF/NRW and Canon CR2/CR3. Everything else, and files laid out
//! in a way it does not write, goes to ExifTool when one is found ([`exiftool`]). The sidecar
//! is written in every case.

mod bmff;
pub mod exiftool;
mod jpeg;
mod native;
mod patch;
mod source;
mod tiff;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, ErrorCode};
use crate::media::{self, MediaKind};
use crate::model::{GeoPoint, PhotoId};

pub use exiftool::Exiftool;
pub use patch::Op;

/// Two positions this close (degrees) are the same; ExifTool keeps more digits.
const SAME_POSITION_DEG: f64 = 1e-6;
/// Two altitudes this close (metres) are the same; TIFF/ExifTool store centimetres.
const SAME_ALTITUDE_M: f64 = 0.05;

/// GPS tags as ExifTool reads and writes them in JSON: `GPS:GPSTimeStamp` → value.
pub type GpsTags = BTreeMap<String, serde_json::Value>;

/// How positions go into image files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Embedder {
    /// Proprietary raw files too, not only the formats every photo app reads positions from.
    pub raw: bool,
    /// For the files the built-in writer does not take; without it they get the sidecar only.
    pub exiftool: Option<Exiftool>,
}

impl Embedder {
    /// Whether a position goes into `file` itself (by extension).
    pub fn can_embed(&self, file: &Path) -> bool {
        native::takes(file, self.raw)
            || self
                .exiftool
                .as_ref()
                .is_some_and(|_| exiftool::takes(file, self.raw))
    }

    /// Writes `pos` into `file`: with the built-in writer where it takes the file, else with
    /// ExifTool. `stand_in`: a privacy zone's position, which keeps nothing of the old GPS
    /// data, the camera direction included. `before_writing` gets the entry for undo before
    /// anything changes; if it fails, nothing is written.
    pub fn embed(
        &self,
        photo: &PhotoId,
        file: &Path,
        pos: &GeoPoint,
        stand_in: bool,
        before_writing: &dyn Fn(&EmbedEntry) -> Result<(), CoreError>,
    ) -> Result<EmbedEntry, EmbedFailure> {
        // Verify the target is a writable, non-hard-linked regular file (following symlinks)
        // up front, while keeping the original path for extension-based format dispatch so
        // symlinks pointing to extensionless targets (e.g. git-annex) still work.
        let _ = crate::fsutil::writable_photo(file)?;
        let is_raw = matches!(media::media_kind(file), Some(MediaKind::Raw));
        let mut refused = None;
        if native::takes(file, self.raw) {
            match native::embed(photo, file, pos, stand_in, before_writing) {
                Err(failure) if failure.leaves_it_to_exiftool(is_raw) => refused = Some(failure),
                done => return done,
            }
        }
        match &self.exiftool {
            Some(tool) if exiftool::takes(file, self.raw) => {
                if let Some(failure) = &refused {
                    log::info!(
                        "built-in writer refused a file ({}), ExifTool writes it",
                        failure.error.code().as_str()
                    );
                }
                exiftool::embed(tool, photo, file, pos, stand_in, before_writing)
            }
            _ => Err(refused.unwrap_or_else(|| {
                CoreError::UnsupportedFormat {
                    path: file.to_path_buf(),
                }
                .into()
            })),
        }
    }
}

/// A position written into an image file, for undo: what was there before and a hash of the
/// file as written, so a file changed since by another program is left alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedEntry {
    pub photo: PhotoId,
    pub file: PathBuf,
    pub before: Option<GeoPoint>,
    /// All GPS tags before writing (empty if there were none), which undo with ExifTool puts
    /// back. Empty for the built-in writer, which keeps [`EmbedEntry::patch`] instead.
    pub gps_before: GpsTags,
    /// The position written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<GeoPoint>,
    /// SHA-256 of the file as written; `None` in the note made before writing, so undo after a
    /// run cut short goes by the position (ExifTool) or by [`FilePatch`] instead.
    #[serde(default)]
    pub after_sha256: Option<String>,
    /// What the built-in writer changed, to take back byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<FilePatch>,
}

/// The changes the built-in writer made, the other way round, with the hashes of the file
/// before and after. Undo applies them only to a file that is still as written, and keeps the
/// result only if it is the file as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePatch {
    pub before_sha256: String,
    pub after_sha256: String,
    pub undo: Vec<Op>,
}

/// Why writing failed. `entry` is set if the file was changed and could not be put back, so
/// the journal still knows it (ExifTool only: the built-in writer changes nothing on failure).
#[derive(Debug)]
pub struct EmbedFailure {
    pub error: CoreError,
    pub entry: Option<Box<EmbedEntry>>,
}

impl EmbedFailure {
    /// The built-in writer did not take the file and left it as it was. On raw files,
    /// `UnreadableMetadata` before writing also falls back to ExifTool.
    fn leaves_it_to_exiftool(&self, is_raw: bool) -> bool {
        self.entry.is_none()
            && match self.error.code() {
                ErrorCode::UnsupportedFormat | ErrorCode::UnsupportedLayout => true,
                ErrorCode::UnreadableMetadata => is_raw,
                _ => false,
            }
    }
}

impl From<CoreError> for EmbedFailure {
    fn from(error: CoreError) -> Self {
        Self { error, entry: None }
    }
}

/// What undoing an [`EmbedEntry`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// The earlier GPS tags are back, or the written ones removed.
    Done,
    /// Noted by a run cut short, but never written: nothing to do.
    NeverWritten,
    /// The file changed since; left alone.
    ChangedSince,
}

/// Puts back what `entry` replaced, if the file is still as written. Files written by the
/// built-in writer need nothing else; those written by ExifTool need `exiftool`.
pub fn restore(exiftool: Option<&Exiftool>, entry: &EmbedEntry) -> Result<Restored, CoreError> {
    match (&entry.patch, exiftool) {
        (Some(patch), _) => native::restore(entry, patch),
        (None, Some(tool)) => exiftool::restore(tool, entry),
        (None, None) => Err(CoreError::ToolFailed {
            tool: "ExifTool",
            detail: "needed to take the position out of the file again".into(),
        }),
    }
}

fn same_place(a: &GeoPoint, b: &GeoPoint) -> bool {
    let ele_ok = match (a.ele, b.ele) {
        (Some(ae), Some(be)) => (ae - be).abs() < SAME_ALTITUDE_M,
        (None, None) => true,
        _ => false,
    };
    (a.lat - b.lat).abs() < SAME_POSITION_DEG && (a.lon - b.lon).abs() < SAME_POSITION_DEG && ele_ok
}

/// SHA-256 of a file's content, hex.
pub fn file_sha256(path: &Path) -> Result<String, CoreError> {
    let mut file = std::fs::File::open(path).map_err(|e| CoreError::from_io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| CoreError::from_io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(crate::digest::hex(&hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_into_the_file_itself() {
        let plain = Embedder::default();
        let raw = Embedder {
            raw: true,
            exiftool: None,
        };
        for name in [
            "a.JPG", "b.jpeg", "c.heic", "c.HIF", "d.DNG", "e.tif", "f.tiff",
        ] {
            assert!(plain.can_embed(Path::new(name)), "{name}");
        }
        for name in ["a.ARW", "b.nef", "c.NRW", "d.cr2", "e.CR3"] {
            assert!(!plain.can_embed(Path::new(name)), "{name}");
            assert!(raw.can_embed(Path::new(name)), "{name}");
        }
        // Other raw formats need ExifTool.
        for name in ["a.ORF", "b.rw2", "c.pef", "d.RAF", "e.xmp", "noext"] {
            assert!(!raw.can_embed(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn same_place_checks_altitude_as_well() {
        let a = GeoPoint::new(48.1, 11.5, Some(520.0)).unwrap();
        let b = GeoPoint::new(48.1, 11.5, Some(520.01)).unwrap();
        let c = GeoPoint::new(48.1, 11.5, Some(-520.0)).unwrap();
        let d = GeoPoint::new(48.1, 11.5, None).unwrap();
        assert!(same_place(&a, &b));
        assert!(!same_place(&a, &c));
        assert!(!same_place(&a, &d));
        assert!(same_place(&d, &d));
    }

    #[test]
    fn files_written_by_exiftool_need_it_for_undo() {
        let entry = EmbedEntry {
            photo: PhotoId("a.jpg".into()),
            file: PathBuf::from("a.jpg"),
            before: None,
            gps_before: GpsTags::new(),
            written: None,
            after_sha256: Some("0".repeat(64)),
            patch: None,
        };
        let err = restore(None, &entry).unwrap_err();
        assert_eq!(err.code(), ErrorCode::ToolFailed);
    }

    #[test]
    fn journal_entries_of_older_versions_still_read() {
        let old = r#"{"photo":"a.jpg","file":"/p/a.jpg","before":null,"gpsBefore":{},"afterSha256":null}"#;
        let entry: EmbedEntry = serde_json::from_str(old).unwrap();
        assert_eq!(entry.patch, None);
        let json = serde_json::to_string(&entry).unwrap();
        assert!(!json.contains("patch"), "{json}");
    }
}
