import type { Map as MlMap, Marker } from 'maplibre-gl';
import { describe, expect, it, vi } from 'vitest';

vi.mock('maplibre-gl', () => ({
  setWorkerUrl: vi.fn(),
}));
vi.mock('maplibre-gl/dist/maplibre-gl.css', () => ({}));
vi.mock('maplibre-gl/dist/maplibre-gl-worker.mjs?url', () => ({ default: 'worker.mjs' }));

import { ensureLayersAndSync, isStyleReady, syncDraggingState, type MapSyncState } from './components/MapView';
import type { LivePointsLayer } from './livePoints';

interface FakeSource {
  data: unknown;
  setData: ReturnType<typeof vi.fn>;
}

function createFakeMap(opts: { styleLoaded?: boolean; hasOsm?: boolean } = {}) {
  const sources = new Map<string, FakeSource>();
  const layers = new Map<string, Record<string, unknown>>();
  const layerOrder: string[] = [];
  const paintProps = new Map<string, Record<string, unknown>>();
  const layoutProps = new Map<string, Record<string, unknown>>();
  let styleLoaded = opts.styleLoaded ?? false;

  if (opts.hasOsm) {
    layers.set('osm', { id: 'osm', type: 'raster' });
    layerOrder.push('osm');
  }

  const map = {
    isStyleLoaded: vi.fn(() => styleLoaded),
    getSource: vi.fn((id: string) => sources.get(id)),
    addSource: vi.fn((id: string, spec: { data?: unknown }) => {
      if (!styleLoaded && !layers.has('osm')) throw new Error('Style is not done loading.');
      if (sources.has(id)) throw new Error(`Source "${id}" already exists.`);
      const src: FakeSource = {
        data: spec.data,
        setData: vi.fn((next: unknown) => {
          src.data = next;
        }),
      };
      sources.set(id, src);
    }),
    getLayer: vi.fn((id: string) => layers.get(id)),
    addLayer: vi.fn((layer: { id: string }, beforeId?: string) => {
      if (!styleLoaded && !layers.has('osm')) throw new Error('Style is not done loading.');
      if (layers.has(layer.id)) throw new Error(`Layer "${layer.id}" already exists.`);
      layers.set(layer.id, layer);
      if (beforeId) {
        const idx = layerOrder.indexOf(beforeId);
        if (idx >= 0) layerOrder.splice(idx, 0, layer.id);
        else layerOrder.push(layer.id);
      } else {
        layerOrder.push(layer.id);
      }
    }),
    setPaintProperty: vi.fn((id: string, name: string, value: unknown) => {
      const current = paintProps.get(id) ?? {};
      current[name] = value;
      paintProps.set(id, current);
    }),
    setLayoutProperty: vi.fn((id: string, name: string, value: unknown) => {
      const current = layoutProps.get(id) ?? {};
      current[name] = value;
      layoutProps.set(id, current);
    }),
  };

  return {
    map: map as unknown as MlMap,
    mocks: map,
    sources,
    layers,
    layerOrder,
    paintProps,
    layoutProps,
    setStyleLoaded: (v: boolean) => {
      styleLoaded = v;
    },
    dropCustomLayersForRestore: () => {
      layers.delete('live-points');
      const idx = layerOrder.indexOf('live-points');
      if (idx >= 0) layerOrder.splice(idx, 1);
    },
  };
}

function emptyState(overrides: Partial<MapSyncState> = {}): MapSyncState {
  return {
    dark: false,
    zones: { type: 'FeatureCollection', features: [] },
    line: { type: 'Feature', geometry: { type: 'LineString', coordinates: [] }, properties: {} },
    photos: { type: 'FeatureCollection', features: [] },
    dragging: false,
    livePositions: null,
    ...overrides,
  };
}

function createFakeLiveLayer() {
  return {
    id: 'live-points',
    type: 'custom' as const,
    setPositions: vi.fn(),
  } as unknown as LivePointsLayer & { setPositions: ReturnType<typeof vi.fn> };
}

describe('MapView layer and state synchronization', () => {
  it('refuses to add sources or layers while the style is not ready', () => {
    const { map, mocks } = createFakeMap({ styleLoaded: false, hasOsm: false });
    const live = createFakeLiveLayer();

    expect(isStyleReady(map)).toBe(false);
    expect(ensureLayersAndSync(map, live, new Map(), emptyState())).toBe(false);
    expect(mocks.addSource).not.toHaveBeenCalled();
    expect(mocks.addLayer).not.toHaveBeenCalled();
  });

  it('adds all layers and synchronizes drag state on style.load even before tiles finish loading', () => {
    const { map, layerOrder, layoutProps, paintProps } = createFakeMap({ styleLoaded: false, hasOsm: true });
    const live = createFakeLiveLayer();
    const removed = vi.fn();
    const markers = new Map<string, Marker>([['p1', { remove: removed } as unknown as Marker]]);
    const livePositions = new Float64Array([10, 50, 3]);

    expect(ensureLayersAndSync(map, live, markers, emptyState({ dark: true, dragging: true, livePositions }))).toBe(
      true,
    );

    expect(layerOrder).toEqual([
      'osm',
      'zones-fill',
      'zones-line',
      'track',
      'photo-clusters',
      'live-points',
      'photo-points',
    ]);
    expect(paintProps.get('osm')).toEqual({
      'raster-brightness-max': 0.62,
      'raster-saturation': -0.55,
      'raster-contrast': 0.08,
    });
    expect(layoutProps.get('photo-points')?.visibility).toBe('none');
    expect(layoutProps.get('photo-clusters')?.visibility).toBe('none');
    expect(removed).toHaveBeenCalledTimes(1);
    expect(markers.size).toBe(0);
    expect(live.setPositions).toHaveBeenCalledWith(livePositions);
  });

  it('idempotently restores the dropped live-points layer in place and refreshes theme and data after context loss', () => {
    const fake = createFakeMap({ styleLoaded: true, hasOsm: true });
    const live = createFakeLiveLayer();
    const markers = new Map<string, Marker>();

    // Initial load.
    ensureLayersAndSync(fake.map, live, markers, emptyState({ dark: false, dragging: false }));
    expect(fake.mocks.addSource).toHaveBeenCalledTimes(3);
    expect(fake.mocks.addLayer).toHaveBeenCalledTimes(6);

    // Simulate WebGL context restoration / worker restart: standard layers restored, custom layer dropped.
    fake.dropCustomLayersForRestore();
    fake.mocks.addSource.mockClear();
    fake.mocks.addLayer.mockClear();

    const updatedPhotos: GeoJSON.FeatureCollection = {
      type: 'FeatureCollection',
      features: [
        {
          type: 'Feature',
          geometry: { type: 'Point', coordinates: [11, 51] },
          properties: { id: 'p1', color: '#fff' },
        },
      ],
    };
    const livePositions = new Float64Array([11, 51, 3]);

    ensureLayersAndSync(
      fake.map,
      live,
      markers,
      emptyState({ dark: true, photos: updatedPhotos, dragging: true, livePositions }),
    );

    expect(fake.mocks.addSource).not.toHaveBeenCalled();
    expect(fake.mocks.addLayer).toHaveBeenCalledTimes(1);
    expect(fake.mocks.addLayer).toHaveBeenCalledWith(live, 'photo-points');
    expect(fake.layerOrder).toEqual([
      'osm',
      'zones-fill',
      'zones-line',
      'track',
      'photo-clusters',
      'live-points',
      'photo-points',
    ]);
    expect(fake.sources.get('photos')?.data).toEqual(updatedPhotos);
    expect(fake.paintProps.get('osm')?.['raster-brightness-max']).toBe(0.62);
    expect(fake.layoutProps.get('photo-points')?.visibility).toBe('none');
    expect(live.setPositions).toHaveBeenLastCalledWith(livePositions);
  });

  it('clears the live layer when dragging ends even before map layers exist', () => {
    const { map } = createFakeMap({ styleLoaded: false, hasOsm: false });
    const live = createFakeLiveLayer();
    syncDraggingState(map, live, new Map(), false, null);
    expect(live.setPositions).toHaveBeenCalledWith(new Float64Array(0));
  });
});
