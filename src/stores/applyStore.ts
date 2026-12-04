import { create } from 'zustand';

import type { ApplyPlan } from '../bindings/ApplyPlan';
import type { ApplyProgress } from '../bindings/ApplyProgress';
import type { ApplyReport } from '../bindings/ApplyReport';
import type { UndoReport } from '../bindings/UndoReport';
import * as ipc from '../ipc';
import { useWorkflowStore } from './workflowStore';

export type ApplyPhase = 'setup' | 'running' | 'done';

interface ApplyState {
  phase: ApplyPhase;
  /** Replace positions photos already have (else they are kept). */
  overwrite: boolean;
  /** What writing would do; refreshed when positions or options change. */
  plan: ApplyPlan | null;
  progress: ApplyProgress | null;
  cancelling: boolean;
  report: ApplyReport | null;
  /** Result of the last undo, shown until the next run. */
  undone: UndoReport | null;
  error: unknown;

  loadPlan: () => Promise<void>;
  setOverwrite: (overwrite: boolean) => void;
  start: () => Promise<void>;
  cancel: () => Promise<void>;
  undo: () => Promise<void>;
  /** Back to the overview, e.g. when the step is shown again. */
  reset: () => void;
}

/** Only the answer to the latest plan request counts. */
let planRequest = 0;
let undoing = false;

export const useApplyStore = create<ApplyState>()((set, get) => ({
  phase: 'setup',
  overwrite: false,
  plan: null,
  progress: null,
  cancelling: false,
  report: null,
  undone: null,
  error: null,

  loadPlan: async () => {
    if (!ipc.isTauri() || get().phase === 'running') return;
    const root = useWorkflowStore.getState().folder?.root;
    const request = ++planRequest;
    try {
      const plan = await ipc.planApply(get().overwrite, useWorkflowStore.getState().fallbackOffset);
      if (request === planRequest && useWorkflowStore.getState().folder?.root === root) {
        set({ plan, error: null });
      }
    } catch (error) {
      if (request === planRequest && useWorkflowStore.getState().folder?.root === root) {
        set({ error });
      }
    }
  },
  setOverwrite: (overwrite) => {
    set({ overwrite });
    void get().loadPlan();
  },
  start: async () => {
    if (get().phase === 'running') return;
    const root = useWorkflowStore.getState().folder?.root ?? null;
    planRequest += 1;
    set({ phase: 'running', progress: null, cancelling: false, report: null, undone: null, error: null });
    try {
      const report = await ipc.apply(get().overwrite, useWorkflowStore.getState().fallbackOffset, (progress) =>
        set({ progress }),
      );
      if (useWorkflowStore.getState().folder?.root === root) {
        set({ phase: 'done', report });
        if (root !== null) await useWorkflowStore.getState().updatePhotos(report.updates, root);
      } else {
        set({ phase: 'setup', plan: null, report: null, progress: null });
      }
    } catch (error) {
      set({ phase: 'setup', error });
    }
  },
  cancel: async () => {
    set({ cancelling: true });
    try {
      await ipc.cancelApply();
    } catch (error) {
      set({ cancelling: false, error });
    }
  },
  undo: async () => {
    if (undoing || get().phase === 'running') return;
    const root = useWorkflowStore.getState().folder?.root ?? null;
    undoing = true;
    try {
      const result = await ipc.undoApply();
      if (useWorkflowStore.getState().folder?.root !== root) return;
      set({ phase: 'setup', report: null, undone: result?.report ?? null, error: null });
      if (result && root !== null) await useWorkflowStore.getState().updatePhotos(result.updates, root);
      await get().loadPlan();
    } catch (error) {
      set({ error });
    } finally {
      undoing = false;
    }
  },
  reset: () => {
    if (get().phase === 'running') return;
    planRequest += 1;
    set({ phase: 'setup', report: null, progress: null });
  },
}));

// Another folder or collection: what was planned, written or undone belongs to the old one.
useWorkflowStore.subscribe((state, previous) => {
  if (state.folder?.root !== previous.folder?.root && useApplyStore.getState().phase !== 'running') {
    planRequest += 1;
    useApplyStore.setState({ phase: 'setup', plan: null, report: null, undone: null, progress: null, error: null });
  }
});
