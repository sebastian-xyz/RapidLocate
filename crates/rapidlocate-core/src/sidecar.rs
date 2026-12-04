//! Which XMP file belongs to a photo, and writing GPS into it.
//!
//! The naming rules match RapidReady, so both apps edit the same sidecar:
//! an existing `<file>.xmp` or `<stem>.xmp` (either case) is used, the newest if several exist;
//! otherwise JPEG/HEIC get `<file>.xmp`, RAW files get the Lightroom-style `<stem>.xmp` unless a
//! JPEG/HEIC with the same stem would claim that name. The darktable mode always uses
//! `<file>.xmp`.
//!
//! Sidecars belong to the user and to other programs as much as to RapidLocate, so a write
//! never damages one: it is atomic, keeps everything but the properties written, refuses a
//! sidecar it cannot parse or may not change, keeps the file's real name (case) and follows a
//! symbolic link to its target, and does not overwrite what another program wrote meanwhile
//! (it reads and merges again instead).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::CoreError;
use crate::fsutil::{self, Access, Expect, MIB};
use crate::media::{self, MediaKind};
use crate::model::GeoPoint;
use crate::xmp;

const MAX_XMP_BYTES: u64 = 16 * MIB;
/// Reads and merges again this often when another program changes the sidecar meanwhile.
const ATTEMPTS: usize = 3;
const RASTER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "heic", "hif", "png"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SidecarNaming {
    /// `<stem>.xmp` for RAW files (Lightroom, RapidReady default), `<file>.xmp` otherwise.
    #[default]
    Standard,
    /// Always `<file>.xmp`.
    Darktable,
}

/// The sidecar that already exists for `photo`, if any, under its real name: on file systems
/// that ignore case (macOS, Windows, memory cards) `a.XMP` must not turn into `a.xmp`.
pub fn find_existing(photo: &Path) -> Option<PathBuf> {
    let mut candidates = vec![with_suffix(photo, ".xmp"), with_suffix(photo, ".XMP")];
    if photo.extension().is_some() {
        candidates.push(photo.with_extension("xmp"));
        candidates.push(photo.with_extension("XMP"));
    }
    candidates.dedup();
    // Cheap first: most photos have no sidecar, and then no directory is listed.
    if !candidates.iter().any(|p| p.is_file()) {
        return None;
    }
    let found = match wanted_names(photo) {
        Some(wanted) => entries_named(photo, &wanted),
        // A file name that is not UTF-8 cannot be compared ignoring case; take it as given.
        None => candidates,
    };
    found
        .into_iter()
        .filter_map(|p| {
            let meta = fs::metadata(&p).ok().filter(fs::Metadata::is_file)?;
            Some((meta.modified().ok(), p))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, p)| p)
}

/// The sidecar names of `photo` in lower case: `<file>.xmp` and `<stem>.xmp`.
fn wanted_names(photo: &Path) -> Option<Vec<String>> {
    let file = photo.file_name()?.to_str()?;
    let mut names = vec![format!("{file}.xmp").to_lowercase()];
    if let Some(stem) = photo.extension().and(photo.file_stem()) {
        names.push(format!("{}.xmp", stem.to_str()?).to_lowercase());
    }
    Some(names)
}

/// The entries next to `photo` whose names match `wanted` ignoring case, as the directory
/// spells them.
fn entries_named(photo: &Path, wanted: &[String]) -> Vec<PathBuf> {
    let dir = match photo.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|name| wanted.contains(&name.to_lowercase()))
        })
        .map(|e| dir.join(e.file_name()))
        .collect()
}

/// Where GPS for `photo` is written: the existing sidecar, else a new one by `naming`.
pub fn target_path(photo: &Path, naming: SidecarNaming) -> PathBuf {
    if let Some(existing) = find_existing(photo) {
        return existing;
    }
    let is_raw = media::media_kind(photo) == Some(MediaKind::Raw);
    if naming == SidecarNaming::Darktable || !is_raw || has_raster_companion(photo) {
        with_suffix(photo, ".xmp")
    } else {
        photo.with_extension("xmp")
    }
}

/// The position stored in the photo's sidecar, if there is one.
pub fn read_gps(photo: &Path) -> Result<Option<GeoPoint>, CoreError> {
    let Some(path) = find_existing(photo) else {
        return Ok(None);
    };
    let text = read_text(&path)?;
    xmp::read_gps(&text).map_err(|detail| CoreError::UnreadableSidecar { path, detail })
}

/// What [`write_gps`] did to a sidecar: enough to undo it later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarChange {
    pub path: PathBuf,
    /// The sidecar before, or `None` if it did not exist.
    pub before: Option<String>,
    /// The sidecar now, or `None` if nothing was written.
    pub after: Option<String>,
}

/// Writes `pos` and `extras` (place names, capture time) into the photo's sidecar, creating
/// it if needed. Everything else in an existing sidecar is kept. `before_replacing` gets the
/// change before the sidecar is replaced, for the journal's notes; if it fails, nothing is
/// written.
pub fn write_location(
    photo: &Path,
    pos: &GeoPoint,
    extras: &xmp::Extras,
    naming: SidecarNaming,
    before_replacing: &dyn Fn(&SidecarChange) -> Result<(), CoreError>,
) -> Result<SidecarChange, CoreError> {
    write(photo, Some(pos), extras, naming, before_replacing)
}

/// Writes `pos` into the photo's sidecar (or removes the position for `None`), creating the
/// sidecar if needed. Everything else in an existing sidecar is kept.
pub fn write_gps(
    photo: &Path,
    pos: Option<&GeoPoint>,
    naming: SidecarNaming,
) -> Result<SidecarChange, CoreError> {
    write(photo, pos, &xmp::Extras::default(), naming, &|_| Ok(()))
}

fn write(
    photo: &Path,
    pos: Option<&GeoPoint>,
    extras: &xmp::Extras,
    naming: SidecarNaming,
    before_replacing: &dyn Fn(&SidecarChange) -> Result<(), CoreError>,
) -> Result<SidecarChange, CoreError> {
    let path = through_link(target_path(photo, naming))?;
    for _ in 1..ATTEMPTS {
        match write_once(&path, pos, extras, before_replacing) {
            Err(CoreError::ChangedMeanwhile { .. }) => continue, // read and merge again
            done => return done,
        }
    }
    write_once(&path, pos, extras, before_replacing)
}

/// Reads the sidecar, merges `pos` and `extras` into it and replaces it – unless something
/// else changed it in between.
fn write_once(
    path: &Path,
    pos: Option<&GeoPoint>,
    extras: &xmp::Extras,
    before_replacing: &dyn Fn(&SidecarChange) -> Result<(), CoreError>,
) -> Result<SidecarChange, CoreError> {
    let before = read_text_if_exists(path)?;
    if before.is_some() {
        check_writable(path)?;
    }
    let updated = match (before.as_deref(), pos) {
        // An empty file holds nothing to keep (some programs leave one behind).
        (Some(text), _) if !text.trim().is_empty() => xmp::set_location(text, pos, extras)
            .map_err(|detail| CoreError::UnreadableSidecar {
                path: path.to_path_buf(),
                detail,
            })?,
        (_, Some(pos)) => xmp::new_packet_with(pos, extras),
        // Nothing to remove.
        (_, None) => {
            return Ok(SidecarChange {
                path: path.to_path_buf(),
                before,
                after: None,
            });
        }
    };
    let change = SidecarChange {
        path: path.to_path_buf(),
        before,
        after: Some(updated),
    };
    before_replacing(&change)?;
    let expect = match &change.before {
        Some(text) => Expect::Content(text.as_bytes()),
        None => Expect::Missing,
    };
    let bytes = change.after.as_deref().unwrap_or_default().as_bytes();
    fsutil::write_atomic_if(path, bytes, Access::Shared, expect)?;
    Ok(change)
}

/// A sidecar that is a symbolic link is written where it points: replacing the link with a
/// file would cut it off from what it links to.
fn through_link(path: PathBuf) -> Result<PathBuf, CoreError> {
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(&path).map_err(|e| CoreError::from_io(&path, e))
        }
        _ => Ok(path),
    }
}

/// A sidecar the user made read-only, or that belongs to someone this user may not write for,
/// is left alone, even where the folder would allow replacing it; so is one with several
/// names (hard links), which replacing would split.
fn check_writable(path: &Path) -> Result<(), CoreError> {
    fsutil::refuse_hard_links(path)?;
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map(drop)
        .map_err(|e| CoreError::from_io(path, e))
}

/// Reads a sidecar as text; `None` if there is none at `path`.
pub(crate) fn read_text_if_exists(path: &Path) -> Result<Option<String>, CoreError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(CoreError::FileNotFound { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts `text` into the sidecar at `path` (undo), if it still holds `current`.
pub(crate) fn replace_text(path: &Path, text: &str, current: &str) -> Result<(), CoreError> {
    check_writable(path)?;
    fsutil::write_atomic_if(
        path,
        text.as_bytes(),
        Access::Shared,
        Expect::Content(current.as_bytes()),
    )
}

fn read_text(path: &Path) -> Result<String, CoreError> {
    let bytes = fsutil::read_limited(path, MAX_XMP_BYTES)?;
    String::from_utf8(bytes).map_err(|e| CoreError::UnreadableSidecar {
        path: path.to_path_buf(),
        detail: e.to_string(),
    })
}

/// `photo` with `suffix` appended to the full file name (`a.ARW` → `a.ARW.xmp`).
fn with_suffix(photo: &Path, suffix: &str) -> PathBuf {
    let mut name = photo.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn has_raster_companion(photo: &Path) -> bool {
    RASTER_EXTENSIONS.iter().any(|ext| {
        photo.with_extension(ext).is_file()
            || photo.with_extension(ext.to_ascii_uppercase()).is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"").unwrap();
        path
    }

    #[test]
    fn naming_follows_rapidready() {
        let dir = tempfile::tempdir().unwrap();
        let raw = touch(dir.path(), "DSC0001.ARW");
        let jpg = touch(dir.path(), "IMG_0002.JPG");
        let pair_raw = touch(dir.path(), "DSC0003.NEF");
        touch(dir.path(), "DSC0003.JPG");

        assert_eq!(
            target_path(&raw, SidecarNaming::Standard),
            dir.path().join("DSC0001.xmp")
        );
        assert_eq!(
            target_path(&raw, SidecarNaming::Darktable),
            dir.path().join("DSC0001.ARW.xmp")
        );
        assert_eq!(
            target_path(&jpg, SidecarNaming::Standard),
            dir.path().join("IMG_0002.JPG.xmp")
        );
        // RAW+JPEG pairs: the stem name would be shared, so each gets its own.
        assert_eq!(
            target_path(&pair_raw, SidecarNaming::Standard),
            dir.path().join("DSC0003.NEF.xmp")
        );
    }

    #[test]
    fn existing_sidecar_wins() {
        let dir = tempfile::tempdir().unwrap();
        let raw = touch(dir.path(), "DSC0001.ARW");
        let existing = touch(dir.path(), "DSC0001.ARW.xmp");
        assert_eq!(find_existing(&raw), Some(existing.clone()));
        assert_eq!(target_path(&raw, SidecarNaming::Standard), existing);
    }

    #[test]
    fn writes_creates_updates_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let raw = touch(dir.path(), "DSC0001.ARW");
        let pos = GeoPoint::new(38.714, -9.14, Some(12.5)).unwrap();
        let path = write_gps(&raw, Some(&pos), SidecarNaming::Standard)
            .unwrap()
            .path;
        assert_eq!(path, dir.path().join("DSC0001.xmp"));
        assert_eq!(read_gps(&raw).unwrap(), Some(pos));

        let elsewhere = GeoPoint::new(41.15, -8.63, None).unwrap();
        write_gps(&raw, Some(&elsewhere), SidecarNaming::Standard).unwrap();
        assert_eq!(read_gps(&raw).unwrap().map(|p| p.lat), Some(41.15));

        write_gps(&raw, None, SidecarNaming::Standard).unwrap();
        assert_eq!(read_gps(&raw).unwrap(), None);
        assert!(path.exists(), "the sidecar stays, only the position goes");

        let other = touch(dir.path(), "DSC0002.ARW");
        write_gps(&other, None, SidecarNaming::Standard).unwrap();
        assert!(find_existing(&other).is_none(), "clearing creates nothing");
    }

    #[test]
    fn finds_sidecars_by_their_real_name_ignoring_case() {
        let dir = tempfile::tempdir().unwrap();
        let raw = touch(dir.path(), "DSC0001.ARW");
        touch(dir.path(), "DSC0001.ARW.Xmp");
        touch(dir.path(), "other.xmp");
        let wanted = wanted_names(&raw).unwrap();
        assert_eq!(wanted, ["dsc0001.arw.xmp", "dsc0001.xmp"]);
        assert_eq!(
            entries_named(&raw, &wanted),
            [dir.path().join("DSC0001.ARW.Xmp")]
        );
    }

    /// On case-insensitive file systems (macOS and Windows by default) a sidecar keeps the
    /// case of its name when it is written.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn keeps_the_case_of_the_sidecar_name() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = touch(dir.path(), "IMG_0001.JPG");
        touch(dir.path(), "IMG_0001.JPG.XMP");
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        let written = write_gps(&jpg, Some(&pos), SidecarNaming::Standard)
            .unwrap()
            .path;
        assert_eq!(written, dir.path().join("IMG_0001.JPG.XMP"));
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.contains(&"IMG_0001.JPG.XMP".to_string()), "{names:?}");
    }

    #[test]
    fn an_empty_sidecar_is_filled_and_undoable() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = touch(dir.path(), "IMG_0001.jpg");
        let xmp = touch(dir.path(), "IMG_0001.jpg.xmp");
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        let change = write_gps(&jpg, Some(&pos), SidecarNaming::Standard).unwrap();
        assert_eq!(change.before.as_deref(), Some(""));
        assert_eq!(read_gps(&jpg).unwrap(), Some(pos));
        assert_eq!(change.path, xmp);
    }

    #[cfg(unix)]
    #[test]
    fn leaves_read_only_sidecars_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let jpg = touch(dir.path(), "IMG_0001.jpg");
        let xmp = dir.path().join("IMG_0001.jpg.xmp");
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        write_gps(&jpg, Some(&pos), SidecarNaming::Standard).unwrap();
        let before = fs::read(&xmp).unwrap();
        fs::set_permissions(&xmp, fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new().write(true).open(&xmp).is_ok() {
            return; // running as root: permissions do not apply
        }
        let other = GeoPoint::new(3.0, 4.0, None).unwrap();
        let err = write_gps(&jpg, Some(&other), SidecarNaming::Standard).unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::PermissionDenied);
        assert_eq!(fs::read(&xmp).unwrap(), before);
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn leaves_sidecars_with_several_names_alone() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = touch(dir.path(), "IMG_0001.jpg");
        let xmp = dir.path().join("IMG_0001.jpg.xmp");
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        write_gps(&jpg, Some(&pos), SidecarNaming::Standard).unwrap();
        let before = fs::read(&xmp).unwrap();
        let other_name = dir.path().join("library").join("IMG_0001.jpg.xmp");
        fs::create_dir(other_name.parent().unwrap()).unwrap();
        fs::hard_link(&xmp, &other_name).unwrap();

        let other = GeoPoint::new(3.0, 4.0, None).unwrap();
        let err = write_gps(&jpg, Some(&other), SidecarNaming::Standard).unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::HardLinked);
        assert_eq!(fs::read(&xmp).unwrap(), before);
        assert_eq!(fs::read(&other_name).unwrap(), before);
    }

    #[test]
    fn writes_through_a_symbolic_link() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("sidecars");
        fs::create_dir(&elsewhere).unwrap();
        let target = elsewhere.join("IMG_0001.jpg.xmp");
        let jpg = touch(dir.path(), "IMG_0001.jpg");
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        fs::write(&target, xmp::new_packet(&pos)).unwrap();
        let link = dir.path().join("IMG_0001.jpg.xmp");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let other = GeoPoint::new(3.0, 4.0, None).unwrap();
        write_gps(&jpg, Some(&other), SidecarNaming::Standard).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(read_gps(&jpg).unwrap(), Some(other));
        assert_eq!(
            xmp::read_gps(&fs::read_to_string(&target).unwrap()).unwrap(),
            Some(other)
        );
    }

    #[test]
    fn never_overwrites_an_unreadable_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let raw = touch(dir.path(), "DSC0001.ARW");
        let xmp = dir.path().join("DSC0001.xmp");
        fs::write(&xmp, "<x:xmpmeta><rdf:RDF>").unwrap();
        let pos = GeoPoint::new(1.0, 2.0, None).unwrap();
        let err = write_gps(&raw, Some(&pos), SidecarNaming::Standard).unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::UnreadableSidecar);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), "<x:xmpmeta><rdf:RDF>");
    }
}
