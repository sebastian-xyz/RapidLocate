import { Check, RotateCcw, Sparkles } from 'lucide-react';
import { useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import type { ShiftScope } from '../bindings/ShiftScope';
import { ALL, cameraGroups, cameraKey, cameraLabel, effectiveShift, ownShift } from '../clockShifts';
import { useWorkflowStore } from '../stores/workflowStore';
import { formatShift, parseShift } from '../workflow';

/** Default slider range: ±2 h. Larger shifts are typed in; the range then grows with them. */
const RANGE_S = 2 * 3600;
const STEPS = [-60, -1, 1, 60] as const;

/**
 * Moves the camera clock against the track. While dragging, positions come over the binary
 * channel once per frame; on release the full update with bundles and previews follows.
 */
export function TimeSlider() {
  const { t } = useTranslation();
  const shiftS = useWorkflowStore((s) => effectiveShift(s.shifts, s.shiftScope));
  const own = useWorkflowStore((s) => ownShift(s.shifts, s.shiftScope));
  const scope = useWorkflowStore((s) => s.shiftScope);
  const dragShift = useWorkflowStore((s) => s.dragShift);
  const commitShift = useWorkflowStore((s) => s.commitShift);
  const suggestion = useWorkflowStore((s) => s.suggestion);
  // Text being typed; null shows the current shift.
  const [draft, setDraft] = useState<string | null>(null);
  // Tracks whether the range input actually changed since the last commit so Tab/focus keys
  // never push spurious undo entries.
  const sliderDirty = useRef(false);
  const range = Math.max(RANGE_S, Math.abs(shiftS) + 600);

  const commitText = () => {
    const value = draft === null ? null : parseShift(draft);
    setDraft(null);
    if (value !== null) void commitShift(value);
  };
  // All photos go back to 0; a camera or day follows the enclosing scope again.
  const reset =
    scope.kind === 'all'
      ? { label: t('slider.reset'), disabled: shiftS === 0 }
      : { label: t(scope.kind === 'camera' ? 'slider.resetCamera' : 'slider.resetDay'), disabled: own === null };

  return (
    <div className="absolute bottom-6 left-1/2 z-10 flex w-[min(680px,calc(100%-2rem))] -translate-x-1/2 flex-col gap-2 rounded-xl border border-app-border bg-app-panel/95 p-3 shadow-lg">
      {suggestion && suggestion.confidence !== 'low' && (
        <div role="status" className="flex items-center gap-2 rounded-lg bg-accent/10 px-2.5 py-1.5 text-xs">
          <Sparkles aria-hidden className="size-4 shrink-0 text-accent-hover" />
          <span className="flex-1">
            {t('slider.suggestion', { shift: formatShift(suggestion.shiftS), count: suggestion.pairs })}{' '}
            <span className="text-txt-secondary">({t(`slider.certainty.${suggestion.confidence}`)})</span>
          </span>
          {shiftS === suggestion.shiftS ? (
            <span className="flex items-center gap-1 text-success">
              <Check aria-hidden className="size-3.5" />
              {t('slider.applied')}
            </span>
          ) : (
            <button
              type="button"
              onClick={() => void commitShift(suggestion.shiftS)}
              className="rounded-md border-0 bg-accent px-2.5 py-1 font-bold text-app-deepest hover:bg-accent-hover"
            >
              {t('slider.apply')}
            </button>
          )}
        </div>
      )}
      <div className="flex items-center gap-2 text-sm">
        <label htmlFor="shift-slider" className="font-bold">
          {t('slider.label')}
        </label>
        <span className="flex-1 text-xs text-txt-secondary">{t('slider.hint')}</span>
        <input
          aria-label={t('slider.value')}
          value={draft ?? formatShift(shiftS)}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={commitText}
          onKeyDown={(e) => e.key === 'Enter' && commitText()}
          className="w-24 rounded-md border border-app-border bg-app-card px-2 py-1 text-right font-mono text-sm text-txt-primary"
        />
        <button
          type="button"
          onClick={() => void commitShift(scope.kind === 'all' ? 0 : null)}
          disabled={reset.disabled}
          aria-label={reset.label}
          title={reset.label}
          className="flex size-7 items-center justify-center rounded-md border-0 bg-transparent text-txt-secondary enabled:hover:bg-app-card disabled:opacity-40"
        >
          <RotateCcw aria-hidden className="size-4" />
        </button>
      </div>
      <ScopePicker />
      <div className="flex items-center gap-2">
        {STEPS.slice(0, 2).map((step) => (
          <StepButton key={step} step={step} onClick={() => void commitShift(shiftS + step)} />
        ))}
        <input
          id="shift-slider"
          type="range"
          min={-range}
          max={range}
          step={1}
          value={shiftS}
          aria-valuetext={formatShift(shiftS)}
          onChange={(e) => {
            sliderDirty.current = true;
            dragShift(Number(e.target.value));
          }}
          onPointerUp={(e) => {
            if (!sliderDirty.current) return;
            sliderDirty.current = false;
            void commitShift(Number(e.currentTarget.value));
          }}
          onKeyUp={(e) => {
            if (!sliderDirty.current) return;
            sliderDirty.current = false;
            void commitShift(Number(e.currentTarget.value));
          }}
          className="flex-1 accent-accent"
        />
        {STEPS.slice(2).map((step) => (
          <StepButton key={step} step={step} onClick={() => void commitShift(shiftS + step)} />
        ))}
      </div>
    </div>
  );
}

/**
 * Which photos the slider moves: all, one camera, or one camera on one day (its own clock's
 * date). Only shown when the photos come from a camera that says which it is.
 */
function ScopePicker() {
  const { t, i18n } = useTranslation();
  const photos = useWorkflowStore((s) => s.folder?.scan.photos);
  const shifts = useWorkflowStore((s) => s.shifts);
  const scope = useWorkflowStore((s) => s.shiftScope);
  const setShiftScope = useWorkflowStore((s) => s.setShiftScope);
  const groups = useMemo(() => cameraGroups(photos ?? []), [photos]);
  if (groups.length === 0 || (groups.length === 1 && (groups[0]?.days.length ?? 0) < 2)) return null;

  const cameraKeyOf = scope.kind === 'all' ? 'all' : cameraKey(scope.camera);
  const group = groups.find((g) => g.key === cameraKeyOf);
  const dayFormat = new Intl.DateTimeFormat(i18n.language, { weekday: 'short', day: 'numeric', month: 'short' });
  /** "X-T5 (120) · +0:01:00": the count, and the scope's own shift if it has one. */
  const option = (name: string, count: number, of: ShiftScope) => {
    const own = ownShift(shifts, of);
    const label = t('slider.scope.option', { name, count });
    return own === null ? label : `${label} · ${formatShift(own)}`;
  };
  const choose = (next: ShiftScope) => void setShiftScope(next);
  const select = 'min-w-0 rounded-md border border-app-border bg-app-card px-1.5 py-1 text-xs text-txt-primary';

  return (
    <div className="flex items-center gap-2 text-xs">
      <span className="text-txt-secondary">{t('slider.scope.label')}</span>
      <select
        aria-label={t('slider.scope.camera')}
        value={cameraKeyOf}
        onChange={(e) => {
          const next = groups.find((g) => g.key === e.target.value);
          choose(next ? { kind: 'camera', camera: next.camera } : ALL);
        }}
        className={select}
      >
        <option value="all">{t('slider.scope.allCameras')}</option>
        {groups.map((g) => (
          <option key={g.key} value={g.key}>
            {option(cameraLabel(g.camera, groups), g.count, { kind: 'camera', camera: g.camera })}
          </option>
        ))}
      </select>
      {group && group.days.length > 1 && (
        <select
          aria-label={t('slider.scope.day')}
          value={scope.kind === 'day' ? scope.day : 'all'}
          onChange={(e) =>
            choose(
              e.target.value === 'all'
                ? { kind: 'camera', camera: group.camera }
                : { kind: 'day', camera: group.camera, day: e.target.value },
            )
          }
          className={select}
        >
          <option value="all">{t('slider.scope.allDays')}</option>
          {group.days.map(({ day, count }) => (
            <option key={day} value={day}>
              {option(dayFormat.format(new Date(`${day}T12:00:00`)), count, {
                kind: 'day',
                camera: group.camera,
                day,
              })}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

function StepButton({ step, onClick }: { step: number; onClick: () => void }) {
  const { t } = useTranslation();
  const label =
    Math.abs(step) === 60
      ? t('slider.minute', { sign: step < 0 ? '−' : '+' })
      : t('slider.second', { sign: step < 0 ? '−' : '+' });
  return (
    <button
      type="button"
      onClick={onClick}
      className="rounded-md border-0 bg-app-card px-2 py-1 font-mono text-xs text-txt-secondary hover:text-txt-primary"
    >
      {label}
    </button>
  );
}
