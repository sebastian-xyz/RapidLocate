import type { TFunction } from 'i18next';
import { describe, expect, it } from 'vitest';

import i18n from './i18n';
import { errorMessage, isErrorPayload } from './ipc';
import { mercator, packLivePoints, worldMatrix } from './livePoints';
import type { Photo } from './bindings/Photo';
import type { TagResult } from './bindings/TagResult';
import { useWorkflowStore } from './stores/workflowStore';
import {
  applyCounts,
  applyKind,
  fallbackOffsetMinutes,
  formatCoordinate,
  formatShift,
  hotkeyFor,
  shortcut,
  isStepAvailable,
  parseShift,
  pointInPolygon,
  resolveTheme,
  photosInTimeRange,
  timeTicks,
  timelineRange,
} from './workflow';

describe('i18n', () => {
  it('maps regional German to German and unknown languages to English', async () => {
    await i18n.changeLanguage('de-AT');
    expect(i18n.resolvedLanguage).toBe('de');
    await i18n.changeLanguage('fr-FR');
    expect(i18n.resolvedLanguage).toBe('en');
  });
});

describe('resolveTheme', () => {
  it('follows the system only for the system preference', () => {
    expect(resolveTheme('system', true)).toBe('dark');
    expect(resolveTheme('system', false)).toBe('light');
    expect(resolveTheme('light', true)).toBe('light');
  });
});

describe('errorMessage', () => {
  const t = ((key: string, params?: Record<string, string>) =>
    `${key} ${JSON.stringify(params ?? {})}`) as unknown as TFunction;

  it('translates error payloads from the core by code', () => {
    const payload = { code: 'fileNotFound', params: { path: '/a.gpx' } };
    expect(isErrorPayload(payload)).toBe(true);
    expect(errorMessage(t, payload)).toBe('errors.fileNotFound {"path":"/a.gpx"}');
  });

  it('falls back to the internal error for anything else', () => {
    expect(isErrorPayload('boom')).toBe(false);
    expect(errorMessage(t, 'boom')).toBe('errors.internal {"detail":"boom"}');
  });
});

describe('workflow', () => {
  it('locks matching and applying until photos are open', () => {
    expect(isStepAvailable('open', false)).toBe(true);
    expect(isStepAvailable('match', false)).toBe(false);
    expect(isStepAvailable('apply', true)).toBe(true);
  });

  const key = (k: Partial<KeyboardEvent>) =>
    hotkeyFor({ key: '', code: '', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...k });

  it('maps shortcuts on every platform', () => {
    expect(key({ key: 'o', ctrlKey: true })).toBe('openFolder');
    expect(key({ key: 'O', metaKey: true })).toBe('openFolder');
    expect(key({ key: ',', metaKey: true })).toBe('settings');
    expect(key({ key: '¡', code: 'Digit1', altKey: true })).toBe('step1');
    expect(key({ key: '3', code: 'Digit3', altKey: true })).toBe('step3');
    expect(key({ key: 'o' })).toBeNull();
    expect(key({ key: 'o', ctrlKey: true, shiftKey: true })).toBeNull();
    expect(key({ key: 'F1', code: 'F1' })).toBe('help');
    expect(key({ key: 'F1', code: 'F1', ctrlKey: true })).toBeNull();
  });

  it('maps undo and redo the way each platform expects', () => {
    expect(key({ key: 'z', ctrlKey: true })).toBe('undo');
    expect(key({ key: 'z', metaKey: true })).toBe('undo');
    expect(key({ key: 'Z', metaKey: true, shiftKey: true })).toBe('redo');
    expect(key({ key: 'y', ctrlKey: true })).toBe('redo');
    expect(key({ key: 'z' })).toBeNull();
    expect(key({ key: 'z', ctrlKey: true, altKey: true })).toBeNull();
  });

  it('writes shortcuts per platform', () => {
    expect(shortcut('Z', true)).toBe('⌘Z');
    expect(shortcut('Z', true, true)).toBe('⇧⌘Z');
    expect(shortcut('Z', false, true)).toBe('Ctrl+Shift+Z');
  });
});

describe('fallbackOffsetMinutes', () => {
  const photo = (capturedLocal: string | null) => ({ capturedLocal }) as Photo;

  it('uses the system zone at the middle capture date', () => {
    const seen: string[] = [];
    const offset = fallbackOffsetMinutes(
      [photo('2026-07-03T10:00:00'), photo(null), photo('2026-07-01T10:00:00'), photo('2026-07-05T10:00:00')],
      (date) => {
        seen.push(date.toDateString());
        return 120;
      },
    );
    expect(offset).toBe(120);
    expect(seen).toEqual([new Date('2026-07-03T10:00:00').toDateString()]);
  });

  it('has nothing to say without capture times', () => {
    expect(fallbackOffsetMinutes([photo(null)])).toBeNull();
  });
});

describe('clock shift text', () => {
  it('formats and reads back', () => {
    expect(formatShift(0)).toBe('+0:00:00');
    expect(formatShift(3723)).toBe('+1:02:03');
    expect(formatShift(-37)).toBe('−0:00:37');
    for (const s of [0, 59, 3723, -37, -7200]) expect(parseShift(formatShift(s))).toBe(s);
  });

  it('accepts short forms and refuses nonsense', () => {
    expect(parseShift('90')).toBe(90);
    expect(parseShift('-5:00')).toBe(-300);
    expect(parseShift(' +1:00:00 ')).toBe(3600);
    expect(parseShift('1:75')).toBeNull();
    expect(parseShift('abc')).toBeNull();
  });
});

describe('lasso', () => {
  const square: [number, number][] = [
    [0, 0],
    [10, 0],
    [10, 10],
    [0, 10],
  ];
  it('finds points inside a drawn shape', () => {
    expect(pointInPolygon([5, 5], square)).toBe(true);
    expect(pointInPolygon([15, 5], square)).toBe(false);
    expect(pointInPolygon([5, -1], square)).toBe(false);
  });
});

describe('selection', () => {
  it('replaces, toggles and extends in list order', () => {
    const ids = ['a.jpg', 'b.jpg', 'c.jpg', 'd.jpg'];
    useWorkflowStore.setState({
      folder: {
        root: '/x',
        name: 'x',
        scan: { photos: ids.map((id) => ({ id }) as Photo), failures: [] },
        restored: { track: null, missingTracks: [], edits: { shifts: [], canUndo: false, canRedo: false } },
      },
    });
    const { select } = useWorkflowStore.getState();
    select('b.jpg');
    expect(useWorkflowStore.getState().selection).toEqual(['b.jpg']);
    select('d.jpg', 'range');
    expect(useWorkflowStore.getState().selection).toEqual(['b.jpg', 'c.jpg', 'd.jpg']);
    select('c.jpg', 'toggle');
    expect(useWorkflowStore.getState().selection).toEqual(['b.jpg', 'd.jpg']);
    select(null);
    expect(useWorkflowStore.getState().selection).toEqual([]);
  });
});

describe('undo', () => {
  it('does not call the backend when there is nothing to undo or redo', async () => {
    useWorkflowStore.setState({ canUndo: false, canRedo: false });
    // Outside Tauri a backend call would reject; resolving shows none was made.
    await expect(useWorkflowStore.getState().undo()).resolves.toBeUndefined();
    await expect(useWorkflowStore.getState().redo()).resolves.toBeUndefined();
  });
});

describe('step 3', () => {
  const pos = { lat: 38.712, lon: -9.143, ele: null };
  const base = { photo: 'a.jpg', path: '/p/a.jpg' };
  const tagged = (kind: 'track' | 'manual' | 'merged', zoned = false): TagResult => ({
    ...base,
    status: 'tagged',
    sidecar: '/p/a.jpg.xmp',
    place: null,
    taken: null,
    private: zoned,
    embedded: false,
    assignment: {
      pos,
      confidence: 'high',
      origin: kind === 'track' ? { kind, gapS: 3, distanceM: null } : { kind },
    },
  });

  it('names where a position comes from, and what happened after writing', () => {
    expect(applyKind(tagged('track'), false)).toBe('track');
    expect(applyKind(tagged('merged'), false)).toBe('manual');
    expect(applyKind(tagged('track'), true)).toBe('written');
    expect(applyKind({ ...base, status: 'keptExisting', pos }, true)).toBe('existing');
    expect(applyKind({ ...base, status: 'unmatched', reason: 'noTrack' }, false)).toBe('skipped');
    expect(applyKind({ ...base, status: 'cancelled' }, true)).toBe('cancelled');
    expect(applyKind(tagged('track', true), false)).toBe('private');
    expect(applyKind({ ...base, status: 'withheld' }, false)).toBe('withheld');
  });

  it('counts what will be written', () => {
    const counts = applyCounts([
      tagged('track'),
      tagged('manual'),
      tagged('track'),
      { ...base, status: 'unmatched', reason: 'outsideTrack' },
      tagged('track', true),
      { ...base, status: 'withheld' },
    ]);
    expect(counts).toMatchObject({ track: 2, manual: 1, private: 1, withheld: 1, skipped: 1, toWrite: 4, embedded: 0 });
  });

  it('writes coordinates the way each language does', () => {
    const letters = { n: 'N', s: 'S', e: 'O', w: 'W' };
    expect(formatCoordinate(pos, 'en', { ...letters, e: 'E' })).toBe('38.7120° N, 9.1430° W');
    expect(formatCoordinate({ lat: -33.9, lon: 18.42 }, 'de', letters)).toBe('33,9000° S, 18,4200° O');
  });
});

describe('live points', () => {
  it('projects like MapLibre: Greenwich on the equator is the middle of the world', () => {
    expect(mercator(0, 0)).toEqual([0.5, 0.5]);
    const [x, y] = mercator(-9.14, 38.714);
    expect(x).toBeCloseTo(0.474611, 6);
    expect(y).toBeLessThan(0.5);
  });

  it('packs positions relative to an origin and leaves out photos without one', () => {
    const origin = mercator(-9.14, 38.714);
    const packed = packLivePoints(new Float64Array([-9.14, 38.714, 3, NaN, NaN, 0, -9.13, 38.714, 4]), origin);
    expect(packed.length).toBe(6);
    expect([packed[0], packed[1], packed[2]]).toEqual([0, 0, 3]);
    // 0.01° of longitude is about 870 m in Lisbon: still exact in 32-bit floats once relative.
    expect(packed[3]).toBeCloseTo(0.01 / 360, 9);
    expect(packed[5]).toBe(4);
  });

  it('maps relative Mercator units to world pixels', () => {
    const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
    const m = worldMatrix(identity, 512, 0.25, 0.5);
    // The point at the origin lands on (0.25, 0.5) × 512 world pixels.
    expect(Array.from(m.slice(12))).toEqual([128, 256, 0, 1]);
    expect([m[0], m[5]]).toEqual([512, 512]);
  });
});

describe('timeline', () => {
  const HOUR = 3_600_000;
  const t0 = Date.UTC(2026, 10, 14, 9, 0, 0);

  it('selects photos by time, with the clock shift', () => {
    const own = { gps: null, sidecarGps: null };
    const photos = [
      { id: 'a', ...own },
      { id: 'b', ...own },
      { id: 'c', ...own },
      { id: 'phone', gps: { lat: 1, lon: 1, ele: null }, sidecarGps: null },
    ];
    const times = [t0, t0 + HOUR, null, t0];
    expect(photosInTimeRange(photos, times, [], t0 + HOUR + 1, t0 - 1)).toEqual(['a', 'b']);
    // Camera 10 minutes fast: shifted back, b (now 09:50) is past 09:30.
    expect(photosInTimeRange(photos, times, [-600, -600, -600, -600], t0 - HOUR, t0 + HOUR / 2)).toEqual(['a']);
  });

  it('shows the photos with a margin and full-hour labels', () => {
    expect(timelineRange([null])).toBeNull();
    expect(timelineRange([t0, t0 + 20 * HOUR])).toEqual([t0 - 2 * HOUR, t0 + 22 * HOUR]);
    const [start, end] = timelineRange([t0, t0 + 2 * HOUR])!;
    expect([start, end]).toEqual([t0 - HOUR / 4, t0 + 2.25 * HOUR]);
    const ticks = timeTicks(start, end);
    expect(ticks.length).toBeGreaterThanOrEqual(3);
    expect(ticks.length).toBeLessThanOrEqual(8);
    expect(ticks.every((t) => new Date(t).getMinutes() === 0 && t >= start && t <= end)).toBe(true);
  });
});
