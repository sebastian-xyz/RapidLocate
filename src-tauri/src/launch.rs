//! Opening RapidLocate on a folder or on photos from outside: `rapidlocate-app <folder>` or
//! `rapidlocate-app <photo>…`, as RapidReady's "Open in RapidLocate" does. A
//! second start hands its arguments to the running window. What is passed counts as chosen
//! by the user, like a folder dropped onto the window.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use ts_rs::TS;

use crate::state::AppState;

/// Event with a [`Launch`] for the running window.
pub const LAUNCH_EVENT: &str = "launch";

/// A folder to open, and photos in it to select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Launch {
    pub folder: PathBuf,
    /// Photos given by path, all inside `folder`.
    pub select: Vec<PathBuf>,
}

/// The launch of this start, until the window has taken it.
#[derive(Default)]
pub struct PendingLaunch(Mutex<Option<Launch>>);

/// What `args` (without the program itself) ask to open, relative to `cwd`. Options and
/// paths that do not exist are skipped; the first folder wins, else the folder of the first
/// photo, with the given photos in it to select.
pub fn parse(args: &[String], cwd: &Path) -> Option<Launch> {
    let paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-')) // e.g. macOS's -psn_…
        .map(|a| cwd.join(a))
        .filter(|p| !p.components().any(|c| c == Component::ParentDir))
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    if let Some(folder) = paths.iter().find(|p| p.is_dir()) {
        return Some(Launch {
            folder: folder.clone(),
            select: Vec::new(),
        });
    }
    let first = paths.iter().find(|p| p.is_file())?;
    let folder = first.parent()?.to_path_buf();
    let select = paths
        .iter()
        .filter(|p| p.is_file() && p.parent() == Some(folder.as_path()))
        .cloned()
        .collect();
    Some(Launch { folder, select })
}

/// Lets the window open `launch.folder` and keeps it for the window to take.
pub fn start<R: Runtime>(app: &AppHandle<R>, launch: Launch) {
    app.state::<AppState>()
        .set_dropped(vec![launch.folder.clone()]);
    *lock(&app.state::<PendingLaunch>()) = Some(launch);
}

/// A second start: the running window opens what it was given.
pub fn again<R: Runtime>(app: &AppHandle<R>, args: &[String], cwd: &str) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    if let Some(launch) = parse(args.get(1..).unwrap_or_default(), Path::new(cwd)) {
        app.state::<AppState>()
            .set_dropped(vec![launch.folder.clone()]);
        let _ = app.emit(LAUNCH_EVENT, launch);
    }
}

/// The launch of this start, once; `None` afterwards or when started without one.
#[tauri::command]
pub fn take_launch(pending: State<'_, PendingLaunch>) -> Option<Launch> {
    lock(&pending).take()
}

fn lock(pending: &PendingLaunch) -> std::sync::MutexGuard<'_, Option<Launch>> {
    pending
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_or_the_folder_of_photos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("trip")).unwrap();
        for name in ["a.jpg", "b.jpg"] {
            std::fs::write(root.join("trip").join(name), b"x").unwrap();
        }
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        let folder = parse(&args(&["-psn_0_123", "trip"]), &root).unwrap();
        assert_eq!(folder.folder, root.join("trip"));
        assert!(folder.select.is_empty());

        let photos = parse(&args(&["trip/a.jpg", "trip/b.jpg", "missing.jpg"]), &root).unwrap();
        assert_eq!(photos.folder, root.join("trip"));
        assert_eq!(
            photos.select,
            [root.join("trip/a.jpg"), root.join("trip/b.jpg")]
        );

        assert_eq!(parse(&args(&["missing", "--flag"]), &root), None);
        assert_eq!(parse(&args(&["trip/../trip"]), &root), None, "no `..`");
    }
}
