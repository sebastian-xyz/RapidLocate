import { ArrowDown, ArrowUp, Trash2 } from 'lucide-react';
import { memo, useEffect, useMemo, useRef, useState, type PointerEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { SourceView } from '../bindings/SourceView';
import { useWorkflowStore } from '../stores/workflowStore';
import { hasOwnPosition, timeTicks, timelineRange } from '../workflow';

/** One colour per source, by priority. */
const SOURCE_COLORS = ['bg-indigo-400', 'bg-violet-400', 'bg-sky-400', 'bg-emerald-400', 'bg-amber-400'];
export const sourceColor = (index: number) => SOURCE_COLORS[index % SOURCE_COLORS.length];

/** A source's spans in ms, sorted. */
type Spans = [number, number][];

interface Bar {
  source: SourceView;
  index: number;
  /** 0–1 along the timeline. */
  spans: [number, number][];
}

/** True if `at` lies in one of `spans` (sorted, not overlapping). */
function inSpans(spans: Spans, at: number): boolean {
  let lo = 0;
  let hi = spans.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (spans[mid]![1] < at) lo = mid + 1;
    else hi = mid;
  }
  const span = spans[lo];
  return span !== undefined && span[0] <= at;
}

const STEP = 15 * 60_000;

/**
 * What both timelines draw, apart from the photo marks: the stretch of time, the sources'
 * spans and the axis. Only changes with the shift by quarter hours, so dragging the time slider
 * mostly redraws the marks alone.
 */
function useTimeline() {
  const { i18n } = useTranslation();
  const { folder, captureTimes, photoShifts, track } = useWorkflowStore(
    useShallow((s) => ({
      folder: s.folder,
      captureTimes: s.captureTimes,
      photoShifts: s.photoShifts,
      track: s.track,
    })),
  );
  const sources = useMemo(() => track?.sources ?? [], [track]);
  // Photos that know their position need no source: the others, unshifted.
  const unshifted = useMemo(() => {
    const ids: string[] = [];
    const times: number[] = [];
    const index: number[] = [];
    folder?.scan.photos.forEach((photo, i) => {
      const time = captureTimes[i];
      if (time == null || hasOwnPosition(photo)) return;
      ids.push(photo.id);
      times.push(time);
      index.push(i);
    });
    return { ids, times, index };
  }, [folder, captureTimes]);
  // Their times with each photo's clock shift.
  const photos = useMemo(
    () => ({
      ids: unshifted.ids,
      times: unshifted.times.map((t, i) => t + (photoShifts[unshifted.index[i]!] ?? 0) * 1000),
    }),
    [unshifted, photoShifts],
  );
  const spans = useMemo(
    () => sources.map((s) => s.coverage.map((c): [number, number] => [Date.parse(c.start), Date.parse(c.end)])),
    [sources],
  );
  const enabled = useMemo(() => spans.filter((_, i) => sources[i]?.enabled), [spans, sources]);
  // The shifts in steps of a quarter hour: the frame follows them without redrawing on every step.
  const [earliest, latest] = useMemo(() => {
    let [low, high] = [0, 0];
    for (const i of unshifted.index) {
      const shift = photoShifts[i] ?? 0;
      [low, high] = [Math.min(low, shift), Math.max(high, shift)];
    }
    return [Math.floor(low / 900), Math.ceil(high / 900)];
  }, [unshifted, photoShifts]);
  const frame = useMemo(() => {
    const base = timelineRange(unshifted.times);
    if (!base) return null;
    const start = base[0] + earliest * STEP;
    const end = base[1] + latest * STEP;
    const x = (ms: number) => (ms - start) / (end - start);
    const bars: Bar[] = sources.map((source, index) => ({
      source,
      index,
      spans: (spans[index] ?? [])
        .filter(([a, b]) => b >= start && a <= end)
        .map(([a, b]): [number, number] => [Math.max(0, x(a)), Math.min(1, x(b))]),
    }));
    const multiDay = new Date(start).toDateString() !== new Date(end).toDateString();
    const time = new Intl.DateTimeFormat(i18n.language, { hour: '2-digit', minute: '2-digit' });
    const day = new Intl.DateTimeFormat(i18n.language, { day: 'numeric', month: 'short' });
    const axis = timeTicks(start, end).map((ms) => {
      const d = new Date(ms);
      const midnight = d.getHours() === 0 && d.getMinutes() === 0;
      return { x: x(ms), label: multiDay && midnight ? day.format(d) : time.format(d) };
    });
    return { start, end, bars, axis };
  }, [unshifted, sources, spans, earliest, latest, i18n.language]);
  // How many photos a switched-on source covers, at the current shifts.
  const covered = useMemo(
    () => photos.times.filter((t) => enabled.some((list) => inSpans(list, t))).length,
    [photos, enabled],
  );
  return frame && { ...frame, photos, enabled, covered, total: photos.times.length };
}

type Timeline = NonNullable<ReturnType<typeof useTimeline>>;

/** The photo marks, drawn on a canvas: thousands of them move with every slider step. Drawn
 * in the next animation frame, with size and colours read only when the canvas resizes, so a
 * slider step never waits for layout. */
function PhotoMarks({ timeline, className }: { timeline: Timeline; className: string }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const size = useRef({ width: 0, height: 0, ratio: 1 });
  const colours = useRef({ covered: '', open: '', selected: '' });
  const frame = useRef(0);
  const selection = useWorkflowStore((s) => s.selection);
  const { photos, enabled, start, end } = timeline;

  const draw = useRef<() => void>(() => {});
  // The drawing for the current values; effects run in order, so it is set before use.
  useEffect(() => {
    draw.current = () => {
      const ctx = canvas.current?.getContext('2d');
      const { width, height, ratio } = size.current;
      if (!ctx || width === 0) return;
      ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
      ctx.clearRect(0, 0, width, height);
      const scale = width / (end - start);
      const mark = (time: number, fill: string) => {
        ctx.fillStyle = fill;
        ctx.fillRect(Math.round((time - start) * scale) - 1, 0, 2, height);
      };
      ctx.globalAlpha = 0.85;
      for (const t of photos.times) {
        mark(t, enabled.some((list) => inSpans(list, t)) ? colours.current.covered : colours.current.open);
      }
      ctx.globalAlpha = 1;
      const chosen = new Set(selection);
      photos.ids.forEach((id, i) => {
        if (chosen.has(id)) mark(photos.times[i]!, colours.current.selected);
      });
    };
  });

  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      const ratio = window.devicePixelRatio || 1;
      const { width, height } = entry.contentRect;
      size.current = { width, height, ratio };
      el.width = Math.round(width * ratio);
      el.height = Math.round(height * ratio);
      const style = getComputedStyle(el);
      colours.current = {
        covered: style.getPropertyValue('--color-txt-primary'),
        open: style.getPropertyValue('--color-danger'),
        selected: style.getPropertyValue('--color-accent'),
      };
      draw.current();
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => draw.current());
  }, [photos, enabled, start, end, selection]);
  useEffect(() => () => cancelAnimationFrame(frame.current), []);

  return <canvas ref={canvas} aria-hidden className={`block w-full ${className}`} />;
}

const pct = (x: number) => `${(x * 100).toFixed(3)}%`;

function Covered({ timeline, bold = false }: { timeline: Timeline; bold?: boolean }) {
  const { t } = useTranslation();
  const complete = timeline.covered === timeline.total;
  return (
    <span className={`${bold ? 'font-bold' : ''} ${complete ? 'text-success' : 'text-warning'}`}>
      {t('timeline.covered', { covered: timeline.covered, count: timeline.total })}
    </span>
  );
}

const Axis = memo(function Axis({ axis }: { axis: { x: number; label: string }[] }) {
  return (
    <div className="relative h-4 text-[11px] text-txt-secondary tabular-nums">
      {axis.map((a) => (
        <span key={a.x} className="absolute -translate-x-1/2" style={{ left: pct(a.x) }}>
          {a.label}
        </span>
      ))}
    </div>
  );
});

const SpanBar = memo(function SpanBar({ bar, height }: { bar: Bar; height: string }) {
  return (
    <div className={`relative overflow-hidden rounded bg-app-card ${height}`}>
      {bar.spans.map(([a, b]) => (
        <span
          key={a}
          className={`absolute top-0 bottom-0 rounded ${sourceColor(bar.index)} ${bar.source.enabled ? '' : 'opacity-25'}`}
          style={{ left: pct(a), width: `max(2px, ${pct(b - a)})` }}
        />
      ))}
    </div>
  );
});

/**
 * The strip under the map: when each source has points and when each photo was taken.
 * Dragging across it selects the photos in that stretch (Shift adds); a click picks one.
 */
export function MapTimeline() {
  const { t } = useTranslation();
  const data = useTimeline();
  const { selectTimeRange, select, setHovered } = useWorkflowStore(
    useShallow((s) => ({ selectTimeRange: s.selectTimeRange, select: s.select, setHovered: s.setHovered })),
  );
  const area = useRef<HTMLDivElement>(null);
  // Where a drag started: a ref, so the release sees it whether or not the strip re-rendered.
  const dragFrom = useRef<number | null>(null);
  const [drag, setDrag] = useState<{ from: number; to: number } | null>(null);
  if (!data) return null;

  /** 0–1 along the strip for a pointer position. */
  const along = (e: PointerEvent) => {
    const r = area.current?.getBoundingClientRect();
    return r ? Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) : 0;
  };
  const toMs = (x: number) => data.start + x * (data.end - data.start);
  const width = () => area.current?.getBoundingClientRect().width ?? 1;
  /** The photo whose mark is within 6 px of `x`, if any. */
  const nearest = (x: number): string | null => {
    const at = toMs(x);
    let best: string | null = null;
    let distance = (6 / width()) * (data.end - data.start);
    data.photos.times.forEach((t, i) => {
      if (Math.abs(t - at) <= distance) {
        distance = Math.abs(t - at);
        best = data.photos.ids[i] ?? null;
      }
    });
    return best;
  };

  const down = (e: PointerEvent<HTMLDivElement>) => {
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Not a live pointer (a synthetic event): dragging still works inside the strip.
    }
    const x = along(e);
    dragFrom.current = x;
    setDrag({ from: x, to: x });
  };
  const move = (e: PointerEvent<HTMLDivElement>) => {
    const x = along(e);
    if (dragFrom.current !== null) setDrag({ from: dragFrom.current, to: x });
    else setHovered(nearest(x));
  };
  const up = (e: PointerEvent<HTMLDivElement>) => {
    const from = dragFrom.current;
    if (from === null) return;
    dragFrom.current = null;
    setDrag(null);
    const to = along(e);
    if (Math.abs(to - from) * width() < 4) {
      const hit = nearest(from);
      if (hit) select(hit, e.shiftKey ? 'toggle' : 'replace');
      return;
    }
    selectTimeRange(toMs(from), toMs(to), e.shiftKey);
  };
  const active = data.bars.filter((b) => b.source.enabled);

  return (
    <div
      role="group"
      aria-label={t('timeline.label')}
      className="flex flex-col gap-1 border-t border-app-border bg-app-panel px-4 pt-2 pb-1"
    >
      <div className="flex justify-between text-xs text-txt-secondary">
        <span>{t('timeline.hint')}</span>
        <Covered timeline={data} />
      </div>
      <div
        ref={area}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerLeave={() => dragFrom.current === null && setHovered(null)}
        className="relative flex cursor-crosshair touch-none flex-col gap-0.5 select-none"
      >
        {active.map((bar) => (
          <SpanBar key={bar.source.key} bar={bar} height="h-1" />
        ))}
        <PhotoMarks timeline={data} className="h-4" />
        {drag && (
          <span
            className="pointer-events-none absolute top-0 bottom-0 border border-accent bg-accent/15"
            style={{ left: pct(Math.min(drag.from, drag.to)), width: pct(Math.abs(drag.to - drag.from)) }}
          />
        )}
      </div>
      <Axis axis={data.axis} />
    </div>
  );
}

/** The coverage chart of the sources screen: a row per source, in priority order. */
export function CoverageChart() {
  const { t } = useTranslation();
  const data = useTimeline();
  const { setSourceEnabled, moveSource, removeSource } = useWorkflowStore(
    useShallow((s) => ({
      setSourceEnabled: s.setSourceEnabled,
      moveSource: s.moveSource,
      removeSource: s.removeSource,
    })),
  );
  if (!data) return <p className="m-0 text-sm text-txt-secondary">{t('timeline.noTimes')}</p>;
  const icon = 'flex border-0 bg-transparent p-1 text-txt-secondary hover:text-txt-primary disabled:opacity-30';

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h2 className="m-0 text-base font-bold">{t('sources.coverage')}</h2>
        <Covered timeline={data} bold />
      </div>
      <div className="grid grid-cols-[minmax(180px,240px)_minmax(0,1fr)] items-center gap-x-4 gap-y-2.5">
        <span className="text-sm text-txt-secondary">{t('sources.cameraPhotos')}</span>
        <PhotoMarks timeline={data} className="h-5" />
        {data.bars.map((bar) => (
          <div key={bar.source.key} className="contents">
            <div className="flex min-w-0 items-center gap-1.5">
              <button
                type="button"
                role="switch"
                aria-checked={bar.source.enabled}
                aria-label={t('sources.use', { name: bar.source.name })}
                onClick={() => void setSourceEnabled(bar.source.key, !bar.source.enabled)}
                className={`relative h-[18px] w-[30px] shrink-0 rounded-full border-0 p-0 ${
                  bar.source.enabled ? 'bg-accent' : 'bg-app-border'
                }`}
              >
                <span
                  className={`absolute top-[3px] size-3 rounded-full bg-txt-primary transition-[left] ${
                    bar.source.enabled ? 'left-[15px]' : 'left-[3px]'
                  }`}
                />
              </button>
              <span
                className={`min-w-0 flex-1 truncate text-sm ${bar.source.enabled ? '' : 'text-txt-secondary'}`}
                title={`${bar.source.path ?? bar.source.name} · ${t('match.sourcePoints', { count: bar.source.points })}`}
              >
                {bar.source.name}
              </span>
              <button
                type="button"
                aria-label={t('sources.moveUp', { name: bar.source.name })}
                disabled={bar.index === 0}
                onClick={() => void moveSource(bar.source.key, bar.index - 1)}
                className={icon}
              >
                <ArrowUp aria-hidden className="size-3.5" />
              </button>
              <button
                type="button"
                aria-label={t('sources.moveDown', { name: bar.source.name })}
                disabled={bar.index === data.bars.length - 1}
                onClick={() => void moveSource(bar.source.key, bar.index + 1)}
                className={icon}
              >
                <ArrowDown aria-hidden className="size-3.5" />
              </button>
              <button
                type="button"
                aria-label={t('sources.remove', { name: bar.source.name })}
                onClick={() => void removeSource(bar.source.key)}
                className={`${icon} hover:text-danger`}
              >
                <Trash2 aria-hidden className="size-3.5" />
              </button>
            </div>
            <SpanBar bar={bar} height="h-3.5" />
          </div>
        ))}
        <span />
        <Axis axis={data.axis} />
      </div>
      <p className="m-0 text-xs text-txt-secondary">{t('sources.priorityHint')}</p>
    </div>
  );
}
