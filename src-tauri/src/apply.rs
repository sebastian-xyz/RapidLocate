//! Step 3: writing positions to XMP sidecars – or, for photos opened from Immich, to Immich
//! over its API – with progress, cancel and undo.
//!
//! Writing runs on a snapshot of the workspace, off the main thread, so the window stays
//! responsive. Every run is recorded in the write journal, which undo reads.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rapidlocate_core::clock::ClockShifts;
use rapidlocate_core::embed::Embedder;
use rapidlocate_core::geonames::Gazetteer;
use rapidlocate_core::journal::{JournalStore, RemoteEntry, RunInfo, UndoFailure, UndoReport};
use rapidlocate_core::model::{Assignment, GeoPoint, Photo, PhotoId, PhotoRef, PrivacyZone};
use rapidlocate_core::services::immich;
use rapidlocate_core::sidecar::SidecarNaming;
use rapidlocate_core::tagging::{
    self, Control, Enrich, Outcome, TagContext, TagOptions, TagResult, TagSummary,
};
use rapidlocate_core::track::Track;
use rapidlocate_core::{CoreError, ErrorPayload, sidecar};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use ts_rs::TS;

use crate::background::{CmdResult, blocking};
use crate::places::PlaceData;
use crate::positions::match_inputs;
use crate::settings;
use crate::state::{AppState, Remote};

/// How often progress is sent at most; more would only keep the webview busy.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// What writing would do now, photo by photo (a dry run), and the run undo would take back.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ApplyPlan {
    pub results: Vec<TagResult>,
    pub last_run: Option<RunInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ApplyProgress {
    pub done: u32,
    pub total: u32,
    /// File name of the photo just finished.
    pub current: String,
}

/// A photo whose sidecar position changed, so the frontend can update its copy.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PhotoUpdate {
    pub id: PhotoId,
    pub sidecar_gps: Option<GeoPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ApplyReport {
    pub results: Vec<TagResult>,
    pub summary: TagSummary,
    pub updates: Vec<PhotoUpdate>,
    /// Set if the run could not be recorded; it then cannot be undone.
    pub journal_error: Option<ErrorPayload>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UndoApplyReport {
    pub report: UndoReport,
    pub updates: Vec<PhotoUpdate>,
}

/// What a run works on, copied out of the workspace.
struct Snapshot {
    root: PathBuf,
    photos: Vec<Photo>,
    track: Arc<Track>,
    overrides: BTreeMap<PhotoId, Assignment>,
    clock: ClockShifts,
    /// Set for photos from Immich: positions go there instead of into sidecars.
    remote: Option<Arc<Remote>>,
    /// Place names, if asked for and loaded.
    places: Option<Arc<Gazetteer>>,
    time_zone: bool,
    /// Where no real position is written.
    zones: Vec<PrivacyZone>,
    naming: SidecarNaming,
    embed: bool,
    embed_raw: bool,
}

impl Snapshot {
    fn take(app: &AppHandle, state: &AppState) -> CmdResult<Self> {
        let settings = settings::load_settings(app);
        let places = settings
            .place_names
            .then(|| app.state::<PlaceData>().loaded())
            .flatten();
        let ws = state.workspace();
        let root = ws.root.clone().ok_or_else(|| CoreError::InvalidInput {
            field: "folder",
            reason: "no folder is open".into(),
        })?;
        Ok(Snapshot {
            root,
            photos: ws.photos.clone(),
            track: Arc::clone(&ws.track),
            overrides: ws.doc.overrides.clone(),
            clock: ws.doc.clock.clone(),
            remote: ws.remote.clone(),
            places,
            time_zone: settings.time_zone,
            zones: settings.zones(),
            naming: settings.sidecar_naming,
            embed: settings.embed,
            embed_raw: settings.embed_raw,
        })
    }

    /// Resolves the embedder off the async runtime (first ExifTool lookup spawns a process).
    fn embedder(&self, app: &AppHandle) -> Option<Embedder> {
        (self.embed && self.remote.is_none()).then(|| Embedder {
            raw: self.embed_raw,
            exiftool: crate::exiftool::current(app),
        })
    }

    /// Immich names places itself; there, only the position is written.
    fn enrich(&self) -> Enrich<'_> {
        if self.remote.is_some() {
            return Enrich::default();
        }
        Enrich {
            places: self.places.as_deref(),
            time_zone: self.time_zone,
        }
    }

    fn run(&self, fallback: Option<i32>, options: &TagOptions, control: Control) -> Vec<TagResult> {
        let (settings, corrections) = match_inputs(&self.clock, fallback);
        let ctx = TagContext {
            track: &self.track,
            corrections: &corrections,
            settings: &settings,
            overrides: &self.overrides,
            enrich: self.enrich(),
            zones: &self.zones,
        };
        tagging::tag_photos_with(&self.photos, &ctx, options, control)
    }

    /// How to write. Into the image files only when asked and the photos are files (Immich
    /// keeps its own copies).
    fn options<'a>(
        &self,
        overwrite: bool,
        dry_run: bool,
        embedder: Option<&'a Embedder>,
    ) -> TagOptions<'a> {
        TagOptions {
            overwrite,
            naming: self.naming,
            dry_run,
            embed: embedder.filter(|_| self.remote.is_none()),
        }
    }
}

/// What writing would do with the current positions and the committed clock shift.
#[tauri::command]
pub async fn plan_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    overwrite: bool,
    fallback_offset_minutes: Option<i32>,
) -> CmdResult<ApplyPlan> {
    let snapshot = Snapshot::take(&app, &state)?;
    let tool_app = app.clone();
    let journals = app.state::<JournalStore>().inner().clone();
    blocking(move || {
        let embedder = snapshot.embedder(&tool_app);
        let options = snapshot.options(overwrite, true, embedder.as_ref());
        let results = snapshot.run(fallback_offset_minutes, &options, Control::default());
        let last_run = journals.last_run(&snapshot.root).unwrap_or_else(|err| {
            log::warn!("write journal not readable: {:?}", err.code());
            None
        });
        ApplyPlan { results, last_run }
    })
    .await
}

/// Writes the sidecars, reporting progress on `on_progress`. Cancel with [`cancel_apply`].
#[tauri::command]
pub async fn apply(
    app: AppHandle,
    state: State<'_, AppState>,
    overwrite: bool,
    fallback_offset_minutes: Option<i32>,
    on_progress: Channel<ApplyProgress>,
) -> CmdResult<ApplyReport> {
    let _running = Running::start(&state)?;
    state.cancel_apply.store(false, Ordering::Relaxed);
    if settings::is_damaged(&app) {
        return Err(CoreError::InvalidInput {
            field: "settings",
            reason: "settings file was damaged; review and save settings (including privacy zones) before writing".into(),
        }
        .into());
    }
    let snapshot = Snapshot::take(&app, &state)?;
    if let Some(remote) = snapshot.remote.clone() {
        return apply_remote(
            &app,
            &state,
            snapshot,
            remote,
            fallback_offset_minutes,
            overwrite,
            on_progress,
        )
        .await;
    }
    let root = snapshot.root.clone();
    let handle = app.clone();
    let journals = app.state::<JournalStore>().inner().clone();
    let (mut results, notes) = blocking(move || {
        let state = handle.state::<AppState>();
        // Every change is noted before it is made, so a run cut short can be undone; without
        // notes nothing is written.
        let notes = journals.begin(&snapshot.root)?;
        let progress = Progress::new(snapshot.photos.len(), on_progress);
        let report = |result: &TagResult| progress.finished(&result.path);
        let control = Control {
            cancel: Some(&state.cancel_apply),
            on_result: Some(&report),
            journal: Some(&notes),
        };
        let embedder = snapshot.embedder(&handle);
        let options = snapshot.options(overwrite, false, embedder.as_ref());
        let results = snapshot.run(fallback_offset_minutes, &options, control);
        Ok::<_, CoreError>((results, notes))
    })
    .await??;

    let entries = results
        .iter_mut()
        .filter_map(|r| r.journal.take())
        .collect();
    let embedded = results
        .iter_mut()
        .filter_map(|r| r.embedded.take())
        .collect();
    let journals = app.state::<JournalStore>().inner().clone();
    let journal_error = blocking(move || journals.finish(notes, entries, embedded))
        .await?
        .err()
        .map(|err| {
            log::warn!(
                "could not record the run, it cannot be undone: {:?}",
                err.code()
            );
            ErrorPayload::from(err)
        });

    let updates: Vec<PhotoUpdate> = results
        .iter()
        .filter_map(|r| match &r.outcome {
            Outcome::Tagged { assignment, .. } => Some(PhotoUpdate {
                id: r.photo.clone(),
                sidecar_gps: Some(assignment.pos),
            }),
            _ => None,
        })
        .collect();
    update_photos(&state, &root, &updates);
    let summary = TagSummary::of(&results);
    log::info!("applied: {summary:?}");
    Ok(ApplyReport {
        results,
        summary,
        updates,
        journal_error,
    })
}

/// Stops a running [`apply`] after the photos being written.
#[tauri::command]
pub fn cancel_apply(state: State<'_, AppState>) {
    state.cancel_apply.store(true, Ordering::Relaxed);
}

/// Takes back the last run on the open folder; `None` if there is none.
#[tauri::command]
pub async fn undo_apply(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<Option<UndoApplyReport>> {
    let _running = Running::start(&state)?;
    let snapshot = Snapshot::take(&app, &state)?;
    let remote = snapshot.remote.clone();
    let journals = app.state::<JournalStore>().inner().clone();
    let tool_app = app.clone();
    let (root, undone) = blocking(move || {
        // Files the built-in writer wrote need no ExifTool to be undone; those ExifTool wrote
        // do, whether or not writing into files is still switched on. Looked for here, off the
        // async runtime: the first search starts a process.
        let exiftool = crate::exiftool::current(&tool_app);
        let Some(report) = journals.undo_last(&snapshot.root, exiftool.as_ref())? else {
            return Ok((snapshot.root, None));
        };
        let paths: BTreeMap<&PhotoId, &Path> = snapshot
            .photos
            .iter()
            .filter_map(|p| Some((&p.id, p.source.path()?)))
            .collect();
        // Read back what the sidecars hold now: the old position, or none.
        let updates = report
            .photos
            .iter()
            .filter_map(|id| {
                let path = paths.get(id)?;
                let sidecar_gps = sidecar::read_gps(path).unwrap_or_else(|err| {
                    log::warn!("sidecar not readable after undo: {:?}", err.code());
                    None
                });
                Some(PhotoUpdate {
                    id: id.clone(),
                    sidecar_gps,
                })
            })
            .collect();
        Ok::<_, CoreError>((snapshot.root, Some(UndoApplyReport { report, updates })))
    })
    .await??;
    let mut undone = undone;
    if let (Some(undone), Some(remote)) = (&mut undone, &remote) {
        let failed = undo_remote(remote, undone).await;
        if !failed.is_empty() {
            let journals = app.state::<JournalStore>().inner().clone();
            let root = root.clone();
            match blocking(move || journals.retain_remote(&root, failed)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    log::warn!(
                        "could not retain failed remote undo entries: {:?}",
                        err.code()
                    );
                }
                Err(err) => {
                    log::warn!(
                        "could not retain failed remote undo entries: {:?}",
                        err.code
                    );
                }
            }
        }
    }
    if let Some(undone) = &undone {
        update_photos(&state, &root, &undone.updates);
        log::info!(
            "undone: {} restored, {} removed, {} changed since, {} failed",
            undone.report.restored,
            undone.report.removed,
            undone.report.changed_since.len(),
            undone.report.failed.len()
        );
    }
    Ok(undone)
}

/// How many positions are written to Immich at the same time.
const PARALLEL_WRITES: usize = 4;

/// Writes the decided positions to Immich, a few at a time, with progress and cancel, and
/// records the run for undo.
async fn apply_remote(
    app: &AppHandle,
    state: &AppState,
    snapshot: Snapshot,
    remote: Arc<Remote>,
    fallback: Option<i32>,
    overwrite: bool,
    on_progress: Channel<ApplyProgress>,
) -> CmdResult<ApplyReport> {
    let snapshot = Arc::new(snapshot);
    let deciding = Arc::clone(&snapshot);
    let mut results = blocking(move || {
        deciding.run(
            fallback,
            &deciding.options(overwrite, true, None),
            Control::default(),
        )
    })
    .await?;

    // (index into the results, what to write)
    let queue: VecDeque<(usize, RemoteEntry)> = results
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let Outcome::Tagged { assignment, .. } = &r.outcome else {
                return None;
            };
            let photo = &snapshot.photos[i];
            let PhotoRef::Immich { asset, name, .. } = &photo.source else {
                return None;
            };
            let entry = RemoteEntry {
                photo: photo.id.clone(),
                asset: asset.clone(),
                name: name.clone(),
                before: photo.known_position(),
                after: assignment.pos,
            };
            Some((i, entry))
        })
        .collect();
    let journals = app.state::<JournalStore>().inner().clone();
    // Every write is noted before it is made, so a run cut short can be undone; without notes
    // nothing is written.
    let notes = {
        let (journals, root) = (journals.clone(), snapshot.root.clone());
        Arc::new(blocking(move || journals.begin(&root)).await??)
    };
    let progress = Arc::new(Progress::new(queue.len(), on_progress));
    let queue = Arc::new(Mutex::new(queue));
    let written = Arc::new(Mutex::new(Vec::new()));
    let workers: Vec<_> = (0..PARALLEL_WRITES)
        .map(|_| {
            let (queue, written, progress, remote, notes) = (
                Arc::clone(&queue),
                Arc::clone(&written),
                Arc::clone(&progress),
                Arc::clone(&remote),
                Arc::clone(&notes),
            );
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    if handle
                        .state::<AppState>()
                        .cancel_apply
                        .load(Ordering::Relaxed)
                    {
                        return;
                    }
                    let Some((i, entry)) = queue.lock().map(|mut q| q.pop_front()).unwrap_or(None)
                    else {
                        return;
                    };
                    let result = match notes.note_remote(&entry) {
                        Ok(()) => {
                            let (connection, key) = (&remote.connection, &remote.key);
                            immich::set_position(connection, key, &entry.asset, &entry.after).await
                        }
                        Err(err) => Err(err),
                    };
                    progress.finished(Path::new(&entry.name));
                    if let Ok(mut written) = written.lock() {
                        written.push((i, entry, result));
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        worker
            .await
            .map_err(|e| ErrorPayload::internal(e.to_string()))?;
    }

    let written = std::mem::take(
        &mut *written
            .lock()
            .map_err(|_| ErrorPayload::internal("poisoned"))?,
    );
    let mut entries = Vec::new();
    let mut done = vec![false; results.len()];
    for (i, entry, result) in written {
        done[i] = true;
        match result {
            Ok(()) => entries.push(entry),
            Err(err) => results[i].outcome = Outcome::Failed { error: err.into() },
        }
    }
    // What the queue still held when the run was cancelled.
    for (i, r) in results.iter_mut().enumerate() {
        if matches!(r.outcome, Outcome::Tagged { .. }) && !done[i] {
            r.outcome = Outcome::Cancelled;
        }
    }

    let updates: Vec<PhotoUpdate> = entries
        .iter()
        .map(|e| PhotoUpdate {
            id: e.photo.clone(),
            sidecar_gps: Some(e.after),
        })
        .collect();
    let notes = Arc::try_unwrap(notes)
        .map_err(|_| ErrorPayload::internal("a writer still holds the notes"))?;
    let journal_error = blocking(move || journals.finish_remote(notes, entries))
        .await?
        .err()
        .map(|err| {
            log::warn!(
                "could not record the run, it cannot be undone: {:?}",
                err.code()
            );
            ErrorPayload::from(err)
        });
    update_photos(state, &snapshot.root, &updates);
    let summary = TagSummary::of(&results);
    log::info!("written to Immich: {summary:?}");
    Ok(ApplyReport {
        results,
        summary,
        updates,
        journal_error,
    })
}

/// Takes back positions written to Immich: puts the earlier one back where Immich still has
/// what the run wrote. Immich cannot remove a position, so photos without one before keep it.
/// Returns any entries that failed so they can be kept in the journal for a later retry.
async fn undo_remote(remote: &Remote, undone: &mut UndoApplyReport) -> Vec<RemoteEntry> {
    let report = &mut undone.report;
    let mut failed_entries = Vec::new();
    for entry in std::mem::take(&mut report.remote).into_iter().rev() {
        let now = immich::position(&remote.connection, &remote.key, &entry.asset).await;
        let outcome = match now {
            // Noted by a run cut short, but never written.
            Ok(now) if !entry.unchanged(now.as_ref()) && entry.never_written(now.as_ref()) => {
                continue;
            }
            Ok(now) if entry.unchanged(now.as_ref()) => match entry.before {
                Some(before) => {
                    immich::set_position(&remote.connection, &remote.key, &entry.asset, &before)
                        .await
                        .map(|()| {
                            report.restored += 1;
                            Some(before)
                        })
                }
                None => {
                    report.kept += 1;
                    Ok(Some(entry.after))
                }
            },
            Ok(now) => {
                report.changed_since.push(PathBuf::from(&entry.name));
                Ok(now)
            }
            Err(err) => Err(err),
        };
        match outcome {
            Ok(position) => {
                undone.updates.push(PhotoUpdate {
                    id: entry.photo.clone(),
                    sidecar_gps: position,
                });
                report.photos.push(entry.photo);
            }
            Err(err) => {
                report.failed.push(UndoFailure {
                    path: PathBuf::from(&entry.name),
                    error: err.into(),
                });
                report.photos.push(entry.photo.clone());
                failed_entries.push(entry);
            }
        }
    }
    failed_entries.reverse();
    failed_entries
}

/// Keeps the workspace's photos in step with their sidecars, if the folder is still open.
fn update_photos(state: &AppState, root: &Path, updates: &[PhotoUpdate]) {
    let mut ws = state.workspace();
    if ws.root.as_deref() != Some(root) {
        return;
    }
    let by_id: BTreeMap<&PhotoId, Option<GeoPoint>> =
        updates.iter().map(|u| (&u.id, u.sidecar_gps)).collect();
    for photo in &mut ws.photos {
        if let Some(gps) = by_id.get(&photo.id) {
            photo.sidecar_gps = *gps;
        }
    }
}

/// Marks a run as active for its lifetime; refuses a second one.
struct Running<'a>(&'a AtomicBool);

impl<'a> Running<'a> {
    fn start(state: &'a AppState) -> CmdResult<Self> {
        if state.applying.swap(true, Ordering::AcqRel) {
            return Err(CoreError::InvalidInput {
                field: "apply",
                reason: "already writing".into(),
            }
            .into());
        }
        Ok(Running(&state.applying))
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Counts finished photos and sends progress, throttled, from the worker threads.
struct Progress {
    total: usize,
    done: AtomicUsize,
    last_sent: Mutex<Instant>,
    channel: Channel<ApplyProgress>,
}

impl Progress {
    fn new(total: usize, channel: Channel<ApplyProgress>) -> Self {
        Progress {
            total,
            done: AtomicUsize::new(0),
            last_sent: Mutex::new(Instant::now()),
            channel,
        }
    }

    fn finished(&self, path: &Path) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        let Ok(mut last) = self.last_sent.try_lock() else {
            return; // another thread is sending right now
        };
        if done < self.total && last.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        *last = Instant::now();
        let message = ApplyProgress {
            done: count(done),
            total: count(self.total),
            current: crate::tracks::file_name(path),
        };
        if let Err(err) = self.channel.send(message) {
            log::debug!("progress not delivered: {err}");
        }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
