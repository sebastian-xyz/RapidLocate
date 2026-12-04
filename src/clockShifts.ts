// Clock shifts by scope, mirrored from `rapidlocate_core::clock::ClockShifts` so
// the time slider and the timeline can follow a drag without asking Rust for every frame.
// Rust stays the authority: placements and writing use its copy.
import type { CameraId } from './bindings/CameraId';
import type { Photo } from './bindings/Photo';
import type { ScopedShift } from './bindings/ScopedShift';
import type { ShiftScope } from './bindings/ShiftScope';

export const ALL: ShiftScope = { kind: 'all' };

export function cameraKey(camera: CameraId): string {
  return [camera.make, camera.model, camera.serial ?? ''].join('\u0000');
}

/** A string per scope, equal for equal scopes. */
export function scopeKey(scope: ShiftScope): string {
  switch (scope.kind) {
    case 'all':
      return 'all';
    case 'camera':
      return `camera\u0001${cameraKey(scope.camera)}`;
    case 'day':
      return `day\u0001${cameraKey(scope.camera)}\u0001${scope.day}`;
  }
}

/** The scope a scope falls back to without a shift of its own. */
export function parentScope(scope: ShiftScope): ShiftScope | null {
  switch (scope.kind) {
    case 'all':
      return null;
    case 'camera':
      return ALL;
    case 'day':
      return { kind: 'camera', camera: scope.camera };
  }
}

/** The shift set for exactly this scope, if any. */
export function ownShift(shifts: readonly ScopedShift[], scope: ShiftScope): number | null {
  const key = scopeKey(scope);
  return shifts.find((s) => scopeKey(s.scope) === key)?.shiftS ?? null;
}

/** The shift that applies within `scope`: its own, else its parent's, else 0. */
export function effectiveShift(shifts: readonly ScopedShift[], scope: ShiftScope): number {
  for (let s: ShiftScope | null = scope; s; s = parentScope(s)) {
    const own = ownShift(shifts, s);
    if (own !== null) return own;
  }
  return 0;
}

/** `shifts` with `scope` set to `value`; null lets it follow its parent (for all photos: 0). */
export function withShift(shifts: readonly ScopedShift[], scope: ShiftScope, value: number | null): ScopedShift[] {
  const key = scopeKey(scope);
  const rest = shifts.filter((s) => scopeKey(s.scope) !== key);
  const keep = value !== null && !(scope.kind === 'all' && value === 0);
  return keep ? [...rest, { scope, shiftS: value }] : rest;
}

/** The camera's own date of a capture time ("2026-11-15"), as the shifts per day use it. */
export function cameraDay(photo: Pick<Photo, 'capturedLocal'>): string | null {
  return photo.capturedLocal?.slice(0, 10) ?? null;
}

/** The shift of every photo in seconds, in the order given. */
export function shiftsByPhoto(
  photos: readonly Pick<Photo, 'camera' | 'capturedLocal'>[],
  shifts: readonly ScopedShift[],
): number[] {
  const all = ownShift(shifts, ALL) ?? 0;
  if (shifts.every((s) => s.scope.kind === 'all')) return photos.map(() => all);
  const byKey = new Map(shifts.map((s) => [scopeKey(s.scope), s.shiftS]));
  return photos.map(({ camera, capturedLocal }) => {
    if (!camera) return all;
    const key = cameraKey(camera);
    const day = capturedLocal?.slice(0, 10);
    return (day ? byKey.get(`day\u0001${key}\u0001${day}`) : undefined) ?? byKey.get(`camera\u0001${key}`) ?? all;
  });
}

export interface CameraGroup {
  camera: CameraId;
  key: string;
  count: number;
  /** Camera dates with their photo counts, in order. */
  days: { day: string; count: number }[];
}

/** The cameras among the photos, most photos first, for choosing a scope. */
export function cameraGroups(photos: readonly Pick<Photo, 'camera' | 'capturedLocal'>[]): CameraGroup[] {
  const groups = new Map<string, { camera: CameraId; count: number; days: Map<string, number> }>();
  for (const photo of photos) {
    if (!photo.camera) continue;
    const key = cameraKey(photo.camera);
    const group = groups.get(key) ?? { camera: photo.camera, count: 0, days: new Map() };
    group.count += 1;
    const day = cameraDay(photo);
    if (day) group.days.set(day, (group.days.get(day) ?? 0) + 1);
    groups.set(key, group);
  }
  return [...groups.entries()]
    .map(([key, g]) => ({
      key,
      camera: g.camera,
      count: g.count,
      days: [...g.days.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([day, count]) => ({ day, count })),
    }))
    .sort((a, b) => b.count - a.count || a.key.localeCompare(b.key));
}

/** "Fujifilm X-T5", with the serial number's last digits where two bodies share a model. */
export function cameraLabel(camera: CameraId, groups: readonly CameraGroup[]): string {
  const name = camera.model.toLowerCase().startsWith(camera.make.toLowerCase())
    ? camera.model
    : `${camera.make} ${camera.model}`.trim();
  const twins = groups.filter((g) => g.camera.make === camera.make && g.camera.model === camera.model);
  return twins.length > 1 && camera.serial ? `${name} (…${camera.serial.slice(-4)})` : name;
}
