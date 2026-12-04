// Typed wrappers around Tauri commands. Types come from Rust via ts-rs (src/bindings),
// so a renamed field breaks the TypeScript build instead of failing at runtime.
import { Channel, convertFileSrc, invoke, isTauri } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { TFunction } from 'i18next';

import type { Album } from './bindings/Album';
import type { AppSettings } from './bindings/AppSettings';
import type { ApplyPlan } from './bindings/ApplyPlan';
import type { ApplyProgress } from './bindings/ApplyProgress';
import type { ApplyReport } from './bindings/ApplyReport';
import type { Collection } from './bindings/Collection';
import type { CoreInfo } from './bindings/CoreInfo';
import type { Device } from './bindings/Device';
import type { DownloadProgress } from './bindings/DownloadProgress';
import type { EditState } from './bindings/EditState';
import type { ErrorPayload } from './bindings/ErrorPayload';
import type { GeoPoint } from './bindings/GeoPoint';
import type { OpenedFolder } from './bindings/OpenedFolder';
import type { Photo } from './bindings/Photo';
import type { PlaceDataStatus } from './bindings/PlaceDataStatus';
import type { PlaceHit } from './bindings/PlaceHit';
import type { Placement } from './bindings/Placement';
import type { RecentFolder } from './bindings/RecentFolder';
import type { ServiceConfig } from './bindings/ServiceConfig';
import type { ServiceKind } from './bindings/ServiceKind';
import type { Exiftool } from './bindings/Exiftool';
import type { Launch } from './bindings/Launch';
import type { ScopedShift } from './bindings/ScopedShift';
import type { ShiftScope } from './bindings/ShiftScope';
import type { ShiftSuggestion } from './bindings/ShiftSuggestion';
import type { TrackProcessing } from './bindings/TrackProcessing';
import type { TrackView } from './bindings/TrackView';
import type { UndoApplyReport } from './bindings/UndoApplyReport';

export { isTauri };

export const coreInfo = () => invoke<CoreInfo>('core_info');
export const getSettings = () => invoke<AppSettings>('get_settings');
export const saveSettings = (settings: AppSettings) => invoke<AppSettings>('save_settings', { settings });
export const recentFolders = () => invoke<RecentFolder[]>('recent_folders');
export const forgetRecentFolder = (path: string) => invoke<RecentFolder[]>('forget_recent_folder', { path });
/** Shows the native folder dialog; `null` if cancelled. */
export const pickFolder = () => invoke<OpenedFolder | null>('pick_folder');
/** Only for folders the user dropped or opened before; the core refuses anything else. */
export const openFolder = (path: string) => invoke<OpenedFolder>('open_folder', { path });

/** Lets the user add track files; `null` if cancelled. */
export const pickTracks = () => invoke<TrackView | null>('pick_tracks');
/** Lets the user add a folder of photos with positions (a phone's); `null` if cancelled. */
export const pickPhotoFolder = () => invoke<TrackView | null>('pick_photo_folder');
/** Uses the photos with a position in the open folder as track for the others. */
export const trackFromFolderPhotos = () => invoke<TrackView>('use_folder_photos');
export const clearTracks = () => invoke<TrackView>('clear_tracks');
/** Switches a source on or off; the track is built again without reading anything. */
export const setSourceEnabled = (key: string, enabled: boolean) =>
  invoke<TrackView>('set_source_enabled', { key, enabled });
/** Moves a source to position `to`; the upper source wins where sources overlap. */
export const moveSource = (key: string, to: number) => invoke<TrackView>('move_source', { key, to });
export const removeSource = (key: string) => invoke<TrackView>('remove_source', { key });
/** Capture times (UTC, without clock shift) of the opened photos, in their order. */
export const captureTimes = (fallbackOffsetMinutes: number | null) =>
  invoke<(string | null)[]>('capture_times', { fallbackOffsetMinutes });
/** Saves how tracks are cleaned and rebuilds the loaded track from the points already read. */
export const setTrackProcessing = (processing: TrackProcessing) =>
  invoke<TrackView>('set_track_processing', { processing });

// Online services. API keys go to the system keychain in Rust and never come back.
export const listServices = () => invoke<ServiceConfig[]>('list_services');
/** Checks address, certificate and key, then keeps the connection. Fails with
 * `untrustedCertificate` (and its fingerprint) for a certificate the system does not trust;
 * passing that fingerprint as `pinnedCertificate` accepts exactly this certificate. */
export const connectService = (kind: ServiceKind, url: string, key: string, pinnedCertificate: string | null) =>
  invoke<ServiceConfig>('connect_service', { kind, url, key, pinnedCertificate });
export const removeService = (id: string) => invoke<ServiceConfig[]>('remove_service', { id });
/** Immich: the albums of a connection. */
export const immichAlbums = (id: string) => invoke<Album[]>('immich_albums', { id });
/** Opens an album or a time range from Immich, like a folder. */
export const openImmich = (collection: Collection) => invoke<OpenedFolder>('open_immich', { collection });
/** Immich: devices with photos in the open folder's time range. */
export const serviceDevices = (id: string) => invoke<Device[]>('service_devices', { id });
/** Immich: which devices count (none = all); the track if the connection is a source. */
export const setServiceDevices = (id: string, devices: string[]) =>
  invoke<TrackView | null>('set_service_devices', { id, devices });
/** Adds a connected service to the track, with its points for the photos' time range. */
export const addServiceSource = (id: string) => invoke<TrackView>('add_service_source', { id });
/** The clock shift that fits the photos in `scope` best, compared with phone photos; null
 * without enough pairs. */
export const suggestShift = (scope: ShiftScope, fallbackOffsetMinutes: number | null) =>
  invoke<ShiftSuggestion | null>('suggest_shift', { scope, fallbackOffsetMinutes });
/** Positions of the opened photos, in their order, at the given clock shifts. */
export const placements = (shifts: ScopedShift[], fallbackOffsetMinutes: number | null) =>
  invoke<Placement[]>('placements', { shifts, fallbackOffsetMinutes });

/** Positions for the time slider: `[lon, lat, kind]` per photo, kind 0 none, 1 low, 2 medium,
 * 3 high, 4 already known. Sent as raw bytes, no JSON, so a call fits into one frame. */
export async function positions(shifts: ScopedShift[], fallbackOffsetMinutes: number | null): Promise<Float64Array> {
  const bytes = await invoke<ArrayBuffer>('positions', { shifts, fallbackOffsetMinutes });
  return new Float64Array(bytes);
}

// Edits: each is one undoable step, saved to the session right away.
export const setPosition = (ids: string[], lat: number, lon: number) =>
  invoke<EditState>('set_position', { ids, lat, lon });
/** Puts photos on their common centre; null if none of them has a position. */
export const mergePositions = (ids: string[], shifts: ScopedShift[], fallbackOffsetMinutes: number | null) =>
  invoke<EditState | null>('merge_positions', { ids, shifts, fallbackOffsetMinutes });
export const clearPositions = (ids: string[]) => invoke<EditState>('clear_positions', { ids });
/** The ExifTool used for writing into image files, or null when none was found. */
export const exiftoolStatus = () => invoke<Exiftool | null>('exiftool_status');
/** Lets the user pick ExifTool; null when cancelled. Fails if it does not run or is too old. */
export const chooseExiftool = () => invoke<Exiftool | null>('choose_exiftool');
/** Commits the time slider value for `scope`; null lets the scope follow the enclosing one. */
export const setShift = (scope: ShiftScope, shiftS: number | null) => invoke<EditState>('set_shift', { scope, shiftS });
export const undo = () => invoke<EditState>('undo');
export const redo = () => invoke<EditState>('redo');
/** Places by name or address, from OpenStreetMap through Rust. Only on an explicit search. */
export const searchPlaces = (query: string, language: string) =>
  invoke<PlaceHit[]>('search_places', { query, language });
/** Coordinates or a map link from pasted text; null if it holds none. */
export const parseLocation = (text: string) => invoke<GeoPoint | null>('parse_location', { text });

// Step 3.
/** What writing would do now, photo by photo, without writing anything. */
export const planApply = (overwrite: boolean, fallbackOffsetMinutes: number | null) =>
  invoke<ApplyPlan>('plan_apply', { overwrite, fallbackOffsetMinutes });

/** Writes the sidecars; `onProgress` is called a few times per second. */
export function apply(
  overwrite: boolean,
  fallbackOffsetMinutes: number | null,
  onProgress: (progress: ApplyProgress) => void,
): Promise<ApplyReport> {
  const channel = new Channel<ApplyProgress>();
  channel.onmessage = onProgress;
  return invoke<ApplyReport>('apply', { overwrite, fallbackOffsetMinutes, onProgress: channel });
}

export const cancelApply = () => invoke<null>('cancel_apply');
/** Takes back the last run on the open folder; null if there was none. */
export const undoApply = () => invoke<UndoApplyReport | null>('undo_apply');

// Place names offline (GeoNames), downloaded once on request.
export const placeDataStatus = () => invoke<PlaceDataStatus>('place_data_status');
export function downloadPlaceData(onProgress: (progress: DownloadProgress) => void): Promise<PlaceDataStatus> {
  const channel = new Channel<DownloadProgress>();
  channel.onmessage = onProgress;
  return invoke<PlaceDataStatus>('download_place_data', { onProgress: channel });
}
export const deletePlaceData = () => invoke<PlaceDataStatus>('delete_place_data');

/** Base URL of the map tiles served by Rust (OpenStreetMap through the tile proxy). */
export function tileUrlTemplate(): string {
  return `${convertFileSrc('osm', 'tiles')}/{z}/{x}/{y}.png`;
}

/** Sizes the preview protocol serves (rapidlocate_core::preview::PREVIEW_SIZES). */
export type PreviewSize = 256 | 1024;

/** URL of a photo preview; served by Rust only for folders the user opened. */
export function previewUrl(path: string, size: PreviewSize): string {
  return `${convertFileSrc(path, 'preview')}?size=${size}`;
}

/** URL of any photo's preview: from its folder, or from Immich through Rust. */
export function photoPreviewUrl(photo: Pick<Photo, 'source'>, size: PreviewSize): string {
  const { source } = photo;
  if (source.kind === 'immich') return `${convertFileSrc(source.asset, 'immich')}?size=${size}`;
  return previewUrl(source.path, size);
}

/** What this start was asked to open (e.g. by RapidReady), once; null otherwise. */
export const takeLaunch = () => invoke<Launch | null>('take_launch');

/** A second start asked the running window to open a folder or photos. */
export function onLaunch(handler: (launch: Launch) => void): Promise<UnlistenFn> {
  return listen<Launch>('launch', (event) => handler(event.payload));
}

/** A folder was dropped onto the window. */
export function onFolderDropped(handler: (path: string) => void): Promise<UnlistenFn> {
  return listen<string>('folder-dropped', (event) => handler(event.payload));
}

export function isErrorPayload(value: unknown): value is ErrorPayload {
  if (typeof value !== 'object' || value === null) return false;
  const payload = value as Partial<ErrorPayload>;
  return (
    typeof payload.code === 'string' &&
    typeof payload.params === 'object' &&
    payload.params !== null &&
    !Array.isArray(payload.params)
  );
}

/** Turns anything a command rejected with into a translated message. */
export function errorMessage(t: TFunction, error: unknown): string {
  if (isErrorPayload(error)) {
    return t(`errors.${error.code}`, error.params);
  }
  return t('errors.internal', { detail: String(error) });
}
