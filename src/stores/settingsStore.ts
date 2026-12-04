import { create } from 'zustand';

import type { AppSettings } from '../bindings/AppSettings';
import type { Place } from '../bindings/Place';
import { getSettings, isTauri, saveSettings } from '../ipc';
import { rememberPlace, savedAt } from '../places';

export const DEFAULT_SETTINGS: AppSettings = {
  theme: 'dark',
  language: null,
  showWelcome: true,
  recursive: true,
  sidecarNaming: 'standard',
  // As rapidlocate_core::processing::TrackProcessing::default().
  track: { maxAccuracyM: 100, maxSpeedKmh: 300, smoothingS: 0, stayRadiusM: 25, stayMinS: 180 },
  placeNames: true,
  timeZone: false,
  places: [],
  recentPlaces: [],
  embed: false,
  embedRaw: false,
  exiftoolPath: null,
};

interface SettingsState {
  settings: AppSettings;
  loaded: boolean;
  /** Error of the last save, for the settings screen. */
  error: unknown;
  load: () => Promise<void>;
  update: (patch: Partial<AppSettings>) => Promise<void>;
  /** Saves a place (from the search); an existing one at the same spot is kept. */
  savePlace: (place: Place) => Promise<void>;
  /** Notes a place used to place photos by hand. */
  notePlace: (place: Place) => Promise<void>;
}

/** Settings are owned by the Rust side; outside the app (browser preview) they live in memory. */
export const useSettingsStore = create<SettingsState>()((set, get) => ({
  settings: DEFAULT_SETTINGS,
  loaded: false,
  error: null,
  load: async () => {
    const settings = isTauri() ? await getSettings().catch(() => DEFAULT_SETTINGS) : DEFAULT_SETTINGS;
    set({ settings, loaded: true });
  },
  update: async (patch) => {
    const previous = get().settings;
    const next = { ...previous, ...patch };
    set({ settings: next, error: null }); // optimistic: the UI follows at once
    if (!isTauri()) return;
    try {
      set({ settings: await saveSettings(next) });
    } catch (error) {
      set({ settings: previous, error });
    }
  },
  savePlace: async (place) => {
    const { places, recentPlaces } = get().settings;
    if (savedAt(places, place.pos)) return;
    // Saved, it is no longer among the recently used.
    const recent = recentPlaces.filter((p) => !savedAt([place], p.pos));
    await get().update({ places: [...places, place], recentPlaces: recent });
  },
  notePlace: async (place) => {
    const { places, recentPlaces } = get().settings;
    await get().update({ recentPlaces: rememberPlace(recentPlaces, place, places) });
  },
}));
