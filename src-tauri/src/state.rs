//! Which folders the webview may use. A folder becomes usable only through the user: picked
//! in the native dialog, dropped onto the window, or reopened from the recent list. Later
//! features (preview protocol, writing) check every path against this list.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};

use rapidlocate_core::coverage::Span;
use rapidlocate_core::edits::{Document, History};
use rapidlocate_core::model::{Photo, SourceId, SourceKind, TrackPoint};
use rapidlocate_core::processing::{self, Built, ProcessingStats, TrackProcessing};
use rapidlocate_core::services::{Connection, ServiceConfig};
use rapidlocate_core::track::Track;

#[derive(Debug, Default)]
pub struct AppState {
    /// Opened folders, each with its real path (symbolic links resolved) where it exists.
    allowed: Mutex<Vec<(PathBuf, Option<PathBuf>)>>,
    dropped: Mutex<Vec<PathBuf>>,
    workspace: Mutex<Workspace>,
    /// Step 3 is writing; a second run or an undo waits for it.
    pub applying: AtomicBool,
    /// Set by the cancel button; photos not yet written are skipped.
    pub cancel_apply: AtomicBool,
}

/// What the user is working on: the open folder, its photos, the loaded tracks and the edits.
/// Photos are in the order the frontend got them, so results can be sent as plain lists.
#[derive(Debug, Default)]
pub struct Workspace {
    pub root: Option<PathBuf>,
    pub photos: Vec<Photo>,
    /// The points as read from the sources; the track is built from them, so changing how
    /// tracks are cleaned never needs the files or services again.
    pub raw: Arc<Vec<TrackPoint>>,
    /// Shared, so writing can run on a snapshot without holding the workspace.
    pub track: Arc<Track>,
    /// What cleaning changed in `track`.
    pub processing: ProcessingStats,
    /// When each source has points, by source id.
    pub coverage: Vec<Vec<Span>>,
    /// Where the track comes from: files, photo folders and services, in priority order.
    pub sources: Vec<SourceKind>,
    /// Keys of the sources the user switched off; kept in the session.
    pub disabled: BTreeSet<String>,
    /// Sources of the resumed session that could not be read (an unplugged drive, say).
    /// Kept in the session until the user changes the tracks, so they come back next time.
    pub missing_sources: Vec<SourceKind>,
    /// Positions set by hand or by merging (they win over the track) and the clock shift.
    pub doc: Document,
    pub history: History,
    /// For photos opened from Immich: the connection they are read from and written to.
    pub remote: Option<Arc<Remote>>,
}

/// A connected Immich with its key, while photos from it are open. The key stays in memory
/// only as long as that; it is never logged ([`std::fmt::Debug`] leaves it out).
pub struct Remote {
    pub config: ServiceConfig,
    pub key: String,
    pub connection: Connection,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("service", &self.config.id)
            .finish_non_exhaustive()
    }
}

/// A track built from raw points; built before taking the workspace lock, since sorting and
/// cleaning a long history takes a moment.
#[derive(Debug, Default)]
pub struct BuiltTrack {
    raw: Arc<Vec<TrackPoint>>,
    built: Built,
}

impl BuiltTrack {
    pub fn new(
        raw: Arc<Vec<TrackPoint>>,
        settings: &TrackProcessing,
        disabled: &[SourceId],
    ) -> Self {
        let built = processing::build(&raw, settings, disabled);
        BuiltTrack { raw, built }
    }
}

impl Workspace {
    pub fn set_track(&mut self, built: BuiltTrack) {
        self.raw = built.raw;
        self.track = Arc::new(built.built.track);
        self.processing = built.built.stats;
        self.coverage = built.built.coverage;
    }
}

/// The ids of the switched-off sources among `sources`.
pub fn disabled_ids(sources: &[SourceKind], disabled: &BTreeSet<String>) -> Vec<SourceId> {
    sources
        .iter()
        .zip(0u16..)
        .filter(|(s, _)| disabled.contains(&s.key()))
        .map(|(_, id)| SourceId(id))
        .collect()
}

impl AppState {
    pub fn allow(&self, folder: &Path) {
        let mut allowed = lock(&self.allowed);
        if !allowed.iter().any(|(a, _)| a == folder) {
            allowed.push((folder.to_path_buf(), std::fs::canonicalize(folder).ok()));
        }
    }

    /// True if `path` is an allowed folder or lies inside one. Paths with `..` are refused,
    /// so `allowed/../elsewhere` cannot slip through the prefix check, and so are paths whose
    /// real location is elsewhere: a symbolic link inside an opened folder does not open
    /// what it points to. A path that does not exist passes (and is then not found).
    pub fn is_allowed(&self, path: &Path) -> bool {
        if path.components().any(|c| c == Component::ParentDir) {
            return false;
        }
        let real = std::fs::canonicalize(path).ok();
        lock(&self.allowed).iter().any(|(root, real_root)| {
            path.starts_with(root)
                && match (&real, real_root) {
                    (Some(real), Some(real_root)) => real.starts_with(real_root),
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        })
    }

    /// Remembers what was just dropped onto the window (folders, or the folders of files).
    pub fn set_dropped(&self, folders: Vec<PathBuf>) {
        *lock(&self.dropped) = folders;
    }

    pub fn was_dropped(&self, folder: &Path) -> bool {
        lock(&self.dropped).iter().any(|d| d == folder)
    }

    pub fn workspace(&self) -> MutexGuard<'_, Workspace> {
        lock(&self.workspace)
    }
}

/// A poisoned lock only means another command panicked; the list itself is still valid.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_folders_and_their_contents_pass() {
        let state = AppState::default();
        assert!(!state.is_allowed(Path::new("/photos/a/x.jpg")));
        state.allow(Path::new("/photos/a"));
        assert!(state.is_allowed(Path::new("/photos/a/x.jpg")));
        assert!(state.is_allowed(Path::new("/photos/a")));
        assert!(
            !state.is_allowed(Path::new("/photos/ab/x.jpg")),
            "prefix of a name is not a parent"
        );
        assert!(!state.is_allowed(Path::new("/photos")));
        assert!(!state.is_allowed(Path::new("/photos/a/../../etc/passwd")));
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_do_not_lead_out_of_an_opened_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (opened, elsewhere) = (dir.path().join("opened"), dir.path().join("elsewhere"));
        std::fs::create_dir_all(&opened).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(opened.join("own.jpg"), b"x").unwrap();
        std::fs::write(elsewhere.join("secret.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink(elsewhere.join("secret.jpg"), opened.join("link.jpg")).unwrap();
        // The opened folder itself may be a link (e.g. to a NAS mount).
        std::os::unix::fs::symlink(&opened, dir.path().join("shortcut")).unwrap();

        let state = AppState::default();
        state.allow(&dir.path().join("shortcut"));
        assert!(state.is_allowed(&dir.path().join("shortcut/own.jpg")));
        assert!(!state.is_allowed(&dir.path().join("shortcut/link.jpg")));
        assert!(state.is_allowed(&dir.path().join("shortcut/missing.jpg")));
    }

    #[test]
    fn drops_are_replaced_not_accumulated() {
        let state = AppState::default();
        state.set_dropped(vec!["/a".into()]);
        state.set_dropped(vec!["/b".into()]);
        assert!(!state.was_dropped(Path::new("/a")));
        assert!(state.was_dropped(Path::new("/b")));
    }
}
