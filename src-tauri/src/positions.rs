//! Positions for step 2: placing the photos from the track, by hand or together, the
//! camera clock shift, and undo.

use jiff::Timestamp;
use rapidlocate_core::clock::{self, ClockCorrection, ClockShifts, ScopedShift, ShiftScope};
use rapidlocate_core::matching::{MatchSettings, NoMatch};
use rapidlocate_core::model::{Assignment, Confidence, GeoPoint, Origin, PhotoId};
use rapidlocate_core::shift_suggest::{self, ShiftSuggestion};
use rapidlocate_core::tagging::{self, TagContext};
use rapidlocate_core::{CoreError, ErrorPayload, location_text, track_io};
use serde::Serialize;
use tauri::{AppHandle, State};
use ts_rs::TS;

use crate::session::{self, EditState};
use crate::state::{AppState, Workspace};

/// Where one photo goes, in the order of the opened photos.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum Placement {
    Placed { id: PhotoId, assignment: Assignment },
    Unplaced { id: PhotoId, reason: NoMatch },
}

/// Capture times in UTC without any clock shift, in the order of the opened photos; the
/// timeline adds the slider's shift itself. `None` for photos without a usable time.
#[tauri::command(async)]
pub fn capture_times(
    state: State<'_, AppState>,
    fallback_offset_minutes: Option<i32>,
) -> Vec<Option<Timestamp>> {
    let ws = state.workspace();
    ws.photos
        .iter()
        .map(|p| clock::capture_utc(&p.metadata, &[], fallback_offset_minutes).ok())
        .collect()
}

/// The camera clock shift that fits the photos in `scope` best, compared with the photos
/// taken with a phone; `None` without enough pairs. `fallback_offset_minutes` as in
/// [`placements`].
#[tauri::command(async)]
pub fn suggest_shift(
    state: State<'_, AppState>,
    scope: ShiftScope,
    fallback_offset_minutes: Option<i32>,
) -> Option<ShiftSuggestion> {
    let (photos, phone_times) = {
        let ws = state.workspace();
        (
            ws.photos.clone(),
            track_io::photo_times(&ws.raw, &ws.sources),
        )
    };
    shift_suggest::suggest_for_photos(&photos, &scope, &phone_times, &[], fallback_offset_minutes)
}

/// Positions for all opened photos. `shifts` move the camera clocks: the committed ones, or
/// while the time slider moves, those with its value; `fallback_offset_minutes` is the
/// system zone for photos that store none.
// Off the main thread, which also runs the window: computing never holds up drawing.
#[tauri::command(async)]
pub fn placements(
    state: State<'_, AppState>,
    shifts: Vec<ScopedShift>,
    fallback_offset_minutes: Option<i32>,
) -> Vec<Placement> {
    let ws = state.workspace();
    let shifts = ClockShifts::from_entries(shifts);
    let (settings, corrections) = match_inputs(&shifts, fallback_offset_minutes);
    let ctx = TagContext {
        track: &ws.track,
        corrections: &corrections,
        settings: &settings,
        overrides: &ws.doc.overrides,
        enrich: rapidlocate_core::tagging::Enrich::default(),
        zones: &[],
    };
    ws.photos
        .iter()
        .map(|photo| match tagging::current_assignment(photo, &ctx) {
            Ok(assignment) => Placement::Placed {
                id: photo.id.clone(),
                assignment,
            },
            Err(reason) => Placement::Unplaced {
                id: photo.id.clone(),
                reason,
            },
        })
        .collect()
}

/// What matching needs besides the track: the camera clock shifts, and the system zone for
/// photos that store none. Shared by the map and by writing, so both decide the same way.
pub fn match_inputs(
    shifts: &ClockShifts,
    fallback_offset_minutes: Option<i32>,
) -> (MatchSettings, Vec<ClockCorrection>) {
    let settings = MatchSettings {
        fallback_utc_offset_minutes: fallback_offset_minutes,
        ..MatchSettings::default()
    };
    (settings, shifts.corrections())
}

/// Positions for the time slider: as [`placements`], but packed as little-endian `f64`
/// triples `[lon, lat, kind]` per photo (`kind`: 0 none, 1 low, 2 medium, 3 high, 4 known),
/// sent as raw bytes. Called once per animation frame while the slider moves.
// Off the main thread, which also runs the window: computing never holds up drawing.
#[tauri::command(async)]
pub fn positions(
    state: State<'_, AppState>,
    shifts: Vec<ScopedShift>,
    fallback_offset_minutes: Option<i32>,
) -> tauri::ipc::Response {
    let placed = placements(state, shifts, fallback_offset_minutes);
    tauri::ipc::Response::new(pack_positions(&placed))
}

fn pack_positions(placed: &[Placement]) -> Vec<u8> {
    let mut out = Vec::with_capacity(placed.len() * 24);
    for p in placed {
        let triple = match p {
            Placement::Placed { assignment, .. } => {
                let kind = match (assignment.origin, assignment.confidence) {
                    (Origin::Track(_), Confidence::Low) => 1.0,
                    (Origin::Track(_), Confidence::Medium) => 2.0,
                    (Origin::Track(_), Confidence::High) => 3.0,
                    _ => 4.0,
                };
                [assignment.pos.lon, assignment.pos.lat, kind]
            }
            Placement::Unplaced { .. } => [f64::NAN, f64::NAN, 0.0],
        };
        for v in triple {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// Places the given photos at one position by hand (map click or pasted coordinates).
#[tauri::command(async)]
pub fn set_position(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<PhotoId>,
    lat: f64,
    lon: f64,
) -> Result<EditState, ErrorPayload> {
    let pos = GeoPoint::new(lat, lon, None).ok_or_else(|| CoreError::InvalidInput {
        field: "position",
        reason: "outside the valid range".into(),
    })?;
    Ok(edit_positions(
        &app,
        &state,
        &ids,
        Some(fixed(pos, Origin::Manual)),
    ))
}

/// Puts the given photos on their common centre ("taken at the same spot"). Photos without a
/// position join in; the centre comes from those that have one. `None` if none has.
#[tauri::command(async)]
pub fn merge_positions(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<PhotoId>,
    shifts: Vec<ScopedShift>,
    fallback_offset_minutes: Option<i32>,
) -> Option<EditState> {
    let current = placements(state.clone(), shifts, fallback_offset_minutes);
    let points: Vec<GeoPoint> = current
        .iter()
        .filter_map(|p| match p {
            Placement::Placed { id, assignment } if ids.contains(id) => Some(assignment.pos),
            _ => None,
        })
        .collect();
    let center = centre(&points)?;
    Some(edit_positions(
        &app,
        &state,
        &ids,
        Some(fixed(center, Origin::Merged)),
    ))
}

/// Removes positions set by hand; the photos fall back to the track.
#[tauri::command(async)]
pub fn clear_positions(app: AppHandle, state: State<'_, AppState>, ids: Vec<PhotoId>) -> EditState {
    edit_positions(&app, &state, &ids, None)
}

/// Commits the time slider: the clock shift of `scope` becomes an undoable edit. `None` lets
/// the scope follow the enclosing one again (all photos: no shift).
#[tauri::command(async)]
pub fn set_shift(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: ShiftScope,
    shift_s: Option<i32>,
) -> EditState {
    let mut ws = state.workspace();
    let Workspace { doc, history, .. } = &mut *ws;
    history.set_shift(doc, scope, shift_s);
    session::commit(&app, ws)
}

#[tauri::command(async)]
pub fn undo(app: AppHandle, state: State<'_, AppState>) -> EditState {
    let mut ws = state.workspace();
    let Workspace { doc, history, .. } = &mut *ws;
    history.undo(doc);
    session::commit(&app, ws)
}

#[tauri::command(async)]
pub fn redo(app: AppHandle, state: State<'_, AppState>) -> EditState {
    let mut ws = state.workspace();
    let Workspace { doc, history, .. } = &mut *ws;
    history.redo(doc);
    session::commit(&app, ws)
}

fn edit_positions(
    app: &AppHandle,
    state: &AppState,
    ids: &[PhotoId],
    to: Option<Assignment>,
) -> EditState {
    let mut ws = state.workspace();
    let Workspace { doc, history, .. } = &mut *ws;
    history.set_positions(doc, ids, to);
    session::commit(app, ws)
}

fn fixed(pos: GeoPoint, origin: Origin) -> Assignment {
    Assignment {
        pos,
        origin,
        confidence: Confidence::High,
    }
}

/// A position from typed or pasted text (coordinates, map links); `None` if there is none.
#[tauri::command]
pub fn parse_location(text: String) -> Option<GeoPoint> {
    location_text::parse(&text)
}

/// Mean of nearby points; good enough for photos taken at one spot. Elevation is dropped.
fn centre(points: &[GeoPoint]) -> Option<GeoPoint> {
    if points.is_empty() {
        return None;
    }
    let n = points.len() as f64;
    let lat = points.iter().map(|p| p.lat).sum::<f64>() / n;
    let lon = points.iter().map(|p| p.lon).sum::<f64>() / n;
    GeoPoint::new(lat, lon, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_of_photos_taken_at_one_spot() {
        let a = GeoPoint::new(38.0, -9.0, Some(10.0)).unwrap();
        let b = GeoPoint::new(38.2, -9.2, None).unwrap();
        let c = centre(&[a, b]).unwrap();
        assert!((c.lat - 38.1).abs() < 1e-12 && (c.lon + 9.1).abs() < 1e-12);
        assert_eq!(centre(&[]), None);
    }

    #[test]
    fn packs_positions_as_f64_triples() {
        use rapidlocate_core::model::TrackFit;
        let placed = [
            Placement::Placed {
                id: PhotoId("a".into()),
                assignment: Assignment {
                    pos: GeoPoint::new(38.7, -9.1, None).unwrap(),
                    origin: Origin::Track(TrackFit {
                        gap_s: 5,
                        distance_m: Some(3.0),
                    }),
                    confidence: Confidence::High,
                },
            },
            Placement::Unplaced {
                id: PhotoId("b".into()),
                reason: NoMatch::NoTrack,
            },
        ];
        let bytes = pack_positions(&placed);
        let values: Vec<f64> = bytes
            .chunks(8)
            .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(&values[..3], &[-9.1, 38.7, 3.0]);
        assert!(values[3].is_nan() && values[4].is_nan());
        assert_eq!(values[5], 0.0);
    }
}
