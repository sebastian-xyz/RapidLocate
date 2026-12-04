// Rules of the three-step workflow and keyboard shortcuts, kept free of React so they are
// easy to test.
import type { OpenedFolder } from './bindings/OpenedFolder';
import type { Photo } from './bindings/Photo';
import type { Placement } from './bindings/Placement';
import type { TagResult } from './bindings/TagResult';
import type { Theme } from './bindings/Theme';

export const STEPS = ['open', 'match', 'apply'] as const;
export type Step = (typeof STEPS)[number];

/** Matching and applying need photos; the first step is always available. */
export function isStepAvailable(step: Step, hasPhotos: boolean): boolean {
  return step === 'open' || hasPhotos;
}

export interface FolderSummary {
  photos: number;
  withoutGps: number;
  unreadable: number;
}

/** Photos opened from Immich rather than a folder: positions go back to Immich. */
export function isImmich(folder: Pick<OpenedFolder, 'root'> | null): boolean {
  return folder?.root.startsWith('immich:') ?? false;
}

/** The name lists show for a photo: its file name. */
export function photoName(photo: Pick<Photo, 'id' | 'source'>): string {
  return photo.source.kind === 'immich' ? photo.source.name : (photo.id.split('/').pop() ?? photo.id);
}

/** The photo knows where it was taken (its file or sidecar): nothing to match. */
export function hasOwnPosition(photo: Pick<Photo, 'gps' | 'sidecarGps'>): boolean {
  return photo.gps !== null || photo.sidecarGps !== null;
}

export function summarize(folder: OpenedFolder): FolderSummary {
  const { photos, failures } = folder.scan;
  return {
    photos: photos.length,
    withoutGps: photos.filter((p) => !hasOwnPosition(p)).length,
    unreadable: failures.length,
  };
}

export function resolveTheme(preference: Theme, systemPrefersDark: boolean): 'dark' | 'light' {
  if (preference === 'system') return systemPrefersDark ? 'dark' : 'light';
  return preference;
}

export type Hotkey = 'openFolder' | 'settings' | 'help' | 'step1' | 'step2' | 'step3' | 'undo' | 'redo';

type KeyInfo = Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>;

/**
 * Ctrl (Cmd on macOS) + O opens a folder, + , opens the settings; Alt + 1–3 switches steps;
 * F1 opens the help.
 */
export function hotkeyFor(e: KeyInfo): Hotkey | null {
  const mod = e.ctrlKey || e.metaKey;
  if (e.key === 'F1' && !mod && !e.altKey && !e.shiftKey) return 'help';
  if (mod && !e.altKey && !e.shiftKey) {
    const key = e.key.toLowerCase();
    if (key === 'o') return 'openFolder';
    if (key === ',') return 'settings';
    if (key === 'z') return 'undo';
    if (key === 'y') return 'redo';
  }
  if (mod && !e.altKey && e.shiftKey && e.key.toLowerCase() === 'z') return 'redo';
  // `code`, not `key`: on macOS Alt+1 types "¡".
  if (e.altKey && !mod && !e.shiftKey) {
    const step = { Digit1: 'step1', Digit2: 'step2', Digit3: 'step3' } as const;
    return step[e.code as keyof typeof step] ?? null;
  }
  return null;
}

/** How the shortcut for `key` is written on this platform: "⌘Z" on macOS, else "Ctrl+Z". */
export function shortcut(key: string, mac: boolean, shift = false): string {
  return mac ? `${shift ? '⇧' : ''}⌘${key}` : `Ctrl+${shift ? 'Shift+' : ''}${key}`;
}

export const isMac = () => typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.userAgent);

/**
 * The system time zone at the middle of the photos' dates, in minutes east of UTC: the camera
 * zone for photos that do not store one. Using the photos' date gets daylight saving right.
 */
export function fallbackOffsetMinutes(
  photos: Photo[],
  offsetAt: (date: Date) => number = (date) => -date.getTimezoneOffset(),
): number | null {
  const times = photos.map((p) => p.capturedLocal).filter((t): t is string => t !== null);
  if (times.length === 0) return null;
  times.sort();
  // "2026-11-14T10:24:05" without zone is read as local time, which is what we want.
  return offsetAt(new Date(times[Math.floor(times.length / 2)]!));
}

/** A clock shift for people: "+1:02:03", "−0:00:37". */
export function formatShift(seconds: number): string {
  const sign = seconds < 0 ? '−' : '+';
  const abs = Math.abs(Math.trunc(seconds));
  const h = Math.floor(abs / 3600);
  const m = Math.floor((abs % 3600) / 60);
  const s = abs % 60;
  return `${sign}${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

/** Maximum supported camera clock shift (±1 year, comfortably inside i32 and Date bounds). */
export const MAX_SHIFT_S = 365 * 24 * 3600;

/** Reads "+1:02:03" (h:mm:ss), "-5:00" (m:ss), "90" (seconds); null if it is none of these
 * or outside [`-MAX_SHIFT_S`, `MAX_SHIFT_S`]. */
export function parseShift(text: string): number | null {
  const match = /^\s*([+\-−]?)\s*(\d+)(?::(\d{1,2}))?(?::(\d{1,2}))?\s*$/.exec(text);
  if (!match) return null;
  const [, sign, a, b, c] = match;
  const parts = [a, b, c].filter((p): p is string => p !== undefined).map(Number);
  if (parts.slice(1).some((p) => p >= 60)) return null;
  const seconds = parts.reduce((total, p) => total * 60 + p, 0);
  if (!Number.isSafeInteger(seconds) || seconds > MAX_SHIFT_S) return null;
  return sign === '-' || sign === '−' ? -seconds : seconds;
}

/** Ray casting; `polygon` is closed implicitly. */
export function pointInPolygon([x, y]: [number, number], polygon: [number, number][]): boolean {
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i++) {
    const [xi, yi] = polygon[i]!;
    const [xj, yj] = polygon[j]!;
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

/** How a photo appears in step 3. */
export type ApplyKind =
  | 'track'
  | 'manual'
  /** In a privacy zone: its stand-in is written. */
  | 'private'
  /** In a privacy zone that writes no position. */
  | 'withheld'
  | 'existing'
  | 'skipped'
  | 'failed'
  | 'cancelled'
  | 'written';

/** `written` only after a real run; before, a photo shows where its position comes from. */
export function applyKind(result: TagResult, written: boolean): ApplyKind {
  switch (result.status) {
    case 'tagged':
      if (written) return 'written';
      if (result.private) return 'private';
      return result.assignment.origin.kind === 'track' ? 'track' : 'manual';
    case 'withheld':
      return 'withheld';
    case 'keptExisting':
      return 'existing';
    case 'unmatched':
      return 'skipped';
    case 'failed':
      return 'failed';
    case 'cancelled':
      return 'cancelled';
  }
}

export type ApplyCounts = Record<Exclude<ApplyKind, 'written'>, number> & {
  toWrite: number;
  /** Of `toWrite`: also into the image file. */
  embedded: number;
};

export function applyCounts(results: TagResult[]): ApplyCounts {
  const counts: ApplyCounts = {
    track: 0,
    manual: 0,
    private: 0,
    withheld: 0,
    existing: 0,
    skipped: 0,
    failed: 0,
    cancelled: 0,
    toWrite: 0,
    embedded: 0,
  };
  for (const r of results) {
    const kind = applyKind(r, false);
    counts[kind as keyof ApplyCounts] += 1;
    if (kind === 'track' || kind === 'manual' || kind === 'private') counts.toWrite += 1;
    if (r.status === 'tagged' && r.embedded) counts.embedded += 1;
  }
  return counts;
}

/** "38.7120° N, 9.1430° W", with the decimal separator and hemisphere letters of the language. */
export function formatCoordinate(
  pos: { lat: number; lon: number },
  locale: string,
  letters: { n: string; s: string; e: string; w: string },
): string {
  const number = new Intl.NumberFormat(locale, { minimumFractionDigits: 4, maximumFractionDigits: 4 });
  const lat = `${number.format(Math.abs(pos.lat))}° ${pos.lat < 0 ? letters.s : letters.n}`;
  const lon = `${number.format(Math.abs(pos.lon))}° ${pos.lon < 0 ? letters.w : letters.e}`;
  return `${lat}, ${lon}`;
}

/** Ids of the photos to match (without own position) whose capture time plus their shift
 * (`shifts`, seconds per photo) lies between `from` and `to` (ms). */
export function photosInTimeRange(
  photos: readonly Pick<Photo, 'id' | 'gps' | 'sidecarGps'>[],
  times: readonly (number | null)[],
  shifts: readonly number[],
  from: number,
  to: number,
): string[] {
  const [lo, hi] = from <= to ? [from, to] : [to, from];
  return photos
    .filter((photo, i) => {
      const t = times[i];
      if (hasOwnPosition(photo) || t == null) return false;
      const at = t + (shifts[i] ?? 0) * 1000;
      return at >= lo && at <= hi;
    })
    .map((p) => p.id);
}

/** The stretch a timeline shows: the photos' times with a margin of a tenth, at least 15 minutes. */
export function timelineRange(times: readonly (number | null)[]): [number, number] | null {
  let first = Infinity;
  let last = -Infinity;
  for (const t of times) {
    if (t == null || !Number.isFinite(t)) continue;
    if (t < first) first = t;
    if (t > last) last = t;
  }
  if (!Number.isFinite(first) || !Number.isFinite(last)) return null;
  const margin = Math.max((last - first) / 10, 15 * 60_000);
  return [first - margin, last + margin];
}

const HOUR = 3_600_000;
const TICK_STEPS = [1, 2, 3, 6, 12, 24, 48, 168].map((h) => h * HOUR);

/** Instants for axis labels: full hours (or days) in the local zone, at most about `max`. */
export function timeTicks(start: number, end: number, max = 8): number[] {
  if (!Number.isFinite(start) || !Number.isFinite(end) || end < start) return [];
  let step = TICK_STEPS.find((s) => (end - start) / s <= max) ?? 168 * HOUR;
  const maxSafe = Math.max(1, max);
  if ((end - start) / step > maxSafe * 4) {
    step = Math.ceil((end - start) / maxSafe / (24 * HOUR)) * 24 * HOUR;
  }
  const first = new Date(start);
  if (Number.isNaN(first.getTime())) return [];
  first.setMinutes(0, 0, 0);
  if (step >= 24 * HOUR) first.setHours(0);
  let t = first.getTime();
  while (t < start) t += step;
  const ticks: number[] = [];
  for (; t <= end && ticks.length < maxSafe * 4; t += step) ticks.push(t);
  return ticks;
}

/** How a photo is placed, for its colour: by the track's confidence, set by hand, known before, or not at all. */
export type PlacementKind = 'high' | 'medium' | 'low' | 'existing' | 'manual' | 'unplaced';

export function placementKind(placement: Placement | undefined): PlacementKind {
  if (placement?.status !== 'placed') return 'unplaced';
  const { origin, confidence } = placement.assignment;
  if (origin.kind === 'track') return confidence;
  return origin.kind === 'existing' ? 'existing' : 'manual';
}
