import { create } from 'zustand';

import type { Collection } from '../bindings/Collection';
import type { Launch } from '../bindings/Launch';
import type { EditState } from '../bindings/EditState';
import type { OpenedFolder } from '../bindings/OpenedFolder';
import type { PhotoUpdate } from '../bindings/PhotoUpdate';
import type { Placement } from '../bindings/Placement';
import type { Photo } from '../bindings/Photo';
import type { RecentFolder } from '../bindings/RecentFolder';
import type { ScopedShift } from '../bindings/ScopedShift';
import type { ShiftScope } from '../bindings/ShiftScope';
import type { ShiftSuggestion } from '../bindings/ShiftSuggestion';
import type { TrackProcessing } from '../bindings/TrackProcessing';
import type { TrackView } from '../bindings/TrackView';
import { ALL, shiftsByPhoto, withShift } from '../clockShifts';
import * as ipc from '../ipc';
import { fallbackOffsetMinutes, isStepAvailable, photosInTimeRange, type Step } from '../workflow';
import { useSettingsStore } from './settingsStore';

interface WorkflowState {
  step: Step;
  folder: OpenedFolder | null;
  recent: RecentFolder[];
  /** A folder is being read. */
  busy: boolean;
  /** Error of the last folder action, translated where shown. */
  error: unknown;
  /** The welcome screen was left in this run. */
  welcomeDone: boolean;
  settingsOpen: boolean;
  helpOpen: boolean;
  track: TrackView | null;
  /** Track sources of the resumed session that could not be read again (names). */
  missingTracks: string[];
  /** Clock shift for `shiftScope` found from camera and phone photos, if any. */
  suggestion: ShiftSuggestion | null;
  canUndo: boolean;
  canRedo: boolean;
  /** Positions of `folder.scan.photos`, same order. */
  placements: Placement[];
  /** Camera clock shifts by scope; while the time slider moves, with its value. */
  shifts: ScopedShift[];
  /** The shift of each photo of `folder.scan.photos` in seconds, from `shifts`. */
  photoShifts: number[];
  /** Which photos the time slider moves: all, one camera, or one camera on one day. */
  shiftScope: ShiftScope;
  /** While the slider moves: positions from `ipc.positions`, else null. */
  livePositions: Float64Array | null;
  /** System zone for photos without one, worked out once per folder. */
  fallbackOffset: number | null;
  /** Capture times of `folder.scan.photos` in ms (UTC, without shift); null without one. */
  captureTimes: (number | null)[];
  /** The sources screen is open instead of list and map. */
  sourcesOpen: boolean;
  /** The photo last clicked: scrolled to in the list, brought into view on the map. */
  selected: string | null;
  /** All selected photos (Ctrl/Cmd and Shift click, lasso). */
  selection: string[];
  hovered: string | null;
  filter: PhotoFilter;
  tool: MapTool;
  mapFocus: MapFocus | null;

  goTo: (step: Step) => void;
  finishWelcome: () => void;
  setSettingsOpen: (open: boolean) => void;
  setHelpOpen: (open: boolean) => void;
  loadRecent: () => Promise<void>;
  forgetRecent: (path: string) => Promise<void>;
  pickFolder: () => Promise<void>;
  openFolder: (path: string) => Promise<void>;
  /** Opens a folder handed over at start (RapidReady's "Open in RapidLocate") and selects
   * the photos given with it. */
  openLaunch: (launch: Launch) => Promise<void>;
  /** Opens an album or a time range from Immich. */
  openImmich: (collection: Collection) => Promise<void>;
  pickTracks: () => Promise<void>;
  /** Adds a folder of photos with positions (a phone's) as track. */
  pickPhotoFolder: () => Promise<void>;
  /** Uses the photos with a position in the open folder as track. */
  trackFromFolderPhotos: () => Promise<void>;
  /** Adds a connected online service (Dawarich) as track. */
  addServiceSource: (id: string) => Promise<void>;
  clearTracks: () => Promise<void>;
  setSourcesOpen: (open: boolean) => void;
  /** Immich: which devices' photos count as track. */
  setServiceDevices: (id: string, devices: string[]) => Promise<void>;
  setSourceEnabled: (key: string, enabled: boolean) => Promise<void>;
  /** Moves a source up or down in priority. */
  moveSource: (key: string, to: number) => Promise<void>;
  removeSource: (key: string) => Promise<void>;
  /** Selects the photos taken between two instants (ms, with the current shift). */
  selectTimeRange: (from: number, to: number, add: boolean) => void;
  /** Changes how tracks are cleaned; the map follows while a slider moves. */
  setTrackProcessing: (processing: TrackProcessing) => void;
  loadSuggestion: () => Promise<void>;
  loadCaptureTimes: () => Promise<void>;
  refreshPlacements: () => Promise<void>;
  select: (id: string | null, mode?: SelectMode, visibleIds?: readonly string[]) => void;
  selectMany: (ids: string[]) => void;
  setTool: (tool: MapTool) => void;
  focusMap: (focus: MapFocus | null) => void;
  /** Places the selection here (map click or pasted coordinates). */
  placeSelection: (lat: number, lon: number) => Promise<void>;
  /** Puts the selection on its common centre; false if none had a position. */
  mergeSelection: () => Promise<boolean>;
  /** Removes positions set by hand from the selection. */
  clearSelection: () => Promise<void>;
  setHovered: (id: string | null) => void;
  setFilter: (filter: PhotoFilter) => void;
  /** Chooses the photos the time slider moves; the suggestion follows. */
  setShiftScope: (scope: ShiftScope) => Promise<void>;
  /** Slider moved: positions follow live, at most one request at a time. */
  dragShift: (shiftS: number) => void;
  /** Slider released (or a value typed) for the current scope; null lets it follow the
   * enclosing scope again. Full update with bundles and previews. */
  commitShift: (shiftS: number | null) => Promise<void>;
  undo: () => Promise<void>;
  redo: () => Promise<void>;
  /** Sidecars were written or restored: take over their positions (only if `expectedRoot` still matches). */
  updatePhotos: (updates: PhotoUpdate[], expectedRoot?: string) => Promise<void>;
}

export type PhotoFilter = 'all' | 'unplaced' | 'uncertain' | 'selected';
export type MapTool = 'none' | 'lasso' | 'place' | 'search';

/** Where the map should go, with a marker: a search result. */
export interface MapFocus {
  lon: number;
  lat: number;
  /** `[west, south, east, north]`: zoom to show all of it. */
  bounds: [number, number, number, number] | null;
  label: string;
}
/** replace: only this one; toggle: add or remove (Ctrl/Cmd); range: up to here (Shift). */
export type SelectMode = 'replace' | 'toggle' | 'range';

/** View state only. Photos are read by the Rust core; this keeps what the screens show. */
let inFlight = false;
/** Incremented on every folder, track, processing, photo, or committed edit change so stale slider responses are ignored. */
let dragEpoch = 0;
/** True when a newer drag value arrived and still needs an `ipc.positions` call. */
let pendingPositions = false;
let placementsRequest = 0;
/** Track cleaning: the newest settings not yet sent, and whether a call is running. */
let pendingProcessing: TrackProcessing | null = null;
let processingInFlight = false;

const INITIAL_WORKFLOW_STATE = {
  step: 'open' as Step,
  folder: null as OpenedFolder | null,
  recent: [] as RecentFolder[],
  busy: false,
  error: null as unknown,
  welcomeDone: false,
  settingsOpen: false,
  helpOpen: false,
  track: null as TrackView | null,
  missingTracks: [] as string[],
  suggestion: null as ShiftSuggestion | null,
  canUndo: false,
  canRedo: false,
  placements: [] as Placement[],
  shifts: [] as ScopedShift[],
  photoShifts: [] as number[],
  shiftScope: ALL as ShiftScope,
  livePositions: null as Float64Array | null,
  fallbackOffset: null as number | null,
  captureTimes: [] as (number | null)[],
  sourcesOpen: false,
  selected: null as string | null,
  selection: [] as string[],
  hovered: null as string | null,
  filter: 'all' as PhotoFilter,
  tool: 'none' as MapTool,
  mapFocus: null as MapFocus | null,
};

export const useWorkflowStore = create<WorkflowState>()((set, get) => {
  /** Advances the live-position epoch and clears queued drag requests; returns state fields to clear live positions. */
  const invalidateLivePositions = () => {
    dragEpoch += 1;
    pendingPositions = false;
    return { livePositions: null as Float64Array | null };
  };

  /** Runs a folder action: one at a time, errors kept for display, next step on success. */
  const load = async (action: () => Promise<OpenedFolder | null>) => {
    if (get().busy) return;
    set({ busy: true, error: null });
    try {
      const folder = await action();
      if (folder) {
        placementsRequest += 1;
        const { track, missingTracks, edits } = folder.restored;
        set({
          folder,
          step: 'match',
          track,
          missingTracks,
          ...editFields(edits, folder.scan.photos),
          shiftScope: ALL,
          ...invalidateLivePositions(),
          placements: [],
          selected: null,
          selection: [],
          hovered: null,
          fallbackOffset: fallbackOffsetMinutes(folder.scan.photos),
          captureTimes: [],
          sourcesOpen: false,
          suggestion: null,
        });
        void get().loadCaptureTimes();
        await get().refreshPlacements();
        await get().loadSuggestion();
      }
      await get().loadRecent();
    } catch (error) {
      set({ error });
    } finally {
      set({ busy: false });
    }
  };

  /** Runs a change of the track sources; `null` means the user cancelled a dialog. */
  const changeTrack = async (action: () => Promise<TrackView | null>) => {
    try {
      const track = await action();
      if (!track) return;
      set({ track, missingTracks: [], error: null, ...invalidateLivePositions() });
      await get().refreshPlacements();
      await get().loadSuggestion();
    } catch (error) {
      set({ error });
    }
  };

  /** Sends the newest cleaning settings; values passed while a call runs are skipped. */
  const sendProcessing = async () => {
    if (processingInFlight) return;
    processingInFlight = true;
    try {
      while (pendingProcessing) {
        const processing = pendingProcessing;
        pendingProcessing = null;
        const track = await ipc.setTrackProcessing(processing);
        if (!pendingProcessing && get().track) {
          set({ track, ...invalidateLivePositions() });
          await get().refreshPlacements();
        }
      }
    } catch (error) {
      useSettingsStore.setState({ error });
    } finally {
      processingInFlight = false;
    }
  };

  /** Takes over the result of an edit and shows it. */
  const applyEdit = async (edit: EditState) => {
    set({ ...editFields(edit, get().folder?.scan.photos ?? []), ...invalidateLivePositions() });
    await get().refreshPlacements();
  };

  return {
    ...INITIAL_WORKFLOW_STATE,

    goTo: (step) => {
      if (isStepAvailable(step, get().folder !== null)) set({ step });
    },
    finishWelcome: () => set({ welcomeDone: true }),
    setSettingsOpen: (settingsOpen) => set({ settingsOpen }),
    setHelpOpen: (helpOpen) => set({ helpOpen }),
    loadRecent: async () => {
      if (ipc.isTauri()) set({ recent: await ipc.recentFolders() });
    },
    forgetRecent: async (path) => {
      set({ recent: await ipc.forgetRecentFolder(path) });
    },
    pickFolder: () => load(ipc.pickFolder),
    openFolder: (path) => load(() => ipc.openFolder(path)),
    openImmich: (collection) => load(() => ipc.openImmich(collection)),
    openLaunch: async ({ folder, select }) => {
      set({ welcomeDone: true });
      await load(() => ipc.openFolder(folder));
      const photos = get().folder?.scan.photos ?? [];
      if (get().folder?.root !== folder || select.length === 0) return;
      const wanted = new Set(select);
      get().selectMany(photos.filter((p) => p.source.kind === 'file' && wanted.has(p.source.path)).map((p) => p.id));
    },
    pickTracks: () => changeTrack(ipc.pickTracks),
    pickPhotoFolder: () => changeTrack(ipc.pickPhotoFolder),
    trackFromFolderPhotos: () => changeTrack(ipc.trackFromFolderPhotos),
    addServiceSource: (id) => changeTrack(() => ipc.addServiceSource(id)),
    setSourcesOpen: (sourcesOpen) => set({ sourcesOpen }),
    setServiceDevices: (id, devices) => changeTrack(() => ipc.setServiceDevices(id, devices)),
    setSourceEnabled: (key, enabled) => changeTrack(() => ipc.setSourceEnabled(key, enabled)),
    moveSource: (key, to) => changeTrack(() => ipc.moveSource(key, to)),
    removeSource: (key) => changeTrack(() => ipc.removeSource(key)),
    selectTimeRange: (from, to, add) => {
      const { folder, captureTimes, photoShifts, selection } = get();
      if (!folder) return;
      const ids = photosInTimeRange(folder.scan.photos, captureTimes, photoShifts, from, to);
      get().selectMany(add ? [...new Set([...selection, ...ids])] : ids);
    },
    loadCaptureTimes: async () => {
      const { folder, fallbackOffset } = get();
      if (!folder || !ipc.isTauri()) return;
      const root = folder.root;
      try {
        const times = await ipc.captureTimes(fallbackOffset);
        if (get().folder?.root === root) {
          set({ captureTimes: times.map((t) => (t === null ? null : Date.parse(t))) });
        }
      } catch (error) {
        set({ error });
      }
    },
    setTrackProcessing: (processing) => {
      useSettingsStore.setState((s) => ({ settings: { ...s.settings, track: processing }, error: null }));
      if (!ipc.isTauri()) return;
      pendingProcessing = processing;
      void sendProcessing();
    },
    clearTracks: () => changeTrack(ipc.clearTracks),
    loadSuggestion: async () => {
      const { folder, fallbackOffset, shiftScope } = get();
      if (!folder || !ipc.isTauri()) return;
      const root = folder.root;
      try {
        const suggestion = await ipc.suggestShift(shiftScope, fallbackOffset);
        // A newer scope or folder may have been chosen meanwhile.
        if (get().folder?.root === root && get().shiftScope === shiftScope) set({ suggestion });
      } catch {
        // Suggestion is advisory; ignore transient errors.
      }
    },
    refreshPlacements: async () => {
      const { folder, shifts, fallbackOffset } = get();
      if (!folder || !ipc.isTauri()) return;
      const root = folder.root;
      const request = ++placementsRequest;
      const placements = await ipc.placements(shifts, fallbackOffset);
      if (request === placementsRequest && get().folder?.root === root) {
        set({ placements });
      }
    },
    select: (id, mode = 'replace', visibleIds) => {
      const { selection, selected, folder } = get();
      if (id === null) return set({ selected: null, selection: [] });
      if (mode === 'toggle') {
        const next = selection.includes(id) ? selection.filter((s) => s !== id) : [...selection, id];
        return set({ selected: id, selection: next });
      }
      if (mode === 'range' && selected && folder) {
        const ids = visibleIds ?? folder.scan.photos.map((p) => p.id);
        const a = ids.indexOf(selected);
        const b = ids.indexOf(id);
        if (a < 0 || b < 0) return set({ selected: id, selection: [id] });
        const [from, to] = a <= b ? [a, b] : [b, a];
        const range = ids.slice(from, to + 1);
        return set({ selected: id, selection: [...new Set([...selection, ...range])] });
      }
      set({ selected: id, selection: [id] });
    },
    selectMany: (ids) => set({ selection: ids, selected: ids.at(-1) ?? null }),
    // Leaving the search also takes its marker away.
    setTool: (tool) => set(tool === 'search' ? { tool } : { tool, mapFocus: null }),
    focusMap: (mapFocus) => set({ mapFocus }),
    placeSelection: async (lat, lon) => {
      set({ tool: 'none' });
      await applyEdit(await ipc.setPosition(get().selection, lat, lon));
    },
    mergeSelection: async () => {
      const { selection, shifts, fallbackOffset } = get();
      const edit = await ipc.mergePositions(selection, shifts, fallbackOffset);
      if (edit) await applyEdit(edit);
      return edit !== null;
    },
    clearSelection: async () => {
      await applyEdit(await ipc.clearPositions(get().selection));
    },
    setHovered: (hovered) => set({ hovered }),
    setFilter: (filter) => set({ filter }),
    setShiftScope: async (shiftScope) => {
      set({ shiftScope, suggestion: null });
      await get().loadSuggestion();
    },
    dragShift: (shiftS) => {
      const { shifts, shiftScope, folder } = get();
      set(shiftFields(withShift(shifts, shiftScope, shiftS), folder?.scan.photos ?? []));
      if (!folder || !ipc.isTauri()) return;
      pendingPositions = true;
      void pumpPositions();
    },
    commitShift: async (shiftS) => {
      const { shifts, shiftScope, folder } = get();
      const previous = shifts;
      set({
        ...shiftFields(withShift(shifts, shiftScope, shiftS), folder?.scan.photos ?? []),
        ...invalidateLivePositions(),
      });
      try {
        await applyEdit(await ipc.setShift(shiftScope, shiftS));
      } catch (error) {
        set({ ...shiftFields(previous, get().folder?.scan.photos ?? []), ...invalidateLivePositions(), error });
      }
    },
    undo: async () => {
      if (get().canUndo) await applyEdit(await ipc.undo());
    },
    redo: async () => {
      if (get().canRedo) await applyEdit(await ipc.redo());
    },
    updatePhotos: async (updates, expectedRoot) => {
      const { folder } = get();
      if (!folder || updates.length === 0) return;
      if (expectedRoot !== undefined && folder.root !== expectedRoot) return;
      const byId = new Map(updates.map((u) => [u.id, u.sidecarGps]));
      const photos = folder.scan.photos.map((p) => (byId.has(p.id) ? { ...p, sidecarGps: byId.get(p.id) ?? null } : p));
      set({ folder: { ...folder, scan: { ...folder.scan, photos } }, ...invalidateLivePositions() });
      await get().refreshPlacements();
    },
  };

  /** Fetches positions for the latest slider value; values that arrive meanwhile are coalesced. */
  async function pumpPositions() {
    if (inFlight || !ipc.isTauri() || !get().folder) return;
    inFlight = true;
    try {
      while (pendingPositions) {
        pendingPositions = false;
        const epoch = dragEpoch;
        const { folder, shifts, fallbackOffset } = get();
        if (!folder) break;
        const root = folder.root;
        try {
          const livePositions = await ipc.positions(shifts, fallbackOffset);
          if (epoch !== dragEpoch || get().folder?.root !== root) continue;
          set({ livePositions });
        } catch {
          if (epoch !== dragEpoch || get().folder?.root !== root) continue;
          set({ livePositions: null });
        }
      }
    } finally {
      inFlight = false;
    }
  }
});

/** Resets store fields and internal request state for unit tests. */
export function resetWorkflowStoreForTests() {
  inFlight = false;
  dragEpoch += 1;
  pendingPositions = false;
  placementsRequest += 1;
  pendingProcessing = null;
  processingInFlight = false;
  useWorkflowStore.setState(INITIAL_WORKFLOW_STATE);
}

function shiftFields(shifts: ScopedShift[], photos: readonly Photo[]) {
  return { shifts, photoShifts: shiftsByPhoto(photos, shifts) };
}

function editFields(edit: EditState, photos: readonly Photo[]) {
  return { ...shiftFields(edit.shifts, photos), canUndo: edit.canUndo, canRedo: edit.canRedo };
}
