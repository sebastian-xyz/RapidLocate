//! ExifTool for writing into image files: found once and kept, or chosen by
//! the user; the setting `exiftoolPath` wins over the search.

use std::sync::Mutex;

use rapidlocate_core::ErrorPayload;
use rapidlocate_core::embed::Exiftool;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::DialogExt;

use crate::background::{blocking, choose_file};
use crate::settings;

/// The ExifTool found, once looked for (`None` inside: not found).
#[derive(Default)]
pub struct ExiftoolCache(Mutex<Option<Option<Exiftool>>>);

impl ExiftoolCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Option<Exiftool>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The ExifTool to use, looked for on first use (it starts Perl once, some 100 ms).
pub fn current<R: Runtime>(app: &AppHandle<R>) -> Option<Exiftool> {
    let cache = app.state::<ExiftoolCache>();
    if let Some(found) = cache.lock().clone() {
        return found;
    }
    let configured = settings::load_settings(app).exiftool_path;
    let found = Exiftool::find(configured.as_deref());
    *cache.lock() = Some(found.clone());
    found
}

/// The ExifTool in use, if any.
#[tauri::command(async)]
pub fn exiftool_status(app: AppHandle) -> Option<Exiftool> {
    current(&app)
}

/// Lets the user point to ExifTool; it is checked before it is kept. `None`: cancelled.
#[tauri::command]
pub async fn choose_exiftool(app: AppHandle) -> Result<Option<Exiftool>, ErrorPayload> {
    let Some(path) = choose_file(app.dialog().file()).await? else {
        return Ok(None);
    };
    let tool = blocking(move || Exiftool::at(&path)).await??;
    let mut settings = settings::load_settings(&app);
    settings.exiftool_path = Some(tool.path.clone());
    settings::save_settings(&app, &settings)?;
    *app.state::<ExiftoolCache>().lock() = Some(Some(tool.clone()));
    Ok(Some(tool))
}
