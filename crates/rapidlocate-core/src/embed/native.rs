//! The built-in writer: JPEG, HEIF, TIFF and DNG, and the raw files of Sony (ARW), Nikon
//! (NEF, NRW) and Canon (CR2, CR3).
//!
//! The changes go into a copy next to the photo ([`Replacement`]). The copy is read back with
//! the readers RapidLocate uses everywhere else; only if it holds the new position, the same
//! camera and the same capture time does it replace the photo. What undo needs – the changes
//! the other way round and the hashes before and after – is known before that, so the journal
//! has it before anything changes. On any failure the photo stays as it was.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

use super::patch::{self, Op, PatchError};
use super::source::{FileSource, Source};
use super::{EmbedEntry, EmbedFailure, FilePatch, GpsTags, Restored, bmff, jpeg, same_place, tiff};
use crate::error::CoreError;
use crate::fsutil::Replacement;
use crate::media;
use crate::model::{GeoPoint, PhotoId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tiff,
    Jpeg,
    Heif,
    Cr3,
}

/// The files the built-in writer takes, by extension (lower case), and whether they are
/// proprietary raw files.
const KINDS: [(&str, Kind, bool); 13] = [
    ("jpg", Kind::Jpeg, false),
    ("jpeg", Kind::Jpeg, false),
    ("heic", Kind::Heif, false),
    ("heif", Kind::Heif, false),
    ("hif", Kind::Heif, false),
    ("tif", Kind::Tiff, false),
    ("tiff", Kind::Tiff, false),
    ("dng", Kind::Tiff, false),
    ("arw", Kind::Tiff, true),
    ("nef", Kind::Tiff, true),
    ("nrw", Kind::Tiff, true),
    ("cr2", Kind::Tiff, true),
    ("cr3", Kind::Cr3, true),
];

fn kind(file: &Path) -> Option<(Kind, bool)> {
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    KINDS
        .iter()
        .find(|(e, ..)| *e == ext)
        .map(|&(_, kind, raw)| (kind, raw))
}

/// Whether the built-in writer takes `file`; raw files only with `raw`.
pub(super) fn takes(file: &Path, raw: bool) -> bool {
    kind(file).is_some_and(|(_, is_raw)| raw || !is_raw)
}

/// The changes that write `pos` into `file`, returning the open file handle (rewound) and
/// measured length so the caller can stream it without reopening the path.
fn changes(
    file: &Path,
    kind: Kind,
    pos: &GeoPoint,
    stand_in: bool,
) -> Result<(Vec<Op>, File, u64), CoreError> {
    let file_src = FileSource::open(file)?;
    let size = file_src.size();
    let ops = match kind {
        Kind::Tiff => tiff::set_gps(&file_src, pos, stand_in).map(|edit| edit.ops),
        Kind::Jpeg => jpeg::set_gps(&file_src, pos, stand_in),
        Kind::Heif => bmff::heif_set_gps(&file_src, pos, stand_in),
        Kind::Cr3 => bmff::cr3_set_gps(&file_src, pos, stand_in),
    }
    .map_err(|refusal| refusal.into_error(file))?;
    let handle = file_src
        .into_file()
        .map_err(|e| CoreError::from_io(file, e))?;
    Ok((ops, handle, size))
}

/// Writes `pos` into `file` (see the module documentation).
pub(super) fn embed(
    photo: &PhotoId,
    file: &Path,
    pos: &GeoPoint,
    stand_in: bool,
    before_writing: &dyn Fn(&EmbedEntry) -> Result<(), CoreError>,
) -> Result<EmbedEntry, EmbedFailure> {
    // Determine format from `file` before symlink resolution so links pointing to extensionless
    // targets (such as git-annex objects) still match their format.
    let Some((kind, _)) = kind(file) else {
        return Err(CoreError::UnsupportedFormat {
            path: file.to_path_buf(),
        }
        .into());
    };
    // Taken first: the photo must still be as it is now when its new version replaces it.
    let mut new = Replacement::new(file)?;
    let target = new.target().to_path_buf();
    let before = media::read_metadata(file)?;
    let (ops, handle, size) = changes(&target, kind, pos, stand_in)?;
    let applied = rewrite_handle(&target, handle, size, &ops, &mut new, true)?;

    // Read back like any other photo: the new position, nothing else changed.
    let after = media::read_metadata(new.temp_path()).map_err(|_| does_not_read_back(file))?;
    let holds = after.gps.is_some_and(|g| same_place(&g, pos));
    let unchanged = after.camera == before.camera
        && after.captured_local == before.captured_local
        && after.utc_offset_minutes == before.utc_offset_minutes;
    if !holds || !unchanged {
        return Err(does_not_read_back(file).into());
    }

    let mut entry = EmbedEntry {
        photo: photo.clone(),
        file: file.to_path_buf(),
        before: before.gps,
        gps_before: GpsTags::new(),
        written: Some(*pos),
        after_sha256: None,
        patch: Some(FilePatch {
            before_sha256: applied.before_sha256,
            after_sha256: applied.after_sha256.clone(),
            undo: applied.undo,
        }),
    };
    before_writing(&entry)?;
    new.commit()?;
    entry.after_sha256 = Some(applied.after_sha256);
    Ok(entry)
}

/// Puts `file` back as it was before `patch`, if it is still as written.
pub(super) fn restore(entry: &EmbedEntry, patch: &FilePatch) -> Result<Restored, CoreError> {
    // Check the hash before creating any temporary replacement file so `NeverWritten` and
    // `ChangedSince` neither touch the directory nor fail on read-only files.
    let now = super::file_sha256(&entry.file)?;
    if now == patch.before_sha256 {
        return Ok(Restored::NeverWritten);
    }
    if now != patch.after_sha256 {
        return Ok(Restored::ChangedSince);
    }
    let mut new = Replacement::new(&entry.file)?;
    let target = new.target().to_path_buf();
    let io = |e| CoreError::from_io(&target, e);
    let input = File::open(&target).map_err(io)?;
    let len = input.metadata().map_err(io)?.len();
    let applied = rewrite_handle(&target, input, len, &patch.undo, &mut new, false)?;
    if applied.before_sha256 != patch.after_sha256 {
        return Ok(Restored::ChangedSince);
    }
    if applied.after_sha256 != patch.before_sha256 {
        return Err(CoreError::Internal {
            detail: "undo did not give the original file back".into(),
        });
    }
    new.commit()?;
    Ok(Restored::Done)
}

/// Copies `input` (of `len` bytes, from `file`) into `new`, applying `ops`.
fn rewrite_handle(
    file: &Path,
    input: File,
    len: u64,
    ops: &[Op],
    new: &mut Replacement,
    record_undo: bool,
) -> Result<patch::Applied, CoreError> {
    let io = |e| CoreError::from_io(file, e);
    let reader = BufReader::new(input);
    let writer = BufWriter::new(new.file());
    let res = if record_undo {
        patch::apply(reader, len, ops, writer)
    } else {
        patch::apply_without_undo(reader, len, ops, writer)
    };
    res.map_err(|e| match e {
        PatchError::Changed => CoreError::ChangedMeanwhile {
            path: file.to_path_buf(),
        },
        PatchError::Invalid => CoreError::Internal {
            detail: "overlapping changes".into(),
        },
        PatchError::Io(e) => io(e),
    })
}

fn does_not_read_back(file: &Path) -> CoreError {
    CoreError::UnsupportedLayout {
        path: file.to_path_buf(),
        detail: "the written position does not read back".into(),
    }
}
