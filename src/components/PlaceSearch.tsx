import { History, MapPin, Search, Shield, Star } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { Place } from '../bindings/Place';
import { errorMessage, parseLocation, searchPlaces } from '../ipc';
import { savedAt } from '../places';
import { useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { formatCoordinate } from '../workflow';

interface Hit {
  name: string;
  label: string;
  lat: number;
  lon: number;
  bounds: [number, number, number, number] | null;
  /** Coordinates typed in: their label is their name. */
  coordinates?: boolean;
}

/**
 * Find a place by name, address, coordinates or map link. Coordinates and links are read
 * locally; only names and addresses go to the search service, and only on submit. Before a
 * search, saved and recently used places are offered.
 */
export function PlaceSearch() {
  const { t, i18n } = useTranslation();
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<Hit[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { places, recentPlaces } = useSettingsStore(
    useShallow((s) => ({ places: s.settings.places, recentPlaces: s.settings.recentPlaces })),
  );
  const language = i18n.resolvedLanguage ?? 'en';
  const letters = { n: t('coords.n'), s: t('coords.s'), e: t('coords.e'), w: t('coords.w') };
  const fromPlace = (place: Place): Hit => ({
    name: place.name,
    label: formatCoordinate(place.pos, language, letters),
    lat: place.pos.lat,
    lon: place.pos.lon,
    bounds: null,
  });

  const submit = async () => {
    if (!query.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const pos = await parseLocation(query);
      const found: Hit[] = pos
        ? [
            {
              name: t('search.coordinates'),
              label: formatCoordinate(pos, language, letters),
              ...pos,
              bounds: null,
              coordinates: true,
            },
          ]
        : (await searchPlaces(query, language)).map((p) => ({
            name: p.name,
            label: p.label,
            lat: p.pos.lat,
            lon: p.pos.lon,
            bounds: p.bounds,
          }));
      setHits(found);
      const [first] = found;
      if (found.length === 1 && first) focus(first);
    } catch (e) {
      setHits(null);
      setError(errorMessage(t, e));
    } finally {
      setBusy(false);
    }
  };

  const focus = (hit: Hit) =>
    useWorkflowStore.getState().focusMap({ lon: hit.lon, lat: hit.lat, bounds: hit.bounds, label: hit.label });
  const quick = hits === null && !query.trim() && !busy;

  return (
    <div className="flex w-96 max-w-full flex-col gap-1.5 rounded-xl border border-app-border bg-app-panel/95 p-1.5 shadow-lg">
      <form
        role="search"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
        className="flex gap-1.5"
      >
        <input
          autoFocus
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            if (!e.target.value.trim()) setHits(null);
          }}
          placeholder={t('search.placeholder')}
          aria-label={t('search.label')}
          maxLength={200}
          className="min-w-0 flex-1 rounded-md border border-app-border bg-app-card px-2 py-1 text-sm text-txt-primary"
        />
        <button
          type="submit"
          disabled={busy}
          aria-label={t('search.submit')}
          title={t('search.submit')}
          className="flex items-center rounded-md border-0 bg-accent px-2.5 text-app-deepest disabled:opacity-50"
        >
          <Search aria-hidden className="size-4" />
        </button>
      </form>
      <p className="m-0 px-1 text-[11px] text-txt-secondary">{t('search.privacy')}</p>
      {busy && <p className="m-0 px-1 text-xs text-txt-secondary">{t('search.searching')}</p>}
      {error && (
        <p role="alert" className="m-0 rounded-md bg-danger/10 p-2 text-xs">
          {error}
        </p>
      )}
      {quick && places.length > 0 && (
        <PlaceList title={t('places.saved')}>
          {places.map((place) => (
            <PlaceRow key={`${place.pos.lat},${place.pos.lon}`} hit={fromPlace(place)} onFocus={focus} saved={place} />
          ))}
        </PlaceList>
      )}
      {quick && recentPlaces.length > 0 && (
        <PlaceList title={t('places.recent')}>
          {recentPlaces.map((place) => (
            <PlaceRow key={`${place.pos.lat},${place.pos.lon}`} hit={fromPlace(place)} onFocus={focus} recent />
          ))}
        </PlaceList>
      )}
      {hits?.length === 0 && <p className="m-0 px-1 text-xs text-txt-secondary">{t('search.nothing')}</p>}
      {hits && hits.length > 0 && (
        <PlaceList title={t('search.results')}>
          {hits.map((hit) => (
            <PlaceRow
              key={`${hit.lat},${hit.lon},${hit.label}`}
              hit={hit}
              onFocus={focus}
              saved={savedAt(places, hit)}
            />
          ))}
        </PlaceList>
      )}
    </div>
  );
}

function PlaceList({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col">
      <div aria-hidden className="px-2 pt-1 text-[10px] font-bold tracking-wide text-txt-secondary uppercase">
        {title}
      </div>
      <ul className="m-0 flex max-h-60 list-none flex-col overflow-auto p-0">{children}</ul>
    </section>
  );
}

/** One place: shows it on the map; saves it (star); places the selection there. */
function PlaceRow({
  hit,
  onFocus,
  saved,
  recent = false,
}: {
  hit: Hit;
  onFocus: (hit: Hit) => void;
  saved?: Place | undefined;
  recent?: boolean;
}) {
  const { t } = useTranslation();
  const count = useWorkflowStore((s) => s.selection.length);
  const placeSelection = useWorkflowStore((s) => s.placeSelection);
  const { savePlace, notePlace } = useSettingsStore(
    useShallow((s) => ({ savePlace: s.savePlace, notePlace: s.notePlace })),
  );
  const place: Place = {
    name: hit.coordinates ? hit.label : hit.name,
    pos: { lat: hit.lat, lon: hit.lon, ele: null },
    privacy: null,
  };
  const Icon = saved?.privacy ? Shield : recent ? History : null;

  return (
    <li className="flex items-center gap-1 rounded-md hover:bg-app-card">
      <button
        type="button"
        onClick={() => onFocus(hit)}
        className="flex min-w-0 flex-1 items-center gap-2 border-0 bg-transparent px-2 py-1.5 text-left"
      >
        {Icon && (
          <Icon
            aria-label={saved?.privacy ? t('places.zone') : undefined}
            aria-hidden={!saved?.privacy}
            className="size-3.5 shrink-0 text-txt-secondary"
          />
        )}
        <span className="flex min-w-0 flex-col">
          <span className="truncate text-sm font-semibold text-txt-primary">{hit.name}</span>
          {hit.label !== hit.name && <span className="truncate text-[11px] text-txt-secondary">{hit.label}</span>}
        </span>
      </button>
      <button
        type="button"
        disabled={saved !== undefined}
        onClick={() => void savePlace(place)}
        aria-label={saved ? t('places.isSaved') : t('places.save', { name: place.name })}
        title={saved ? t('places.isSaved') : t('places.saveHint')}
        className="flex size-7 shrink-0 items-center justify-center rounded-md border-0 bg-transparent text-txt-secondary enabled:hover:text-accent disabled:text-zone"
      >
        <Star aria-hidden className={`size-4 ${saved ? 'fill-current' : ''}`} />
      </button>
      {count > 0 && (
        <button
          type="button"
          onClick={() => {
            onFocus(hit);
            void placeSelection(hit.lat, hit.lon);
            if (!saved) void notePlace(place);
          }}
          className="flex shrink-0 items-center gap-1 rounded-md border-0 bg-accent px-2 py-1 text-xs font-bold text-app-deepest"
        >
          <MapPin aria-hidden className="size-3.5" />
          {t('search.placeHere', { count })}
        </button>
      )}
    </li>
  );
}
