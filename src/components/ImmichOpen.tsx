import { Cloud } from 'lucide-react';
import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import type { Album } from '../bindings/Album';
import type { ServiceConfig } from '../bindings/ServiceConfig';
import * as ipc from '../ipc';
import { useWorkflowStore } from '../stores/workflowStore';
import { Modal } from './Modal';
import { ServiceConnect } from './ServiceConnect';

const FIELD = 'rounded-lg border border-app-border bg-app-card px-3 py-2 text-sm text-txt-primary';
const today = () => {
  const now = new Date();
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, '0');
  const d = String(now.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
};

/** Choose an Immich album or time range to place, after connecting Immich if needed. */
function ImmichChoice({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const openImmich = useWorkflowStore((s) => s.openImmich);
  const [services, setServices] = useState<ServiceConfig[] | null>(null);
  const [service, setService] = useState('');
  const [mode, setMode] = useState<'album' | 'range'>('album');
  const [loaded, setLoaded] = useState<{ service: string; albums: Album[] } | null>(null);
  const [album, setAlbum] = useState('');
  const [from, setFrom] = useState(today);
  const [to, setTo] = useState(today);
  const [withoutPosition, setWithoutPosition] = useState(true);
  const [skipTrackDevices, setSkipTrackDevices] = useState(true);
  const [error, setError] = useState<unknown>(null);

  const loadServices = useCallback(() => {
    ipc.listServices().then((all) => {
      const immich = all.filter((s) => s.kind === 'immich');
      setError(null);
      setServices(immich);
      setService((current) => current || immich[0]?.id || '');
    }, setError);
  }, []);
  useEffect(loadServices, [loadServices]);

  useEffect(() => {
    if (!service) return;
    let cancelled = false;
    ipc.immichAlbums(service).then(
      (albums) => {
        if (!cancelled) {
          setError(null);
          setLoaded({ service, albums });
        }
      },
      (err) => {
        if (!cancelled) setError(err);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [service]);

  if (services === null) return null;
  if (services.length === 0) return <ServiceConnect kind="immich" asTrack={false} onConnected={loadServices} />;

  const config = services.find((s) => s.id === service);
  // Albums of the chosen connection; null while they load.
  const albums = loaded?.service === service ? loaded.albums : null;
  const chosen = albums?.find((a) => a.id === album);
  const ready = mode === 'range' ? Boolean(from && to) && from <= to : chosen !== undefined;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    if (mode === 'range') {
      const start = new Date(`${from}T00:00:00`);
      const end = new Date(`${to}T23:59:59.999`);
      if (Number.isNaN(start.getTime()) || Number.isNaN(end.getTime())) return;
      onClose();
      void openImmich({
        service,
        selection: { kind: 'range', start: start.toISOString(), end: end.toISOString() },
        withoutPosition,
        skipTrackDevices,
      });
      return;
    }
    if (!chosen) return;
    onClose();
    void openImmich({
      service,
      selection: { kind: 'album', id: chosen.id, name: chosen.name },
      withoutPosition,
      skipTrackDevices,
    });
  };

  return (
    <form onSubmit={submit} className="flex flex-col gap-4 py-5">
      {services.length > 1 && (
        <label className="flex flex-col gap-1 text-sm font-bold">
          {t('immich.connection')}
          <select
            value={service}
            onChange={(e) => {
              setService(e.target.value);
              setError(null);
            }}
            className={`${FIELD} font-normal`}
          >
            {services.map((s) => (
              <option key={s.id} value={s.id}>
                {s.url}
              </option>
            ))}
          </select>
        </label>
      )}
      <div role="radiogroup" aria-label={t('immich.what')} className="flex self-start rounded-lg bg-app-card p-1">
        {(['album', 'range'] as const).map((m) => (
          <button
            key={m}
            type="button"
            role="radio"
            aria-checked={mode === m}
            onClick={() => setMode(m)}
            className={`rounded-md border-0 px-3 py-1.5 text-sm ${
              mode === m ? 'bg-accent text-app-deepest' : 'bg-transparent text-txt-secondary'
            }`}
          >
            {t(`immich.${m}`)}
          </button>
        ))}
      </div>

      {mode === 'album' ? (
        albums === null ? (
          <p className="m-0 text-sm text-txt-secondary">{t('immich.loadingAlbums')}</p>
        ) : albums.length === 0 ? (
          <p className="m-0 text-sm text-txt-secondary">{t('immich.noAlbums')}</p>
        ) : (
          <fieldset className="m-0 flex max-h-64 flex-col gap-1 overflow-y-auto border-0 p-0">
            <legend className="sr-only">{t('immich.album')}</legend>
            {albums.map((a) => (
              <label
                key={a.id}
                className="flex cursor-pointer items-center justify-between gap-3 rounded-lg bg-app-card px-3 py-2 text-sm"
              >
                <span className="flex items-center gap-2.5">
                  <input
                    type="radio"
                    name="album"
                    checked={album === a.id}
                    onChange={() => setAlbum(a.id)}
                    className="accent-accent"
                  />
                  {a.name}
                </span>
                <span className="text-txt-secondary tabular-nums">
                  {t('services.devices.photos', { count: a.photos })}
                </span>
              </label>
            ))}
          </fieldset>
        )
      ) : (
        <div className="flex flex-wrap gap-3">
          <label className="flex flex-col gap-1 text-sm font-bold">
            {t('immich.from')}
            <input
              type="date"
              value={from}
              onChange={(e) => setFrom(e.target.value)}
              className={`${FIELD} font-normal`}
            />
          </label>
          <label className="flex flex-col gap-1 text-sm font-bold">
            {t('immich.to')}
            <input type="date" value={to} onChange={(e) => setTo(e.target.value)} className={`${FIELD} font-normal`} />
          </label>
        </div>
      )}

      <label className="flex cursor-pointer items-center gap-2.5 text-sm">
        <input
          type="checkbox"
          checked={withoutPosition}
          onChange={(e) => setWithoutPosition(e.target.checked)}
          className="size-4 accent-accent"
        />
        {t('immich.withoutPosition')}
      </label>
      {(config?.devices?.length ?? 0) > 0 && (
        <label className="flex cursor-pointer items-center gap-2.5 text-sm">
          <input
            type="checkbox"
            checked={skipTrackDevices}
            onChange={(e) => setSkipTrackDevices(e.target.checked)}
            className="size-4 accent-accent"
          />
          {t('immich.skipTrackDevices', { devices: config?.devices?.join(', ') })}
        </label>
      )}
      <p className="m-0 text-xs text-txt-secondary">{t('immich.writeBack')}</p>
      {error !== null && (
        <p role="alert" className="m-0 rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm">
          {ipc.errorMessage(t, error)}
        </p>
      )}
      <button
        type="submit"
        disabled={!ready}
        className="flex items-center justify-center gap-2 self-start rounded-lg border-0 bg-accent px-4 py-2 font-bold text-app-deepest hover:bg-accent-hover disabled:opacity-50"
      >
        <Cloud aria-hidden className="size-4" />
        {t('immich.open')}
      </button>
    </form>
  );
}

/** The dialog behind step 1's Immich card. */
export function ImmichOpen({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  return (
    <Modal title={t('open.immich.title')} closeLabel={t('immich.close')} onClose={onClose} size="md">
      <ImmichChoice onClose={onClose} />
    </Modal>
  );
}
