import { useEffect } from 'react';
import { useShallow } from 'zustand/react/shallow';

import { ApplyStep } from './components/ApplyStep';
import { HelpPanel } from './components/HelpPanel';
import { MatchStep } from './components/MatchStep';
import { OpenStep } from './components/OpenStep';
import { SettingsPanel } from './components/SettingsPanel';
import { TopBar } from './components/TopBar';
import { Welcome } from './components/Welcome';
import i18n from './i18n';
import { isTauri, onFolderDropped, onLaunch, takeLaunch } from './ipc';
import { useApplyStore } from './stores/applyStore';
import { useSettingsStore } from './stores/settingsStore';
import { useWorkflowStore } from './stores/workflowStore';
import { hotkeyFor, resolveTheme } from './workflow';

function useApplyTheme() {
  const theme = useSettingsStore((s) => s.settings.theme);
  useEffect(() => {
    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const apply = () => {
      document.documentElement.dataset.theme = resolveTheme(theme, media.matches);
    };
    apply();
    media.addEventListener('change', apply);
    return () => media.removeEventListener('change', apply);
  }, [theme]);
}

function useApplyLanguage() {
  const language = useSettingsStore((s) => s.settings.language);
  useEffect(() => {
    // `undefined` lets the detector pick the system language again.
    void i18n.changeLanguage(language ?? undefined);
  }, [language]);
  useEffect(() => {
    const sync = (lng: string) => {
      document.documentElement.lang = lng;
    };
    sync(i18n.resolvedLanguage ?? 'en');
    i18n.on('languageChanged', sync);
    return () => i18n.off('languageChanged', sync);
  }, []);
}

function useHotkeys() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const wf = useWorkflowStore.getState();
      const settings = useSettingsStore.getState();
      // Do not fire global workflow hotkeys behind Welcome, modals or an active write run.
      const welcomeVisible = settings.settings.showWelcome && !wf.welcomeDone;
      const modalOpen = wf.settingsOpen || wf.helpOpen || document.querySelector('[role="dialog"]') !== null;
      if (welcomeVisible || modalOpen || useApplyStore.getState().phase === 'running') return;
      if (e.key === 'Escape' && wf.tool !== 'none') {
        wf.setTool('none');
        return;
      }
      const key = hotkeyFor(e);
      if (!key) return;
      // In text fields Ctrl/Cmd+Z undoes typing, not the last edit on the map.
      if ((key === 'undo' || key === 'redo') && isTextField(e.target)) return;
      e.preventDefault();
      if (key === 'undo') void wf.undo();
      else if (key === 'redo') void wf.redo();
      else if (key === 'openFolder') void wf.pickFolder();
      else if (key === 'settings') wf.setSettingsOpen(true);
      else if (key === 'help') wf.setHelpOpen(true);
      else wf.goTo(({ step1: 'open', step2: 'match', step3: 'apply' } as const)[key]);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
}

function isTextField(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable || target.tagName === 'TEXTAREA') return true;
  if (target instanceof HTMLInputElement) {
    return !['range', 'checkbox', 'radio', 'button', 'submit', 'reset'].includes(target.type);
  }
  return false;
}

/** A folder or photos handed over at start, or by a second start while running. */
function useLaunch() {
  useEffect(() => {
    if (!isTauri()) return;
    const open = useWorkflowStore.getState().openLaunch;
    void takeLaunch().then((launch) => launch && open(launch));
    const unlisten = onLaunch((launch) => void open(launch));
    return () => void unlisten.then((stop) => stop());
  }, []);
}

function useFolderDrops() {
  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = onFolderDropped((path) => {
      const wf = useWorkflowStore.getState();
      wf.finishWelcome();
      void wf.openFolder(path);
    });
    return () => void unlisten.then((stop) => stop());
  }, []);
}

export default function App() {
  const loaded = useSettingsStore((s) => s.loaded);
  const showWelcome = useSettingsStore((s) => s.settings.showWelcome);
  const load = useSettingsStore((s) => s.load);
  const { step, welcomeDone, settingsOpen, helpOpen } = useWorkflowStore(
    useShallow((s) => ({
      step: s.step,
      welcomeDone: s.welcomeDone,
      settingsOpen: s.settingsOpen,
      helpOpen: s.helpOpen,
    })),
  );

  useEffect(() => {
    void load();
  }, [load]);
  useApplyTheme();
  useApplyLanguage();
  useHotkeys();
  useFolderDrops();
  useLaunch();

  if (!loaded) return null; // a few milliseconds; avoids flashing the wrong screen
  if (showWelcome && !welcomeDone) return <Welcome />;

  return (
    <div className="flex h-screen flex-col">
      <TopBar />
      <main className="min-h-0 flex-1 overflow-auto">
        {step === 'open' && <OpenStep />}
        {step === 'match' && <MatchStep />}
        {step === 'apply' && <ApplyStep />}
      </main>
      {settingsOpen && <SettingsPanel />}
      {helpOpen && <HelpPanel />}
    </div>
  );
}
