import { useCallback, useEffect, useId, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { CoreInfo } from '../bindings/CoreInfo';
import type { SidecarNaming } from '../bindings/SidecarNaming';
import type { Theme } from '../bindings/Theme';
import type { TrackProcessing } from '../bindings/TrackProcessing';
import { SUPPORTED_LANGUAGES } from '../i18n';
import { coreInfo, errorMessage, isTauri } from '../ipc';
import { DEFAULT_SETTINGS, useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { Modal } from './Modal';
import { PlacesSettings } from './PlacesSettings';

const THEMES: Theme[] = ['dark', 'light', 'system'];
const NAMINGS: SidecarNaming[] = ['standard', 'darktable'];

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-3 border-b border-app-border py-5 last:border-b-0">
      <h3 className="m-0 text-xs font-bold tracking-wide text-txt-secondary uppercase">{title}</h3>
      {children}
    </section>
  );
}

/** What a row's control needs to be named and described by the row. */
interface RowIds {
  id: string;
  hint: string | undefined;
}

/**
 * A setting: title and hint on the left, the control on the right. A control given as a
 * function gets the ids that tie it to the title (its label) and the hint (its description).
 */
function Row({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: ReactNode | ((ids: RowIds) => ReactNode);
}) {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const labelled = typeof children === 'function';
  return (
    <div className="flex items-center justify-between gap-6">
      <div>
        {labelled ? (
          <label htmlFor={id} className="font-bold">
            {label}
          </label>
        ) : (
          <div className="font-bold">{label}</div>
        )}
        {hint && (
          <div id={hintId} className="text-sm text-txt-secondary">
            {hint}
          </div>
        )}
      </div>
      {labelled ? children({ id, hint: hintId }) : children}
    </div>
  );
}

/** A row of mutually exclusive choices. */
function Choice<T extends string>(props: {
  label: string;
  value: T;
  options: readonly T[];
  text: (option: T) => string;
  onChange: (value: T) => void;
}) {
  return (
    <div role="radiogroup" aria-label={props.label} className="flex shrink-0 rounded-lg bg-app-card p-1">
      {props.options.map((option) => (
        <button
          key={option}
          type="button"
          role="radio"
          aria-checked={props.value === option}
          onClick={() => props.onChange(option)}
          className={`rounded-md border-0 px-3 py-1.5 text-sm ${
            props.value === option ? 'bg-accent text-app-deepest' : 'bg-transparent text-txt-secondary'
          }`}
        >
          {props.text(option)}
        </button>
      ))}
    </div>
  );
}

/** A slider for one cleaning value; 0 switches the step off where `canSwitchOff`. */
function Amount(props: {
  label: string;
  hint: string;
  value: number;
  min: number;
  max: number;
  step: number;
  /** The value as shown, e.g. "100 m". */
  text: (value: number) => string;
  onChange: (value: number) => void;
}) {
  const { t } = useTranslation();
  return (
    <Row label={props.label} hint={props.hint}>
      {({ id, hint }) => (
        <div className="flex shrink-0 items-center gap-3">
          <input
            id={id}
            aria-describedby={hint}
            type="range"
            min={props.min}
            max={props.max}
            step={props.step}
            value={props.value}
            onChange={(e) => props.onChange(Number(e.target.value))}
            className="w-36 accent-accent"
          />
          <span className="w-20 text-right text-sm tabular-nums">
            {props.value === 0 ? t('settings.cleaning.off') : props.text(props.value)}
          </span>
        </div>
      )}
    </Row>
  );
}

/** How tracks are cleaned; with a track loaded, the map behind follows each change. */
function TrackCleaning() {
  const { t } = useTranslation();
  const cleaning = useSettingsStore((s) => s.settings.track);
  const { setTrackProcessing, track } = useWorkflowStore(
    useShallow((s) => ({ setTrackProcessing: s.setTrackProcessing, track: s.track })),
  );
  const change = (patch: Partial<TrackProcessing>) => setTrackProcessing({ ...cleaning, ...patch });
  const stats = track && track.rawPoints > 0 ? track.processing : null;
  return (
    <>
      <Amount
        label={t('settings.cleaning.accuracy')}
        hint={t('settings.cleaning.accuracyHint')}
        value={cleaning.maxAccuracyM}
        min={0}
        max={500}
        step={10}
        text={(v) => t('settings.cleaning.metres', { count: v })}
        onChange={(maxAccuracyM) => change({ maxAccuracyM })}
      />
      <Amount
        label={t('settings.cleaning.jumps')}
        hint={t('settings.cleaning.jumpsHint')}
        value={cleaning.maxSpeedKmh}
        min={0}
        max={1000}
        step={50}
        text={(v) => t('settings.cleaning.speed', { count: v })}
        onChange={(maxSpeedKmh) => change({ maxSpeedKmh })}
      />
      <Amount
        label={t('settings.cleaning.smoothing')}
        hint={t('settings.cleaning.smoothingHint')}
        value={cleaning.smoothingS}
        min={0}
        max={120}
        step={5}
        text={(v) => t('settings.cleaning.seconds', { count: v })}
        onChange={(smoothingS) => change({ smoothingS })}
      />
      <Amount
        label={t('settings.cleaning.stays')}
        hint={t('settings.cleaning.staysHint', { minutes: Math.round(cleaning.stayMinS / 60) })}
        value={cleaning.stayRadiusM}
        min={0}
        max={200}
        step={5}
        text={(v) => t('settings.cleaning.metres', { count: v })}
        onChange={(stayRadiusM) => change({ stayRadiusM })}
      />
      {cleaning.stayRadiusM > 0 && (
        <Amount
          label={t('settings.cleaning.stayMin')}
          hint={t('settings.cleaning.stayMinHint')}
          value={Math.round(cleaning.stayMinS / 60)}
          min={1}
          max={60}
          step={1}
          text={(v) => t('settings.cleaning.minutes', { count: v })}
          onChange={(minutes) => change({ stayMinS: minutes * 60 })}
        />
      )}
      <div className="flex items-center justify-between gap-4">
        <p role="status" className="m-0 text-sm text-txt-secondary">
          {stats
            ? t('settings.cleaning.effect', {
                inaccurate: stats.inaccurate,
                jumps: stats.jumps,
                stays: stats.stays,
                count: track?.rawPoints ?? 0,
              })
            : t('settings.cleaning.noTrack')}
        </p>
        <button
          type="button"
          onClick={() => setTrackProcessing(DEFAULT_SETTINGS.track)}
          className="shrink-0 rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border"
        >
          {t('settings.cleaning.reset')}
        </button>
      </div>
    </>
  );
}

function Version() {
  const { t } = useTranslation();
  const [info, setInfo] = useState<CoreInfo | null>(null);
  useEffect(() => {
    if (isTauri()) void coreInfo().then(setInfo);
  }, []);
  if (!isTauri()) return <span>{t('about.outsideApp')}</span>;
  return <span>{info ? t('about.coreVersion', { version: info.version }) : '…'}</span>;
}

/** Settings as a modal dialog; Escape or "Done" closes it. */
export function SettingsPanel() {
  const { t } = useTranslation();
  const { settings, update, error } = useSettingsStore(
    useShallow((s) => ({ settings: s.settings, update: s.update, error: s.error })),
  );
  // Selectors must return stable values (Zustand 5), so the callback is built here.
  const setSettingsOpen = useWorkflowStore((s) => s.setSettingsOpen);
  const close = useCallback(() => setSettingsOpen(false), [setSettingsOpen]);

  return (
    <Modal title={t('settings.title')} closeLabel={t('settings.done')} onClose={close}>
      <Section title={t('settings.general')}>
        <Row label={t('theme.label')} hint={t('theme.hint')}>
          <Choice
            label={t('theme.label')}
            value={settings.theme}
            options={THEMES}
            text={(o) => t(`theme.${o}`)}
            onChange={(theme) => void update({ theme })}
          />
        </Row>
        <Row label={t('settings.language')}>
          {({ id }) => (
            <select
              id={id}
              value={settings.language ?? ''}
              onChange={(e) => void update({ language: e.target.value || null })}
              className="rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-txt-primary"
            >
              <option value="">{t('settings.languageSystem')}</option>
              {SUPPORTED_LANGUAGES.map((lang) => (
                <option key={lang} value={lang}>
                  {t(`languages.${lang}`)}
                </option>
              ))}
            </select>
          )}
        </Row>
        <Row label={t('settings.showWelcome')}>
          {({ id }) => (
            <input
              id={id}
              type="checkbox"
              checked={settings.showWelcome}
              onChange={(e) => void update({ showWelcome: e.target.checked })}
              className="size-4 accent-accent"
            />
          )}
        </Row>
      </Section>

      <Section title={t('settings.photos')}>
        <Row label={t('settings.recursive')} hint={t('settings.recursiveHint')}>
          {({ id, hint }) => (
            <input
              id={id}
              aria-describedby={hint}
              type="checkbox"
              checked={settings.recursive}
              onChange={(e) => void update({ recursive: e.target.checked })}
              className="size-4 accent-accent"
            />
          )}
        </Row>
      </Section>

      <Section title={t('settings.cleaning.title')}>
        <TrackCleaning />
      </Section>

      <Section title={t('settings.writing')}>
        <Row label={t('settings.naming')} hint={t(`settings.namingHint.${settings.sidecarNaming}`)}>
          <Choice
            label={t('settings.naming')}
            value={settings.sidecarNaming}
            options={NAMINGS}
            text={(o) => t(`settings.namingOption.${o}`)}
            onChange={(sidecarNaming) => void update({ sidecarNaming })}
          />
        </Row>
      </Section>

      <Section title={t('places.title')}>
        <PlacesSettings />
      </Section>

      {error !== null && (
        <p role="alert" className="m-0 mb-4 rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm">
          {errorMessage(t, error)}
        </p>
      )}
      <p className="m-0 py-4 text-xs text-txt-secondary">
        <Version />
      </p>
    </Modal>
  );
}
