//! Photos from Immich as the counterpart of a folder: choose an album or a time range,
//! open its photos, show their previews. Writing them back is in [`crate::apply`].

use std::sync::Arc;

use rapidlocate_core::CoreError;
use rapidlocate_core::scan::ScanResult;
use rapidlocate_core::services::immich::{self, Album, Collection};
use rapidlocate_core::services::{Connection, ServiceKind};
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager, State};

use crate::background::CmdResult;
use crate::commands::{OpenedFolder, Opening, open_photos};
use crate::state::{AppState, Remote};
use crate::{secrets, sources};

/// The Immich connection `id` with its key, ready to use.
async fn connect(app: &AppHandle, id: &str) -> Result<Remote, CoreError> {
    let config = sources::service_config(app, id)?;
    if config.kind != ServiceKind::Immich {
        return Err(CoreError::InvalidInput {
            field: "service",
            reason: "not an Immich connection".into(),
        });
    }
    let key = secrets::load_async(&config.id).await?;
    let connection = Connection::new(&config)?;
    Ok(Remote {
        config,
        key,
        connection,
    })
}

/// The albums of an Immich connection, to open one.
#[tauri::command]
pub async fn immich_albums(app: AppHandle, id: String) -> CmdResult<Vec<Album>> {
    let remote = connect(&app, &id).await?;
    Ok(immich::albums(&remote.connection, &remote.key).await?)
}

/// Opens an album or a time range from Immich, like a folder.
#[tauri::command]
pub async fn open_immich(
    app: AppHandle,
    state: State<'_, AppState>,
    collection: Collection,
) -> CmdResult<OpenedFolder> {
    open(&app, &state, collection).await
}

pub async fn open(
    app: &AppHandle,
    state: &AppState,
    collection: Collection,
) -> CmdResult<OpenedFolder> {
    let remote = connect(app, &collection.service).await?;
    let photos = immich::collection_photos(
        &remote.connection,
        &remote.key,
        &collection,
        &remote.config.devices,
    )
    .await?;
    log::info!("Immich: {} photos to place", photos.len());
    open_photos(
        app,
        state,
        Opening {
            root: collection.root(),
            name: collection.name(),
            scan: ScanResult {
                photos,
                failures: Vec::new(),
            },
            remote: Some(Arc::new(remote)),
            immich: Some(collection),
        },
    )
    .await
}

/// `immich://localhost/<asset id>?size=256`: a preview of a photo of the open Immich
/// collection, fetched with the connection's key. Other assets are refused.
pub async fn preview(app: &AppHandle, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let asset = request.uri().path().trim_start_matches('/').to_string();
    let large = request
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("size=")))
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|size| size > 256);
    let remote = {
        let state = app.state::<AppState>();
        let ws = state.workspace();
        let open = ws.photos.iter().any(|p| {
            matches!(&p.source, rapidlocate_core::model::PhotoRef::Immich { asset: a, .. } if *a == asset)
        });
        ws.remote.clone().filter(|_| open)
    };
    let Some(remote) = remote else {
        return status(StatusCode::FORBIDDEN);
    };
    match immich::thumbnail(&remote.connection, &remote.key, &asset, large).await {
        Ok((bytes, kind)) => Response::builder()
            .header(header::CONTENT_TYPE, kind)
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CACHE_CONTROL, "private, max-age=3600")
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(bytes)
            .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR)),
        Err(err) => {
            log::debug!("Immich preview unavailable: {:?}", err.code());
            status(StatusCode::BAD_GATEWAY)
        }
    }
}

fn status(code: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = code;
    response
}
