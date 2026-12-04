//! A record of what step 3 wrote, so that it can be undone.
//!
//! Positions written to Immich are recorded as the position before and after; the app takes
//! them back over the API (see [`RemoteEntry`]). Positions written into image files keep the
//! position before and a hash of the file as written (see [`EmbedEntry`]); undo of those
//! written by ExifTool needs ExifTool.
//!
//! For every sidecar a run touched, the journal keeps its content before and a hash of what
//! was written. Undo puts the old content back (or removes a sidecar that did not exist), but
//! only if the sidecar is still exactly what RapidLocate wrote: changes made since by another
//! program are never overwritten. Journals live in the app data folder, one per photo folder,
//! readable only by the user; they hold sidecar contents and therefore coordinates.
//!
//! While a run writes, each change is noted before it is made ([`PendingRun`]), so a run cut
//! short by a crash can be undone too.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::embed::{self, EmbedEntry, Exiftool, Restored};
use crate::error::{CoreError, ErrorPayload};
use crate::folder_files::{FolderDocument, FolderFiles};
use crate::fsutil::{self, MIB};
use crate::model::{GeoPoint, PhotoId};
use crate::sidecar::{self, SidecarChange};

pub const JOURNAL_VERSION: u32 = 1;
const MAX_JOURNAL_BYTES: u64 = 256 * MIB;
/// How many runs per folder can be undone; older ones are dropped.
const MAX_RUNS: usize = 5;

/// One sidecar written in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub photo: PhotoId,
    pub sidecar: PathBuf,
    /// Content before the run, `None` if the sidecar did not exist.
    pub before: Option<String>,
    /// SHA-256 of what the run wrote, hex.
    pub after_sha256: String,
}

impl JournalEntry {
    /// The entry for a change, or `None` if nothing was written.
    pub fn of(photo: &PhotoId, change: &SidecarChange) -> Option<Self> {
        let after = change.after.as_deref()?;
        Some(JournalEntry {
            photo: photo.clone(),
            sidecar: change.path.clone(),
            before: change.before.clone(),
            after_sha256: digest(after),
        })
    }
}

/// A position written to a photo in a service (Immich). Undo puts `before` back, but only
/// while the service still has `after`; Immich cannot remove a position, so a photo that had
/// none keeps the new one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteEntry {
    pub photo: PhotoId,
    pub asset: String,
    /// File name, for reports.
    pub name: String,
    pub before: Option<GeoPoint>,
    pub after: GeoPoint,
}

impl RemoteEntry {
    /// The service still holds what the run wrote (to the precision it stores).
    pub fn unchanged(&self, now: Option<&GeoPoint>) -> bool {
        now.is_some_and(|p| close(p, &self.after))
    }

    /// The service still holds what was there before: a write noted by a run cut short that
    /// never happened.
    pub fn never_written(&self, now: Option<&GeoPoint>) -> bool {
        match (now, &self.before) {
            (None, None) => true,
            (Some(now), Some(before)) => close(now, before),
            _ => false,
        }
    }
}

fn close(a: &GeoPoint, b: &GeoPoint) -> bool {
    (a.lat - b.lat).abs() < 1e-6 && (a.lon - b.lon).abs() < 1e-6
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    at: Timestamp,
    /// In the order they were written.
    entries: Vec<JournalEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remote: Vec<RemoteEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    embedded: Vec<EmbedEntry>,
    /// Recovered from the notes of a run that was cut short.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    interrupted: bool,
}

impl Run {
    fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.remote.is_empty() && self.embedded.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    version: u32,
    root: PathBuf,
    runs: Vec<Run>,
}

impl FolderDocument for Journal {
    const VERSION: u32 = JOURNAL_VERSION;
    fn version(&self) -> u32 {
        self.version
    }
    fn root(&self) -> &Path {
        &self.root
    }
}

/// The run that undo would take back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RunInfo {
    pub at: Timestamp,
    pub sidecars: u32,
    /// Photos whose position was written to Immich.
    pub remote: u32,
    /// Image files the position was also written into.
    pub files: u32,
    /// The run was cut short (the app closed or crashed while writing); it can be undone all
    /// the same.
    pub interrupted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UndoReport {
    /// Sidecars that got their old content back.
    pub restored: u32,
    /// Sidecars the run had created, removed again.
    pub removed: u32,
    /// Image files that got their old position back (or lost the written one).
    pub files: u32,
    /// Sidecars and image files changed by something else since the run; left as they are.
    pub changed_since: Vec<PathBuf>,
    pub failed: Vec<UndoFailure>,
    /// Photos whose sidecar was touched, so their position can be read again.
    pub photos: Vec<PhotoId>,
    /// Immich photos that had no position before: Immich cannot remove one, so they keep it.
    pub kept: u32,
    /// Positions written to Immich, for the app to take back over the API.
    #[serde(skip)]
    #[ts(skip)]
    pub remote: Vec<RemoteEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct UndoFailure {
    pub path: PathBuf,
    pub error: ErrorPayload,
}

/// Journal files in one directory (the app data folder).
#[derive(Debug, Clone)]
pub struct JournalStore {
    files: FolderFiles,
    /// Notes of runs still writing in this process; they are not taken for cut-short runs.
    active: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl JournalStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        JournalStore {
            files: FolderFiles::new(dir, MAX_JOURNAL_BYTES, |path, detail| {
                CoreError::UnreadableJournal { path, detail }
            }),
            active: Arc::default(),
        }
    }

    /// Starts a run for `root`: from now on every change is noted before it is made. A run
    /// cut short earlier becomes undoable first.
    pub fn begin(&self, root: &Path) -> Result<PendingRun, CoreError> {
        self.load(root)?;
        let path = self.notes_path(root);
        if let Some(dir) = path.parent() {
            fsutil::create_private_dir(dir)?;
        }
        let file = create_private(&path)?;
        let run = PendingRun {
            root: root.to_path_buf(),
            at: Timestamp::now(),
            path,
            file: Mutex::new(Some(file)),
            active: Arc::clone(&self.active),
        };
        run.note(&NotedRef::Started {
            at: run.at,
            root: &run.root,
        })?;
        lock(&self.active).insert(run.path.clone());
        Ok(run)
    }

    /// Records the run `pending` wrote, as the results say, and ends it.
    pub fn finish(
        &self,
        pending: PendingRun,
        entries: Vec<JournalEntry>,
        embedded: Vec<EmbedEntry>,
    ) -> Result<(), CoreError> {
        self.end(pending, entries, Vec::new(), embedded)
    }

    /// [`finish`](Self::finish) for positions written to Immich.
    pub fn finish_remote(
        &self,
        pending: PendingRun,
        remote: Vec<RemoteEntry>,
    ) -> Result<(), CoreError> {
        self.end(pending, Vec::new(), remote, Vec::new())
    }

    fn end(
        &self,
        pending: PendingRun,
        entries: Vec<JournalEntry>,
        remote: Vec<RemoteEntry>,
        embedded: Vec<EmbedEntry>,
    ) -> Result<(), CoreError> {
        // If this fails, the notes stay and the run is recovered from them next time.
        self.add_run(
            &pending.root,
            Run {
                at: pending.at,
                entries,
                remote,
                embedded,
                interrupted: false,
            },
        )?;
        // Close the file handle before removing the file (required on Windows).
        let _ = lock(&pending.file).take();
        remove_if_exists(&pending.path)
    }

    fn notes_path(&self, root: &Path) -> PathBuf {
        self.files.path_for(root).with_extension("notes.jsonl")
    }

    /// Adds `run` unless it wrote nothing; the oldest runs go beyond [`MAX_RUNS`].
    fn add_run(&self, root: &Path, run: Run) -> Result<(), CoreError> {
        if run.is_empty() {
            return Ok(());
        }
        let mut journal = self.load(root)?;
        journal.runs.push(run);
        let excess = journal.runs.len().saturating_sub(MAX_RUNS);
        journal.runs.drain(..excess);
        self.files.save(&journal)
    }

    pub fn last_run(&self, root: &Path) -> Result<Option<RunInfo>, CoreError> {
        Ok(self.load(root)?.runs.last().map(|run| RunInfo {
            at: run.at,
            sidecars: u32::try_from(run.entries.len()).unwrap_or(u32::MAX),
            remote: u32::try_from(run.remote.len()).unwrap_or(u32::MAX),
            files: u32::try_from(run.embedded.len()).unwrap_or(u32::MAX),
            interrupted: run.interrupted,
        }))
    }

    /// Takes back the last run for `root`; `None` if there is none. The run leaves the
    /// journal even if single files fail, so a second undo goes one run further back.
    /// Positions ExifTool wrote into image files need `exiftool`; without it they are reported
    /// as failed.
    pub fn undo_last(
        &self,
        root: &Path,
        exiftool: Option<&Exiftool>,
    ) -> Result<Option<UndoReport>, CoreError> {
        let mut journal = self.load(root)?;
        let Some(run) = journal.runs.pop() else {
            return Ok(None);
        };
        let mut report = UndoReport::default();
        let mut kept_embedded = Vec::new();
        for entry in run.embedded.into_iter().rev() {
            if entry.patch.is_none() && exiftool.is_none() {
                kept_embedded.push(entry.clone());
            }
            match embed::restore(exiftool, &entry) {
                Ok(Restored::Done) => report.files += 1,
                Ok(Restored::NeverWritten) => continue,
                Ok(Restored::ChangedSince) => report.changed_since.push(entry.file),
                Err(err) => report.failed.push(UndoFailure {
                    path: entry.file,
                    error: err.into(),
                }),
            }
            report.photos.push(entry.photo);
        }
        kept_embedded.reverse();
        // Backwards: photos sharing a sidecar were written one after the other.
        for entry in run.entries.into_iter().rev() {
            match undo(&entry) {
                Ok(Undone::Restored) => report.restored += 1,
                Ok(Undone::Removed) => report.removed += 1,
                Ok(Undone::NeverWritten) => continue,
                Ok(Undone::ChangedSince) => report.changed_since.push(entry.sidecar),
                Err(err) => report.failed.push(UndoFailure {
                    path: entry.sidecar,
                    error: err.into(),
                }),
            }
            report.photos.push(entry.photo);
        }
        report.photos.sort();
        report.photos.dedup();
        report.remote = run.remote;
        // If ExifTool was unavailable, retain the embedded backup entries so the user can
        // retry undoing the image files once ExifTool is available again.
        if !kept_embedded.is_empty() {
            journal.runs.push(Run {
                at: run.at,
                entries: Vec::new(),
                remote: Vec::new(),
                embedded: kept_embedded,
                interrupted: run.interrupted,
            });
        }
        if journal.runs.is_empty() {
            self.files.delete(root)?;
        } else {
            self.files.save(&journal)?;
        }
        Ok(Some(report))
    }

    /// Re-records Immich entries whose remote undo failed so they can be retried later.
    pub fn retain_remote(&self, root: &Path, remote: Vec<RemoteEntry>) -> Result<(), CoreError> {
        if remote.is_empty() {
            return Ok(());
        }
        self.add_run(
            root,
            Run {
                at: Timestamp::now(),
                entries: Vec::new(),
                remote,
                embedded: Vec::new(),
                interrupted: true,
            },
        )
    }

    /// Forgets all runs for `root`; succeeds if there were none.
    pub fn delete(&self, root: &Path) -> Result<(), CoreError> {
        self.files.delete(root)?;
        remove_if_exists(&self.notes_path(root))
    }

    /// The journal for `root`, with a run cut short added from its notes.
    fn load(&self, root: &Path) -> Result<Journal, CoreError> {
        let mut journal = self.files.load(root)?.unwrap_or_else(|| Journal {
            version: JOURNAL_VERSION,
            root: root.to_path_buf(),
            runs: Vec::new(),
        });
        let notes = self.notes_path(root);
        if lock(&self.active).contains(&notes) {
            return Ok(journal); // still writing
        }
        let bytes = match fsutil::read_limited(&notes, MAX_JOURNAL_BYTES) {
            Ok(bytes) => bytes,
            Err(CoreError::FileNotFound { .. }) => return Ok(journal),
            Err(err) => return Err(err),
        };
        if let Some(run) = cut_short(&bytes, root)
            // Already recorded if the app stopped between recording and removing the notes.
            && !run.is_empty()
            && !journal.runs.iter().any(|r| r.at == run.at)
        {
            log::warn!(
                "a run was cut short; recovered {} sidecars for undo",
                run.entries.len()
            );
            journal.runs.push(run);
            let excess = journal.runs.len().saturating_sub(MAX_RUNS);
            journal.runs.drain(..excess);
            self.files.save(&journal)?;
        }
        remove_if_exists(&notes)?;
        Ok(journal)
    }
}

/// A run being written. Every change is noted here, one JSON line each, before it is made, so
/// a run cut short – a crash, a power cut, the app killed – can still be undone: the next time
/// the folder's journal is read, the notes become a run marked as interrupted. Lines are not
/// forced to the disk one by one, which would cost a disk flush per photo: after a power cut
/// the last few may be missing.
#[derive(Debug)]
pub struct PendingRun {
    root: PathBuf,
    at: Timestamp,
    path: PathBuf,
    file: Mutex<Option<File>>,
    active: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl PendingRun {
    /// Notes a sidecar about to be replaced.
    pub fn note_sidecar(&self, entry: &JournalEntry) -> Result<(), CoreError> {
        self.note(&NotedRef::Sidecar(entry))
    }

    /// Notes an image file about to be written (without a hash yet), and again once written.
    pub fn note_file(&self, entry: &EmbedEntry) -> Result<(), CoreError> {
        self.note(&NotedRef::File(entry))
    }

    /// Notes a position about to be written to Immich.
    pub fn note_remote(&self, entry: &RemoteEntry) -> Result<(), CoreError> {
        self.note(&NotedRef::Remote(entry))
    }

    fn note(&self, noted: &NotedRef) -> Result<(), CoreError> {
        let mut line = serde_json::to_vec(noted).map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?;
        line.push(b'\n');
        let mut guard = lock(&self.file);
        let Some(file) = guard.as_mut() else {
            return Err(CoreError::Internal {
                detail: "pending journal already closed".into(),
            });
        };
        file.write_all(&line)
            .map_err(|e| CoreError::from_io(&self.path, e))
    }
}

impl Drop for PendingRun {
    fn drop(&mut self) {
        lock(&self.active).remove(&self.path);
    }
}

/// One line of a [`PendingRun`], as written.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum NotedRef<'a> {
    Started { at: Timestamp, root: &'a Path },
    Sidecar(&'a JournalEntry),
    File(&'a EmbedEntry),
    Remote(&'a RemoteEntry),
}

/// One line of a [`PendingRun`], as read back.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Noted {
    Started { at: Timestamp, root: PathBuf },
    Sidecar(JournalEntry),
    File(EmbedEntry),
    Remote(RemoteEntry),
}

/// The run a cut-short run's notes describe; `None` if they belong to another folder or do
/// not start properly. A line cut off by the crash is skipped.
fn cut_short(notes: &[u8], root: &Path) -> Option<Run> {
    let mut run: Option<Run> = None;
    for line in notes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(noted) = serde_json::from_slice::<Noted>(line) else {
            continue;
        };
        match (noted, run.as_mut()) {
            (
                Noted::Started {
                    at,
                    root: noted_root,
                },
                None,
            ) if noted_root == root => {
                run = Some(Run {
                    at,
                    entries: Vec::new(),
                    remote: Vec::new(),
                    embedded: Vec::new(),
                    interrupted: true,
                });
            }
            (Noted::Sidecar(entry), Some(run)) => run.entries.push(entry),
            (Noted::Remote(entry), Some(run)) => run.remote.push(entry),
            // The note made once a file is written replaces the one made before.
            (Noted::File(entry), Some(run)) => {
                match run
                    .embedded
                    .iter_mut()
                    .find(|e| e.file == entry.file && e.after_sha256.is_none())
                {
                    Some(noted_before) => *noted_before = entry,
                    None => run.embedded.push(entry),
                }
            }
            _ => return None,
        }
    }
    run
}

/// A new file only the current user may read, for notes.
fn create_private(path: &Path) -> Result<File, CoreError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|e| CoreError::from_io(path, e))
}

fn remove_if_exists(path: &Path) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::from_io(path, e)),
        _ => Ok(()),
    }
}

/// A lock that is still usable after a panic elsewhere: what it guards stays consistent.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Undone {
    Restored,
    Removed,
    /// Noted by a run cut short, but never written.
    NeverWritten,
    ChangedSince,
}

fn undo(entry: &JournalEntry) -> Result<Undone, CoreError> {
    let current = match sidecar::read_text_if_exists(&entry.sidecar)? {
        Some(text) if digest(&text) == entry.after_sha256 => text,
        now if now == entry.before => return Ok(Undone::NeverWritten),
        _ => return Ok(Undone::ChangedSince),
    };
    match &entry.before {
        Some(before) => match sidecar::replace_text(&entry.sidecar, before, &current) {
            Ok(()) => Ok(Undone::Restored),
            Err(CoreError::ChangedMeanwhile { .. }) => Ok(Undone::ChangedSince),
            Err(err) => Err(err),
        },
        None => {
            std::fs::remove_file(&entry.sidecar)
                .map_err(|e| CoreError::from_io(&entry.sidecar, e))?;
            Ok(Undone::Removed)
        }
    }
}

fn digest(text: &str) -> String {
    crate::digest::sha256_hex(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::SidecarNaming;
    use std::fs;

    fn write(photo: &Path, lat: f64) -> JournalEntry {
        let pos = GeoPoint::new(lat, 1.0, None).unwrap();
        let change = sidecar::write_gps(photo, Some(&pos), SidecarNaming::Standard).unwrap();
        JournalEntry::of(&PhotoId(photo.display().to_string()), &change).unwrap()
    }

    /// Writes like step 3 does, noting the change in `notes` first.
    fn write_noted(notes: &PendingRun, photo: &Path, lat: f64) -> JournalEntry {
        let pos = GeoPoint::new(lat, 1.0, None).unwrap();
        let id = PhotoId(photo.display().to_string());
        let note =
            |change: &SidecarChange| notes.note_sidecar(&JournalEntry::of(&id, change).unwrap());
        let change = sidecar::write_location(
            photo,
            &pos,
            &crate::xmp::Extras::default(),
            SidecarNaming::Standard,
            &note,
        )
        .unwrap();
        JournalEntry::of(&id, &change).unwrap()
    }

    #[test]
    fn a_run_cut_short_can_be_undone_from_its_notes() {
        let dir = tempfile::tempdir().unwrap();
        let journals = dir.path().join("journals");
        let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;
        fs::write(dir.path().join("b.jpg.xmp"), old).unwrap();

        let crashed = JournalStore::new(&journals);
        let notes = crashed.begin(dir.path()).unwrap();
        write_noted(&notes, &dir.path().join("a.jpg"), 10.0);
        write_noted(&notes, &dir.path().join("b.jpg"), 20.0);
        // Noted, then the app died before replacing the sidecar.
        let never = SidecarChange {
            path: dir.path().join("c.jpg.xmp"),
            before: None,
            after: Some("<x/>".into()),
        };
        notes
            .note_sidecar(&JournalEntry::of(&PhotoId("c".into()), &never).unwrap())
            .unwrap();
        // The crash: the run never finishes and its notes stay. While it runs, this process
        // does not take them for a run cut short.
        assert_eq!(crashed.last_run(dir.path()).unwrap(), None);
        std::mem::forget(notes);

        let restarted = JournalStore::new(&journals);
        let run = restarted.last_run(dir.path()).unwrap().unwrap();
        assert!(run.interrupted);
        let report = restarted.undo_last(dir.path(), None).unwrap().unwrap();
        assert_eq!((report.restored, report.removed), (1, 1), "{report:?}");
        assert!(report.changed_since.is_empty() && report.failed.is_empty());
        assert!(!dir.path().join("a.jpg.xmp").exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("b.jpg.xmp")).unwrap(),
            old
        );
        assert_eq!(restarted.undo_last(dir.path(), None).unwrap(), None);
    }

    #[test]
    fn a_finished_run_is_recorded_once_and_its_notes_go() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let notes = store.begin(dir.path()).unwrap();
        let notes_file = store.notes_path(dir.path());
        let entry = write_noted(&notes, &dir.path().join("a.jpg"), 10.0);
        let kept = fs::read(&notes_file).unwrap();
        store.finish(notes, vec![entry], Vec::new()).unwrap();
        assert!(!notes_file.exists());
        assert!(!store.last_run(dir.path()).unwrap().unwrap().interrupted);

        // Stopped between recording the run and removing its notes: still one run.
        fs::write(&notes_file, kept).unwrap();
        assert!(store.undo_last(dir.path(), None).unwrap().is_some());
        assert_eq!(store.undo_last(dir.path(), None).unwrap(), None);
        assert!(!notes_file.exists());
    }

    #[test]
    fn notes_of_another_folder_or_cut_off_lines_are_not_trusted() {
        let root = Path::new("/photos/a");
        let started = |root: &str| {
            format!(r#"{{"kind":"started","at":"2026-12-02T10:00:00Z","root":"{root}"}}"#)
        };
        let sidecar = r#"{"kind":"sidecar","photo":"a.jpg","sidecar":"/photos/a/a.jpg.xmp","before":null,"afterSha256":"00"}"#;
        let notes = format!("{}\n{sidecar}\n{}", started("/photos/a"), &sidecar[..40]);
        let run = cut_short(notes.as_bytes(), root).unwrap();
        assert_eq!(run.entries.len(), 1, "the cut-off last line is skipped");
        assert!(
            cut_short(
                format!("{}\n{sidecar}", started("/photos/b")).as_bytes(),
                root
            )
            .is_none()
        );
        assert!(cut_short(sidecar.as_bytes(), root).is_none(), "no start");
    }

    #[test]
    fn undo_restores_old_sidecars_and_removes_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let (fresh, existing) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"));
        let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;
        fs::write(dir.path().join("b.jpg.xmp"), old).unwrap();

        let entries = vec![write(&fresh, 10.0), write(&existing, 20.0)];
        store
            .finish(store.begin(dir.path()).unwrap(), entries, Vec::new())
            .unwrap();
        assert_eq!(store.last_run(dir.path()).unwrap().unwrap().sidecars, 2);

        let report = store.undo_last(dir.path(), None).unwrap().unwrap();
        assert_eq!((report.restored, report.removed), (1, 1));
        assert!(!dir.path().join("a.jpg.xmp").exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("b.jpg.xmp")).unwrap(),
            old
        );
        assert_eq!(report.photos.len(), 2);
        assert_eq!(store.undo_last(dir.path(), None).unwrap(), None);
    }

    #[test]
    fn leaves_sidecars_alone_that_changed_since() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let photo = dir.path().join("a.jpg");
        store
            .finish(
                store.begin(dir.path()).unwrap(),
                vec![write(&photo, 10.0)],
                Vec::new(),
            )
            .unwrap();
        let sidecar = dir.path().join("a.jpg.xmp");
        fs::write(&sidecar, "edited elsewhere").unwrap();

        let report = store.undo_last(dir.path(), None).unwrap().unwrap();
        assert_eq!(report.changed_since, std::slice::from_ref(&sidecar));
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "edited elsewhere");
    }

    #[test]
    fn photos_sharing_a_sidecar_are_undone_in_reverse() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let photo = dir.path().join("a.jpg");
        // Two writes to the same sidecar in one run, as for a.ARW and a.DNG.
        let entries = vec![write(&photo, 10.0), write(&photo, 20.0)];
        store
            .finish(store.begin(dir.path()).unwrap(), entries, Vec::new())
            .unwrap();
        let report = store.undo_last(dir.path(), None).unwrap().unwrap();
        assert_eq!((report.restored, report.removed), (1, 1));
        assert!(!dir.path().join("a.jpg.xmp").exists());
        assert_eq!(report.photos.len(), 1);
    }

    #[test]
    fn remote_runs_come_back_for_the_app_to_undo() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let root = Path::new("immich:svc/album/x");
        let after = GeoPoint::new(38.7, -9.1, None).unwrap();
        let entry = RemoteEntry {
            photo: PhotoId("a".into()),
            asset: "a".into(),
            name: "IMG_1.jpg".into(),
            before: None,
            after,
        };
        store
            .finish_remote(store.begin(root).unwrap(), vec![entry.clone()])
            .unwrap();
        let info = store.last_run(root).unwrap().unwrap();
        assert_eq!((info.sidecars, info.remote), (0, 1));
        let report = store.undo_last(root, None).unwrap().unwrap();
        assert_eq!(report.remote, std::slice::from_ref(&entry));
        assert!(entry.unchanged(Some(&GeoPoint::new(38.700_000_1, -9.1, None).unwrap())));
        assert!(!entry.unchanged(Some(&GeoPoint::new(38.71, -9.1, None).unwrap())));
        assert!(!entry.unchanged(None));
    }

    #[test]
    fn keeps_only_the_last_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let photo = dir.path().join("a.jpg");
        for i in 0..(MAX_RUNS + 2) {
            store
                .finish(
                    store.begin(dir.path()).unwrap(),
                    vec![write(&photo, i as f64)],
                    Vec::new(),
                )
                .unwrap();
        }
        store
            .finish(store.begin(dir.path()).unwrap(), Vec::new(), Vec::new())
            .unwrap();
        let mut undone = 0;
        while store.undo_last(dir.path(), None).unwrap().is_some() {
            undone += 1;
        }
        assert_eq!(undone, MAX_RUNS);
    }

    #[test]
    fn positions_in_files_need_exiftool_to_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("journals"));
        let entry = EmbedEntry {
            photo: PhotoId("a.jpg".into()),
            file: dir.path().join("a.jpg"),
            before: None,
            gps_before: embed::GpsTags::new(),
            written: None,
            after_sha256: Some("0".repeat(64)),
            patch: None,
        };
        store
            .finish(store.begin(dir.path()).unwrap(), Vec::new(), vec![entry])
            .unwrap();
        let report = store.undo_last(dir.path(), None).unwrap().unwrap();
        assert_eq!(report.files, 0);
        assert_eq!(report.failed[0].error.code, crate::ErrorCode::ToolFailed);
    }
}
