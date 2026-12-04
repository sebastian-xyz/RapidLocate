import { useEffect, useMemo, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import { ALL, ownShift } from '../clockShifts';
import { errorMessage } from '../ipc';
import { useApplyStore } from '../stores/applyStore';
import { useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { applyCounts, formatShift } from '../workflow';
import { ApplyDone, ApplyRunning } from './ApplyProgress';
import { ApplySetup } from './ApplySetup';
import { TileGrid } from './ApplyTiles';

function Stat({ value, label, tone }: { value: ReactNode; label: string; tone: string }) {
  return (
    <div className="rounded-[10px] border border-app-border bg-app-panel p-3.5">
      <div className={`text-2xl font-bold tabular-nums ${tone}`}>{value}</div>
      <div className="text-txt-secondary">{label}</div>
    </div>
  );
}

/** Step 3: what will be written, the options, then progress and the result with undo. */
export function ApplyStep() {
  const { t } = useTranslation();
  const { phase, plan, report, error, loadPlan, reset } = useApplyStore(
    useShallow((s) => ({
      phase: s.phase,
      plan: s.plan,
      report: s.report,
      error: s.error,
      loadPlan: s.loadPlan,
      reset: s.reset,
    })),
  );
  const placements = useWorkflowStore((s) => s.placements);
  const shiftS = useWorkflowStore((s) => ownShift(s.shifts, ALL) ?? 0);
  // Shifts of single cameras or days, besides the one for all photos.
  const scopedShifts = useWorkflowStore((s) => s.shifts.filter((x) => x.scope.kind !== 'all').length);
  const naming = useSettingsStore((s) => s.settings.sidecarNaming);
  const places = useSettingsStore((s) => s.settings.places);
  const embed = useSettingsStore((s) => s.settings.embed);
  const embedRaw = useSettingsStore((s) => s.settings.embedRaw);

  useEffect(() => reset(), [reset]);
  // Positions (undo in step 2, a written run), the file naming or the privacy zones changed:
  // plan again.
  useEffect(() => {
    void loadPlan();
  }, [loadPlan, placements, naming, places, embed, embedRaw]);

  const done = phase === 'done' && report !== null;
  const cancelled = done && report.summary.cancelled > 0;
  const results = useMemo(() => (done ? report.results : (plan?.results ?? [])), [done, report, plan]);
  const counts = useMemo(() => applyCounts(results), [results]);

  return (
    <div className="grid h-full grid-cols-[minmax(0,1fr)_minmax(320px,400px)] gap-6 px-5 pt-6">
      <section className="flex min-h-0 flex-col gap-4.5">
        <div>
          <h1 className="m-0 mb-1 text-[22px] font-bold">
            {cancelled ? t('apply.doneCancelled') : done ? t('apply.headingDone') : t('apply.heading')}
          </h1>
          <p className="m-0 text-txt-secondary">
            {cancelled
              ? t('apply.subheadingCancelled')
              : done
                ? t('apply.subheadingDone')
                : plan &&
                  t('apply.subheading', { count: counts.toWrite }) +
                    (counts.skipped > 0 ? ` ${t('apply.subheadingSkipped', { count: counts.skipped })}` : '')}
          </p>
        </div>
        <div className="grid grid-cols-[repeat(auto-fit,minmax(140px,1fr))] gap-2.5">
          <Stat value={counts.track} label={t('apply.stat.track')} tone="text-accent-hover" />
          <Stat value={counts.manual} label={t('apply.stat.manual')} tone="text-manual" />
          {counts.private > 0 && <Stat value={counts.private} label={t('apply.stat.private')} tone="text-zone" />}
          {counts.withheld > 0 && <Stat value={counts.withheld} label={t('apply.stat.withheld')} tone="text-zone" />}
          {counts.existing > 0 && (
            <Stat value={counts.existing} label={t('apply.stat.existing')} tone="text-txt-primary" />
          )}
          <Stat value={counts.skipped} label={t('apply.stat.skipped')} tone="text-txt-secondary" />
          {counts.failed > 0 && <Stat value={counts.failed} label={t('apply.stat.failed')} tone="text-danger" />}
          <Stat
            value={formatShift(shiftS)}
            label={scopedShifts > 0 ? t('apply.stat.shiftMore', { count: scopedShifts }) : t('apply.stat.shift')}
            tone="text-accent"
          />
        </div>
        {error !== null && (
          <p role="alert" className="m-0 rounded-md bg-danger/10 p-2 text-xs">
            {errorMessage(t, error)}
          </p>
        )}
        <TileGrid results={results} written={done} />
      </section>
      <aside className="flex flex-col gap-4 overflow-auto pb-6">
        {phase === 'setup' && <ApplySetup />}
        {phase === 'running' && <ApplyRunning />}
        {phase === 'done' && <ApplyDone />}
      </aside>
    </div>
  );
}
