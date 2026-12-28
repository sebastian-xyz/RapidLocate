// The map: OpenStreetMap tiles through the Rust tile proxy, the track as a line and the photos
// as pins. GL circles draw every pin and bundle (fast at any count); while few are visible,
// HTML markers with previews sit on top.
import * as maplibregl from 'maplibre-gl';
import type { GeoJSONSource, Map as MlMap, StyleSpecification } from 'maplibre-gl';
import 'maplibre-gl/dist/maplibre-gl.css';
import workerUrl from 'maplibre-gl/dist/maplibre-gl-worker.mjs?url';
import { useEffect, useMemo, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { Confidence } from '../bindings/Confidence';
import { photoPreviewUrl, tileUrlTemplate } from '../ipc';
import { LivePointsLayer } from '../livePoints';
import { circleRing } from '../places';
import { useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { pointInPolygon, resolveTheme } from '../workflow';

// In the app the page is not served over https, so MapLibre cannot find its worker itself.
maplibregl.setWorkerUrl(workerUrl);

/** More visible pins than this stay GL circles only; HTML previews would get slow. */
const MAX_HTML_MARKERS = 300;
const MAX_HOUR_LABELS = 48;
const PIN_COLORS: Record<Confidence | 'existing' | 'manual', string> = {
  high: '#22c55e',
  medium: '#f59e0b',
  low: '#ef4444',
  existing: '#e8e8ec',
  manual: '#a78bfa',
};

function pinColor(origin: string, confidence: Confidence): string {
  if (origin === 'track') return PIN_COLORS[confidence];
  return origin === 'existing' ? PIN_COLORS.existing : PIN_COLORS.manual;
}

function rasterPaint(dark: boolean) {
  // OSM has no dark style; dimming keeps the map from glaring in the dark theme.
  return dark
    ? { 'raster-brightness-max': 0.62, 'raster-saturation': -0.55, 'raster-contrast': 0.08 }
    : { 'raster-brightness-max': 1, 'raster-saturation': 0, 'raster-contrast': 0 };
}

function applyRasterTheme(map: MlMap, dark: boolean) {
  if (!map.getLayer('osm')) return;
  for (const [name, value] of Object.entries(rasterPaint(dark))) {
    map.setPaintProperty('osm', name as 'raster-brightness-max', value);
  }
}

/** True once the base style has finished `_load()` and accepts `addSource`/`addLayer`. */
export function isStyleReady(map: MlMap): boolean {
  // During `style.load`, `osm` is already created and `addSource`/`addLayer` succeed,
  // even while `isStyleLoaded()` can still be false until initial tiles update.
  return Boolean(map.getLayer('osm') || map.isStyleLoaded());
}

export interface MapSyncState {
  dark: boolean;
  zones: GeoJSON.FeatureCollection;
  line: GeoJSON.Feature;
  photos: GeoJSON.FeatureCollection;
  dragging: boolean;
  livePositions: Float64Array | null;
}

/** Synchronizes resting layer visibility, HTML markers, and the live WebGL layer with drag state. */
export function syncDraggingState(
  map: MlMap,
  liveLayer: Pick<LivePointsLayer, 'setPositions'>,
  markers: Map<string, maplibregl.Marker>,
  dragging: boolean,
  livePositions: Float64Array | null,
) {
  const show = (layer: string, visible: boolean) => {
    if (map.getLayer(layer)) map.setLayoutProperty(layer, 'visibility', visible ? 'visible' : 'none');
  };
  show('photo-points', !dragging);
  show('photo-clusters', !dragging);
  if (dragging) {
    for (const m of markers.values()) m.remove();
    markers.clear();
    liveLayer.setPositions(livePositions ?? new Float64Array(0));
  } else {
    liveLayer.setPositions(new Float64Array(0));
  }
}

/**
 * Idempotently ensures all application sources/layers exist and applies the latest theme,
 * GeoJSON data, and drag state. Safe to run on both initial `style.load` and subsequent
 * style restorations after WebGL context loss or worker restart.
 */
export function ensureLayersAndSync(
  map: MlMap,
  liveLayer: LivePointsLayer,
  markers: Map<string, maplibregl.Marker>,
  state: MapSyncState,
): boolean {
  if (!isStyleReady(map)) return false;

  if (!map.getSource('zones')) {
    map.addSource('zones', { type: 'geojson', data: { type: 'FeatureCollection', features: [] } });
  }
  if (!map.getLayer('zones-fill')) {
    map.addLayer({
      id: 'zones-fill',
      type: 'fill',
      source: 'zones',
      paint: { 'fill-color': '#fbbf24', 'fill-opacity': 0.12 },
    });
  }
  if (!map.getLayer('zones-line')) {
    map.addLayer({
      id: 'zones-line',
      type: 'line',
      source: 'zones',
      paint: { 'line-color': '#fbbf24', 'line-width': 1.5, 'line-dasharray': [3, 2] },
    });
  }
  if (!map.getSource('track')) {
    map.addSource('track', { type: 'geojson', data: { type: 'FeatureCollection', features: [] } });
  }
  if (!map.getLayer('track')) {
    map.addLayer({
      id: 'track',
      type: 'line',
      source: 'track',
      paint: { 'line-color': '#f59e0b', 'line-width': 3, 'line-opacity': 0.85 },
      layout: { 'line-join': 'round', 'line-cap': 'round' },
    });
  }
  if (!map.getSource('photos')) {
    map.addSource('photos', {
      type: 'geojson',
      data: { type: 'FeatureCollection', features: [] },
      cluster: true,
      clusterRadius: 40,
      clusterMaxZoom: 17,
    });
  }
  if (!map.getLayer('photo-clusters')) {
    map.addLayer({
      id: 'photo-clusters',
      type: 'circle',
      source: 'photos',
      filter: ['has', 'point_count'],
      paint: {
        'circle-color': '#06b6d4',
        'circle-radius': ['step', ['get', 'point_count'], 14, 10, 18, 50, 24],
        'circle-stroke-color': '#0c0c0e',
        'circle-stroke-width': 2,
      },
    });
  }
  if (!map.getLayer(liveLayer.id)) {
    // Plain points for the time slider: one WebGL draw call, updated every frame.
    map.addLayer(liveLayer, map.getLayer('photo-points') ? 'photo-points' : undefined);
  }
  if (!map.getLayer('photo-points')) {
    map.addLayer({
      id: 'photo-points',
      type: 'circle',
      source: 'photos',
      filter: ['!', ['has', 'point_count']],
      paint: {
        'circle-color': ['get', 'color'],
        'circle-radius': 6,
        'circle-stroke-color': '#0c0c0e',
        'circle-stroke-width': 2,
      },
    });
  }

  applyRasterTheme(map, state.dark);
  map.getSource<GeoJSONSource>('zones')?.setData(state.zones);
  map.getSource<GeoJSONSource>('track')?.setData(state.line);
  map.getSource<GeoJSONSource>('photos')?.setData(state.photos);
  syncDraggingState(map, liveLayer, markers, state.dragging, state.livePositions);
  return true;
}

function baseStyle(dark: boolean): StyleSpecification {
  return {
    version: 8,
    sources: {
      osm: {
        type: 'raster',
        tiles: [tileUrlTemplate()],
        tileSize: 256,
        maxzoom: 19,
        // Plain text: a link would navigate the app window away.
        attribution: '© OpenStreetMap contributors',
      },
    },
    layers: [{ id: 'osm', type: 'raster', source: 'osm', paint: rasterPaint(dark) }],
  };
}

function useDarkMap(): boolean {
  const theme = useSettingsStore((s) => s.settings.theme);
  return resolveTheme(theme, window.matchMedia('(prefers-color-scheme: dark)').matches) === 'dark';
}

export function MapView() {
  const { t, i18n } = useTranslation();
  const container = useRef<HTMLDivElement>(null);
  const mapRef = useRef<MlMap | null>(null);
  const markers = useRef(new Map<string, maplibregl.Marker>());
  const hourMarkers = useRef<maplibregl.Marker[]>([]);
  const dark = useDarkMap();
  const { folder, track, placements, selected, selection, select, hovered, setHovered, tool } = useWorkflowStore(
    useShallow((s) => ({
      folder: s.folder,
      track: s.track,
      placements: s.placements,
      selected: s.selected,
      selection: s.selection,
      select: s.select,
      hovered: s.hovered,
      setHovered: s.setHovered,
      tool: s.tool,
    })),
  );
  // Only the start and end of a drag re-render; the positions themselves go to the layer.
  const dragging = useWorkflowStore((s) => s.livePositions !== null);
  const live = useRef(
    new LivePointsLayer('live-points', {
      1: PIN_COLORS.low,
      2: PIN_COLORS.medium,
      3: PIN_COLORS.high,
      4: PIN_COLORS.existing,
    }),
  );
  const lasso = useRef<SVGPolylineElement>(null);
  const lassoPoints = useRef<[number, number][]>([]);
  const syncMarkersRef = useRef<(map: MlMap) => void>(() => {});

  const byId = useMemo(() => new Map(folder?.scan.photos.map((p) => [p.id, p]) ?? []), [folder]);
  const photos = useMemo<GeoJSON.FeatureCollection>(
    () => ({
      type: 'FeatureCollection',
      features: placements.flatMap((p) =>
        p.status === 'placed'
          ? [
              {
                type: 'Feature',
                geometry: { type: 'Point', coordinates: [p.assignment.pos.lon, p.assignment.pos.lat] },
                properties: {
                  id: p.id,
                  color: pinColor(p.assignment.origin.kind, p.assignment.confidence),
                },
              },
            ]
          : [],
      ),
    }),
    [placements],
  );
  // Privacy zones as circles: photos placed inside get the zone's stand-in or no position.
  const places = useSettingsStore((s) => s.settings.places);
  const zones = useMemo<GeoJSON.FeatureCollection>(
    () => ({
      type: 'FeatureCollection',
      features: places.flatMap((place) =>
        place.privacy
          ? [
              {
                type: 'Feature',
                geometry: { type: 'Polygon', coordinates: [circleRing(place.pos, place.privacy.radiusM)] },
                properties: { name: place.name },
              },
            ]
          : [],
      ),
    }),
    [places],
  );
  const line = useMemo<GeoJSON.Feature>(
    () => ({ type: 'Feature', geometry: { type: 'LineString', coordinates: track?.line ?? [] }, properties: {} }),
    [track],
  );
  const latestStateRef = useRef({ dark, zones, line, photos, dragging });
  useEffect(() => {
    latestStateRef.current = { dark, zones, line, photos, dragging };
  }, [dark, zones, line, photos, dragging]);

  // Create the map once.
  useEffect(() => {
    if (!container.current) return;
    const map = new maplibregl.Map({
      container: container.current,
      style: baseStyle(dark),
      center: [10, 50],
      zoom: 3,
      attributionControl: { compact: true },
      // MapLibre's own labels for screen readers and tooltips, in the app's language.
      locale: {
        'Map.Title': t('map.label'),
        'NavigationControl.ZoomIn': t('map.zoomInControl'),
        'NavigationControl.ZoomOut': t('map.zoomOutControl'),
        'NavigationControl.ResetBearing': t('map.resetBearing'),
        'AttributionControl.ToggleAttribution': t('map.attribution'),
        'AttributionControl.MapFeedback': t('map.feedback'),
        'Marker.Title': t('map.marker'),
        'Popup.Close': t('map.close'),
      },
    });
    map.addControl(new maplibregl.NavigationControl({ showCompass: false }), 'top-right');
    const onStyleLoad = () => {
      ensureLayersAndSync(map, live.current, markers.current, {
        ...latestStateRef.current,
        livePositions: useWorkflowStore.getState().livePositions,
      });
    };
    const onIdle = () => {
      if (useWorkflowStore.getState().livePositions === null) syncMarkersRef.current(map);
    };
    map.on('style.load', onStyleLoad);
    map.on('idle', onIdle);
    if (isStyleReady(map)) onStyleLoad();
    mapRef.current = map;
    const currentMarkers = markers.current;
    return () => {
      map.off('style.load', onStyleLoad);
      map.off('idle', onIdle);
      currentMarkers.clear();
      map.remove();
      mapRef.current = null;
    };
    // The map is created once; theme and data are applied by the effects below and on every `style.load`.
    // MapLibre's own labels keep the language the map was created in, until the step is opened again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /** HTML markers with previews for what is visible, if not too many. */
  function syncMarkers(map: MlMap) {
    if (!map.getLayer('photo-points')) return;
    const features = map.queryRenderedFeatures({ layers: ['photo-points', 'photo-clusters'] });
    const wanted = new Map<string, maplibregl.MapGeoJSONFeature>();
    for (const f of features) {
      const key = f.properties.cluster ? `c${String(f.properties.cluster_id)}` : `p${String(f.properties.id)}`;
      wanted.set(key, f);
    }
    if (wanted.size > MAX_HTML_MARKERS) wanted.clear();
    for (const [key, marker] of markers.current) {
      if (!wanted.has(key)) {
        marker.remove();
        markers.current.delete(key);
      }
    }
    for (const [key, f] of wanted) {
      if (markers.current.has(key) || f.geometry.type !== 'Point') continue;
      const lngLat = f.geometry.coordinates as [number, number];
      const element = f.properties.cluster
        ? clusterElement(map, Number(f.properties.cluster_id), Number(f.properties.point_count), lngLat)
        : pinElement(String(f.properties.id), String(f.properties.color));
      const anchor = f.properties.cluster ? 'center' : 'bottom';
      markers.current.set(key, new maplibregl.Marker({ element, anchor }).setLngLat(lngLat).addTo(map));
    }
    highlight();
  }

  function pinElement(id: string, color: string): HTMLElement {
    const root = document.createElement('button');
    root.type = 'button';
    root.className = 'rl-pin';
    root.dataset.id = id;
    root.title = id;
    const frame = document.createElement('span');
    frame.className = 'rl-pin-frame';
    frame.style.borderColor = color;
    const photo = byId.get(id);
    if (photo) {
      const img = document.createElement('img');
      img.alt = '';
      img.decoding = 'async';
      img.src = photoPreviewUrl(photo, 256);
      img.onerror = () => img.remove();
      frame.append(img);
      // The large preview only once someone looks closer, with the mouse or the keyboard.
      const enlarge = () => {
        if (!img.dataset.large) {
          img.dataset.large = '1';
          img.src = photoPreviewUrl(photo, 1024);
        }
      };
      root.addEventListener('mouseenter', enlarge);
      root.addEventListener('focus', enlarge);
    }
    root.append(frame);
    for (const [on, off] of [
      ['mouseenter', 'mouseleave'],
      ['focus', 'blur'],
    ] as const) {
      root.addEventListener(on, () => setHovered(id));
      root.addEventListener(off, () => setHovered(null));
    }
    root.addEventListener('click', (e) => {
      e.stopPropagation();
      select(id, e.ctrlKey || e.metaKey ? 'toggle' : e.shiftKey ? 'range' : 'replace');
    });
    return root;
  }

  function clusterElement(map: MlMap, clusterId: number, count: number, lngLat: [number, number]): HTMLElement {
    const root = document.createElement('button');
    root.type = 'button';
    root.className = 'rl-cluster';
    root.textContent = String(count);
    root.title = t('map.zoomIn', { count });
    root.addEventListener('click', (e) => {
      e.stopPropagation();
      const source = map.getSource<GeoJSONSource>('photos');
      void source?.getClusterExpansionZoom(clusterId).then((zoom) => map.easeTo({ center: lngLat, zoom }));
    });
    return root;
  }

  function highlight() {
    const { hovered: hover, selection: chosen } = useWorkflowStore.getState();
    const selectedKeys = new Set(chosen.map((id) => `p${id}`));
    for (const [key, marker] of markers.current) {
      marker.getElement().classList.toggle('is-selected', selectedKeys.has(key));
      marker.getElement().classList.toggle('is-hovered', key === `p${hover}`);
    }
  }

  // Time slider: while dragging only the live layer, fed from the binary positions.
  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    syncDraggingState(map, live.current, markers.current, dragging, useWorkflowStore.getState().livePositions);
  }, [dragging]);
  useEffect(() => {
    live.current.setPositions(useWorkflowStore.getState().livePositions ?? new Float64Array(0));
    return useWorkflowStore.subscribe((state, previous) => {
      if (state.livePositions !== previous.livePositions) {
        live.current.setPositions(state.livePositions ?? new Float64Array(0));
      }
    });
  }, []);

  useEffect(() => {
    syncMarkersRef.current = syncMarkers;
  });

  useEffect(() => {
    highlight();
  }, [hovered, selection]);

  // A search result: go there and mark it.
  const mapFocus = useWorkflowStore((s) => s.mapFocus);
  const focusMarker = useRef<maplibregl.Marker | null>(null);
  useEffect(() => {
    const map = mapRef.current;
    focusMarker.current?.remove();
    focusMarker.current = null;
    if (!map || !mapFocus) return;
    const { lon, lat, bounds, label } = mapFocus;
    if (bounds) map.fitBounds(bounds, { padding: 80, maxZoom: 17, duration: 600 });
    else map.flyTo({ center: [lon, lat], zoom: Math.max(map.getZoom(), 16), duration: 600 });
    const marker = new maplibregl.Marker({ color: '#06b6d4' }).setLngLat([lon, lat]).addTo(map);
    marker.getElement().title = label;
    focusMarker.current = marker;
  }, [mapFocus]);

  // Tools: "place" waits for a click on the map; "lasso" draws instead of panning.
  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    map.getCanvas().style.cursor = tool === 'lasso' || tool === 'place' ? 'crosshair' : '';
    if (tool === 'lasso') map.dragPan.disable();
    else map.dragPan.enable();
    if (tool !== 'place') return;
    const onClick = (e: maplibregl.MapMouseEvent) =>
      void useWorkflowStore.getState().placeSelection(e.lngLat.lat, e.lngLat.lng);
    map.once('click', onClick);
    return () => void map.off('click', onClick);
  }, [tool]);

  /** Lasso: draw with the pointer, select every placed photo inside (bundled ones too). */
  function lassoHandlers() {
    const draw = () => lasso.current?.setAttribute('points', lassoPoints.current.map((p) => p.join(',')).join(' '));
    const reset = () => {
      lassoPoints.current = [];
      draw();
    };
    return {
      onPointerDown: (e: React.PointerEvent<SVGSVGElement>) => {
        try {
          e.currentTarget.setPointerCapture(e.pointerId);
        } catch {
          // Synthetic events in tests may not have an active pointer.
        }
        const r = e.currentTarget.getBoundingClientRect();
        lassoPoints.current = [[e.clientX - r.left, e.clientY - r.top]];
        draw();
      },
      onPointerMove: (e: React.PointerEvent<SVGSVGElement>) => {
        if (lassoPoints.current.length === 0) return;
        const r = e.currentTarget.getBoundingClientRect();
        lassoPoints.current.push([e.clientX - r.left, e.clientY - r.top]);
        draw();
      },
      onPointerUp: () => {
        const map = mapRef.current;
        const polygon = lassoPoints.current;
        reset();
        const store = useWorkflowStore.getState();
        if (!map || polygon.length < 3) return store.setTool('none');
        const inside = store.placements.flatMap((p) => {
          if (p.status !== 'placed') return [];
          const { x, y } = map.project([p.assignment.pos.lon, p.assignment.pos.lat]);
          return pointInPolygon([x, y], polygon) ? [p.id] : [];
        });
        store.selectMany(inside);
        store.setTool('none');
      },
      onPointerCancel: () => {
        reset();
        useWorkflowStore.getState().setTool('none');
      },
    };
  }

  // Theme.
  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    applyRasterTheme(map, dark);
  }, [dark]);

  // Data, and the view to fit it when a folder or track arrives.
  useEffect(() => {
    for (const m of markers.current.values()) m.remove();
    markers.current.clear();
    const map = mapRef.current;
    if (!map || !map.getSource('photos')) return;
    map.getSource<GeoJSONSource>('track')?.setData(line);
    map.getSource<GeoJSONSource>('photos')?.setData(photos);
  }, [line, photos]);

  useEffect(() => {
    const map = mapRef.current;
    if (!map || !map.getSource('zones')) return;
    map.getSource<GeoJSONSource>('zones')?.setData(zones);
  }, [zones]);

  const boundsKey = `${folder?.root ?? ''}|${track?.sources.map((s) => s.key).join(',') ?? ''}|${photos.features.length > 0}`;
  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    const coords: [number, number][] = [
      ...(track?.line ?? []),
      ...photos.features.map((f: GeoJSON.Feature) => (f.geometry as GeoJSON.Point).coordinates as [number, number]),
    ];
    if (coords.length === 0) return;
    const bounds = coords.reduce((b, c) => b.extend(c), new maplibregl.LngLatBounds(coords[0], coords[0]));
    map.fitBounds(bounds, { padding: 60, maxZoom: 16, duration: 0 });
    // Only when what is shown changes in kind, not on every slider step.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [boundsKey]);

  // Hour labels along the track.
  useEffect(() => {
    const map = mapRef.current;
    for (const m of hourMarkers.current) m.remove();
    hourMarkers.current = [];
    if (!map || !track || track.hours.length > MAX_HOUR_LABELS) return;
    const format = new Intl.DateTimeFormat(i18n.resolvedLanguage, { hour: '2-digit', minute: '2-digit' });
    for (const h of track.hours) {
      const label = document.createElement('span');
      label.className = 'rl-hour';
      label.textContent = format.format(new Date(h.time));
      hourMarkers.current.push(new maplibregl.Marker({ element: label }).setLngLat([h.lon, h.lat]).addTo(map));
    }
  }, [track, i18n.resolvedLanguage]);

  // Selection: highlight, and bring a pin chosen in the list into view.
  useEffect(() => {
    highlight();
    const map = mapRef.current;
    const placed = placements.find((p) => p.id === selected && p.status === 'placed');
    if (map && placed?.status === 'placed') {
      const { lon, lat } = placed.assignment.pos;
      if (!map.getBounds().contains([lon, lat])) map.easeTo({ center: [lon, lat] });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected]);

  return (
    <>
      {/* MapLibre names its canvas as the map region (locale above). */}
      <div ref={container} className="size-full" />
      {tool === 'lasso' && (
        <svg className="absolute inset-0 z-10 size-full cursor-crosshair touch-none" {...lassoHandlers()}>
          <polyline ref={lasso} fill="rgb(6 182 212 / 0.15)" stroke="#06b6d4" strokeWidth={2} strokeDasharray="6 4" />
        </svg>
      )}
    </>
  );
}
