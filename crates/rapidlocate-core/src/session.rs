//! What it takes to continue later where the user left off.
//!
//! A session stores inputs and decisions – track sources, clock corrections, settings and
//! positions set by hand – but no photos and no track points: those are read again on resume.
//! That keeps coordinates in session files to the minimum. Sessions live in the app data
//! folder, one per photo folder, never next to the photos (SD cards are often read-only, and
//! location data should not land in photo folders unasked).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::clock::ClockCorrection;
use crate::error::CoreError;
use crate::folder_files::{FolderDocument, FolderFiles};
use crate::fsutil::MIB;
use crate::matching::MatchSettings;
use crate::model::{Assignment, PhotoId, TrackSource};

/// Format version of session files; files of a newer version are refused.
pub const SESSION_VERSION: u32 = 1;
const MAX_SESSION_BYTES: u64 = 64 * MIB;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Session {
    pub version: u32,
    /// The photo folder this session belongs to.
    pub root: PathBuf,
    pub sources: Vec<TrackSource>,
    pub corrections: Vec<ClockCorrection>,
    pub settings: MatchSettings,
    /// Positions set by hand or by merging; they win over the track.
    pub overrides: BTreeMap<PhotoId, Assignment>,
    pub saved_at: Timestamp,
}

impl Session {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Session {
            version: SESSION_VERSION,
            root: root.into(),
            sources: Vec::new(),
            corrections: Vec::new(),
            settings: MatchSettings::default(),
            overrides: BTreeMap::new(),
            saved_at: Timestamp::now(),
        }
    }
}

/// Session files in one directory (the app data folder).
#[derive(Debug, Clone)]
pub struct SessionStore {
    files: FolderFiles,
}

impl FolderDocument for Session {
    const VERSION: u32 = SESSION_VERSION;
    fn version(&self) -> u32 {
        self.version
    }
    fn root(&self) -> &Path {
        &self.root
    }
}

impl SessionStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        SessionStore {
            files: FolderFiles::new(dir, MAX_SESSION_BYTES, |path, detail| {
                CoreError::UnreadableSession { path, detail }
            }),
        }
    }

    /// The file for a photo folder; its name does not reveal the folder.
    pub fn path_for(&self, root: &Path) -> PathBuf {
        self.files.path_for(root)
    }

    /// The saved session for `root`, or `None` if there is none.
    pub fn load(&self, root: &Path) -> Result<Option<Session>, CoreError> {
        self.files.load(root)
    }

    /// Saves atomically, readable only by the current user.
    pub fn save(&self, session: &mut Session) -> Result<(), CoreError> {
        session.version = SESSION_VERSION;
        session.saved_at = Timestamp::now();
        self.files.save(session)
    }

    /// Forgets the session for `root`; succeeds if there was none.
    pub fn delete(&self, root: &Path) -> Result<(), CoreError> {
        self.files.delete(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;
    use crate::model::{Confidence, GeoPoint, Origin, SourceId, SourceKind, TrackFormat};
    use std::fs;

    fn sample(root: &Path) -> Session {
        let mut s = Session::new(root);
        s.sources.push(TrackSource {
            id: SourceId(0),
            kind: SourceKind::File {
                path: "/tracks/day1.gpx".into(),
                format: TrackFormat::Gpx,
            },
            disabled: true,
        });
        s.corrections.push(ClockCorrection {
            shift_s: 42,
            ..Default::default()
        });
        s.overrides.insert(
            PhotoId("day1/DSCF0001.RAF".into()),
            Assignment {
                pos: GeoPoint::new(38.7, -9.1, None).unwrap(),
                origin: Origin::Manual,
                confidence: Confidence::High,
            },
        );
        s
    }

    #[test]
    fn round_trips_and_is_found_by_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));
        let root = Path::new("/photos/lisbon");
        assert_eq!(store.load(root).unwrap(), None);

        let mut session = sample(root);
        store.save(&mut session).unwrap();
        assert_eq!(store.load(root).unwrap(), Some(session));
        assert_eq!(store.load(Path::new("/photos/porto")).unwrap(), None);

        store.delete(root).unwrap();
        assert_eq!(store.load(root).unwrap(), None);
        store.delete(root).unwrap();
    }

    #[test]
    fn file_name_does_not_reveal_the_folder() {
        let store = SessionStore::new("/data");
        let path = store.path_for(Path::new("/photos/home-address"));
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(!name.contains("home"));
        assert_eq!(name.len(), 32 + ".json".len());
    }

    #[test]
    fn refuses_foreign_newer_or_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let root = Path::new("/photos/a");
        let path = store.path_for(root);

        let mut other = sample(Path::new("/photos/b"));
        other.version = SESSION_VERSION;
        fs::write(&path, serde_json::to_vec(&other).unwrap()).unwrap();
        assert_eq!(
            store.load(root).unwrap_err().code(),
            ErrorCode::UnreadableSession
        );

        let mut newer = sample(root);
        newer.version = SESSION_VERSION + 1;
        fs::write(&path, serde_json::to_vec(&newer).unwrap()).unwrap();
        assert_eq!(
            store.load(root).unwrap_err().code(),
            ErrorCode::UnreadableSession
        );

        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(
            store.load(root).unwrap_err().code(),
            ErrorCode::UnreadableSession
        );
    }

    #[cfg(unix)]
    #[test]
    fn session_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));
        let mut session = sample(Path::new("/photos/a"));
        store.save(&mut session).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join("sessions")), 0o700);
        assert_eq!(mode(&store.path_for(Path::new("/photos/a"))), 0o600);
    }
}
