//! Finding photos in a folder and reading their metadata in parallel.

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Serialize;
use ts_rs::TS;
use walkdir::{DirEntry, WalkDir};

use crate::error::{CoreError, ErrorPayload};
use crate::media::{self, PhotoMetadata};
use crate::model::{Photo, PhotoId, PhotoRef};
use crate::sidecar;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanOptions {
    /// Include subfolders. Hidden folders (`.name`) are always skipped.
    pub recursive: bool,
}

/// A file or folder that could not be read; the scan goes on without it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct ScanFailure {
    pub path: PathBuf,
    pub error: ErrorPayload,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct ScanResult {
    /// Sorted by id, i.e. by path.
    pub photos: Vec<Photo>,
    pub failures: Vec<ScanFailure>,
}

/// All supported photos in `root`. Symbolic links are not followed, so a scan never leaves
/// the folder the user chose.
pub fn scan_folder(root: &Path, options: ScanOptions) -> Result<ScanResult, CoreError> {
    let meta = std::fs::metadata(root).map_err(|e| CoreError::from_io(root, e))?;
    if !meta.is_dir() {
        return Err(CoreError::InvalidInput {
            field: "folder",
            reason: format!("{} is not a folder", root.display()),
        });
    }
    let mut failures = Vec::new();
    let mut files = Vec::new();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .max_depth(if options.recursive { usize::MAX } else { 1 })
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e));
    for entry in walker {
        match entry {
            Ok(e) if e.file_type().is_file() && media::media_kind(e.path()).is_some() => {
                files.push(e.into_path())
            }
            Ok(_) => {}
            Err(err) => {
                let path = err.path().unwrap_or(root).to_path_buf();
                let error = match err.into_io_error() {
                    Some(io) => CoreError::from_io(&path, io),
                    None => CoreError::InvalidInput {
                        field: "folder",
                        reason: "symbolic link loop".into(),
                    },
                };
                failures.push(ScanFailure {
                    path,
                    error: error.into(),
                });
            }
        }
    }
    let mut result = read_photos(root, files);
    result.failures.splice(0..0, failures);
    Ok(result)
}

/// Photos from a mix of files and folders, as given on a command line. Ids are relative to
/// the folder given (or the file's own folder); a path that cannot be used becomes a failure.
pub fn scan_paths(paths: &[PathBuf], options: ScanOptions) -> ScanResult {
    let mut result = ScanResult::default();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        let found = match std::fs::metadata(path) {
            Err(e) => Err(CoreError::from_io(path, e)),
            Ok(meta) if meta.is_dir() => scan_folder(path, options),
            Ok(_) if media::media_kind(path).is_none() => {
                Err(CoreError::UnsupportedFormat { path: path.clone() })
            }
            Ok(_) => Ok(read_photos(
                path.parent().unwrap_or(Path::new("")),
                vec![path.clone()],
            )),
        };
        match found {
            Ok(found) => {
                let new = found.photos.into_iter().filter(|p| {
                    p.source
                        .path()
                        .is_some_and(|path| seen.insert(path.to_path_buf()))
                });
                result.photos.extend(new);
                result.failures.extend(found.failures);
            }
            Err(err) => result.failures.push(ScanFailure {
                path: path.clone(),
                error: err.into(),
            }),
        }
    }
    result
}

/// Reads the given photo files in parallel. Ids are paths relative to `root`; files outside
/// `root` keep their full path as id.
pub fn read_photos(root: &Path, files: Vec<PathBuf>) -> ScanResult {
    let read: Vec<Result<Photo, ScanFailure>> = files
        .into_par_iter()
        .map(|path| match media::read_metadata(&path) {
            Ok(metadata) => Ok(photo(root, path, metadata)),
            Err(err) => Err(ScanFailure {
                path,
                error: err.into(),
            }),
        })
        .collect();
    let mut result = ScanResult::default();
    for item in read {
        match item {
            Ok(photo) => result.photos.push(photo),
            Err(failure) => result.failures.push(failure),
        }
    }
    result.photos.sort_by(|a, b| a.id.cmp(&b.id));
    result.failures.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

fn photo(root: &Path, path: PathBuf, metadata: PhotoMetadata) -> Photo {
    let id = match path.strip_prefix(root) {
        Ok(relative) if relative.is_relative() => relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        _ => path.to_string_lossy().into_owned(),
    };
    // An unreadable sidecar counts as none here; writing reports it (and never overwrites it).
    let sidecar_gps = sidecar::read_gps(&path).ok().flatten();
    Photo {
        id: PhotoId(id),
        source: PhotoRef::File { path },
        metadata,
        sidecar_gps,
    }
}

fn is_hidden(entry: &DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .is_some_and(|name| name.starts_with('.'))
}
