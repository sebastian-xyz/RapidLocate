//! Reading track sources: local files and folders (off the async runtime) and online services
//! (for the photos' time range, with the key from the keychain).

use std::sync::Arc;

use rapidlocate_core::model::{Photo, SourceId, SourceKind, TrackPoint};
use rapidlocate_core::processing::TrackProcessing;
use rapidlocate_core::scan::ScanOptions;
use rapidlocate_core::services::{self, Connection, ServiceConfig};
use rapidlocate_core::track_io::{self, Available};
use rapidlocate_core::{CoreError, ErrorPayload};
use tauri::AppHandle;

use crate::state::BuiltTrack;
use crate::{secrets, settings};

/// Reads every source it can; the others are reported in `failed`.
pub async fn read(app: &AppHandle, sources: &[SourceKind], photos: &[Photo]) -> Available {
    let options = ScanOptions {
        recursive: settings::load_settings(app).recursive,
    };
    let ranges = services::photo_time_ranges(photos);
    let mut out = Available::default();
    for source in sources {
        let Ok(id) = u16::try_from(out.sources.len()).map(SourceId) else {
            break;
        };
        let result = match source {
            SourceKind::Service { id: service, .. } => {
                read_service(app, service, &ranges, id).await
            }
            local => {
                let local = local.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    track_io::read_source(&local, id, options)
                })
                .await
                .unwrap_or_else(|e| {
                    Err(CoreError::Internal {
                        detail: e.to_string(),
                    })
                })
            }
        };
        match result {
            Ok(read) => {
                out.points.extend(read);
                out.sources.push(source.clone());
            }
            Err(err) => {
                log::warn!("track source not read: {:?}", err.code());
                out.failed.push((source.clone(), err));
            }
        }
    }
    out
}

/// Like [`read`], but the first failure is an error (when the user just added sources).
pub async fn read_all(
    app: &AppHandle,
    sources: &[SourceKind],
    photos: &[Photo],
) -> Result<Vec<TrackPoint>, ErrorPayload> {
    let mut read = read(app, sources, photos).await;
    match read.failed.pop() {
        Some((_, err)) => Err(err.into()),
        None => Ok(read.points),
    }
}

/// Builds the track off the async runtime, with the cleaning settings of the moment.
pub async fn build(
    app: &AppHandle,
    raw: Arc<Vec<TrackPoint>>,
    disabled: Vec<SourceId>,
) -> BuiltTrack {
    let settings = settings::load_settings(app).track;
    let fallback = Arc::clone(&raw);
    let ids = disabled.clone();
    tauri::async_runtime::spawn_blocking(move || BuiltTrack::new(raw, &settings, &ids))
        .await
        .unwrap_or_else(|e| {
            log::error!("building the track failed: {e}");
            BuiltTrack::new(fallback, &TrackProcessing::RAW, &disabled)
        })
}

async fn read_service(
    app: &AppHandle,
    service: &str,
    ranges: &[(jiff::Timestamp, jiff::Timestamp)],
    id: SourceId,
) -> Result<Vec<TrackPoint>, CoreError> {
    let config = service_config(app, service)?;
    if ranges.is_empty() {
        return Ok(Vec::new()); // no photo with a time: nothing to ask for
    }
    let key = secrets::load_async(&config.id).await?;
    let connection = Connection::new(&config)?;
    let mut points = Vec::new();
    for &range in ranges {
        let chunk = services::fetch_points(&connection, &config, &key, range, id).await?;
        points.extend(chunk);
    }
    log::info!(
        "{}: {} points across {} time window(s)",
        config.kind.name(),
        points.len(),
        ranges.len()
    );
    Ok(points)
}

/// A connected service's settings.
pub fn service_config(app: &AppHandle, id: &str) -> Result<ServiceConfig, CoreError> {
    settings::load_services(app)
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(CoreError::InvalidInput {
            field: "service",
            reason: "not set up".into(),
        })
}
