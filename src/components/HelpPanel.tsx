import { useCallback, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { useWorkflowStore } from '../stores/workflowStore';
import { isMac, shortcut } from '../workflow';
import { Modal } from './Modal';

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2 border-b border-app-border py-4 last:border-b-0">
      <h3 className="m-0 text-base font-bold">{title}</h3>
      {children}
    </section>
  );
}

function Points({ items }: { items: string[] }) {
  return (
    <ul className="m-0 flex flex-col gap-1.5 pl-5 text-sm text-txt-primary">
      {items.map((item) => (
        <li key={item}>{item}</li>
      ))}
    </ul>
  );
}

/** The help: the three steps, privacy and the keyboard, short. The manual has the rest. */
export function HelpPanel() {
  const { t } = useTranslation();
  const setHelpOpen = useWorkflowStore((s) => s.setHelpOpen);
  const close = useCallback(() => setHelpOpen(false), [setHelpOpen]);
  const mac = isMac();
  const keys: [string, string][] = [
    [shortcut('O', mac), t('help.keys.openFolder')],
    [shortcut(',', mac), t('help.keys.settings')],
    ['F1', t('help.keys.help')],
    [mac ? '⌥1 – ⌥3' : 'Alt+1 – Alt+3', t('help.keys.steps')],
    [shortcut('Z', mac), t('help.keys.undo')],
    [mac ? shortcut('Z', mac, true) : `${shortcut('Y', mac)} / ${shortcut('Z', mac, true)}`, t('help.keys.redo')],
    ['Esc', t('help.keys.escape')],
  ];

  return (
    <Modal title={t('help.title')} closeLabel={t('settings.done')} onClose={close}>
      <p className="m-0 pt-4 text-sm">{t('help.intro')}</p>
      <Section title={t('help.open.title')}>
        <p className="m-0 text-sm">{t('help.open.body')}</p>
      </Section>
      <Section title={t('help.match.title')}>
        <Points
          items={[
            t('help.match.track'),
            t('help.match.clock'),
            t('help.match.scope'),
            t('help.match.byHand'),
            t('help.match.undo'),
          ]}
        />
      </Section>
      <Section title={t('help.apply.title')}>
        <Points
          items={[t('help.apply.sidecar'), t('help.apply.files'), t('help.apply.immich'), t('help.apply.undo')]}
        />
      </Section>
      <Section title={t('help.privacy.title')}>
        <Points items={[t('help.privacy.local'), t('help.privacy.zones')]} />
      </Section>
      <Section title={t('help.keys.title')}>
        <table className="w-full border-collapse text-sm">
          <tbody>
            {keys.map(([key, what]) => (
              <tr key={what} className="border-b border-app-border last:border-b-0">
                <td className="w-40 py-1.5 pr-4">
                  <kbd className="rounded border border-app-border bg-app-card px-1.5 py-0.5 font-sans text-xs">
                    {key}
                  </kbd>
                </td>
                <td className="py-1.5">{what}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Section>
      <p className="m-0 py-4 text-xs text-txt-secondary select-text">{t('help.more')}</p>
    </Modal>
  );
}
