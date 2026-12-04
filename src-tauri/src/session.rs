//! Saving and resuming the work on a folder. After every change the workspace is
//! written to the app data folder; opening the folder again restores it. Undo history is not
//! kept across runs.

use std::path::PathBuf;
use std::sync::MutexGuard;

use rapidlocate_core::clock::{ClockShifts, ScopedShift};
use rapidlocate_core::edits::{Document, History};
use rapidlocate_core::model::{SourceId, SourceKind, TrackSource};
use rapidlocate_core::processing::TrackProcessing;
use rapidlocate_core::session::{Session, SessionStore};
use rapidlocate_core::track_io::Available;
use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use crate::state::{BuiltTrack, Workspace, disabled_ids};
use crate::tracks::{TrackView, track_view};

/// What can be undone and the committed clock shifts; returned by every editing command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditState {
    pub shifts: Vec<ScopedShift>,
    pub can_undo: bool,
    pub can_redo: bool,
}

/// What came back from the saved session when a folder was opened.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Restored {
    pub track: Option<TrackView>,
    /// Track sources of the session that are gone or unreadable now (their names).
    pub missing_tracks: Vec<String>,
    pub edits: EditState,
}

impl Workspace {
    pub fn edit_state(&self) -> EditState {
        EditState {
            shifts: self.doc.clock.entries(),
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
        }
    }

    fn to_session(&self) -> Option<Session> {
        let mut session = Session::new(self.root.clone()?);
        session.sources = self
            .sources
            .iter()
            .chain(&self.missing_sources)
            .zip(0u16..)
            .map(|(kind, id)| TrackSource {
                id: SourceId(id),
                kind: kind.clone(),
                disabled: self.disabled.contains(&kind.key()),
            })
            .collect();
        session.corrections = self.doc.clock.corrections();
        session.overrides = self.doc.overrides.clone();
        Some(session)
    }
}

/// Saves the workspace after a change and returns its edit state. The lock is released before
/// writing, so the file system never holds up other commands.
pub fn commit(app: &AppHandle, ws: MutexGuard<'_, Workspace>) -> EditState {
    let state = ws.edit_state();
    let session = ws.to_session();
    drop(ws);
    if let Some(mut session) = session
        && let Err(err) = app.state::<SessionStore>().save(&mut session)
    {
        // The edit itself worked; only resuming later would miss it.
        log::warn!("could not save the session: {:?}", err.code());
    }
    state
}

/// Sets up `ws` for a newly opened folder, from its saved session if there is one, and returns
/// the session's track sources. They are read by the caller (services need the async runtime)
/// and handed to [`finish_restore`].
pub fn resume(store: &SessionStore, ws: &mut Workspace, root: PathBuf) -> Vec<SourceKind> {
    let session = store.load(&root).unwrap_or_else(|err| {
        log::warn!("ignoring an unreadable session: {:?}", err.code());
        None
    });
    ws.root = Some(root);
    ws.history = History::default();
    ws.doc = Document::default();
    ws.set_track(BuiltTrack::default());
    ws.sources.clear();
    ws.missing_sources.clear();
    ws.disabled.clear();
    let Some(session) = session else {
        return Vec::new();
    };
    ws.doc = Document {
        overrides: session.overrides,
        clock: ClockShifts::from_corrections(&session.corrections),
    };
    ws.disabled = session
        .sources
        .iter()
        .filter(|s| s.disabled)
        .map(|s| s.kind.key())
        .collect();
    session.sources.into_iter().map(|s| s.kind).collect()
}

/// Puts the sources read again into `ws`. The ones that are gone or unreadable are reported,
/// not fatal, and stay in the session.
pub fn finish_restore(ws: &mut Workspace, read: Available, settings: &TrackProcessing) -> Restored {
    let missing_tracks = read
        .failed
        .iter()
        .map(|(source, _)| source.label())
        .collect();
    let disabled = disabled_ids(&read.sources, &ws.disabled);
    ws.set_track(BuiltTrack::new(
        std::sync::Arc::new(read.points),
        settings,
        &disabled,
    ));
    ws.sources = read.sources;
    ws.missing_sources = read.failed.into_iter().map(|(source, _)| source).collect();
    if !ws.doc.overrides.is_empty() || !ws.sources.is_empty() {
        log::info!(
            "session resumed: {} manual positions, {} track sources",
            ws.doc.overrides.len(),
            ws.sources.len()
        );
    }
    Restored {
        track: (!ws.sources.is_empty()).then(|| track_view(ws)),
        missing_tracks,
        edits: ws.edit_state(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapidlocate_core::clock::ShiftScope;
    use rapidlocate_core::model::{Assignment, CameraId, Confidence, GeoPoint, Origin, PhotoId};
    use rapidlocate_core::scan::ScanOptions;
    use rapidlocate_core::track_io;

    fn restore(store: &SessionStore, ws: &mut Workspace, root: PathBuf) -> Restored {
        let sources = resume(store, ws, root);
        finish_restore(
            ws,
            track_io::read_available(&sources, ScanOptions::default()),
            &TrackProcessing::default(),
        )
    }

    #[test]
    fn a_saved_workspace_comes_back_without_its_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));
        let root = dir.path().join("photos");
        let gpx = dir.path().join("day.gpx");
        std::fs::write(&gpx, rapidlocate_testkit::sample_track()).unwrap();

        let gone = track_io::file_source(dir.path().join("gone.gpx"));
        let mut ws = Workspace {
            root: Some(root.clone()),
            sources: vec![track_io::file_source(gpx), gone.clone()],
            disabled: [gone.key()].into(),
            ..Default::default()
        };
        let pos = Assignment {
            pos: GeoPoint::new(38.7, -9.1, None).unwrap(),
            origin: Origin::Manual,
            confidence: Confidence::High,
        };
        let mut history = History::default();
        history.set_positions(&mut ws.doc, &[PhotoId("a".into())], Some(pos));
        history.set_shift(&mut ws.doc, ShiftScope::All, Some(-90));
        let camera = CameraId::new(Some("Make"), Some("A"), None).unwrap();
        let day = ShiftScope::Day {
            camera,
            day: jiff::civil::date(2026, 11, 15),
        };
        history.set_shift(&mut ws.doc, day.clone(), Some(3600));
        ws.history = history;
        store.save(&mut ws.to_session().unwrap()).unwrap();

        let mut again = Workspace::default();
        let restored = restore(&store, &mut again, root);
        assert_eq!(again.doc, ws.doc);
        assert_eq!(
            restored.edits,
            EditState {
                shifts: vec![
                    ScopedShift {
                        scope: ShiftScope::All,
                        shift_s: -90
                    },
                    ScopedShift {
                        scope: day,
                        shift_s: 3600
                    }
                ],
                can_undo: false,
                can_redo: false
            }
        );
        assert_eq!(restored.missing_tracks, ["gone.gpx"]);
        let track = restored.track.unwrap();
        assert_eq!(track.sources.len(), 1);
        assert!(track.sources[0].enabled && !track.sources[0].coverage.is_empty());
        let session = again.to_session().unwrap();
        assert_eq!(
            session.sources.len(),
            2,
            "the missing file stays in the session"
        );
        assert!(session.sources[1].disabled, "and stays switched off");
    }

    #[test]
    fn a_folder_without_session_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let mut ws = Workspace {
            sources: vec![track_io::file_source("/old.gpx".into())],
            ..Default::default()
        };
        let restored = restore(&store, &mut ws, dir.path().join("new"));
        assert!(restored.track.is_none() && ws.sources.is_empty());
    }
}
