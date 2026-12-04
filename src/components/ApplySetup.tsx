import { Check, Undo2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import type { AppSettings } from '../bindings/AppSettings';
import type { DownloadProgress } from '../bindings/DownloadProgress';
import type { Exiftool } from '../bindings/Exiftool';
import type { PlaceDataStatus } from '../bindings/PlaceDataStatus';
import * as ipc from '../ipc';
import { errorMessage } from '../ipc';
import { useApplyStore } from '../stores/applyStore';
import { useSettingsStore } from '../stores/settingsStore';
import { useWorkflowStore } from '../stores/workflowStore';
import { applyCounts, isImmich } from '../workflow';
import { Card } from './Card';

/** Before writing: where the positions go, the options and the button. */
export function ApplySetup() {
  const { t, i18n } = useTranslation();
  const { overwrite, setOverwrite, plan, start, undo, undone } = useApplyStore(
    useShallow((s) => ({
      overwrite: s.overwrite,
      setOverwrite: s.setOverwrite,
      plan: s.plan,
      start: s.start,
      undo: s.undo,
      undone: s.undone,
    })),
  );
  const naming = useSettingsStore((s) => s.settings.sidecarNaming);
  const setSettingsOpen = useWorkflowStore((s) => s.setSettingsOpen);
  const placements = useWorkflowStore((s) => s.placements);
  const existing = placements.filter((p) => p.status === 'placed' && p.assignment.origin.kind === 'existing').length;
  const counts = applyCounts(plan?.results ?? []);
  const lastRun = plan?.lastRun;
  const immich = useWorkflowStore((s) => isImmich(s.folder));
  const when = (iso: string) =>
    new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(iso));

  return (
    <>
      <Card>
        <div className="text-[15px] font-bold">{t('apply.where')}</div>
        {immich ? (
          <>
            <div className="flex gap-2.5">
              <Check aria-hidden className="size-4 shrink-0 text-success" />
              <span>
                {t('apply.immich')} <span className="text-txt-secondary">– {t('apply.immichHow')}</span>
              </span>
            </div>
            <div className="pl-6.5 text-xs text-txt-secondary">{t('apply.immichUndo')}</div>
          </>
        ) : (
          <>
            <div className="flex gap-2.5">
              <Check aria-hidden className="size-4 shrink-0 text-success" />
              <span>
                {t('apply.sidecar')} <span className="text-txt-secondary">– {t('apply.sidecarReaders')}</span>
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-x-2 pl-6.5 text-xs text-txt-secondary">
              {t('apply.naming', { example: t(`apply.namingExample.${naming}`) })}
              <button
                type="button"
                onClick={() => setSettingsOpen(true)}
                className="border-0 bg-transparent p-0 text-xs text-accent-hover hover:underline"
              >
                {t('apply.change')}
              </button>
            </div>
            <IntoFiles embedded={counts.embedded} />
          </>
        )}
        {immich ? (
          <div className="flex gap-2.5 text-txt-secondary">
            <span aria-hidden className="w-4 shrink-0" />
            <span>{t('apply.immichPlaces')}</span>
          </div>
        ) : (
          <Extras />
        )}
        <fieldset className="m-0 flex flex-col gap-2.5 border-0 border-t border-app-border p-0 pt-3.5">
          <legend className="float-left mb-2.5 w-full p-0 font-semibold">
            {t('apply.existing')} <span className="font-normal text-txt-secondary">({existing})</span>
          </legend>
          <label className="flex cursor-pointer items-center gap-2.5">
            <input
              type="radio"
              name="existing"
              checked={!overwrite}
              onChange={() => setOverwrite(false)}
              className="accent-accent"
            />
            {t('apply.keep')}
          </label>
          <label className="flex cursor-pointer items-center gap-2.5">
            <input
              type="radio"
              name="existing"
              checked={overwrite}
              onChange={() => setOverwrite(true)}
              className="accent-accent"
            />
            {t('apply.overwrite')}
          </label>
        </fieldset>
      </Card>
      <button
        type="button"
        disabled={!plan || counts.toWrite === 0}
        onClick={() => void start()}
        className="rounded-lg border-0 bg-accent p-3.5 text-[15px] font-bold text-app-deepest hover:bg-accent-hover disabled:cursor-default disabled:opacity-50"
      >
        {t('apply.write', { count: counts.toWrite })}
      </button>
      <p className="m-0 text-center text-xs text-txt-secondary">{t('apply.undoHint')}</p>
      {undone && <UndoneNote />}
      {lastRun?.interrupted && (
        <p role="status" className="m-0 text-center text-xs text-warning">
          {t('apply.interrupted')}
        </p>
      )}
      {lastRun && (
        <button
          type="button"
          onClick={() => void undo()}
          className="flex items-center justify-center gap-1.5 border-0 bg-transparent text-xs text-accent-hover hover:underline"
        >
          <Undo2 aria-hidden className="size-3.5" />
          {immich
            ? t('apply.undoLastImmich', { when: when(lastRun.at), count: lastRun.remote })
            : t('apply.undoLast', { when: when(lastRun.at), count: lastRun.sidecars }) +
              (lastRun.files > 0 ? ` ${t('apply.undoLastFiles', { count: lastRun.files })}` : '')}
        </button>
      )}
    </>
  );
}

/**
 * Also into the image files: JPEG, HEIC, DNG and TIFF, and with a second choice raw files.
 * RapidLocate writes these itself; ExifTool, if found or chosen, takes the other files.
 */
function IntoFiles({ embedded }: { embedded: number }) {
  const { t } = useTranslation();
  const embed = useSettingsStore((s) => s.settings.embed);
  const embedRaw = useSettingsStore((s) => s.settings.embedRaw);
  const update = useSettingsStore((s) => s.update);
  const loadPlan = useApplyStore((s) => s.loadPlan);
  // undefined while looking.
  const [tool, setTool] = useState<Exiftool | null | undefined>(ipc.isTauri() ? undefined : null);
  const [error, setError] = useState<unknown>(null);
  useEffect(() => {
    if (!ipc.isTauri()) return;
    let live = true;
    void ipc.exiftoolStatus().then((found) => live && setTool(found));
    return () => {
      live = false;
    };
  }, []);
  const choose = async () => {
    setError(null);
    try {
      const chosen = await ipc.chooseExiftool();
      if (chosen) {
        setTool(chosen);
        await loadPlan();
      }
    } catch (e) {
      setError(e);
    }
  };

  return (
    <div className="flex flex-col gap-1">
      <label className="flex cursor-pointer gap-2.5">
        <input
          type="checkbox"
          checked={embed}
          onChange={(e) => void update({ embed: e.target.checked })}
          className="mt-0.5 size-4 shrink-0 accent-accent"
        />
        <span>
          {t('apply.intoFiles')} <span className="text-txt-secondary">– {t('apply.intoFilesWhich')}</span>
        </span>
      </label>
      <label className={`flex gap-2.5 pl-6.5 ${embed ? 'cursor-pointer' : 'text-txt-secondary'}`}>
        <input
          type="checkbox"
          checked={embed && embedRaw}
          disabled={!embed}
          onChange={(e) => void update({ embedRaw: e.target.checked })}
          className="mt-0.5 size-4 shrink-0 accent-accent"
        />
        <span>
          {t('apply.intoRaw')} <span className="text-txt-secondary">– {t('apply.intoRawWhich')}</span>
        </span>
      </label>
      <div className="flex flex-wrap items-center gap-x-2 pl-6.5 text-xs text-txt-secondary">
        {tool === undefined
          ? t('apply.exiftoolLooking')
          : tool
            ? t('apply.exiftoolFound', { version: tool.version })
            : t('apply.exiftoolMissing')}
        {tool !== undefined && (
          <button
            type="button"
            onClick={() => void choose()}
            className="border-0 bg-transparent p-0 text-xs text-accent-hover hover:underline"
          >
            {t('apply.exiftoolChoose')}
          </button>
        )}
      </div>
      {embed && (
        <div className="pl-6.5 text-xs text-txt-secondary">{t('apply.intoFilesCount', { count: embedded })}</div>
      )}
      {error !== null && (
        <p role="alert" className="m-0 ml-6.5 rounded-md bg-danger/10 p-2 text-xs">
          {errorMessage(t, error)}
        </p>
      )}
    </div>
  );
}

/** Place names and the capture time with its zone, written with the position. */
function Extras() {
  const { t, i18n } = useTranslation();
  const { settings, update } = useSettingsStore(useShallow((s) => ({ settings: s.settings, update: s.update })));
  const loadPlan = useApplyStore((s) => s.loadPlan);
  const [status, setStatus] = useState<PlaceDataStatus | null>(null);
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    if (ipc.isTauri()) ipc.placeDataStatus().then(setStatus, setError);
  }, []);

  const download = async () => {
    setError(null);
    setProgress({ done: 0, total: null });
    try {
      setStatus(await ipc.downloadPlaceData(setProgress));
      await loadPlan();
    } catch (err) {
      setError(err);
    } finally {
      setProgress(null);
    }
  };
  const remove = async () => {
    setStatus(await ipc.deletePlaceData());
    await loadPlan();
  };
  const toggle = async (patch: Partial<AppSettings>) => {
    await update(patch);
    await loadPlan();
  };
  const ready = status?.ready ?? false;
  const mb = (bytes: number) => (bytes / 1_000_000).toLocaleString(i18n.resolvedLanguage, { maximumFractionDigits: 1 });

  return (
    <fieldset className="m-0 flex flex-col gap-2.5 border-0 border-t border-app-border p-0 pt-3.5">
      <legend className="float-left mb-2.5 w-full p-0 font-semibold">{t('apply.extras')}</legend>
      <label className={`flex items-start gap-2.5 ${ready ? 'cursor-pointer' : 'opacity-60'}`}>
        <input
          type="checkbox"
          disabled={!ready}
          checked={ready && settings.placeNames}
          onChange={(e) => void toggle({ placeNames: e.target.checked })}
          className="mt-1 accent-accent"
        />
        <span>
          {t('apply.placeNames')}
          <span className="block text-xs text-txt-secondary">
            {ready ? t('apply.placeNamesReady', { count: status?.places ?? 0 }) : t('apply.placeNamesMissing')}
          </span>
        </span>
      </label>
      {!ready && (
        <div className="flex flex-col gap-1.5 pl-6.5">
          {progress ? (
            <div role="status" className="flex flex-col gap-1 text-xs text-txt-secondary">
              <progress value={progress.done} max={progress.total ?? undefined} className="w-full accent-accent" />
              {t('apply.placeDataLoading', { done: mb(progress.done) })}
            </div>
          ) : (
            <button
              type="button"
              onClick={() => void download()}
              className="self-start rounded-lg border border-app-border bg-app-card px-3 py-1.5 text-sm text-txt-primary hover:bg-app-border"
            >
              {t('apply.placeDataLoad')}
            </button>
          )}
        </div>
      )}
      {ready && (
        <button
          type="button"
          onClick={() => void remove()}
          className="self-start border-0 bg-transparent p-0 pl-6.5 text-xs text-accent-hover hover:underline"
        >
          {t('apply.placeDataDelete')}
        </button>
      )}
      <label className="flex cursor-pointer items-start gap-2.5">
        <input
          type="checkbox"
          checked={settings.timeZone}
          onChange={(e) => void toggle({ timeZone: e.target.checked })}
          className="mt-1 accent-accent"
        />
        <span>
          {t('apply.timeZone')}
          <span className="block text-xs text-txt-secondary">{t('apply.timeZoneHint')}</span>
        </span>
      </label>
      {error !== null && <p className="m-0 text-xs text-danger">{errorMessage(t, error)}</p>}
      <p className="m-0 text-[11px] text-txt-secondary">{t('apply.dataCredits')}</p>
    </fieldset>
  );
}

function UndoneNote() {
  const { t } = useTranslation();
  const undone = useApplyStore((s) => s.undone);
  const immich = useWorkflowStore((s) => isImmich(s.folder));
  if (!undone) return null;
  return (
    <div role="status" className="flex flex-col gap-1 rounded-lg bg-app-card p-3 text-xs text-txt-secondary">
      <span className="text-txt-primary">
        {undone.kept > 0 || immich
          ? t('apply.undoneImmich', { restored: undone.restored })
          : t('apply.undone', { restored: undone.restored, removed: undone.removed })}
      </span>
      {undone.files > 0 && <span>{t('apply.undoneFiles', { count: undone.files })}</span>}
      {undone.kept > 0 && <span>{t('apply.kept', { count: undone.kept })}</span>}
      {undone.changedSince.length > 0 && <span>{t('apply.changedSince', { count: undone.changedSince.length })}</span>}
      {undone.failed.map((f) => (
        <span key={f.path} className="text-danger">
          {errorMessage(t, f.error)}
        </span>
      ))}
    </div>
  );
}
