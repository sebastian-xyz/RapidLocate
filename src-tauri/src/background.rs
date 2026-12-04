//! Work that must not hold up the main thread, which also drives the window: blocking calls
//! and the native file dialogs, run on the blocking thread pool.

use std::path::PathBuf;

use rapidlocate_core::ErrorPayload;
use tauri::Runtime;
use tauri_plugin_dialog::{FileDialogBuilder, FilePath};

/// The result of a command: errors cross the IPC as codes with parameters.
pub type CmdResult<T> = Result<T, ErrorPayload>;

/// Runs `work` on the blocking thread pool.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| ErrorPayload::internal(e.to_string()))
}

/// Shows the native folder dialog; `None` if the user cancelled.
pub async fn choose_folder<R: Runtime>(dialog: FileDialogBuilder<R>) -> CmdResult<Option<PathBuf>> {
    blocking(move || dialog.blocking_pick_folder())
        .await?
        .map(into_path)
        .transpose()
}

/// Shows the native file dialog for one file; `None` if the user cancelled.
pub async fn choose_file<R: Runtime>(dialog: FileDialogBuilder<R>) -> CmdResult<Option<PathBuf>> {
    blocking(move || dialog.blocking_pick_file())
        .await?
        .map(into_path)
        .transpose()
}

/// Shows the native file dialog for several files; `None` if the user cancelled.
pub async fn choose_files<R: Runtime>(
    dialog: FileDialogBuilder<R>,
) -> CmdResult<Option<Vec<PathBuf>>> {
    blocking(move || dialog.blocking_pick_files())
        .await?
        .map(|files| files.into_iter().map(into_path).collect())
        .transpose()
}

fn into_path(file: FilePath) -> CmdResult<PathBuf> {
    file.into_path()
        .map_err(|e| ErrorPayload::internal(e.to_string()))
}
