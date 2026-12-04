//! File helpers shared by every reader and writer: size-limited reads and atomic writes.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::CoreError;

pub(crate) const MIB: u64 = 1024 * 1024;

/// Reads a whole file, refusing anything larger than `limit` bytes – inputs are untrusted.
pub(crate) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, CoreError> {
    let too_large = || CoreError::FileTooLarge {
        path: path.to_path_buf(),
        limit_mib: limit / MIB,
    };
    let file = File::open(path).map_err(|e| CoreError::from_io(path, e))?;
    let meta = file.metadata().map_err(|e| CoreError::from_io(path, e))?;
    if !meta.is_file() {
        return Err(CoreError::InvalidInput {
            field: "file",
            reason: "not a regular file".into(),
        });
    }
    let len = meta.len();
    if len > limit {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    // `take` also guards against a file that grows after the size check.
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| CoreError::from_io(path, e))?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Opens a file for reading in a stream, refusing it if larger than `limit` bytes.
pub(crate) fn open_limited(
    path: &Path,
    limit: u64,
) -> Result<std::io::BufReader<std::io::Take<File>>, CoreError> {
    let file = File::open(path).map_err(|e| CoreError::from_io(path, e))?;
    let meta = file.metadata().map_err(|e| CoreError::from_io(path, e))?;
    if !meta.is_file() {
        return Err(CoreError::InvalidInput {
            field: "file",
            reason: "not a regular file".into(),
        });
    }
    let len = meta.len();
    if len > limit {
        return Err(CoreError::FileTooLarge {
            path: path.to_path_buf(),
            limit_mib: limit / MIB,
        });
    }
    // `take` also guards against a file that grows after the size check: it ends early and
    // fails to parse.
    Ok(std::io::BufReader::with_capacity(
        MIB as usize,
        file.take(limit),
    ))
}

/// Who may read a file written by [`write_atomic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Only the current user (sessions: they hold coordinates).
    Private,
    /// Keep the permissions of the file being replaced; new files get the usual 0644
    /// (sidecars are read by other apps, sometimes under another account on a NAS).
    Shared,
}

/// What the file at the target must be for [`write_atomic_if`] to replace it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expect<'a> {
    /// Whatever is there.
    Anything,
    /// No file yet: a file created meanwhile by someone else is not replaced.
    Missing,
    /// Exactly these bytes, as read before: changes made meanwhile are not overwritten.
    Content(&'a [u8]),
}

/// Writes `bytes` to a temporary file next to `path`, flushes it to disk and renames it over
/// `path`. Readers see the old or the new content, never half a file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], access: Access) -> Result<(), CoreError> {
    write_replacing(path, bytes, access, true, Expect::Anything)
}

/// [`write_atomic`], but only if the file is still as `expect` says when it is replaced;
/// otherwise [`CoreError::ChangedMeanwhile`] and nothing changes. Shared files such as
/// sidecars are edited by other programs too (raw converters, a NAS job): this keeps their
/// edit instead of overwriting it with one based on an older read. The check and the rename
/// are not one step, but the gap is microseconds instead of the time a whole edit takes.
pub(crate) fn write_atomic_if(
    path: &Path,
    bytes: &[u8],
    access: Access,
    expect: Expect,
) -> Result<(), CoreError> {
    write_replacing(path, bytes, access, true, expect)
}

/// Writes a file only the current user may read (0600 on Unix), atomically: the app's own
/// data, such as its settings with saved places and privacy zones.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    write_atomic(path, bytes, Access::Private)
}

/// [`write_atomic`] for caches that can be made again: private, and without waiting for the
/// disk, which costs about a millisecond per file. After a power cut the file may be empty;
/// readers treat that as missing.
pub(crate) fn write_cache_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    write_replacing(path, bytes, Access::Private, false, Expect::Anything)
}

fn write_replacing(
    path: &Path,
    bytes: &[u8],
    access: Access,
    flush: bool,
    expect: Expect,
) -> Result<(), CoreError> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let io = |e| CoreError::from_io(path, e);
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rapidlocate-").suffix(".tmp");
    // The replaced file's permissions, applied exactly (not reduced by the umask).
    #[cfg(unix)]
    let keep = {
        use std::os::unix::fs::PermissionsExt;
        // Strip special mode bits (setuid/setgid/sticky) so replacing a shared file can never
        // preserve or propagate them.
        let existing = match access {
            Access::Private => None,
            Access::Shared => fs::metadata(path)
                .ok()
                .map(|m| fs::Permissions::from_mode(m.permissions().mode() & 0o777)),
        };
        let mode = match (access, &existing) {
            (Access::Private, _) => 0o600,
            (Access::Shared, Some(p)) => p.mode() & 0o777,
            (Access::Shared, None) => 0o644,
        };
        builder.permissions(fs::Permissions::from_mode(mode));
        existing
    };
    #[cfg(not(unix))]
    let keep: Option<fs::Permissions> = {
        let _ = access;
        None
    };

    let mut tmp = builder.tempfile_in(dir).map_err(io)?;
    if let Some(permissions) = keep {
        tmp.as_file().set_permissions(permissions).map_err(io)?;
    }
    if access == Access::Shared {
        Kept::of(path).apply(tmp.as_file());
    }
    tmp.write_all(bytes).map_err(io)?;
    if flush {
        tmp.as_file().sync_all().map_err(io)?;
    }
    let changed = || CoreError::ChangedMeanwhile {
        path: path.to_path_buf(),
    };
    match expect {
        Expect::Anything => {
            tmp.persist(path).map_err(|e| io(e.error))?;
        }
        // Atomic: the rename itself fails if a file appeared meanwhile.
        Expect::Missing => {
            tmp.persist_noclobber(path)
                .map_err(|e| match e.error.kind() {
                    std::io::ErrorKind::AlreadyExists => changed(),
                    _ => io(e.error),
                })?;
        }
        Expect::Content(before) => {
            let limit = before.len() as u64;
            let now = match read_limited(path, limit) {
                Ok(now) => Some(now),
                Err(CoreError::FileTooLarge { .. } | CoreError::FileNotFound { .. }) => None,
                Err(err) => return Err(err),
            };
            if now.as_deref() != Some(before) {
                return Err(changed());
            }
            tmp.persist(path).map_err(|e| io(e.error))?;
        }
    }
    if flush {
        sync_dir(dir);
    }
    Ok(())
}

/// The file a photo's position is written into, as for sidecars: through a symbolic link to
/// where it points (replacing the link would cut it off), and only if it is a regular file
/// this user may write – a photo made read-only, a FIFO/device, or one with several names
/// (hard links) is left alone.
pub(crate) fn writable_photo(path: &Path) -> Result<PathBuf, CoreError> {
    let io = |e| CoreError::from_io(path, e);
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path).map_err(io)?,
        _ => path.to_path_buf(),
    };
    let meta = fs::metadata(&target).map_err(|e| CoreError::from_io(&target, e))?;
    if !meta.is_file() {
        return Err(CoreError::InvalidInput {
            field: "file",
            reason: "not a regular file".into(),
        });
    }
    if meta.permissions().readonly() {
        return Err(CoreError::PermissionDenied { path: target });
    }
    refuse_hard_links(&target)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .map(drop)
        .map_err(|e| CoreError::from_io(&target, e))?;
    Ok(target)
}

/// A new version of a photo, written next to it under a hidden name with the same extension
/// (so it can be read back like the original before it replaces it), with the original's
/// permissions (minus special mode bits), owner and extended attributes. Nothing changes until
/// [`Replacement::commit`]; dropped before, the new version is deleted.
#[derive(Debug)]
pub(crate) struct Replacement {
    tmp: tempfile::NamedTempFile,
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: UnixIdentity,
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnixIdentity {
    dev: u64,
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
    mtime: i64,
    mtime_nsec: i64,
}

#[cfg(unix)]
impl UnixIdentity {
    fn of(meta: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }
}

impl Replacement {
    /// Begins a new version of the photo at `path` ([`writable_photo`]). Its size, timestamps
    /// and (on Unix) inode identity are taken now: [`Replacement::commit`] refuses if they
    /// changed since.
    pub(crate) fn new(path: &Path) -> Result<Self, CoreError> {
        let target = writable_photo(path)?;
        let target_path = target.as_path();
        let io = |e| CoreError::from_io(target_path, e);
        let meta = fs::symlink_metadata(target_path).map_err(io)?;
        if !meta.is_file() {
            return Err(CoreError::InvalidInput {
                field: "file",
                reason: "not a regular file".into(),
            });
        }
        let dir = match target_path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        // Keep the original symlink's extension when its target has none (e.g. git-annex).
        let suffix = target_path
            .extension()
            .or_else(|| path.extension())
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let tmp = tempfile::Builder::new()
            .prefix(".rapidlocate-")
            .suffix(&suffix)
            .tempfile_in(dir)
            .map_err(io)?;
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            fs::Permissions::from_mode(meta.permissions().mode() & 0o777)
        };
        #[cfg(not(unix))]
        let permissions = meta.permissions();
        tmp.as_file().set_permissions(permissions).map_err(io)?;
        Kept::of(target_path).apply(tmp.as_file());
        Ok(Self {
            tmp,
            path: target_path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity: UnixIdentity::of(&meta),
        })
    }

    pub(crate) fn file(&mut self) -> &mut File {
        self.tmp.as_file_mut()
    }

    /// The photo this replaces: the target of a symbolic link.
    pub(crate) fn target(&self) -> &Path {
        &self.path
    }

    /// Where the new version is until it replaces the original.
    pub(crate) fn temp_path(&self) -> &Path {
        self.tmp.path()
    }

    /// Replaces the original with the new version, flushed to disk, if the original is still
    /// the same unmodified regular file with a single link as when this began; otherwise
    /// [`CoreError::ChangedMeanwhile`] (or [`CoreError::HardLinked`]) and nothing changes.
    pub(crate) fn commit(self) -> Result<(), CoreError> {
        let path = self.path;
        let io = |e| CoreError::from_io(&path, e);
        self.tmp.as_file().sync_all().map_err(io)?;
        let now = fs::symlink_metadata(&path).map_err(io)?;
        if !now.is_file() || now.len() != self.len || now.modified().ok() != self.modified {
            return Err(CoreError::ChangedMeanwhile { path });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if now.nlink() > 1 {
                return Err(CoreError::HardLinked { path });
            }
            if UnixIdentity::of(&now) != self.identity {
                return Err(CoreError::ChangedMeanwhile { path });
            }
        }
        self.tmp.persist(&path).map_err(|e| io(e.error))?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            sync_dir(dir);
        }
        Ok(())
    }
}

/// Makes a rename in `dir` durable: without it a power cut soon after can bring the old file
/// back (never a broken one). Unix only – Windows has no handle on folders for this – and
/// skipped where the file system refuses (some network shares): the write has happened.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Refuses a file with more than one name (hard links): replacing it – atomically, by
/// renaming a new file over it – would give only this name the new content. Unix only; hard
/// links on Windows are rare and the count needs unstable APIs there.
pub(crate) fn refuse_hard_links(path: &Path) -> Result<(), CoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(path).is_ok_and(|m| m.is_file() && m.nlink() > 1) {
            return Err(CoreError::HardLinked {
                path: path.to_path_buf(),
            });
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// What a file shared with other programs keeps when it is replaced, besides its permissions:
/// extended attributes (Finder tags and labels on macOS; ACLs and security labels on Linux)
/// and owner and group. Copied as far as the system lets the current user – only root may
/// give a file to another user – and never a reason to fail the write.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    #[cfg(unix)]
    owner: Option<(u32, u32)>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    attributes: Vec<(CString, Vec<u8>)>,
}

impl Kept {
    /// What the file at `path` has; nothing if there is none.
    pub(crate) fn of(path: &Path) -> Self {
        let Ok(file) = File::open(path) else {
            return Self::default();
        };
        Self {
            #[cfg(unix)]
            owner: file.metadata().ok().map(|m| {
                use std::os::unix::fs::MetadataExt;
                (m.uid(), m.gid())
            }),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            attributes: attributes_of(&file),
        }
    }

    /// Gives `file` what was kept.
    pub(crate) fn apply(&self, file: &File) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        for (name, value) in &self.attributes {
            let flags = rustix::fs::XattrFlags::empty();
            let _ = rustix::fs::fsetxattr(file, name.as_c_str(), value, flags);
        }
        #[cfg(unix)]
        if let Some((uid, gid)) = self.owner {
            // Root keeps the owner; others at least a group they belong to.
            if std::os::unix::fs::fchown(file, Some(uid), Some(gid)).is_err() {
                let _ = std::os::unix::fs::fchown(file, None, Some(gid));
            }
        }
        #[cfg(not(unix))]
        let _ = file;
    }
}

/// The extended attributes of `file`. Values over 1 MiB (a macOS resource fork, say) are not
/// copied; sidecars and photos do not carry them.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn attributes_of(file: &File) -> Vec<(CString, Vec<u8>)> {
    const MAX_VALUE: usize = MIB as usize;
    let mut names = vec![0u8; 64 * 1024];
    let Ok(len) = rustix::fs::flistxattr(file, &mut names[..]) else {
        return Vec::new();
    };
    names[..len]
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .filter_map(|name| {
            let name = CString::new(name).ok()?;
            let size = rustix::fs::fgetxattr_query(file, name.as_c_str()).ok()?;
            if size > MAX_VALUE {
                log::warn!("extended attribute {name:?} of {size} bytes not kept");
                return None;
            }
            let mut value = vec![0u8; size];
            if size > 0 {
                let read = rustix::fs::fgetxattr(file, name.as_c_str(), &mut value[..]).ok()?;
                value.truncate(read);
            }
            Some((name, value))
        })
        .collect()
}

/// Creates `dir` (and parents) readable only by the current user.
pub(crate) fn create_private_dir(dir: &Path) -> Result<(), CoreError> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|e| CoreError::from_io(dir, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Tighten an already-existing directory too.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| CoreError::from_io(dir, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    #[test]
    fn a_replacement_takes_the_place_of_the_original_only_when_committed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_1.JPG");
        fs::write(&path, b"old").unwrap();
        let mut new = Replacement::new(&path).unwrap();
        assert!(new.temp_path().to_string_lossy().ends_with(".JPG"));
        new.file().write_all(b"new").unwrap();
        drop(new);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no leftovers");

        let mut new = Replacement::new(&path).unwrap();
        new.file().write_all(b"new").unwrap();
        new.commit().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_writes_through_a_link_and_leaves_read_only_photos_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("library");
        fs::create_dir(&elsewhere).unwrap();
        let target = elsewhere.join("IMG_1.jpg");
        fs::write(&target, b"old").unwrap();
        let link = dir.path().join("IMG_1.jpg");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut new = Replacement::new(&link).unwrap();
        assert_eq!(new.target(), fs::canonicalize(&target).unwrap());
        new.file().write_all(b"new").unwrap();
        new.commit().unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&target).unwrap(), b"new");

        // Symlink pointing to an extensionless target keeps the link's extension for read-back.
        let annex = elsewhere.join("SHA256E-s12345");
        fs::write(&annex, b"old").unwrap();
        let annex_link = dir.path().join("IMG_2.JPG");
        std::os::unix::fs::symlink(&annex, &annex_link).unwrap();
        let annex_new = Replacement::new(&annex_link).unwrap();
        assert!(annex_new.temp_path().to_string_lossy().ends_with(".JPG"));
        drop(annex_new);

        // Read-only files are refused even before opening for write.
        fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();
        let err = Replacement::new(&link).unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::PermissionDenied);
    }

    #[test]
    fn a_replacement_leaves_a_file_changed_meanwhile_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tif");
        fs::write(&path, b"old").unwrap();
        let mut new = Replacement::new(&path).unwrap();
        new.file().write_all(b"new").unwrap();
        fs::write(&path, b"other program").unwrap();
        let err = new.commit().unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::ChangedMeanwhile);
        assert_eq!(fs::read(&path).unwrap(), b"other program");
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_refuses_swapped_symlink_or_non_regular_target() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("not-a-file");
        fs::create_dir(&subdir).unwrap();
        assert_eq!(
            writable_photo(&subdir).unwrap_err().code(),
            ErrorCode::InvalidInput
        );

        let path = dir.path().join("a.jpg");
        let other = dir.path().join("other.jpg");
        fs::write(&path, b"old").unwrap();
        fs::write(&other, b"old").unwrap();
        let mut new = Replacement::new(&path).unwrap();
        new.file().write_all(b"new").unwrap();
        // Swap the original for a symlink to another file of the same length.
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        let err = new.commit().unwrap_err();
        assert_eq!(err.code(), ErrorCode::ChangedMeanwhile);
        assert_eq!(fs::read(&other).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_keeps_permissions_and_strips_special_bits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.nef");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o2640)).unwrap();
        let mut new = Replacement::new(&path).unwrap();
        new.file().write_all(b"new").unwrap();
        new.commit().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn read_limited_refuses_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.gpx");
        fs::write(&path, vec![b'x'; 2048]).unwrap();
        assert_eq!(read_limited(&path, 4096).unwrap().len(), 2048);
        assert_eq!(
            read_limited(&path, 1024).unwrap_err().code(),
            ErrorCode::FileTooLarge
        );
    }

    #[test]
    fn write_atomic_replaces_content_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xmp");
        write_atomic(&path, b"one", Access::Shared).unwrap();
        write_atomic(&path, b"two", Access::Shared).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn replacing_keeps_extended_attributes_owner_and_group() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xmp");
        fs::write(&path, b"one").unwrap();
        // A Finder tag on macOS, a user attribute on Linux.
        let name = if cfg!(target_os = "macos") {
            "com.apple.metadata:_kMDItemUserTags"
        } else {
            "user.rapidlocate.test"
        };
        let tagged = rustix::fs::fsetxattr(
            File::open(&path).unwrap(),
            name,
            b"Lisbon",
            rustix::fs::XattrFlags::empty(),
        );
        // Root can give the file to someone else, as on a NAS share written by a service.
        let as_root = std::os::unix::fs::chown(&path, Some(65534), Some(65534)).is_ok();

        write_atomic(&path, b"two", Access::Shared).unwrap();
        let file = File::open(&path).unwrap();
        if tagged.is_ok() {
            let mut value = [0u8; 16];
            let len = rustix::fs::fgetxattr(&file, name, &mut value[..]).unwrap();
            assert_eq!(&value[..len], b"Lisbon");
        }
        if as_root {
            let meta = file.metadata().unwrap();
            assert_eq!((meta.uid(), meta.gid()), (65534, 65534));
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_with_several_names_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xmp");
        fs::write(&path, b"one").unwrap();
        assert!(refuse_hard_links(&path).is_ok());
        fs::hard_link(&path, dir.path().join("b.xmp")).unwrap();
        assert_eq!(
            refuse_hard_links(&path).unwrap_err().code(),
            ErrorCode::HardLinked
        );
    }

    #[test]
    fn conditional_writes_keep_what_others_wrote_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xmp");
        let count = || fs::read_dir(dir.path()).unwrap().count();

        // A file that should not exist yet, but appeared.
        fs::write(&path, b"theirs").unwrap();
        let err = write_atomic_if(&path, b"ours", Access::Shared, Expect::Missing).unwrap_err();
        assert_eq!(err.code(), ErrorCode::ChangedMeanwhile);
        assert_eq!(fs::read(&path).unwrap(), b"theirs");

        // A file that changed since it was read.
        let err = write_atomic_if(&path, b"ours", Access::Shared, Expect::Content(b"before"))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::ChangedMeanwhile);
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        assert_eq!(count(), 1, "no temporary file left behind");

        // Unchanged since it was read: replaced.
        write_atomic_if(&path, b"ours", Access::Shared, Expect::Content(b"theirs")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ours");

        // Deleted meanwhile counts as changed.
        fs::remove_file(&path).unwrap();
        let err =
            write_atomic_if(&path, b"x", Access::Shared, Expect::Content(b"ours")).unwrap_err();
        assert_eq!(err.code(), ErrorCode::ChangedMeanwhile);
        assert!(!path.exists());

        write_atomic_if(&path, b"new", Access::Shared, Expect::Missing).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn permissions_follow_access() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let private = dir.path().join("session.json");
        write_atomic(&private, b"{}", Access::Private).unwrap();
        assert_eq!(mode(&private), 0o600);

        let shared = dir.path().join("photo.xmp");
        fs::write(&shared, b"old").unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o664)).unwrap();
        write_atomic(&shared, b"new", Access::Shared).unwrap();
        assert_eq!(mode(&shared), 0o664);
    }
}
