import { describe, expect, it } from 'vitest';

import type { CameraId } from './bindings/CameraId';
import type { ScopedShift } from './bindings/ScopedShift';
import { ALL, cameraGroups, cameraLabel, effectiveShift, ownShift, shiftsByPhoto, withShift } from './clockShifts';

const xt5: CameraId = { make: 'FUJIFILM', model: 'X-T5', serial: null };
const r6: CameraId = { make: 'Canon', model: 'Canon EOS R6', serial: '012345678' };
const photo = (camera: CameraId | null, capturedLocal: string | null) => ({ camera, capturedLocal });

describe('clock shifts', () => {
  it('takes the most specific shift, like the Rust core', () => {
    let shifts: ScopedShift[] = [];
    shifts = withShift(shifts, ALL, 10);
    shifts = withShift(shifts, { kind: 'camera', camera: xt5 }, -60);
    shifts = withShift(shifts, { kind: 'day', camera: xt5, day: '2026-11-15' }, 3600);
    const photos = [
      photo(xt5, '2026-11-14T10:00:00'),
      photo(xt5, '2026-11-15T10:00:00'),
      photo(r6, '2026-11-15T10:00:00'),
      photo(null, null),
    ];
    expect(shiftsByPhoto(photos, shifts)).toEqual([-60, 3600, 10, 10]);
    expect(effectiveShift(shifts, { kind: 'day', camera: r6, day: '2026-11-15' })).toBe(10);

    // A day shift of 0 is a shift of its own, not "none".
    shifts = withShift(shifts, { kind: 'day', camera: xt5, day: '2026-11-15' }, 0);
    expect(shiftsByPhoto(photos, shifts)[1]).toBe(0);

    // Back to following the parent; all photos at 0 is no entry at all.
    shifts = withShift(shifts, { kind: 'camera', camera: xt5 }, null);
    expect(ownShift(shifts, { kind: 'camera', camera: xt5 })).toBeNull();
    expect(shiftsByPhoto(photos, shifts)[0]).toBe(10);
    expect(withShift(shifts, ALL, 0).some((s) => s.scope.kind === 'all')).toBe(false);
  });

  it('lists cameras with their days, most photos first', () => {
    const photos = [
      photo(xt5, '2026-11-15T10:00:00'),
      photo(r6, '2026-11-14T09:00:00'),
      photo(r6, '2026-11-15T09:00:00'),
      photo(r6, '2026-11-15T11:00:00'),
      photo(null, '2026-11-15T11:00:00'),
    ];
    const groups = cameraGroups(photos);
    expect(groups.map((g) => [g.camera.model, g.count])).toEqual([
      ['Canon EOS R6', 3],
      ['X-T5', 1],
    ]);
    expect(groups[0]?.days).toEqual([
      { day: '2026-11-14', count: 1 },
      { day: '2026-11-15', count: 2 },
    ]);
    expect(cameraLabel(r6, groups)).toBe('Canon EOS R6');
    expect(cameraLabel(xt5, groups)).toBe('FUJIFILM X-T5');
    const twin = { ...r6, serial: '999999999' };
    expect(cameraLabel(twin, cameraGroups([...photos, photo(twin, null)]))).toBe('Canon EOS R6 (…9999)');
  });
});
