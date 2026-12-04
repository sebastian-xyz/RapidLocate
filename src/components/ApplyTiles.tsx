import { useVirtualizer } from '@tanstack/react-virtual';
import { Check } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import type { TagResult } from '../bindings/TagResult';
import type { Photo } from '../bindings/Photo';
import { errorMessage, photoPreviewUrl } from '../ipc';
import { useWorkflowStore } from '../stores/workflowStore';
import { applyKind, type ApplyKind, formatCoordinate, photoName } from '../workflow';
import { NoPreview } from './NoPreview';

const TILE_MIN = 150;
const TILE_HEIGHT = 148;
const GAP = 10;

const BADGE: Record<ApplyKind, string> = {
  track: 'text-accent-hover',
  manual: 'text-manual',
  private: 'text-zone',
  withheld: 'text-zone',
  existing: 'text-txt-primary',
  skipped: 'text-txt-secondary',
  failed: 'text-danger',
  cancelled: 'text-txt-secondary',
  written: 'text-success',
};

function useCoordinate() {
  const { t, i18n } = useTranslation();
  const letters = { n: t('coords.n'), s: t('coords.s'), e: t('coords.e'), w: t('coords.w') };
  return (pos: { lat: number; lon: number }) => formatCoordinate(pos, i18n.resolvedLanguage ?? 'en', letters);
}

function Tile({ result, photo, written }: { result: TagResult; photo: Photo | undefined; written: boolean }) {
  const { t } = useTranslation();
  const coordinate = useCoordinate();
  const [failed, setFailed] = useState(false);
  const kind = applyKind(result, written);
  const name = photo ? photoName(photo) : result.photo;
  const pos = result.status === 'tagged' ? result.assignment.pos : result.status === 'keptExisting' ? result.pos : null;
  const place = result.status === 'tagged' ? result.place : null;
  const detail =
    result.status === 'unmatched'
      ? t(`match.reason.${result.reason}`)
      : result.status === 'withheld'
        ? t('apply.withheld')
        : result.status === 'tagged' && result.private
          ? t('apply.private')
          : result.status === 'failed'
            ? errorMessage(t, result.error)
            : undefined;

  // Photos left as they were are dimmed in the picture only: their text stays readable.
  const dimmed = kind === 'skipped' || kind === 'cancelled' || kind === 'withheld';

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-[10px] border border-app-border bg-app-panel">
      <div className="relative h-[92px] shrink-0 bg-app-card">
        {failed || !photo ? (
          <NoPreview photo={photo} className="absolute inset-0 m-auto size-5 text-txt-secondary" />
        ) : (
          <img
            src={photoPreviewUrl(photo, 256)}
            alt=""
            loading="lazy"
            onError={() => setFailed(true)}
            className={`size-full object-cover ${dimmed ? 'opacity-40 grayscale' : ''}`}
          />
        )}
        <span
          className={`absolute top-2 left-2 rounded-full bg-app-deepest/85 px-2 py-0.5 text-[11px] font-semibold ${BADGE[kind]}`}
        >
          {kind === 'written' && <Check aria-hidden className="mr-0.5 inline size-3" />}
          {t(`apply.kind.${kind}`)}
        </span>
      </div>
      <div className="flex min-w-0 flex-col gap-0.5 px-2.5 py-2" title={detail}>
        <span className={`truncate font-semibold ${dimmed ? 'text-txt-secondary' : ''}`}>{name}</span>
        <span
          className="truncate text-[11px] text-txt-secondary tabular-nums"
          title={pos ? coordinate(pos) : undefined}
        >
          {place
            ? [place.sublocation, place.city].filter(Boolean).join(', ')
            : pos
              ? coordinate(pos)
              : kind === 'cancelled'
                ? '–'
                : (detail ?? t('apply.noLocation'))}
        </span>
      </div>
    </div>
  );
}

/** All photos as tiles; only the visible rows are in the page, so thousands stay quick. */
export function TileGrid({ results, written }: { results: TagResult[]; written: boolean }) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const element = scrollRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry?.contentRect.width ?? 0));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  const folder = useWorkflowStore((s) => s.folder);
  const byId = useMemo(() => new Map(folder?.scan.photos.map((p) => [p.id, p]) ?? []), [folder]);
  const columns = Math.max(1, Math.floor((width + GAP) / (TILE_MIN + GAP)));
  const rows = Math.ceil(results.length / columns);
  // eslint-disable-next-line react-hooks/incompatible-library -- the virtualizer is meant to be used this way
  const virtualizer = useVirtualizer({
    count: rows,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => TILE_HEIGHT + GAP,
    overscan: 3,
  });

  return (
    <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto">
      <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map((row) => (
          <div
            key={row.key}
            className="absolute inset-x-0 grid"
            style={{
              top: row.start,
              height: TILE_HEIGHT,
              gap: GAP,
              gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
            }}
          >
            {results.slice(row.index * columns, (row.index + 1) * columns).map((r) => (
              <Tile key={r.photo} result={r} photo={byId.get(r.photo)} written={written} />
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
