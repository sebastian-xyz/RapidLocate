import { CircleHelp, Settings } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import appIcon from '../assets/icon.png';
import { useWorkflowStore } from '../stores/workflowStore';
import { isStepAvailable, STEPS } from '../workflow';

/** App name, the clickable step bar and the settings button. */
export function TopBar() {
  const { t } = useTranslation();
  const step = useWorkflowStore((s) => s.step);
  const hasPhotos = useWorkflowStore((s) => s.folder !== null);
  const goTo = useWorkflowStore((s) => s.goTo);
  const setSettingsOpen = useWorkflowStore((s) => s.setSettingsOpen);
  const setHelpOpen = useWorkflowStore((s) => s.setHelpOpen);

  return (
    <header className="flex h-14 shrink-0 items-center gap-4 border-b border-app-border bg-app-panel px-4">
      <div className="flex min-w-40 items-center gap-2 font-bold">
        <img src={appIcon} alt="" width={28} height={28} className="size-7 rounded-[21%]" />
        {t('app.name')}
      </div>

      <nav aria-label={t('steps.label')} className="flex flex-1 justify-center">
        <ol className="m-0 flex list-none items-center gap-1 p-0">
          {STEPS.map((s, index) => {
            const available = isStepAvailable(s, hasPhotos);
            const current = s === step;
            return (
              <li key={s} className="flex items-center gap-1">
                {index > 0 && <span aria-hidden className="h-px w-8 bg-app-border" />}
                <button
                  type="button"
                  onClick={() => goTo(s)}
                  disabled={!available}
                  aria-current={current ? 'step' : undefined}
                  title={available ? undefined : t('steps.locked')}
                  className={`flex items-center gap-2 rounded-full border-0 px-3 py-1.5 text-sm ${
                    current ? 'bg-app-card font-bold text-txt-primary' : 'bg-transparent text-txt-secondary'
                  } enabled:hover:text-txt-primary disabled:opacity-40`}
                >
                  <span
                    className={`flex size-5 items-center justify-center rounded-full text-xs ${
                      current ? 'bg-accent text-app-deepest' : 'bg-app-card text-txt-secondary'
                    }`}
                  >
                    {index + 1}
                  </span>
                  {t(`steps.${s}.title`)}
                </button>
              </li>
            );
          })}
        </ol>
      </nav>

      <div className="flex min-w-40 justify-end gap-1">
        <button
          type="button"
          onClick={() => setHelpOpen(true)}
          aria-label={t('help.title')}
          title={`${t('help.title')} (F1)`}
          className="flex size-9 items-center justify-center rounded-lg border-0 bg-transparent text-txt-secondary hover:bg-app-card hover:text-txt-primary"
        >
          <CircleHelp aria-hidden className="size-5" />
        </button>
        <button
          type="button"
          onClick={() => setSettingsOpen(true)}
          aria-label={t('settings.title')}
          title={t('settings.title')}
          className="flex size-9 items-center justify-center rounded-lg border-0 bg-transparent text-txt-secondary hover:bg-app-card hover:text-txt-primary"
        >
          <Settings aria-hidden className="size-5" />
        </button>
      </div>
    </header>
  );
}
