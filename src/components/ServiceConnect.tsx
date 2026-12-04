import { ServerCog, ShieldAlert, Trash2 } from 'lucide-react';
import { useEffect, useState, type FormEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { Device } from '../bindings/Device';
import type { ServiceConfig } from '../bindings/ServiceConfig';
import type { ServiceKind } from '../bindings/ServiceKind';
import * as ipc from '../ipc';
import { useWorkflowStore } from '../stores/workflowStore';

const FIELD = 'rounded-lg border border-app-border bg-app-card px-3 py-2 text-sm text-txt-primary';
const PRIMARY =
  'flex items-center justify-center gap-2 rounded-lg border-0 bg-accent px-4 py-2 text-sm font-bold text-app-deepest hover:bg-accent-hover disabled:opacity-50';
const SECONDARY =
  'rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border';

/** "dawarich.example.org" from the stored URL, for the list. */
function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

const NAMES: Record<ServiceKind, string> = { dawarich: 'Dawarich', immich: 'Immich' };

/**
 * Immich: which devices' photos count as track. Loaded for the open folder's time range;
 * nothing ticked means all.
 */
function DeviceChoice({ service }: { service: ServiceConfig }) {
  const { t } = useTranslation();
  const setServiceDevices = useWorkflowStore((s) => s.setServiceDevices);
  const [devices, setDevices] = useState<Device[] | null>(null);
  const [chosen, setChosen] = useState<string[]>(service.devices ?? []);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    ipc.serviceDevices(service.id).then(setDevices, setError);
  }, [service.id]);

  const toggle = (name: string) => {
    const next = chosen.includes(name) ? chosen.filter((d) => d !== name) : [...chosen, name];
    setChosen(next);
    void setServiceDevices(service.id, next);
  };

  if (error !== null) return <p className="m-0 text-xs text-danger">{ipc.errorMessage(t, error)}</p>;
  if (devices === null) return <p className="m-0 text-xs text-txt-secondary">{t('services.devices.loading')}</p>;
  if (devices.length === 0) return <p className="m-0 text-xs text-txt-secondary">{t('services.devices.none')}</p>;
  return (
    <fieldset className="m-0 flex flex-col gap-1.5 border-0 p-0">
      <legend className="mb-1 p-0 text-xs text-txt-secondary">{t('services.devices.label')}</legend>
      {devices.map((d) => (
        <label
          key={d.name}
          className="flex cursor-pointer items-center justify-between gap-3 rounded-lg bg-app-card px-3 py-2 text-sm"
        >
          <span className="flex items-center gap-2.5">
            <input
              type="checkbox"
              checked={chosen.includes(d.name)}
              onChange={() => toggle(d.name)}
              className="size-4 accent-accent"
            />
            {d.name || t('services.devices.unknown')}
          </span>
          <span className="text-txt-secondary tabular-nums">{t('services.devices.photos', { count: d.photos })}</span>
        </label>
      ))}
    </fieldset>
  );
}

/**
 * Connects a service and adds a connection as track source. The key goes straight to Rust and
 * into the system keychain; it is not kept here once connected.
 */
export function ServiceConnect({
  kind,
  asTrack = true,
  onConnected,
}: {
  kind: ServiceKind;
  /** Add a new connection to the track at once (step 2); off where no photos are open. */
  asTrack?: boolean;
  onConnected?: (config: ServiceConfig) => void;
}) {
  const { t } = useTranslation();
  const { addServiceSource, folderOpen } = useWorkflowStore(
    useShallow((s) => ({ addServiceSource: s.addServiceSource, folderOpen: s.folder !== null })),
  );
  const [all, setServices] = useState<ServiceConfig[]>([]);
  const services = all.filter((s) => s.kind === kind);
  const name = NAMES[kind];
  const [url, setUrl] = useState('');
  const [key, setKey] = useState('');
  /** A certificate the system does not trust, waiting for the user's decision. */
  const [untrusted, setUntrusted] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [addingId, setAddingId] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    ipc.listServices().then(setServices, setError);
  }, []);

  const addAsTrack = async (id: string) => {
    if (addingId !== null) return;
    setAddingId(id);
    try {
      await addServiceSource(id);
    } finally {
      setAddingId(null);
    }
  };

  const connect = async (pinned: string | null) => {
    setBusy(true);
    setError(null);
    setUntrusted(null);
    try {
      const config = await ipc.connectService(kind, url, key, pinned);
      setKey('');
      setUrl('');
      if (asTrack) void addAsTrack(config.id);
      setServices(await ipc.listServices());
      onConnected?.(config);
    } catch (err) {
      if (ipc.isErrorPayload(err) && err.code === 'untrustedCertificate' && err.params.fingerprint) {
        setUntrusted(err.params.fingerprint);
      } else {
        setError(err);
      }
    } finally {
      setBusy(false);
    }
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setUntrusted(null);
    void connect(null);
  };

  const remove = async (id: string) => {
    try {
      setServices(await ipc.removeService(id));
    } catch (err) {
      setError(err);
    }
  };

  return (
    <div className="flex flex-col">
      {services.length > 0 && (
        <section className="flex flex-col gap-2 border-b border-app-border pb-5">
          <h3 className="m-0 text-xs font-bold tracking-wide text-txt-secondary uppercase">{t('services.saved')}</h3>
          <ul className="m-0 flex list-none flex-col gap-2 p-0">
            {services.map((service) => (
              <li key={service.id} className="flex flex-col gap-2">
                <div className="flex items-center gap-2">
                  <ServerCog aria-hidden className="size-4 shrink-0 text-txt-secondary" />
                  <span className="min-w-0 flex-1 truncate text-sm" title={service.url}>
                    {t('services.label', { service: name, host: host(service.url) })}
                  </span>
                  {asTrack && (
                    <button
                      type="button"
                      disabled={addingId !== null}
                      onClick={() => void addAsTrack(service.id)}
                      className={`${SECONDARY} disabled:opacity-50`}
                    >
                      {addingId === service.id ? t('services.connecting') : t('services.use')}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => void remove(service.id)}
                    aria-label={t('services.remove')}
                    title={t('services.remove')}
                    className="flex border-0 bg-transparent p-1.5 text-txt-secondary hover:text-danger"
                  >
                    <Trash2 aria-hidden className="size-4" />
                  </button>
                </div>
                {kind === 'immich' && folderOpen && <DeviceChoice service={service} />}
              </li>
            ))}
          </ul>
        </section>
      )}

      <form onSubmit={submit} className="flex flex-col gap-3 py-5">
        <h3 className="m-0 text-xs font-bold tracking-wide text-txt-secondary uppercase">
          {t('services.new', { service: name })}
        </h3>
        <p className="m-0 text-sm text-txt-secondary">{t(`services.hint.${kind}`)}</p>
        <label className="flex flex-col gap-1 text-sm font-bold">
          {t('services.url')}
          <input
            autoFocus
            type="url"
            required
            value={url}
            onChange={(e) => {
              setUrl(e.target.value);
              setUntrusted(null);
            }}
            placeholder={`https://${kind}.example.org`}
            spellCheck={false}
            className={`${FIELD} font-normal`}
          />
        </label>
        <label className="flex flex-col gap-1 text-sm font-bold">
          {t('services.key')}
          <input
            type="password"
            required
            value={key}
            onChange={(e) => setKey(e.target.value)}
            autoComplete="off"
            spellCheck={false}
            className={`${FIELD} font-normal`}
          />
          <span className="text-xs font-normal text-txt-secondary">{t(`services.keyHint.${kind}`)}</span>
        </label>

        {untrusted !== null && (
          <div
            role="alert"
            className="flex flex-col gap-2 rounded-lg border border-warning/50 bg-warning/10 p-3 text-sm"
          >
            <p className="m-0 flex items-center gap-2 font-bold">
              <ShieldAlert aria-hidden className="size-4 shrink-0" />
              {t('services.untrustedTitle')}
            </p>
            <p className="m-0">{t('services.untrustedBody')}</p>
            <code className="rounded bg-app-card p-2 text-xs break-all">{untrusted}</code>
            <button
              type="button"
              disabled={busy}
              onClick={() => void connect(untrusted)}
              className={`${SECONDARY} self-start`}
            >
              {t('services.trust')}
            </button>
          </div>
        )}
        {error !== null && (
          <p role="alert" className="m-0 rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm">
            {ipc.errorMessage(t, error)}
          </p>
        )}
        <button type="submit" disabled={busy} className={`${PRIMARY} self-start`}>
          {busy ? t('services.connecting') : t('services.connect')}
        </button>
      </form>
    </div>
  );
}
