//! Tauri commands. Each is a thin call into `rapidlocate-core`.
//!
//! Convention: fallible commands return `Result<T, ErrorPayload>`, so the frontend
//! receives a translatable code instead of a sentence.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rapidlocate_core::scan::{self, ScanOptions, ScanResult};
use rapidlocate_core::{CoreError, CoreInfo};
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use ts_rs::TS;

use rapidlocate_core::journal::JournalStore;
use rapidlocate_core::session::SessionStore;
use tauri::Manager;

use crate::background::{CmdResult, blocking, choose_folder};
use crate::session::{self, Restored};
use crate::settings::{self, AppSettings, RecentFolder};
use crate::state::{AppState, Workspace};

/// A folder that was opened: its photos and the files that could not be read.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct OpenedFolder {
    pub root: PathBuf,
    pub name: String,
    pub scan: ScanResult,
    /// Tracks, positions and clock shift from the last time this folder was open.
    pub restored: Restored,
}

#[tauri::command]
pub fn core_info() -> CoreInfo {
    rapidlocate_core::core_info()
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> AppSettings {
    settings::load_settings(&app)
}

/// Saves what the settings screen changed. The ExifTool path is not among it: the webview
/// must not choose a program to run, so only the native dialog sets it ([`choose_exiftool`]).
///
/// [`choose_exiftool`]: crate::exiftool::choose_exiftool
#[tauri::command]
pub fn save_settings(app: AppHandle, mut settings: AppSettings) -> CmdResult<AppSettings> {
    settings.validate()?;
    settings.exiftool_path = settings::load_settings(&app).exiftool_path;
    settings.complete_places();
    settings::save_settings(&app, &settings)?;
    Ok(settings)
}

#[tauri::command]
pub fn recent_folders(app: AppHandle) -> Vec<RecentFolder> {
    settings::load_recent(&app)
}

#[tauri::command]
pub fn forget_recent_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
) -> CmdResult<Vec<RecentFolder>> {
    let mut list = settings::load_recent(&app);
    let before = list.len();
    list.retain(|r| r.path != path);
    if list.len() == before {
        return Ok(list);
    }
    // Never delete an open folder's session/journal while a write run is in progress.
    if state.applying.load(std::sync::atomic::Ordering::Acquire)
        && state.workspace().root.as_deref() == Some(path.as_path())
    {
        return Err(CoreError::InvalidInput {
            field: "folder",
            reason: "cannot forget a folder while writing".into(),
        }
        .into());
    }
    settings::save_recent(&app, &list)?;
    // Forgetting a folder also forgets what was placed there.
    app.state::<SessionStore>().delete(&path)?;
    app.state::<JournalStore>().delete(&path)?;
    Ok(list)
}

/// Shows the native folder dialog starting in the parent of the most recently opened local
/// folder; `None` if the user cancelled.
#[tauri::command]
pub async fn pick_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<Option<OpenedFolder>> {
    let recent = settings::load_recent(&app);
    let current = {
        let ws = state.workspace();
        ws.remote.is_none().then(|| ws.root.clone()).flatten()
    };
    let start_dir = blocking(move || start_directory(current.as_deref(), &recent)).await?;
    let mut dialog = app.dialog().file();
    if let Some(dir) = start_dir {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = choose_folder(dialog).await? else {
        return Ok(None);
    };
    open(&app, &state, path).await.map(Some)
}

/// Starting directory for the folder picker: the existing parent directory of the currently
/// open local folder or the most recently opened local folder (skipping Immich entries and
/// unmounted paths).
fn start_directory(current: Option<&Path>, recent: &[RecentFolder]) -> Option<PathBuf> {
    let local_recent = recent
        .iter()
        .filter(|r| r.immich.is_none())
        .map(|r| r.path.as_path());
    current.into_iter().chain(local_recent).find_map(|path| {
        let candidate = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            None => path,
            _ => return None,
        };
        candidate.is_dir().then(|| candidate.to_path_buf())
    })
}

/// Opens a folder the user dropped onto the window or opened before (recent list).
/// Any other path is refused: the webview cannot widen its own access.
#[tauri::command]
pub async fn open_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
) -> CmdResult<OpenedFolder> {
    if !state.was_dropped(&path) && !settings::is_recent(&app, &path) {
        log::warn!("refused to open a folder the user did not choose");
        return Err(CoreError::InvalidInput {
            field: "folder",
            reason: "not chosen by the user".into(),
        }
        .into());
    }
    open(&app, &state, path).await
}

async fn open(app: &AppHandle, state: &AppState, root: PathBuf) -> CmdResult<OpenedFolder> {
    if let Some(collection) = settings::load_recent(app)
        .into_iter()
        .find(|r| r.path == root)
        .and_then(|r| r.immich)
    {
        return crate::library::open(app, state, collection).await;
    }
    let options = ScanOptions {
        recursive: settings::load_settings(app).recursive,
    };
    let scan_root = root.clone();
    let scan = blocking(move || scan::scan_folder(&scan_root, options)).await??;
    state.allow(&root);
    let name = folder_name(&root);
    open_photos(
        app,
        state,
        Opening {
            root,
            name,
            scan,
            remote: None,
            immich: None,
        },
    )
    .await
}

/// What is being opened: a folder's scan, or photos from Immich.
pub struct Opening {
    pub root: PathBuf,
    pub name: String,
    pub scan: ScanResult,
    pub remote: Option<std::sync::Arc<crate::state::Remote>>,
    pub immich: Option<rapidlocate_core::services::immich::Collection>,
}

/// Sets up the workspace for opened photos: resumes the session, reads its track sources
/// and remembers the opening in the recent list.
pub async fn open_photos(
    app: &AppHandle,
    state: &AppState,
    opening: Opening,
) -> CmdResult<OpenedFolder> {
    if state.applying.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CoreError::InvalidInput {
            field: "apply",
            reason: "cannot open another folder while writing".into(),
        }
        .into());
    }
    let Opening {
        root,
        name,
        scan,
        remote,
        immich,
    } = opening;
    let store = app.state::<SessionStore>().inner().clone();
    let session_root = root.clone();
    let (mut ws, sources) = blocking(move || {
        let mut ws = Workspace::default();
        let sources = session::resume(&store, &mut ws, session_root);
        (ws, sources)
    })
    .await?;
    // Track files may be large and services slow: read before taking the workspace lock.
    let read = crate::sources::read(app, &sources, &scan.photos).await;
    let processing = settings::load_settings(app).track;
    let (ws, restored) = blocking(move || {
        let restored = session::finish_restore(&mut ws, read, &processing);
        (ws, restored)
    })
    .await?;
    *state.workspace() = Workspace {
        photos: scan.photos.clone(),
        remote,
        ..ws
    };

    let entry = RecentFolder {
        path: root.clone(),
        name: name.clone(),
        photos: count(scan.photos.len()),
        without_gps: count(
            scan.photos
                .iter()
                .filter(|p| p.known_position().is_none())
                .count(),
        ),
        opened_at: Timestamp::now(),
        immich,
    };
    let recent = settings::remember(settings::load_recent(app), entry);
    if let Err(err) = settings::save_recent(app, &recent) {
        log::warn!("could not save recent folders: {:?}", err.code); // opening still worked
    }
    log::info!(
        "opened: {} photos, {} unreadable",
        scan.photos.len(),
        scan.failures.len()
    );
    Ok(OpenedFolder {
        root,
        name,
        scan,
        restored,
    })
}

fn folder_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapidlocate_core::services::immich::{Collection, Selection};

    fn recent_local(path: PathBuf) -> RecentFolder {
        RecentFolder {
            path,
            name: "folder".into(),
            photos: 1,
            without_gps: 0,
            opened_at: Timestamp::now(),
            immich: None,
        }
    }

    fn recent_immich() -> RecentFolder {
        RecentFolder {
            path: PathBuf::from("immich:album:1"),
            name: "Album".into(),
            photos: 1,
            without_gps: 0,
            opened_at: Timestamp::now(),
            immich: Some(Collection {
                service: "immich-1".into(),
                selection: Selection::Album {
                    id: "1".into(),
                    name: "Album".into(),
                },
                without_position: false,
                skip_track_devices: false,
            }),
        }
    }

    #[test]
    fn folder_dialog_starts_in_parent_of_most_recent_local_folder() {
        let dir = tempfile::tempdir().unwrap();
        let trips = dir.path().join("Trips");
        let lisbon = trips.join("Lisbon");
        std::fs::create_dir_all(&lisbon).unwrap();

        // Immich entries are skipped; the most recent local folder's parent is used.
        let recent = vec![recent_immich(), recent_local(lisbon.clone())];
        assert_eq!(start_directory(None, &recent), Some(trips.clone()));

        // A currently open local folder takes precedence.
        let other_parent = dir.path().join("Work");
        let other = other_parent.join("Shoot");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(
            start_directory(Some(&other), &recent),
            Some(other_parent.clone())
        );

        // Missing parents (e.g. ejected drive) fall through to the next existing one, or None.
        let gone = dir.path().join("Ejected").join("DCIM");
        let recent_with_gone = vec![recent_local(gone.clone()), recent_local(lisbon)];
        assert_eq!(start_directory(None, &recent_with_gone), Some(trips));
        assert_eq!(start_directory(None, &[recent_local(gone)]), None);
        assert_eq!(start_directory(None, &[]), None);
    }
}
