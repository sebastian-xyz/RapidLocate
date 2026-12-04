import { describe, expect, it } from 'vitest';

import { appResults, onOneCore, parseCoreResults, renderReport, tally, verdict } from './measure-performance.mjs';

const coreLines = [
  '{"id":"raws-1000-open","what":"1,000 RAWs: metadata and previews","value":2480.5,"unit":"ms","budget":3000.0}',
  '{"id":"raws-1000-metadata","what":"1,000 RAWs: metadata only","value":101.2,"unit":"ms","budget":null}',
  '{"id":"previews-300-memory","what":"memory growth","value":1200,"unit":"MiB","budget":1024.0}',
  '',
].join('\n');

const app = {
  photos: 5000,
  budgets: { positions: 6, sliderStep: 4, startMs: 1000, frameMs: 16 },
  timings: {
    positions: { median: 3.1, p95: 8, max: 12 },
    sliderStep: { median: 5.2, p95: 9, max: 20 },
    startMs: 1200,
    openFolderMs: 300,
    dragFrames: { median: 17, p95: 30, max: 40 },
  },
};

describe('measure-performance', () => {
  it('reads the core measurements and judges them against their budgets', () => {
    const rows = parseCoreResults(coreLines);
    expect(rows.map(verdict)).toEqual(['met', '–', 'missed']);
    expect(tally(rows)).toEqual({ met: 1, of: 2 });
  });

  it('turns the app timings into measurements with the end-to-end budgets', () => {
    const rows = appResults(app);
    const by = Object.fromEntries(rows.map((r) => [r.id, r]));
    expect(by['app-positions-median']).toMatchObject({ value: 3.1, budget: 6 });
    expect(by['app-positions-p95']).toMatchObject({ value: 8, budget: 16 });
    expect(verdict(by['app-slider-step-median'])).toBe('missed');
    expect(verdict(by['app-start'])).toBe('missed');
    expect(by['app-open-folder'].budget).toBeNull();
    expect(by['app-listScrollFrames-median']).toBeUndefined();
  });

  it('pins to one core where the system can, and says how', () => {
    const linux = onOneCore('linux', 'cargo', ['test'], () => true);
    expect([linux.command, ...linux.args]).toEqual(['taskset', '-c', '0', 'cargo', 'test']);
    const windows = onOneCore('win32', 'cargo', ['test']);
    expect(windows.args.at(-1)).toBe('start "RapidLocate" /b /wait /affinity 1 cargo test');
    const mac = onOneCore('darwin', 'cargo', ['test']);
    expect([mac.command, ...mac.args]).toEqual(['cargo', 'test']);
    expect(mac.how).toContain('Not pinned');
  });

  it('writes a report with the system, a summary and one table per run', () => {
    const system = {
      date: '2026-12-02 10:00 UTC',
      version: '1.0.0',
      commit: 'abc1234',
      os: 'Linux 6.8 (x64)',
      cpu: 'Some CPU',
      cores: 8,
      memoryGiB: '16.0',
      tools: 'rustc 1.100.0, Node.js v22',
    };
    const report = renderReport({
      system,
      runs: [
        {
          title: 'One core',
          how: 'Pinned.',
          core: { rows: parseCoreResults(coreLines) },
          app: { skipped: 'no display' },
        },
        {
          title: 'All cores (8)',
          how: 'All.',
          core: { rows: [], error: 'exit code 101' },
          app: { rows: appResults(app) },
        },
      ],
    });
    expect(report).toContain('| RapidLocate | 1.0.0 (commit abc1234) |');
    expect(report).toContain('| Core | 1 of 2 budgets met | error: exit code 101 |');
    expect(report).toContain('| App | not measured: no display | 3 of 5 budgets met |');
    expect(report).toContain('| 1,000 RAWs: metadata and previews | ≤ 3.00 s | 2.48 s | met |');
    expect(report).toContain('| memory growth | ≤ 1024 MiB | 1200 MiB | missed |');
  });
});
