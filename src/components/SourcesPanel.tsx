import { Check, FileText, FileUp, FolderOpen, Images, ServerCog, Smartphone, type LucideIcon } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { SourceView } from '../bindings/SourceView';
import { errorMessage } from '../ipc';
import { useWorkflowStore } from '../stores/workflowStore';
import { isImmich } from '../workflow';
import { ServiceConnect } from './ServiceConnect';
import { CoverageChart } from './Timeline';

type SourceType = 'file' | 'dawarich' | 'photos' | 'immich';

/** The source types, and which loaded sources belong to each. */
const TYPES: { id: SourceType; icon: LucideIcon; has: (s: SourceView) => boolean }[] = [
  { id: 'file', icon: FileText, has: (s) => s.kind === 'file' },
  { id: 'dawarich', icon: ServerCog, has: (s) => s.service === 'dawarich' },
  { id: 'photos', icon: Smartphone, has: (s) => s.kind === 'photos' },
  { id: 'immich', icon: Images, has: (s) => s.service === 'immich' },
];
const of = (type: SourceType, sources: SourceView[]) =>
  sources.filter(TYPES.find((t) => t.id === type)?.has ?? (() => false));

const SECONDARY =
  'flex items-center gap-2 self-start rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border';

/** The loaded sources of one kind, with their points. */
function Loaded({ sources }: { sources: SourceView[] }) {
  const { t } = useTranslation();
  if (sources.length === 0) return null;
  return (
    <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
      {sources.map((s) => (
        <li
          key={s.key}
          className="flex justify-between gap-3 rounded-lg bg-app-card px-3 py-2 text-sm"
          title={s.path ?? undefined}
        >
          <span className="min-w-0 truncate">{s.name}</span>
          <span className="shrink-0 text-txt-secondary tabular-nums">
            {t('match.sourcePoints', { count: s.points })}
            {!s.enabled && ` · ${t('sources.off')}`}
          </span>
        </li>
      ))}
    </ul>
  );
}

function Detail({ type, sources }: { type: SourceType; sources: SourceView[] }) {
  const { t } = useTranslation();
  const { pickTracks, pickPhotoFolder, trackFromFolderPhotos, folder } = useWorkflowStore(
    useShallow((s) => ({
      pickTracks: s.pickTracks,
      pickPhotoFolder: s.pickPhotoFolder,
      trackFromFolderPhotos: s.trackFromFolderPhotos,
      folder: s.folder,
    })),
  );

  switch (type) {
    case 'file':
      return (
        <>
          <button type="button" onClick={() => void pickTracks()} className={SECONDARY}>
            <FileUp aria-hidden className="size-4" />
            {t('match.loadTrack')}
          </button>
          <p className="m-0 text-sm text-txt-secondary">{t('sources.file.formats')}</p>
          <Loaded sources={of('file', sources)} />
          <p className="m-0 text-xs text-txt-secondary">{t('sources.file.tip')}</p>
        </>
      );
    case 'dawarich':
    case 'immich':
      return (
        <>
          <Loaded sources={of(type, sources)} />
          <ServiceConnect key={type} kind={type} />
        </>
      );
    case 'photos': {
      const own = folder?.scan.photos.filter((p) => p.gps !== null).length ?? 0;
      const used = sources.some((s) => s.kind === 'photos' && s.path === folder?.root);
      return (
        <>
          <button type="button" onClick={() => void pickPhotoFolder()} className={SECONDARY}>
            <FolderOpen aria-hidden className="size-4" />
            {t('sources.photos.pick')}
          </button>
          {own > 0 && !used && !isImmich(folder) && (
            <button type="button" onClick={() => void trackFromFolderPhotos()} className={SECONDARY}>
              <Smartphone aria-hidden className="size-4" />
              {t('match.useFolderPhotos', { count: own })}
            </button>
          )}
          <Loaded sources={of('photos', sources)} />
          <p className="m-0 text-xs text-txt-secondary">{t('sources.photos.tip')}</p>
        </>
      );
    }
  }
}

/**
 * Where positions come from: source types with their settings, and when each source has
 * points against when the photos were taken. Changes apply at once; "Done" goes back.
 */
export function SourcesPanel() {
  const { t } = useTranslation();
  const { track, error, setSourcesOpen } = useWorkflowStore(
    useShallow((s) => ({ track: s.track, error: s.error, setSourcesOpen: s.setSourcesOpen })),
  );
  const close = useCallback(() => setSourcesOpen(false), [setSourcesOpen]);
  const sources = track?.sources ?? [];
  const [current, setCurrent] = useState<SourceType>('file');

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !(e.target instanceof HTMLInputElement)) close();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [close]);

  return (
    <div className="h-full overflow-y-auto bg-app-deepest">
      <div className="mx-auto flex max-w-6xl flex-col gap-5 px-5 pt-6 pb-10">
        <header className="flex flex-wrap items-start justify-between gap-4">
          <div>
            <h1 className="m-0 text-xl font-bold">{t('sources.title')}</h1>
            <p className="m-0 mt-1 text-sm text-txt-secondary">{t('sources.subtitle')}</p>
          </div>
          <button
            type="button"
            onClick={close}
            className="flex items-center gap-1.5 rounded-lg border-0 bg-accent px-4 py-2 font-bold text-app-deepest hover:bg-accent-hover"
          >
            <Check aria-hidden className="size-4" />
            {t('sources.done')}
          </button>
        </header>

        <div className="flex flex-wrap items-start gap-5">
          <div role="tablist" aria-label={t('sources.types')} className="flex max-w-sm flex-[1_1_280px] flex-col gap-2">
            {TYPES.map((type) => {
              const Icon = type.icon;
              const active = sources.some((s) => type.has(s) && s.enabled);
              const selected = current === type.id;
              return (
                <button
                  key={type.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => setCurrent(type.id)}
                  className={`flex items-start gap-3 rounded-xl border p-3 text-left text-txt-primary ${
                    selected ? 'border-accent bg-accent/10' : 'border-app-border bg-app-panel hover:bg-app-card'
                  }`}
                >
                  <span className="flex size-9 shrink-0 items-center justify-center rounded-lg border border-app-border bg-app-card">
                    <Icon aria-hidden className="size-[18px]" />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="flex items-center justify-between gap-2">
                      <span className="font-bold">{t(`sources.${type.id}.name`)}</span>
                      {active && (
                        <span className="rounded-full border border-success/40 px-2 text-[11px] text-success">
                          {t('sources.active')}
                        </span>
                      )}
                    </span>
                    <span className="text-xs text-txt-secondary">{t(`sources.${type.id}.desc`)}</span>
                  </span>
                </button>
              );
            })}
          </div>

          <section
            role="tabpanel"
            aria-label={t(`sources.${current}.name`)}
            className="flex min-w-0 flex-[999_1_480px] flex-col gap-4 rounded-xl border border-app-border bg-app-panel p-5"
          >
            <h2 className="m-0 text-base font-bold">{t(`sources.${current}.name`)}</h2>
            <Detail type={current} sources={sources} />
          </section>
        </div>

        {error !== null && (
          <p role="alert" className="m-0 rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm">
            {errorMessage(t, error)}
          </p>
        )}

        <section className="rounded-xl border border-app-border bg-app-panel p-5">
          <CoverageChart />
        </section>
      </div>
    </div>
  );
}
