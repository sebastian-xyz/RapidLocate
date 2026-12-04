//! Place names offline: the GeoNames files, downloaded once when the
//! user asks for them, kept in the app data folder and loaded in the background. Nothing about
//! the photos is sent: the download is the same for everyone.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::background::{CmdResult, blocking};
use jiff::Timestamp;
use rapidlocate_core::geonames::{self, Gazetteer};
use rapidlocate_core::{CoreError, ErrorPayload};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use ts_rs::TS;

/// The place names: where their files live, and the index once loaded.
#[derive(Debug)]
pub struct PlaceData {
    dir: PathBuf,
    loaded: Mutex<Option<Arc<Gazetteer>>>,
    /// A download is running; a second one waits for nothing and is refused.
    downloading: Mutex<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PlaceDataStatus {
    /// Loaded and ready to use.
    pub ready: bool,
    pub places: u32,
    pub downloaded_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct DownloadProgress {
    #[ts(type = "number")]
    pub done: u64,
    /// Unknown until the server says.
    #[ts(type = "number | null")]
    pub total: Option<u64>,
}

impl PlaceData {
    pub fn new(dir: PathBuf) -> Self {
        PlaceData {
            dir,
            loaded: Mutex::new(None),
            downloading: Mutex::new(false),
        }
    }

    /// The index, if loaded.
    pub fn loaded(&self) -> Option<Arc<Gazetteer>> {
        self.loaded.lock().ok().and_then(|l| l.clone())
    }

    /// Loads the files if they are there; for the start of the app, off the main thread.
    pub fn load(&self) {
        if !self.dir.join(geonames::CITIES_FILE).exists() {
            return;
        }
        match Gazetteer::load(&self.dir) {
            Ok(g) => {
                log::info!("place names: {} places", g.len());
                if let Ok(mut loaded) = self.loaded.lock() {
                    *loaded = Some(Arc::new(g));
                }
            }
            Err(err) => log::warn!("place names not loaded: {:?}", err.code()),
        }
    }

    fn status(&self) -> PlaceDataStatus {
        let loaded = self.loaded();
        let downloaded_at = std::fs::metadata(self.dir.join(geonames::CITIES_FILE))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| Timestamp::try_from(t).ok());
        PlaceDataStatus {
            ready: loaded.is_some(),
            places: loaded.map_or(0, |g| u32::try_from(g.len()).unwrap_or(u32::MAX)),
            downloaded_at,
        }
    }
}

#[tauri::command]
pub fn place_data_status(data: State<'_, PlaceData>) -> PlaceDataStatus {
    data.status()
}

/// Downloads the GeoNames files (some 11 MB), checks that they load, and keeps them.
#[tauri::command]
pub async fn download_place_data(
    app: AppHandle,
    on_progress: Channel<DownloadProgress>,
) -> CmdResult<PlaceDataStatus> {
    let data = app.state::<PlaceData>();
    {
        let mut running = data
            .downloading
            .lock()
            .map_err(|_| ErrorPayload::internal("lock"))?;
        if *running {
            return Err(CoreError::InvalidInput {
                field: "places",
                reason: "already downloading".into(),
            }
            .into());
        }
        *running = true;
    }
    let result = download(&data.dir, &on_progress).await;
    if let Ok(mut running) = data.downloading.lock() {
        *running = false;
    }
    result?;
    let handle = app.clone();
    blocking(move || handle.state::<PlaceData>().load()).await?;
    let status = data.status();
    if !status.ready {
        // The files arrived but do not load: do not keep them.
        let _ = std::fs::remove_dir_all(&data.dir);
        return Err(CoreError::ServiceUnavailable {
            service: "GeoNames",
            detail: "the downloaded files could not be read".into(),
        }
        .into());
    }
    Ok(status)
}

/// Forgets the place names and their files.
#[tauri::command]
pub fn delete_place_data(data: State<'_, PlaceData>) -> CmdResult<PlaceDataStatus> {
    if let Ok(mut loaded) = data.loaded.lock() {
        *loaded = None;
    }
    match std::fs::remove_dir_all(&data.dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(CoreError::from_io(&data.dir, e).into()),
    }
    Ok(data.status())
}

/// Fetches the three files into a fresh folder next to `dir`, then puts it in place.
async fn download(dir: &Path, progress: &Channel<DownloadProgress>) -> Result<(), ErrorPayload> {
    let internal = |e: &dyn std::fmt::Display| ErrorPayload::internal(e.to_string());
    let client = crate::http::client(Duration::from_secs(600)).map_err(|e| internal(&e))?;
    let staging = dir.with_extension("download");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| CoreError::from_io(&staging, e))?;
    let files = [
        (geonames::CITIES_FILE, geonames::MAX_ZIP_BYTES),
        (geonames::ADMIN1_FILE, geonames::MAX_TEXT_BYTES),
        (geonames::COUNTRIES_FILE, geonames::MAX_TEXT_BYTES),
    ];
    for (name, limit) in files {
        let bytes = fetch(&client, name, limit, progress).await;
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(err.into());
            }
        };
        let path = staging.join(name);
        std::fs::write(&path, bytes).map_err(|e| CoreError::from_io(&path, e))?;
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&staging, dir).map_err(|e| CoreError::from_io(dir, e))?;
    log::info!("place names downloaded");
    Ok(())
}

async fn fetch(
    client: &reqwest::Client,
    name: &str,
    limit: u64,
    progress: &Channel<DownloadProgress>,
) -> Result<Vec<u8>, CoreError> {
    let unavailable = |detail: String| CoreError::ServiceUnavailable {
        service: "GeoNames",
        detail,
    };
    let mut response = client
        .get(format!("{}{name}", geonames::DOWNLOAD_BASE))
        .send()
        .await
        .map_err(|e| unavailable(e.to_string()))?;
    if !response.status().is_success() {
        return Err(unavailable(format!(
            "server answered {}",
            response.status()
        )));
    }
    let total = response.content_length();
    if total.is_some_and(|t| t > limit) {
        return Err(unavailable(format!("{name} is larger than expected")));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(total.unwrap_or(0)).unwrap_or(0));
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| unavailable(e.to_string()))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > limit {
            return Err(unavailable(format!("{name} is larger than expected")));
        }
        // About four updates a megabyte are plenty.
        let step = 256 * 1024;
        if name == geonames::CITIES_FILE && (bytes.len() - chunk.len()) / step != bytes.len() / step
        {
            let _ = progress.send(DownloadProgress {
                done: bytes.len() as u64,
                total,
            });
        }
    }
    Ok(bytes)
}
