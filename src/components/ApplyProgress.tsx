import { FileCheck2, Undo2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import { errorMessage } from '../ipc';
import { useApplyStore } from '../stores/applyStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { isImmich } from '../workflow';
import { Card } from './Card';

/** While writing: progress and the cancel button. */
export function ApplyRunning() {
  const { t } = useTranslation();
  const { progress, cancel, cancelling, plan } = useApplyStore(
    useShallow((s) => ({ progress: s.progress, cancel: s.cancel, cancelling: s.cancelling, plan: s.plan })),
  );
  const total = progress?.total ?? plan?.results.length ?? 0;
  const done = progress?.done ?? 0;
  const pct = total > 0 ? Math.round((done / total) * 100) : 0;
  return (
    <Card>
      <div className="flex justify-between">
        <span className="font-bold">{cancelling ? t('apply.cancelling') : t('apply.writing')}</span>
        <span className="tabular-nums">
          {done} / {total}
        </span>
      </div>
      <div
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={total}
        aria-valuenow={done}
        className="h-2 overflow-hidden rounded bg-app-card"
      >
        <div className="h-full bg-accent transition-[width]" style={{ width: `${pct}%` }} />
      </div>
      <div className="flex items-center justify-between gap-2">
        <span className="truncate text-xs text-txt-secondary">{progress?.current}</span>
        <button
          type="button"
          disabled={cancelling}
          onClick={() => void cancel()}
          className="rounded-md border border-app-border bg-app-card px-3 py-1.5 text-txt-primary hover:bg-app-border disabled:opacity-50"
        >
          {t('apply.cancel')}
        </button>
      </div>
    </Card>
  );
}

/** After writing: what happened, undo and the way back to the photos left. */
export function ApplyDone() {
  const { t } = useTranslation();
  const { report, undo } = useApplyStore(useShallow((s) => ({ report: s.report, undo: s.undo })));
  const goTo = useWorkflowStore((s) => s.goTo);
  const setFilter = useWorkflowStore((s) => s.setFilter);
  const immich = useWorkflowStore((s) => isImmich(s.folder));
  if (!report) return null;
  const { summary } = report;
  const failures = report.results.filter((r) => r.status === 'failed');
  const cancelled = summary.cancelled > 0;
  const incomplete = cancelled || summary.failed > 0;

  return (
    <>
      <Card tone={incomplete ? 'border-warning/50' : 'border-success/50'}>
        <div className="flex items-center gap-2.5 text-base font-bold">
          <span
            className={`flex size-6.5 items-center justify-center rounded-full text-app-deepest ${
              incomplete ? 'bg-warning' : 'bg-success'
            }`}
          >
            <FileCheck2 aria-hidden className="size-4" />
          </span>
          {cancelled ? t('apply.doneCancelled') : t('apply.doneTitle', { count: summary.tagged })}
        </div>
        <div className="flex flex-col gap-1 text-txt-secondary">
          <span>
            {immich
              ? t('apply.doneWrittenImmich', { count: summary.tagged })
              : t('apply.doneWritten', { count: summary.tagged })}
          </span>
          {cancelled && <span>{t('apply.doneNotWritten', { count: summary.cancelled })}</span>}
          <span>
            {t('apply.doneErrors', { count: summary.failed })} · {t('apply.doneSkipped', { count: summary.unmatched })}
            {summary.keptExisting > 0 && ` · ${t('apply.doneKept', { count: summary.keptExisting })}`}
            {summary.withheld > 0 && ` · ${t('apply.doneWithheld', { count: summary.withheld })}`}
            {summary.embedded > 0 && ` · ${t('apply.doneEmbedded', { count: summary.embedded })}`}
          </span>
        </div>
        {failures.length > 0 && (
          <details className="text-xs text-txt-secondary">
            <summary>{t('apply.showErrors')}</summary>
            <ul className="m-0 mt-1 pl-4">
              {failures.map((r) => (
                <li key={r.photo}>{r.status === 'failed' && errorMessage(t, r.error)}</li>
              ))}
            </ul>
          </details>
        )}
        {report.journalError ? (
          <p role="alert" className="m-0 rounded-md bg-danger/10 p-2 text-xs">
            {t('apply.noJournal')} {errorMessage(t, report.journalError)}
          </p>
        ) : (
          summary.tagged > 0 && (
            <div className="flex flex-wrap gap-2">
              <button
                type="button"
                onClick={() => void undo()}
                className="flex items-center gap-1.5 rounded-md border border-app-border bg-app-card px-3 py-2 text-txt-primary hover:bg-app-border"
              >
                <Undo2 aria-hidden className="size-4" />
                {t('apply.undo')}
              </button>
            </div>
          )
        )}
      </Card>
      <button
        type="button"
        onClick={() => goTo('open')}
        className="rounded-lg border-0 bg-accent p-3.5 text-[15px] font-bold text-app-deepest hover:bg-accent-hover"
      >
        {t('apply.next')}
      </button>
      {summary.unmatched > 0 && (
        <button
          type="button"
          onClick={() => {
            setFilter('unplaced');
            goTo('match');
          }}
          className="border-0 bg-transparent text-xs text-accent-hover hover:underline"
        >
          {t('apply.placeRest', { count: summary.unmatched })}
        </button>
      )}
    </>
  );
}
