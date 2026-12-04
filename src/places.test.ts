import { describe, expect, it } from 'vitest';

import type { Place } from './bindings/Place';
import { circleRing, distanceM, formatRadius, MAX_RECENT_PLACES, rememberPlace, savedAt } from './places';

const at = (name: string, lat: number, lon: number): Place => ({ name, pos: { lat, lon, ele: null }, privacy: null });

describe('places', () => {
  it('remembers recently used places, newest first, without duplicates or saved ones', () => {
    const home = at('Home', 38.7223, -9.1393);
    let recent: Place[] = [];
    for (let i = 0; i < 8; i++) recent = rememberPlace(recent, at(`P${i}`, 38 + i / 100, -9), [home]);
    expect(recent).toHaveLength(MAX_RECENT_PLACES);
    expect(recent[0]?.name).toBe('P7');
    // The same spot again (a few metres off) moves to the front instead of repeating.
    recent = rememberPlace(recent, at('again', 38.05 + 0.0001, -9), [home]);
    expect(recent.map((p) => p.name)).toEqual(['again', 'P7', 'P6', 'P4', 'P3']);
    expect(rememberPlace(recent, at('home again', 38.7224, -9.1393), [home])).toEqual(recent);
    expect(savedAt([home], { lat: 38.7224, lon: -9.1393 })).toBe(home);
  });

  it('draws a zone as a closed circle of the right size', () => {
    const center = { lat: 38.7223, lon: -9.1393 };
    const ring = circleRing(center, 500, 16);
    expect(ring).toHaveLength(17);
    expect(ring[0]).toEqual(ring[16]);
    for (const [lon, lat] of ring) expect(distanceM(center, { lat, lon })).toBeCloseTo(500, 0);
    expect(formatRadius(500, 'de')).toBe('500 m');
    expect(formatRadius(1500, 'de')).toBe('1,5 km');
  });
});
