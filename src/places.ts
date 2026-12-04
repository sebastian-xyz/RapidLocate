// Saved places and privacy zones: what the search offers, what is kept as
// recently used, and the circles the map draws. The zones themselves are applied in Rust.
import type { GeoPoint } from './bindings/GeoPoint';
import type { Place } from './bindings/Place';

/** Recently used places kept, newest first. */
export const MAX_RECENT_PLACES = 5;
/** Closer than this, two places are the same. */
const SAME_PLACE_M = 25;
/** Zone radius limits and default, metres; as `rapidlocate_core::privacy`. */
export const ZONE_RADIUS = { min: 50, max: 10_000, default: 500 } as const;

const EARTH_RADIUS_M = 6_371_008.8;
const rad = (deg: number) => (deg * Math.PI) / 180;

/** Great-circle distance in metres (haversine). */
export function distanceM(a: Pick<GeoPoint, 'lat' | 'lon'>, b: Pick<GeoPoint, 'lat' | 'lon'>): number {
  const h =
    Math.sin(rad(b.lat - a.lat) / 2) ** 2 +
    Math.cos(rad(a.lat)) * Math.cos(rad(b.lat)) * Math.sin(rad(b.lon - a.lon) / 2) ** 2;
  return 2 * EARTH_RADIUS_M * Math.asin(Math.min(1, Math.sqrt(h)));
}

export function isSamePlace(a: Pick<GeoPoint, 'lat' | 'lon'>, b: Pick<GeoPoint, 'lat' | 'lon'>): boolean {
  return distanceM(a, b) < SAME_PLACE_M;
}

/** The saved place at `pos`, if there is one. */
export function savedAt(places: readonly Place[], pos: Pick<GeoPoint, 'lat' | 'lon'>): Place | undefined {
  return places.find((p) => isSamePlace(p.pos, pos));
}

/** `recent` with `place` in front, without duplicates or saved places, capped. */
export function rememberPlace(recent: readonly Place[], place: Place, saved: readonly Place[]): Place[] {
  if (savedAt(saved, place.pos)) return [...recent];
  const rest = recent.filter((p) => !isSamePlace(p.pos, place.pos));
  return [{ name: place.name, pos: place.pos, privacy: null }, ...rest].slice(0, MAX_RECENT_PLACES);
}

/** A circle of `radiusM` around `center` as a closed ring of `[lon, lat]`, for the map. */
export function circleRing(center: Pick<GeoPoint, 'lat' | 'lon'>, radiusM: number, steps = 64): [number, number][] {
  const angle = radiusM / EARTH_RADIUS_M;
  const [lat1, lon1] = [rad(center.lat), rad(center.lon)];
  const ring: [number, number][] = [];
  for (let i = 0; i <= steps; i++) {
    const bearing = (i / steps) * 2 * Math.PI;
    const lat2 = Math.asin(Math.sin(lat1) * Math.cos(angle) + Math.cos(lat1) * Math.sin(angle) * Math.cos(bearing));
    const lon2 =
      lon1 +
      Math.atan2(
        Math.sin(bearing) * Math.sin(angle) * Math.cos(lat1),
        Math.cos(angle) - Math.sin(lat1) * Math.sin(lat2),
      );
    ring.push([(lon2 * 180) / Math.PI, (lat2 * 180) / Math.PI]);
  }
  return ring;
}

/** "500 m", "1.5 km". */
export function formatRadius(metres: number, locale: string): string {
  return metres < 1000
    ? `${new Intl.NumberFormat(locale).format(metres)} m`
    : `${new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(metres / 1000)} km`;
}
