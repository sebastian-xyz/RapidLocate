import { Shield, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { Place } from '../bindings/Place';
import type { PrivacyMode } from '../bindings/PrivacyMode';
import { formatRadius, ZONE_RADIUS } from '../places';
import { useSettingsStore } from '../stores/settingsStore';
import { formatCoordinate } from '../workflow';

const RADII = [100, 200, 500, 1000, 2000, 5000] as const;
const MODES: PrivacyMode[] = ['nearby', 'omit'];

/**
 * Saved places and privacy zones. Places are saved from the search on the
 * map; here they are renamed, removed, or made a zone.
 */
export function PlacesSettings() {
  const { t } = useTranslation();
  const { places, recentPlaces, update } = useSettingsStore(
    useShallow((s) => ({ places: s.settings.places, recentPlaces: s.settings.recentPlaces, update: s.update })),
  );
  const change = (index: number, place: Place | null) =>
    void update({
      places: place ? places.map((p, i) => (i === index ? place : p)) : places.filter((_, i) => i !== index),
    });

  return (
    <div className="flex flex-col gap-3">
      <p className="m-0 text-sm text-txt-secondary">{t('places.hint')}</p>
      {places.length === 0 ? (
        <p className="m-0 text-sm text-txt-secondary">{t('places.none')}</p>
      ) : (
        <ul aria-label={t('places.saved')} className="m-0 flex list-none flex-col gap-2 p-0">
          {places.map((place, i) => (
            <PlaceItem key={`${i}:${place.pos.lat},${place.pos.lon}`} place={place} onChange={(p) => change(i, p)} />
          ))}
        </ul>
      )}
      {recentPlaces.length > 0 && (
        <div className="flex items-center justify-between gap-4 text-sm">
          <span className="text-txt-secondary">{t('places.recentCount', { count: recentPlaces.length })}</span>
          <button
            type="button"
            onClick={() => void update({ recentPlaces: [] })}
            className="rounded-md border border-app-border bg-transparent px-2.5 py-1 text-txt-primary hover:bg-app-card"
          >
            {t('places.forgetRecent')}
          </button>
        </div>
      )}
    </div>
  );
}

function PlaceItem({ place, onChange }: { place: Place; onChange: (place: Place | null) => void }) {
  const { t, i18n } = useTranslation();
  const language = i18n.resolvedLanguage ?? 'en';
  const letters = { n: t('coords.n'), s: t('coords.s'), e: t('coords.e'), w: t('coords.w') };
  // The name being typed; saved on leaving the field.
  const [draft, setDraft] = useState<string | null>(null);
  const commitName = () => {
    const name = draft?.trim();
    setDraft(null);
    if (name && name !== place.name) onChange({ ...place, name });
  };
  const privacy = place.privacy;
  const coordinates = formatCoordinate(place.pos, language, letters);

  return (
    <li className="flex flex-col gap-2 rounded-lg border border-app-border bg-app-card/40 p-2.5">
      <div className="flex items-center gap-2">
        <input
          aria-label={t('places.name')}
          value={draft ?? place.name}
          maxLength={100}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={commitName}
          onKeyDown={(e) => e.key === 'Enter' && commitName()}
          className="min-w-0 flex-1 rounded-md border border-app-border bg-app-card px-2 py-1 text-sm font-semibold text-txt-primary"
        />
        <button
          type="button"
          onClick={() => onChange(null)}
          aria-label={t('places.remove', { name: place.name })}
          title={t('places.remove', { name: place.name })}
          className="flex size-7 items-center justify-center rounded-md border-0 bg-transparent text-txt-secondary hover:text-danger"
        >
          <Trash2 aria-hidden className="size-4" />
        </button>
      </div>
      {coordinates !== place.name && <span className="text-xs text-txt-secondary tabular-nums">{coordinates}</span>}
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          checked={privacy !== null}
          onChange={(e) =>
            onChange({
              ...place,
              privacy: e.target.checked ? { radiusM: ZONE_RADIUS.default, mode: 'nearby', standIn: null } : null,
            })
          }
          className="size-4 accent-accent"
        />
        <Shield aria-hidden className="size-3.5 text-zone" />
        {t('places.zone')}
      </label>
      {privacy && (
        <div className="flex flex-wrap items-center gap-2 pl-6 text-sm">
          <select
            aria-label={t('places.radius')}
            value={privacy.radiusM}
            onChange={(e) => onChange({ ...place, privacy: { ...privacy, radiusM: Number(e.target.value) } })}
            className="rounded-md border border-app-border bg-app-card px-2 py-1 text-txt-primary"
          >
            {[...new Set([...RADII, privacy.radiusM])]
              .sort((a, b) => a - b)
              .map((r) => (
                <option key={r} value={r}>
                  {t('places.within', { radius: formatRadius(r, language) })}
                </option>
              ))}
          </select>
          <div role="radiogroup" aria-label={t('places.mode')} className="flex rounded-lg bg-app-card p-0.5">
            {MODES.map((mode) => (
              <button
                key={mode}
                type="button"
                role="radio"
                aria-checked={privacy.mode === mode}
                onClick={() => onChange({ ...place, privacy: { ...privacy, mode } })}
                className={`rounded-md border-0 px-2.5 py-1 text-xs ${
                  privacy.mode === mode ? 'bg-accent text-app-deepest' : 'bg-transparent text-txt-secondary'
                }`}
              >
                {t(`places.modes.${mode}`)}
              </button>
            ))}
          </div>
          <p className="m-0 w-full text-xs text-txt-secondary">{t(`places.modeHint.${privacy.mode}`)}</p>
        </div>
      )}
    </li>
  );
}
