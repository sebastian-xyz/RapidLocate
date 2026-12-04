//! Setting up online services: connect (check URL, certificate and key), list, remove, and use
//! one as a track source. Keys go to the keychain, the rest to the settings.

use rapidlocate_core::CoreError;
use rapidlocate_core::model::SourceKind;
use rapidlocate_core::services::{self, Connection, ServiceConfig, ServiceKind, immich};
use tauri::{AppHandle, State};

use crate::background::CmdResult;
use crate::state::AppState;
use crate::tracks::{self, TrackView};
use crate::{secrets, settings, sources};

#[tauri::command]
pub fn list_services(app: AppHandle) -> Vec<ServiceConfig> {
    settings::load_services(&app)
}

/// Checks the address, the certificate and the key, then keeps the connection. An unknown
/// certificate fails with `untrustedCertificate` and its fingerprint; calling again with that
/// fingerprint in `pinned_certificate` accepts exactly this certificate.
#[tauri::command]
pub async fn connect_service(
    app: AppHandle,
    kind: ServiceKind,
    url: String,
    key: String,
    pinned_certificate: Option<String>,
) -> CmdResult<ServiceConfig> {
    let key = key.trim();
    if key.is_empty() {
        return Err(CoreError::InvalidInput {
            field: "key",
            reason: "empty".into(),
        }
        .into());
    }
    let url = match services::check_url(&url) {
        Ok(url) => url,
        Err(err) => {
            log::warn!("{} URL rejected: {:?}", kind.name(), err.code());
            return Err(err.into());
        }
    };
    let config = ServiceConfig {
        id: new_id(kind),
        kind,
        url: url.to_string(),
        pinned_certificate,
        devices: Vec::new(),
    };
    let connection = match Connection::new(&config) {
        Ok(conn) => conn,
        Err(err) => {
            log::warn!("{} client setup failed: {:?}", kind.name(), err.code());
            return Err(err.into());
        }
    };
    if let Err(err) = services::check(&connection, key).await {
        log::warn!("{} check failed: {:?}", kind.name(), err.code());
        return Err(err.into());
    }
    if let Err(err) = secrets::save_async(&config.id, key).await {
        log::warn!("{} keychain save failed: {:?}", kind.name(), err.code());
        return Err(err.into());
    }
    let mut list = settings::load_services(&app);
    list.push(config.clone());
    if let Err(err) = settings::save_services(&app, &list) {
        let _ = secrets::delete(&config.id);
        return Err(err);
    }
    log::info!("{} connected", kind.name());
    Ok(config)
}

/// Forgets a connection and its key.
#[tauri::command]
pub fn remove_service(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<ServiceConfig>> {
    secrets::delete(&id)?;
    let mut list = settings::load_services(&app);
    list.retain(|s| s.id != id);
    settings::save_services(&app, &list)?;
    // Drop any in-memory remote key if an Immich collection from this service is open.
    let mut ws = state.workspace();
    if ws.remote.as_ref().is_some_and(|r| r.config.id == id) {
        ws.remote = None;
    }
    Ok(list)
}

/// Adds a connected service to the track; its points for the photos' time range are loaded.
#[tauri::command]
pub async fn add_service_source(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<TrackView> {
    let config = sources::service_config(&app, &id)?;
    let source = SourceKind::Service {
        label: label(&config),
        service: config.kind,
        id: config.id,
    };
    tracks::add_sources(&app, &state, vec![source]).await
}

/// Immich: the devices with photos (with position and time zone) in the time range of the
/// open folder, to choose which ones count as track.
#[tauri::command]
pub async fn service_devices(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<Vec<immich::Device>> {
    let config = sources::service_config(&app, &id)?;
    let range = services::photo_time_range(&state.workspace().photos);
    let Some((start, end)) = range else {
        return Ok(Vec::new());
    };
    let key = secrets::load_async(&config.id).await?;
    let photos = immich::fetch_photos(&Connection::new(&config)?, &key, start, end).await?;
    Ok(immich::devices(&photos))
}

/// Immich: keeps which devices count (none = all) and loads the track again if the
/// connection is one of its sources.
#[tauri::command]
pub async fn set_service_devices(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    devices: Vec<String>,
) -> CmdResult<Option<TrackView>> {
    let mut list = settings::load_services(&app);
    let config = list
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or(CoreError::InvalidInput {
            field: "service",
            reason: "not set up".into(),
        })?;
    config.devices = devices;
    settings::save_services(&app, &list)?;
    let key = format!("service:{id}");
    let used = state.workspace().sources.iter().any(|s| s.key() == key);
    if !used {
        return Ok(None);
    }
    tracks::add_sources(&app, &state, Vec::new())
        .await
        .map(Some)
}

/// "Dawarich · home.example.org"
fn label(config: &ServiceConfig) -> String {
    let host = reqwest::Url::parse(&config.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| config.url.clone());
    format!("{} · {host}", config.kind.name())
}

/// A new id, e.g. `dawarich-18c3f2a9b4e0`: unique among this user's connections, and the
/// keychain entry's account name. It says nothing about the server.
fn new_id(kind: ServiceKind) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    format!("{}-{now:x}", kind.name().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_the_service_and_host_and_ids_differ() {
        let config = ServiceConfig {
            id: new_id(ServiceKind::Dawarich),
            kind: ServiceKind::Dawarich,
            url: "https://maps.example.org:8443/".into(),
            pinned_certificate: None,
            devices: Vec::new(),
        };
        assert_eq!(label(&config), "Dawarich · maps.example.org");
        assert!(config.id.starts_with("dawarich-"));
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert_ne!(config.id, new_id(ServiceKind::Dawarich));
    }
}
