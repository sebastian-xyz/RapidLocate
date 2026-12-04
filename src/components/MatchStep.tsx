import { FileText, FileUp, Layers, LoaderCircle, ServerCog, Smartphone, X } from 'lucide-react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { Photo } from '../bindings/Photo';
import type { Placement } from '../bindings/Placement';
import type { ServiceConfig } from '../bindings/ServiceConfig';
import type { SourceViewKind } from '../bindings/SourceViewKind';
import { errorMessage, isTauri, listServices, photoPreviewUrl } from '../ipc';
import { type PhotoFilter, useWorkflowStore } from '../stores/workflowStore';
import { isImmich, photoName, placementKind, summarize } from '../workflow';
import { STATUS_DOT } from './photoStatus';
import { MapTools } from './MapTools';
import { MapView } from './MapView';
import { NoPreview } from './NoPreview';
import { SourcesPanel } from './SourcesPanel';
import { MapTimeline } from './Timeline';
import { TimeSlider } from './TimeSlider';

const FILTERS: PhotoFilter[] = ['all', 'unplaced', 'uncertain', 'selected'];
const SOURCE_ICON: Record<SourceViewKind, typeof FileText> = {
  file: FileText,
  photos: Smartphone,
  service: ServerCog,
};
const ROW_HEIGHT = 64;

function serviceHost(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function PhotoRow({
  photo,
  placement,
  visibleIds,
}: {
  photo: Photo;
  placement: Placement | undefined;
  visibleIds: readonly string[];
}) {
  const { t } = useTranslation();
  const selected = useWorkflowStore((s) => s.selection.includes(photo.id));
  const hovered = useWorkflowStore((s) => s.hovered === photo.id);
  const select = useWorkflowStore((s) => s.select);
  const setHovered = useWorkflowStore((s) => s.setHovered);
  const [failed, setFailed] = useState(false);
  const name = photoName(photo);

  const dot = placementKind(placement);
  let status = '';
  if (placement?.status === 'placed') {
    const kind = placement.assignment.origin.kind;
    status = t(`match.status.${kind === 'track' ? placement.assignment.confidence : kind}`);
  } else if (placement?.status === 'unplaced') {
    status = t(`match.reason.${placement.reason}`);
  }

  return (
    <button
      type="button"
      onClick={(e) =>
        select(photo.id, e.shiftKey ? 'range' : e.ctrlKey || e.metaKey ? 'toggle' : 'replace', visibleIds)
      }
      onMouseEnter={() => setHovered(photo.id)}
      onMouseLeave={() => setHovered(null)}
      aria-pressed={selected}
      className={`flex h-full w-full items-center gap-3 border-0 px-3 text-left ${
        selected ? 'bg-accent/15' : hovered ? 'bg-app-card' : 'bg-transparent hover:bg-app-card'
      }`}
    >
      <span className="flex size-12 shrink-0 items-center justify-center overflow-hidden rounded-md bg-app-card">
        {failed ? (
          <NoPreview photo={photo} className="size-4 text-txt-secondary" />
        ) : (
          <img
            src={photoPreviewUrl(photo, 256)}
            alt=""
            loading="lazy"
            decoding="async"
            onError={() => setFailed(true)}
            className="size-full object-cover"
          />
        )}
      </span>
      <span className="flex min-w-0 flex-col">
        <span className="truncate text-sm font-bold" title={photo.id}>
          {name}
        </span>
        <span className="flex items-center gap-1.5 text-xs text-txt-secondary">
          <span aria-hidden className={`size-2 shrink-0 rounded-full ${STATUS_DOT[dot]}`} />
          {status}
        </span>
      </span>
    </button>
  );
}

/** Virtualised: only the visible rows exist, so 10,000 photos scroll smoothly. */
function PhotoList({ photos, byId }: { photos: Photo[]; byId: Map<string, Placement> }) {
  const { t } = useTranslation();
  const scroller = useRef<HTMLDivElement>(null);
  const selected = useWorkflowStore((s) => s.selected);
  // TanStack Virtual is not compatible with the React Compiler's memoisation; this component
  // is simply not compiled, which is fine for a list that re-renders on scroll anyway.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: photos.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
  });

  // A pin clicked on the map brings its photo into view.
  useEffect(() => {
    const index = photos.findIndex((p) => p.id === selected);
    if (index >= 0) virtualizer.scrollToIndex(index, { align: 'auto' });
  }, [selected, photos, virtualizer]);

  const visibleIds = useMemo(() => photos.map((p) => p.id), [photos]);

  return (
    <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto">
      <ul
        aria-label={t('match.photos')}
        className="relative m-0 list-none p-0"
        style={{ height: virtualizer.getTotalSize() }}
      >
        {virtualizer.getVirtualItems().map((item) => {
          const photo = photos[item.index]!;
          return (
            <li key={photo.id} className="absolute inset-x-0" style={{ top: item.start, height: ROW_HEIGHT }}>
              <PhotoRow photo={photo} placement={byId.get(photo.id)} visibleIds={visibleIds} />
            </li>
          );
        })}
      </ul>
      {photos.length === 0 && <p className="m-0 p-4 text-sm text-txt-secondary">{t('match.filterEmpty')}</p>}
    </div>
  );
}

/** Step 2: photos on the left, the map with time slider and timeline on the right; or the sources screen. */
export function MatchStep() {
  const { t } = useTranslation();
  const { folder, track, placements, error, pickTracks, trackFromFolderPhotos, addServiceSource, clearTracks } =
    useWorkflowStore(
      useShallow((s) => ({
        folder: s.folder,
        track: s.track,
        placements: s.placements,
        error: s.error,
        pickTracks: s.pickTracks,
        trackFromFolderPhotos: s.trackFromFolderPhotos,
        addServiceSource: s.addServiceSource,
        clearTracks: s.clearTracks,
      })),
    );
  const { filter, setFilter, selection } = useWorkflowStore(
    useShallow((s) => ({
      filter: s.filter,
      setFilter: s.setFilter,
      selection: s.selection,
    })),
  );
  const missingTracks = useWorkflowStore((s) => s.missingTracks);
  const { sourcesOpen, setSourcesOpen } = useWorkflowStore(
    useShallow((s) => ({ sourcesOpen: s.sourcesOpen, setSourcesOpen: s.setSourcesOpen })),
  );
  const [dawarichServices, setDawarichServices] = useState<ServiceConfig[]>([]);
  const [loadingServiceId, setLoadingServiceId] = useState<string | null>(null);

  useEffect(() => {
    if (sourcesOpen || !isTauri()) return;
    let cancelled = false;
    void listServices()
      .then((list) => {
        if (!cancelled) setDawarichServices(list.filter((s) => s.kind === 'dawarich'));
      })
      .catch(() => {
        if (!cancelled) setDawarichServices([]);
      });
    return () => {
      cancelled = true;
    };
  }, [sourcesOpen]);

  const loadDawarich = async (id: string) => {
    if (loadingServiceId !== null) return;
    setLoadingServiceId(id);
    try {
      await addServiceSource(id);
    } finally {
      setLoadingServiceId(null);
    }
  };

  const byId = useMemo(() => new Map(placements.map((p) => [p.id, p])), [placements]);
  const shown = useMemo(() => {
    const photos = folder?.scan.photos ?? [];
    if (filter === 'unplaced') return photos.filter((p) => byId.get(p.id)?.status !== 'placed');
    if (filter === 'uncertain') return photos.filter((p) => placementKind(byId.get(p.id)) === 'low');
    if (filter === 'selected') {
      const selectedSet = new Set(selection);
      return photos.filter((p) => selectedSet.has(p.id));
    }
    return photos;
  }, [folder, filter, byId, selection]);
  if (!folder) return null;
  const summary = summarize(folder);
  const sources = track?.sources ?? [];
  const quickDawarich = dawarichServices.filter((s) => !sources.some((src) => src.key === `service:${s.id}`));
  // Photos whose own device recorded a position: a phone's, usually.
  const ownPhotos = folder.scan.photos.filter((p) => p.gps !== null).length;
  const placed = placements.filter((p) => p.status === 'placed').length;

  if (sourcesOpen) return <SourcesPanel />;

  return (
    <div className="grid h-full grid-cols-[minmax(260px,320px)_1fr]">
      <aside className="flex min-h-0 flex-col border-r border-app-border bg-app-panel">
        <header className="flex flex-col gap-2 border-b border-app-border p-4">
          <h1 className="m-0 truncate text-lg font-bold" title={folder.root}>
            {folder.name}
          </h1>
          <p className="m-0 text-sm text-txt-secondary">{t('match.placed', { count: summary.photos, placed })}</p>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => void pickTracks()}
              className="flex items-center gap-2 rounded-lg border-0 bg-accent px-3 py-1.5 text-sm font-bold text-app-deepest hover:bg-accent-hover"
            >
              <FileUp aria-hidden className="size-4" />
              {t('match.loadTrack')}
            </button>
            {quickDawarich.map((service) => {
              const loading = loadingServiceId === service.id;
              const host = serviceHost(service.url);
              const label =
                dawarichServices.length > 1 ? t('services.label', { service: 'Dawarich', host }) : 'Dawarich';
              return (
                <button
                  key={service.id}
                  type="button"
                  disabled={loadingServiceId !== null}
                  aria-busy={loading}
                  onClick={() => void loadDawarich(service.id)}
                  title={t('match.loadDawarichHint', { host })}
                  className="flex max-w-full items-center gap-2 rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border disabled:opacity-60"
                >
                  {loading ? (
                    <LoaderCircle aria-hidden className="size-4 shrink-0 animate-spin" />
                  ) : (
                    <ServerCog aria-hidden className="size-4 shrink-0" />
                  )}
                  <span className="truncate">{loading ? t('match.loadingDawarich') : label}</span>
                </button>
              );
            })}
            <button
              type="button"
              onClick={() => setSourcesOpen(true)}
              title={t('match.sourcesHint')}
              className="flex items-center gap-2 rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border"
            >
              <Layers aria-hidden className="size-4" />
              {t('match.sources')}
            </button>
          </div>
          {sources.length > 0 && (
            <div className="flex flex-wrap items-center gap-1">
              {sources.map((source) => {
                const Icon = SOURCE_ICON[source.kind];
                return (
                  <button
                    type="button"
                    key={source.key}
                    onClick={() => setSourcesOpen(true)}
                    title={`${source.path ?? source.name} · ${t('match.sourcePoints', { count: source.points })}`}
                    className={`flex max-w-48 items-center gap-1 rounded-md border-0 bg-app-card px-2 py-1 text-xs text-txt-secondary hover:text-txt-primary ${
                      source.enabled ? '' : 'line-through opacity-60'
                    }`}
                  >
                    <Icon aria-hidden className="size-3.5 shrink-0" />
                    <span className="truncate">{source.name}</span>
                  </button>
                );
              })}
              <button
                type="button"
                onClick={() => void clearTracks()}
                aria-label={t('match.clearTracks')}
                title={t('match.clearTracks')}
                className="flex border-0 bg-transparent p-1 text-txt-secondary hover:text-txt-primary"
              >
                <X aria-hidden className="size-3.5" />
              </button>
            </div>
          )}
          {ownPhotos > 0 &&
            ownPhotos < summary.photos &&
            !isImmich(folder) &&
            !sources.some((s) => s.kind === 'photos' && s.path === folder.root) && (
              <button
                type="button"
                onClick={() => void trackFromFolderPhotos()}
                className="self-start border-0 bg-transparent p-0 text-left text-xs text-accent-hover hover:underline"
              >
                {t('match.useFolderPhotos', { count: ownPhotos })}
              </button>
            )}
          {missingTracks.length > 0 && (
            <p role="status" className="m-0 rounded-md bg-app-card p-2 text-xs text-txt-secondary">
              {t('match.missingTracks', { count: missingTracks.length, files: missingTracks.join(', ') })}
            </p>
          )}
          {error !== null && (
            <p role="alert" className="m-0 rounded-md bg-danger/10 p-2 text-xs">
              {errorMessage(t, error)}
            </p>
          )}
          {summary.unreadable > 0 && (
            <details className="text-xs text-txt-secondary">
              <summary>{t('match.unreadable', { count: summary.unreadable })}</summary>
              <ul className="m-0 mt-1 pl-4">
                {folder.scan.failures.map((f) => (
                  <li key={f.path}>{errorMessage(t, f.error)}</li>
                ))}
              </ul>
            </details>
          )}
        </header>
        <div
          role="radiogroup"
          aria-label={t('match.filter.label')}
          className="flex gap-1 border-b border-app-border px-3 py-2"
        >
          {FILTERS.map((f) => (
            <button
              key={f}
              type="button"
              role="radio"
              aria-checked={filter === f}
              onClick={() => setFilter(f)}
              className={`rounded-md border-0 px-2.5 py-1 text-xs ${
                filter === f ? 'bg-accent text-app-deepest' : 'bg-transparent text-txt-secondary hover:text-txt-primary'
              }`}
            >
              {t(`match.filter.${f}`)}
            </button>
          ))}
        </div>
        <PhotoList photos={shown} byId={byId} />
      </aside>
      <section className="flex min-h-0 flex-col">
        <div className="relative min-h-0 flex-1">
          <MapView />
          <MapTools />
          {sources.length > 0 && <TimeSlider />}
        </div>
        {sources.length > 0 && <MapTimeline />}
      </section>
    </div>
  );
}
