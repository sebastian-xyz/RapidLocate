import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { EditState } from '../bindings/EditState';
import type { OpenedFolder } from '../bindings/OpenedFolder';
import type { Photo } from '../bindings/Photo';
import type { TrackProcessing } from '../bindings/TrackProcessing';
import type { TrackView } from '../bindings/TrackView';

const ipcMocks = vi.hoisted(() => ({
  isTauri: vi.fn(() => true),
  positions: vi.fn(),
  openFolder: vi.fn(),
  pickTracks: vi.fn(),
  setTrackProcessing: vi.fn(),
  placements: vi.fn(async () => []),
  suggestShift: vi.fn(async () => null),
  captureTimes: vi.fn(async () => []),
  recentFolders: vi.fn(async () => []),
  setShift: vi.fn(),
}));

vi.mock('../ipc', () => ipcMocks);

import { resetWorkflowStoreForTests, useWorkflowStore } from './workflowStore';

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeTrack(key: string): TrackView {
  return {
    sources: [{ key, name: key, kind: 'file', enabled: true, points: 10, gaps: 0 }],
    line: [
      [10, 50],
      [11, 51],
    ],
    hours: [],
    points: 10,
    segments: 1,
    range: null,
  } as unknown as TrackView;
}

function makeFolder(root: string, track: TrackView | null = makeTrack('track-a')): OpenedFolder {
  return {
    root,
    name: root.split('/').at(-1) ?? root,
    scan: {
      photos: [{ id: 'p1.jpg', camera: null, capturedLocal: null, gps: null, sidecarGps: null } as unknown as Photo],
      failures: [],
    },
    restored: {
      track,
      missingTracks: [],
      edits: { shifts: [], canUndo: false, canRedo: false },
    },
  };
}

async function flushMicrotasks(turns = 6) {
  for (let i = 0; i < turns; i++) await Promise.resolve();
}

describe('workflowStore live position invalidation and queueing', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    ipcMocks.isTauri.mockReturnValue(true);
    ipcMocks.placements.mockResolvedValue([]);
    ipcMocks.suggestShift.mockResolvedValue(null);
    ipcMocks.captureTimes.mockResolvedValue([]);
    ipcMocks.recentFolders.mockResolvedValue([]);
    resetWorkflowStoreForTests();
  });

  it('rejects stale in-flight positions and clears livePositions when changeTrack installs a new track', async () => {
    const folderA = makeFolder('/folder-a', makeTrack('track-a'));
    ipcMocks.openFolder.mockResolvedValueOnce(folderA);
    await useWorkflowStore.getState().openFolder('/folder-a');

    const stalePositions = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(stalePositions.promise);

    useWorkflowStore.getState().dragShift(60);
    expect(ipcMocks.positions).toHaveBeenCalledTimes(1);

    const trackB = makeTrack('track-b');
    ipcMocks.pickTracks.mockResolvedValueOnce(trackB);
    await useWorkflowStore.getState().pickTracks();
    expect(useWorkflowStore.getState().track).toEqual(trackB);
    expect(useWorkflowStore.getState().livePositions).toBeNull();

    // Late response for track A must not overwrite livePositions.
    stalePositions.resolve(new Float64Array([10, 50, 3]));
    await flushMicrotasks();

    expect(useWorkflowStore.getState().livePositions).toBeNull();
    expect(ipcMocks.positions).toHaveBeenCalledTimes(1);
  });

  it('does not drop a newer dragShift made after a folder switch while an older positions request is in flight', async () => {
    const folderA = makeFolder('/folder-a', makeTrack('track-a'));
    const folderB = makeFolder('/folder-b', makeTrack('track-b'));

    ipcMocks.openFolder.mockResolvedValueOnce(folderA);
    await useWorkflowStore.getState().openFolder('/folder-a');

    const firstRequest = deferred<Float64Array>();
    const secondRequest = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(firstRequest.promise).mockReturnValueOnce(secondRequest.promise);

    // Start dragging in folder A.
    useWorkflowStore.getState().dragShift(30);
    expect(ipcMocks.positions).toHaveBeenCalledTimes(1);

    // Switch to folder B while folder A's positions request is still in flight.
    ipcMocks.openFolder.mockResolvedValueOnce(folderB);
    await useWorkflowStore.getState().openFolder('/folder-b');
    expect(useWorkflowStore.getState().folder?.root).toBe('/folder-b');
    expect(useWorkflowStore.getState().livePositions).toBeNull();

    // Immediately drag in folder B before folder A's IPC finishes.
    useWorkflowStore.getState().dragShift(120);
    expect(ipcMocks.positions).toHaveBeenCalledTimes(1);

    // Folder A's stale response completes; store must discard it and immediately request folder B's drag.
    firstRequest.resolve(new Float64Array([1, 2, 3]));
    await flushMicrotasks();

    expect(useWorkflowStore.getState().livePositions).toBeNull();
    expect(ipcMocks.positions).toHaveBeenCalledTimes(2);
    expect(ipcMocks.positions.mock.calls[1]![0]).toEqual([{ scope: { kind: 'all' }, shiftS: 120 }]);

    // Folder B's response arrives and is accepted.
    const folderBPositions = new Float64Array([11, 51, 3]);
    secondRequest.resolve(folderBPositions);
    await flushMicrotasks();

    expect(useWorkflowStore.getState().livePositions).toBe(folderBPositions);
  });

  it('still runs a newer dragShift if the stale in-flight request rejects', async () => {
    const folderA = makeFolder('/folder-a');
    const folderB = makeFolder('/folder-b');
    ipcMocks.openFolder.mockResolvedValueOnce(folderA);
    await useWorkflowStore.getState().openFolder('/folder-a');

    const staleRequest = deferred<Float64Array>();
    const freshRequest = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(staleRequest.promise).mockReturnValueOnce(freshRequest.promise);

    useWorkflowStore.getState().dragShift(15);

    ipcMocks.openFolder.mockResolvedValueOnce(folderB);
    await useWorkflowStore.getState().openFolder('/folder-b');
    useWorkflowStore.getState().dragShift(45);

    staleRequest.reject(new Error('stale failure'));
    await flushMicrotasks();

    expect(ipcMocks.positions).toHaveBeenCalledTimes(2);
    const freshPositions = new Float64Array([12, 52, 2]);
    freshRequest.resolve(freshPositions);
    await flushMicrotasks();

    expect(useWorkflowStore.getState().livePositions).toBe(freshPositions);
  });

  it('invalidates livePositions on track processing, photo updates, and commitShift', async () => {
    const folderA = makeFolder('/folder-a', makeTrack('track-a'));
    ipcMocks.openFolder.mockResolvedValueOnce(folderA);
    await useWorkflowStore.getState().openFolder('/folder-a');

    // 1. Track processing invalidates in-flight positions.
    const processingDrag = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(processingDrag.promise);
    useWorkflowStore.getState().dragShift(10);

    ipcMocks.setTrackProcessing.mockResolvedValueOnce(makeTrack('track-cleaned'));
    useWorkflowStore.getState().setTrackProcessing({} as TrackProcessing);
    await flushMicrotasks();
    processingDrag.resolve(new Float64Array([1, 1, 1]));
    await flushMicrotasks();
    expect(useWorkflowStore.getState().livePositions).toBeNull();

    // 2. updatePhotos invalidates in-flight positions.
    const photoDrag = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(photoDrag.promise);
    useWorkflowStore.getState().dragShift(20);
    await useWorkflowStore.getState().updatePhotos([{ id: 'p1.jpg', sidecarGps: { lat: 1, lon: 2, ele: null } }]);
    photoDrag.resolve(new Float64Array([2, 2, 2]));
    await flushMicrotasks();
    expect(useWorkflowStore.getState().livePositions).toBeNull();

    // 3. commitShift clears livePositions and invalidates in-flight positions.
    const commitDrag = deferred<Float64Array>();
    ipcMocks.positions.mockReturnValueOnce(commitDrag.promise);
    useWorkflowStore.getState().dragShift(30);
    const edit: EditState = { shifts: [{ scope: { kind: 'all' }, shiftS: 30 }], canUndo: true, canRedo: false };
    ipcMocks.setShift.mockResolvedValueOnce(edit);
    await useWorkflowStore.getState().commitShift(30);
    commitDrag.resolve(new Float64Array([3, 3, 3]));
    await flushMicrotasks();
    expect(useWorkflowStore.getState().livePositions).toBeNull();
  });
});
