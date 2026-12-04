//! Tracks for step 2: loading track files, photo folders and services as sources, and how
//! the map draws the track.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use rapidlocate_core::coverage::{self, Span};
use rapidlocate_core::model::{ServiceKind, SourceId, SourceKind, TrackPoint};
use rapidlocate_core::processing::{ProcessingStats, TrackProcessing};
use rapidlocate_core::{CoreError, ErrorPayload, track_io};
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use ts_rs::TS;

use crate::background::{blocking, choose_files, choose_folder};
use crate::session::{self};
use crate::state::{AppState, BuiltTrack, Workspace, disabled_ids};

/// The loaded track as the map draws it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TrackView {
    pub sources: Vec<SourceView>,
    /// `[lon, lat]` in time order.
    pub line: Vec<(f64, f64)>,
    pub start: Option<Timestamp>,
    pub end: Option<Timestamp>,
    /// The first point of every full hour, for time labels along the line.
    pub hours: Vec<HourMark>,
    /// Points as read, before cleaning.
    pub raw_points: u32,
    /// What cleaning changed.
    pub processing: ProcessingStats,
}

/// One source of the track, for the list above the map.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SourceView {
    /// File or folder name, or the service's label.
    pub name: String,
    /// Tells sources apart; the path for files and folders.
    pub key: String,
    pub path: Option<PathBuf>,
    pub kind: SourceViewKind,
    /// Which service, for online sources.
    pub service: Option<ServiceKind>,
    /// Switched on: part of the track.
    pub enabled: bool,
    /// Points it contributes to the track.
    pub points: u32,
    /// When it has points, joined for drawing.
    pub coverage: Vec<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SourceViewKind {
    /// A track file.
    File,
    /// A folder of photos with positions.
    Photos,
    /// An online service.
    Service,
}

impl From<&SourceKind> for SourceViewKind {
    fn from(source: &SourceKind) -> Self {
        match source {
            SourceKind::File { .. } => SourceViewKind::File,
            SourceKind::PhotoFolder { .. } => SourceViewKind::Photos,
            SourceKind::Service { .. } => SourceViewKind::Service,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct HourMark {
    pub time: Timestamp,
    pub lon: f64,
    pub lat: f64,
}

/// Lets the user pick track files and adds them to the track; `None` if cancelled.
#[tauri::command]
pub async fn pick_tracks(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<TrackView>, ErrorPayload> {
    // Linux matches extensions case-sensitively: offer "gpx" and "GPX".
    let upper: Vec<String> = track_io::EXTENSIONS
        .iter()
        .map(|e| e.to_uppercase())
        .collect();
    let mut extensions: Vec<&str> = track_io::EXTENSIONS.to_vec();
    extensions.extend(upper.iter().map(String::as_str));
    let dialog = app.dialog().file().add_filter(
        "GPX, KML, KMZ, FIT, GeoJSON, Google Timeline, NMEA, CSV",
        &extensions,
    );
    let Some(paths) = choose_files(dialog).await? else {
        return Ok(None);
    };
    let sources = paths.into_iter().map(track_io::file_source).collect();
    add_sources(&app, &state, sources).await.map(Some)
}

/// Lets the user pick a folder of photos with positions (from a phone, say) as a source.
#[tauri::command]
pub async fn pick_photo_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<TrackView>, ErrorPayload> {
    let Some(path) = choose_folder(app.dialog().file()).await? else {
        return Ok(None);
    };
    add_sources(&app, &state, vec![SourceKind::PhotoFolder { path }])
        .await
        .map(Some)
}

/// Uses the photos with a position in the open folder as track for the others.
#[tauri::command]
pub async fn use_folder_photos(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TrackView, ErrorPayload> {
    let root = state
        .workspace()
        .root
        .clone()
        .filter(|root| !rapidlocate_core::services::immich::is_collection_root(root))
        .ok_or_else(|| CoreError::InvalidInput {
            field: "folder",
            reason: "no folder is open".into(),
        })?;
    add_sources(&app, &state, vec![SourceKind::PhotoFolder { path: root }]).await
}

/// Adds sources that are not there yet, reading only the newly added ones (or reloading all
/// sources when `new` is empty, e.g. after changing Immich device filters) and saves the session.
/// Files and services go before photo folders, which are usually the least precise.
pub async fn add_sources(
    app: &AppHandle,
    state: &AppState,
    new: Vec<SourceKind>,
) -> Result<TrackView, ErrorPayload> {
    let (mut sources, existing_raw, photos, disabled) = {
        let ws = state.workspace();
        (
            ws.sources.clone(),
            Arc::clone(&ws.raw),
            ws.photos.clone(),
            ws.disabled.clone(),
        )
    };
    let reload_all = new.is_empty();
    let mut added = Vec::new();
    for source in new {
        if sources.iter().any(|s| s.key() == source.key()) {
            continue;
        }
        added.push(source);
    }
    if !reload_all && added.is_empty() {
        let ws = state.workspace();
        return Ok(track_view(&ws));
    }
    let old_sources = sources.clone();
    for source in &added {
        let at = match source {
            SourceKind::PhotoFolder { .. } => sources.len(),
            _ => sources
                .iter()
                .position(|s| matches!(s, SourceKind::PhotoFolder { .. }))
                .unwrap_or(sources.len()),
        };
        sources.insert(at, source.clone());
    }
    let raw = if reload_all {
        crate::sources::read_all(app, &sources, &photos).await?
    } else {
        let old_to_new: Vec<Option<SourceId>> = old_sources
            .iter()
            .map(|old| {
                sources
                    .iter()
                    .position(|s| s.key() == old.key())
                    .and_then(|i| u16::try_from(i).ok())
                    .map(SourceId)
            })
            .collect();
        let mut combined = Vec::with_capacity(existing_raw.len());
        for p in existing_raw.iter() {
            if let Some(Some(new_id)) = old_to_new.get(usize::from(p.source.0)) {
                combined.push(TrackPoint {
                    source: *new_id,
                    ..*p
                });
            }
        }
        let added_points = crate::sources::read_all(app, &added, &photos).await?;
        for p in added_points {
            if let Some(src) = added.get(usize::from(p.source.0))
                && let Some(new_idx) = sources.iter().position(|s| s.key() == src.key())
                && let Ok(new_id) = u16::try_from(new_idx)
            {
                combined.push(TrackPoint {
                    source: SourceId(new_id),
                    ..p
                });
            }
        }
        combined
    };
    let built = crate::sources::build(app, Arc::new(raw), disabled_ids(&sources, &disabled)).await;
    let mut ws = state.workspace();
    ws.set_track(built);
    ws.sources = sources;
    ws.missing_sources.clear();
    log::info!(
        "track sources loaded: {} sources, {} points",
        ws.sources.len(),
        ws.track.len()
    );
    let view = track_view(&ws);
    session::commit(app, ws);
    Ok(view)
}

/// Changes the sources without reading them again: `edit` gets the sources and the keys of
/// the switched-off ones, and returns the new order as indices into the old one (a source
/// left out is removed). The raw points are renumbered and the track built again.
async fn rearrange(
    app: &AppHandle,
    state: &AppState,
    edit: impl FnOnce(&[SourceKind], &mut BTreeSet<String>) -> Result<Vec<usize>, CoreError>,
) -> Result<TrackView, ErrorPayload> {
    let (raw, sources, mut disabled) = {
        let ws = state.workspace();
        (Arc::clone(&ws.raw), ws.sources.clone(), ws.disabled.clone())
    };
    let order = edit(&sources, &mut disabled)?;
    let new_sources: Vec<SourceKind> = order.iter().map(|&i| sources[i].clone()).collect();
    let new_raw = if order.iter().copied().eq(0..sources.len()) {
        Arc::clone(&raw)
    } else {
        let old = Arc::clone(&raw);
        let renumbered = blocking(move || renumber(&old, &order)).await?;
        Arc::new(renumbered)
    };
    let built = crate::sources::build(app, new_raw, disabled_ids(&new_sources, &disabled)).await;
    let mut ws = state.workspace();
    if !Arc::ptr_eq(&ws.raw, &raw) {
        // The sources changed meanwhile; that command built the track already.
        return Ok(track_view(&ws));
    }
    ws.set_track(built);
    let known: Vec<String> = new_sources
        .iter()
        .chain(&ws.missing_sources)
        .map(SourceKind::key)
        .collect();
    disabled.retain(|k| known.contains(k));
    ws.sources = new_sources;
    ws.disabled = disabled;
    let view = track_view(&ws);
    session::commit(app, ws);
    Ok(view)
}

/// Raw points for a new order of sources (`order[new] = old`); points of sources left out go.
fn renumber(raw: &[TrackPoint], order: &[usize]) -> Vec<TrackPoint> {
    let mut new_id = vec![None; order.iter().max().map_or(0, |m| m + 1)];
    for (new, &old) in (0u16..).zip(order) {
        new_id[old] = Some(SourceId(new));
    }
    raw.iter()
        .filter_map(|p| {
            let id = new_id.get(usize::from(p.source.0)).copied().flatten()?;
            Some(TrackPoint { source: id, ..*p })
        })
        .collect()
}

fn index_of(sources: &[SourceKind], key: &str) -> Result<usize, CoreError> {
    sources
        .iter()
        .position(|s| s.key() == key)
        .ok_or_else(|| CoreError::InvalidInput {
            field: "source",
            reason: "not loaded".into(),
        })
}

/// Switches a source on or off without reading it again.
#[tauri::command]
pub async fn set_source_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    enabled: bool,
) -> Result<TrackView, ErrorPayload> {
    rearrange(&app, &state, |sources, disabled| {
        index_of(sources, &key)?;
        if enabled {
            disabled.remove(&key);
        } else {
            disabled.insert(key);
        }
        Ok((0..sources.len()).collect())
    })
    .await
}

/// Moves a source to position `to` (0 = highest priority).
#[tauri::command]
pub async fn move_source(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    to: usize,
) -> Result<TrackView, ErrorPayload> {
    rearrange(&app, &state, |sources, _| {
        let from = index_of(sources, &key)?;
        let mut order: Vec<usize> = (0..sources.len()).collect();
        let moved = order.remove(from);
        order.insert(to.min(order.len()), moved);
        Ok(order)
    })
    .await
}

/// Removes one source; the others stay as they are.
#[tauri::command]
pub async fn remove_source(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
) -> Result<TrackView, ErrorPayload> {
    rearrange(&app, &state, |sources, disabled| {
        let index = index_of(sources, &key)?;
        disabled.remove(&key);
        Ok((0..sources.len()).filter(|&i| i != index).collect())
    })
    .await
}

#[tauri::command(async)]
pub fn clear_tracks(app: AppHandle, state: State<'_, AppState>) -> TrackView {
    let mut ws = state.workspace();
    ws.set_track(BuiltTrack::default());
    ws.sources.clear();
    ws.missing_sources.clear();
    ws.disabled.clear();
    let view = track_view(&ws);
    session::commit(&app, ws);
    view
}

/// Saves how tracks are cleaned and builds the track again from the points already read, so
/// the map shows the effect at once.
#[tauri::command]
pub async fn set_track_processing(
    app: AppHandle,
    state: State<'_, AppState>,
    processing: TrackProcessing,
) -> Result<TrackView, ErrorPayload> {
    let mut settings = crate::settings::load_settings(&app);
    settings.track = processing;
    settings.validate()?;
    crate::settings::save_settings(&app, &settings)?;
    rearrange(&app, &state, |sources, _| Ok((0..sources.len()).collect())).await
}

pub fn track_view(ws: &Workspace) -> TrackView {
    let points = ws.track.points();
    let mut hours = Vec::new();
    let mut next_hour: Option<Timestamp> = None;
    for p in points {
        let due = next_hour.is_none_or(|h| p.time >= h);
        let hour = Timestamp::from_second(p.time.as_second().div_euclid(3600) * 3600);
        if due && let Ok(hour) = hour {
            if next_hour.is_some() || p.time == hour {
                hours.push(HourMark {
                    time: p.time,
                    lon: p.pos.lon,
                    lat: p.pos.lat,
                });
            }
            next_hour = hour.checked_add(SignedDuration::from_hours(1)).ok();
        }
    }
    // About a thousandth of everything the sources cover, at least a minute.
    let all = ws.coverage.iter().flatten();
    let first = all.clone().map(|s| s.start).min();
    let last = all.map(|s| s.end).max();
    let resolution = first
        .zip(last)
        .map_or(SignedDuration::from_mins(1), |(a, b)| {
            a.duration_until(b) / 1000
        })
        .max(SignedDuration::from_mins(1));
    let mut counts = vec![0u32; ws.sources.len()];
    for p in points {
        if let Some(count) = counts.get_mut(usize::from(p.source.0)) {
            *count += 1;
        }
    }
    TrackView {
        sources: ws
            .sources
            .iter()
            .zip(counts)
            .enumerate()
            .map(|(i, (source, points))| SourceView {
                name: source.label(),
                key: source.key(),
                path: source.path().map(Path::to_path_buf),
                kind: source.into(),
                service: match source {
                    SourceKind::Service { service, .. } => Some(*service),
                    _ => None,
                },
                enabled: !ws.disabled.contains(&source.key()),
                points,
                coverage: ws
                    .coverage
                    .get(i)
                    .map(|c| coverage::simplify(c, resolution))
                    .unwrap_or_default(),
            })
            .collect(),
        line: points.iter().map(|p| (p.pos.lon, p.pos.lat)).collect(),
        start: points.first().map(|p| p.time),
        end: points.last().map(|p| p.time),
        hours,
        raw_points: u32::try_from(ws.raw.len()).unwrap_or(u32::MAX),
        processing: ws.processing,
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapidlocate_core::model::{GeoPoint, SourceId, TrackPoint};
    use rapidlocate_core::track::Track;

    fn at(secs: i64) -> TrackPoint {
        TrackPoint {
            time: rapidlocate_core::time::from_secs(secs).unwrap(),
            pos: GeoPoint::new(10.0, secs as f64 / 100_000.0 + 1.0, None).unwrap(),
            accuracy_m: None,
            source: SourceId(0),
        }
    }

    #[test]
    fn renumbering_follows_the_new_order_and_drops_removed_sources() {
        let raw: Vec<_> = (0..3u16)
            .map(|id| TrackPoint {
                source: SourceId(id),
                ..at(i64::from(id))
            })
            .collect();
        let ids = |points: &[TrackPoint]| -> Vec<(i64, u16)> {
            points
                .iter()
                .map(|p| (p.time.as_second(), p.source.0))
                .collect()
        };
        // Old 2 first, then old 0; old 1 removed.
        assert_eq!(ids(&renumber(&raw, &[2, 0])), [(0, 1), (2, 0)]);
    }

    #[test]
    fn marks_the_first_point_of_each_full_hour() {
        // 09:50 … 12:10 every 10 minutes (seconds since 1970 are UTC).
        let start = 9 * 3600 + 50 * 60;
        let points = (0..15).map(|i| at(start + i * 600)).collect();
        let ws = Workspace {
            track: Arc::new(Track::new(points)),
            ..Default::default()
        };
        let view = track_view(&ws);
        let hours: Vec<String> = view
            .hours
            .iter()
            .map(|h| h.time.strftime("%H:%M").to_string())
            .collect();
        assert_eq!(hours, ["10:00", "11:00", "12:00"]);
        assert_eq!(view.line.len(), 15);
    }
}
