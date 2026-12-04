import { getCurrentWebview } from '@tauri-apps/api/webview';
import { Cloud, FolderOpen, LoaderCircle, X } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import { errorMessage, isTauri } from '../ipc';
import { useWorkflowStore } from '../stores/workflowStore';
import { ImmichOpen } from './ImmichOpen';

/** True while files are dragged over the window. */
function useDragHover(): boolean {
  const [hover, setHover] = useState(false);
  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      setHover(event.payload.type === 'enter' || event.payload.type === 'over');
    });
    return () => void unlisten.then((stop) => stop());
  }, []);
  return hover;
}

/** Step 1: choose the photos. */
export function OpenStep() {
  const { t } = useTranslation();
  const { busy, error, recent, pickFolder, openFolder, forgetRecent, loadRecent } = useWorkflowStore(
    useShallow((s) => ({
      busy: s.busy,
      error: s.error,
      recent: s.recent,
      pickFolder: s.pickFolder,
      openFolder: s.openFolder,
      forgetRecent: s.forgetRecent,
      loadRecent: s.loadRecent,
    })),
  );
  const hover = useDragHover();
  const [immichOpen, setImmichOpen] = useState(false);
  const closeImmich = useCallback(() => setImmichOpen(false), []);

  useEffect(() => {
    void loadRecent();
  }, [loadRecent]);

  return (
    <div className="mx-auto flex max-w-4xl flex-col gap-6 px-5 py-8">
      <header>
        <h1 className="m-0 mb-1 text-2xl font-bold">{t('open.title')}</h1>
        <p className="m-0 text-txt-secondary">{t('open.subtitle')}</p>
      </header>

      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        <section
          className={`flex flex-col gap-4 rounded-2xl border-2 border-dashed p-5 transition-colors ${
            hover ? 'border-accent bg-accent/10' : 'border-app-border bg-app-panel'
          }`}
        >
          <div className="flex items-start gap-3">
            <FolderOpen aria-hidden className="size-7 shrink-0 text-accent" />
            <div>
              <h2 className="m-0 text-base font-bold">{t('open.folder.title')}</h2>
              <p className="m-0 text-sm text-txt-secondary">{t('open.folder.body')}</p>
            </div>
          </div>
          <p className="m-0 text-center text-sm text-txt-secondary">
            {hover ? t('open.folder.dropNow') : t('open.folder.drop')}
          </p>
          <button
            type="button"
            onClick={() => void pickFolder()}
            disabled={busy}
            className="flex items-center justify-center gap-2 rounded-lg border-0 bg-accent px-4 py-2.5 font-bold text-app-deepest hover:bg-accent-hover disabled:opacity-60"
          >
            {busy && <LoaderCircle aria-hidden className="size-4 animate-spin" />}
            {busy ? t('open.reading') : t('open.folder.choose')}
          </button>
        </section>

        <section className="flex flex-col gap-4 rounded-2xl border border-app-border bg-app-panel p-5">
          <div className="flex items-start gap-3">
            <Cloud aria-hidden className="size-7 shrink-0 text-accent" />
            <div>
              <h2 className="m-0 text-base font-bold">{t('open.immich.title')}</h2>
              <p className="m-0 text-sm text-txt-secondary">{t('open.immich.body')}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => setImmichOpen(true)}
            disabled={busy}
            className="mt-auto flex items-center justify-center gap-2 rounded-lg border border-app-border bg-app-card px-4 py-2.5 font-bold text-txt-primary hover:bg-app-border disabled:opacity-60"
          >
            {t('open.immich.choose')}
          </button>
        </section>
        {immichOpen && <ImmichOpen onClose={closeImmich} />}
      </div>

      {error !== null && (
        <p role="alert" className="m-0 rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm">
          {errorMessage(t, error)}
        </p>
      )}

      {recent.length > 0 && (
        <section>
          <h2 className="m-0 mb-2 text-sm font-bold text-txt-secondary">{t('open.recent')}</h2>
          <ul className="m-0 flex list-none flex-col gap-1 p-0">
            {recent.map((r) => (
              <li key={r.path} className="flex items-center gap-2 rounded-lg hover:bg-app-panel">
                <button
                  type="button"
                  onClick={() => void openFolder(r.path)}
                  disabled={busy}
                  className="flex min-w-0 flex-1 flex-col items-start border-0 bg-transparent px-3 py-2 text-left"
                >
                  <span className="font-bold">{r.name}</span>
                  <span className="truncate text-xs text-txt-secondary">
                    {t('open.recentMeta', { count: r.photos, withoutGps: r.withoutGps })} ·{' '}
                    {r.immich ? 'Immich' : r.path}
                  </span>
                </button>
                <button
                  type="button"
                  onClick={() => void forgetRecent(r.path)}
                  aria-label={t('open.forget', { name: r.name })}
                  title={t('open.forget', { name: r.name })}
                  className="mr-2 flex size-7 items-center justify-center rounded-md border-0 bg-transparent text-txt-secondary hover:bg-app-card hover:text-txt-primary"
                >
                  <X aria-hidden className="size-4" />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}
