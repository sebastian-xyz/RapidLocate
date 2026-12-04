import { ArrowRight, FolderOpen, Map, Save } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import appIcon from '../assets/icon.png';
import { useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { STEPS } from '../workflow';

const STEP_ICONS = { open: FolderOpen, match: Map, apply: Save } as const;

/** First-start screen: the workflow at a glance. */
export function Welcome() {
  const { t } = useTranslation();
  const update = useSettingsStore((s) => s.update);
  const finishWelcome = useWorkflowStore((s) => s.finishWelcome);
  // Takes effect on "start", so the screen does not vanish while the box is ticked.
  const [dontShowAgain, setDontShowAgain] = useState(false);
  const start = () => {
    if (dontShowAgain) void update({ showWelcome: false });
    finishWelcome();
  };

  return (
    <main className="mx-auto flex min-h-screen max-w-5xl flex-col justify-center gap-8 px-5 py-8">
      <header className="flex flex-col items-center gap-3 text-center">
        {/* Decorative: the heading next to it names the app. */}
        <img
          src={appIcon}
          alt=""
          width={96}
          height={96}
          className="size-24 rounded-[21%] shadow-[0_0_40px_6px] shadow-icon-glow ring-1 ring-app-border"
        />
        <h1 className="m-0 text-3xl font-bold">{t('welcome.title')}</h1>
        <p className="m-0 max-w-xl text-txt-secondary">{t('app.tagline')}</p>
      </header>

      <ol className="m-0 grid list-none grid-cols-1 gap-4 p-0 md:grid-cols-3">
        {STEPS.map((step, index) => {
          const Icon = STEP_ICONS[step];
          return (
            <li key={step} className="rounded-2xl border border-app-border bg-app-panel p-5">
              <Icon aria-hidden className="mb-3 size-6 text-accent" />
              <h2 className="m-0 mb-2 flex items-center gap-2 text-base font-bold">
                <span className="flex size-6 items-center justify-center rounded-full bg-accent text-xs text-app-deepest">
                  {index + 1}
                </span>
                {t(`steps.${step}.title`)}
              </h2>
              <p className="m-0 text-sm leading-relaxed text-txt-secondary">{t(`steps.${step}.body`)}</p>
            </li>
          );
        })}
      </ol>

      <p className="m-0 text-center text-sm text-txt-secondary">{t('welcome.sources')}</p>

      <footer className="flex flex-wrap items-center justify-center gap-6">
        <label className="flex items-center gap-2 text-sm text-txt-secondary">
          <input
            type="checkbox"
            checked={dontShowAgain}
            onChange={(e) => setDontShowAgain(e.target.checked)}
            className="accent-accent"
          />
          {t('welcome.dontShowAgain')}
        </label>
        <button
          type="button"
          autoFocus
          onClick={start}
          className="flex items-center gap-2 rounded-lg border-0 bg-accent px-5 py-2.5 font-bold text-app-deepest hover:bg-accent-hover"
        >
          {t('welcome.start')}
          <ArrowRight aria-hidden className="size-4" />
        </button>
      </footer>
    </main>
  );
}
