#!/usr/bin/env node
// Measures the performance budgets (CONTRIBUTING.md) and writes a report as evidence:
// the core budgets (crates/rapidlocate-core/tests/budgets.rs) and, on Linux, the app in the
// end-to-end test – once on a single core and once on all cores.
//
//   node scripts/measure-performance.mjs                # everything, report in release/performance/<time>/
//   node scripts/measure-performance.mjs --cores all    # only one run: one | all
//   node scripts/measure-performance.mjs --no-app       # only the core budgets
//   node scripts/measure-performance.mjs --no-build     # use the release builds already there
//   node scripts/measure-performance.mjs --out DIR      # where the report goes
//   node scripts/measure-performance.mjs --strict       # exit 1 if a budget is missed on all cores
//
// One core: Linux pins the runs to core 0 with `taskset`, Windows with `start /affinity 1`;
// macOS cannot bind a process to a core, so there only the worker threads are limited to one.
// The budgets are set for all cores of a mid-range laptop; the single-core run shows how much
// of them is left on the weakest machine. The end-to-end test needs Linux, WebKitWebDriver and
// a display (or xvfb-run).

import { spawn, spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

const CORE_TEST = ['--release', '--locked', '-p', 'rapidlocate-core', '--features', 'services', '--test', 'budgets'];

/** The measurements of the core budget tests: one JSON object per line. */
export function parseCoreResults(text) {
  return text
    .split('\n')
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line))
    .map(({ id, what, value, unit, budget }) => ({ id, what, value, unit, budget: budget ?? null }));
}

/** The app's timings (as the end-to-end test writes them) as measurements with budgets. */
export function appResults({ photos, budgets, timings }) {
  const rows = [];
  const add = (id, what, value, budget) => {
    if (value !== undefined) rows.push({ id, what, value, unit: 'ms', budget: budget ?? null });
  };
  const n = photos.toLocaleString('en');
  add(
    'app-positions-median',
    `positions for ${n} photos, Rust and IPC (median)`,
    timings.positions?.median,
    budgets.positions,
  );
  add('app-positions-p95', `positions for ${n} photos, Rust and IPC (p95)`, timings.positions?.p95, budgets.frameMs);
  add('app-slider-step-median', 'JavaScript per slider step (median)', timings.sliderStep?.median, budgets.sliderStep);
  add('app-slider-step-p95', 'JavaScript per slider step (p95)', timings.sliderStep?.p95, budgets.frameMs);
  add('app-start', 'start to the first screen (with WebDriver)', timings.startMs, budgets.startMs);
  add('app-open-folder', `open a folder of ${n} photos`, timings.openFolderMs);
  for (const [key, what] of [
    ['dragFrames', 'frame gap while dragging the slider'],
    ['listScrollFrames', 'frame gap while scrolling the list'],
    ['mapZoomFrames', 'frame gap while zooming the map'],
    ['baselineFrames', 'frame gap of an idle page (reference)'],
  ]) {
    add(`app-${key}-median`, `${what} (median)`, timings[key]?.median);
  }
  return rows;
}

/** `met`, `missed` or – (no budget). */
export function verdict({ value, budget }) {
  if (budget === null || budget === undefined) return '–';
  return value <= budget ? 'met' : 'missed';
}

function amount(value, unit) {
  if (unit === 'ms' && value >= 1000) return `${(value / 1000).toFixed(2)} s`;
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${unit}`;
}

function table(rows) {
  return [
    '| Measurement | Budget | Measured | Result |',
    '| --- | --- | --- | --- |',
    ...rows.map(
      (r) =>
        `| ${r.what} | ${r.budget === null ? '–' : `≤ ${amount(r.budget, r.unit)}`} | ${amount(r.value, r.unit)} | ${verdict(r)} |`,
    ),
  ].join('\n');
}

/** Budgets met and measured, of the rows that have one. */
export function tally(rows) {
  const budgeted = rows.filter((r) => r.budget !== null);
  return { met: budgeted.filter((r) => r.value <= r.budget).length, of: budgeted.length };
}

/** The report in Markdown. */
export function renderReport({ system, runs }) {
  const lines = [
    '# RapidLocate performance report',
    '',
    '| | |',
    '| --- | --- |',
    `| Measured | ${system.date} |`,
    `| RapidLocate | ${system.version}${system.commit ? ` (commit ${system.commit})` : ''} |`,
    `| System | ${system.os} |`,
    `| Processor | ${system.cpu}, ${system.cores} logical cores |`,
    `| Memory | ${system.memoryGiB} GiB |`,
    `| Tools | ${system.tools} |`,
    '',
    'The budgets (`CONTRIBUTING.md` in the repository) are set for all cores of a five-year-old mid-range laptop. A measurement without a budget (–) is for information.',
    '',
    '## Summary',
    '',
    `| | ${runs.map((r) => r.title).join(' | ')} |`,
    `| --- | ${runs.map(() => '---').join(' | ')} |`,
  ];
  for (const part of ['core', 'app']) {
    const cells = runs.map((r) => {
      if (r[part].error) return `error: ${r[part].error}`;
      if (r[part].skipped) return `not measured: ${r[part].skipped}`;
      const { met, of } = tally(r[part].rows);
      return `${met} of ${of} budgets met`;
    });
    lines.push(`| ${part === 'core' ? 'Core' : 'App'} | ${cells.join(' | ')} |`);
  }
  for (const run of runs) {
    lines.push('', `## ${run.title}`, '', run.how);
    for (const [part, heading] of [
      ['core', 'Core (`crates/rapidlocate-core/tests/budgets.rs`)'],
      ['app', 'App (end-to-end test)'],
    ]) {
      lines.push('', `### ${heading}`, '');
      const result = run[part];
      if (result.error) lines.push(`The run failed: ${result.error}. Its log is next to this report.`);
      if (result.skipped) lines.push(`Not measured: ${result.skipped}.`);
      if (result.rows?.length) lines.push(table(result.rows));
    }
  }
  lines.push(
    '',
    '## How it was measured',
    '',
    'Generated with `node scripts/measure-performance.mjs`. Release builds; the core tests one at a time. Raw values and logs of every run are next to this report.',
    '',
  );
  return lines.join('\n');
}

function has(command) {
  const probe =
    process.platform === 'win32'
      ? ['where', [command]]
      : ['sh', ['-c', 'command -v "$1" >/dev/null 2>&1', '_', command]];
  return spawnSync(probe[0], probe[1], { stdio: 'ignore' }).status === 0;
}

function output(command, args) {
  const result = spawnSync(command, args, { cwd: ROOT, encoding: 'utf8', shell: process.platform === 'win32' });
  return result.status === 0 ? result.stdout.trim() : null;
}

function systemInfo() {
  const cpus = os.cpus();
  const version = JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8')).version;
  const rust = output('rustc', ['--version']);
  return {
    date: `${new Date().toISOString().slice(0, 16).replace('T', ' ')} UTC`,
    version,
    commit: output('git', ['rev-parse', '--short', 'HEAD']),
    os: `${os.type()} ${os.release()} (${os.arch()})`,
    cpu: cpus[0]?.model?.trim() ?? 'unknown',
    cores: cpus.length,
    memoryGiB: (os.totalmem() / 2 ** 30).toFixed(1),
    tools: [rust, `Node.js ${process.version}`].filter(Boolean).join(', '),
  };
}

function quoteWinArg(arg) {
  return /[\s"&|<>^()]/.test(arg) ? `"${arg.replace(/"/g, '""')}"` : arg;
}

/**
 * `command args` restricted to one core where the system allows it, and how. Every run limits
 * rayon's worker threads to one as well, so macOS still gets close.
 */
export function onOneCore(platform, command, args, available = has) {
  if (platform === 'linux' && available('taskset')) {
    return { command: 'taskset', args: ['-c', '0', command, ...args], how: 'Pinned to core 0 with `taskset`.' };
  }
  if (platform === 'win32') {
    const cmdline = [command, ...args].map(quoteWinArg).join(' ');
    return {
      command: 'cmd.exe',
      args: ['/d', '/s', '/c', `start "RapidLocate" /b /wait /affinity 1 ${cmdline}`],
      how: 'Pinned to the first core with `start /affinity 1`.',
    };
  }
  return {
    command,
    args,
    how: 'Not pinned: this system cannot bind a process to one core; rayon works with one thread.',
  };
}

/** Runs a command, showing its output and keeping it in `log`; resolves to its exit code. */
function run(command, args, { env = {}, log } = {}) {
  console.log(`\n$ ${[command, ...args].join(' ')}`);
  return new Promise((done) => {
    const child = spawn(command, args, {
      cwd: ROOT,
      env: { ...process.env, ...env },
      stdio: ['ignore', 'pipe', 'pipe'],
      shell: process.platform === 'win32' && command !== 'cmd.exe',
      windowsVerbatimArguments: command === 'cmd.exe',
    });
    const file = log ? createWriteStream(log) : null;
    for (const stream of [child.stdout, child.stderr]) {
      stream.on('data', (chunk) => {
        process.stdout.write(chunk);
        file?.write(chunk);
      });
    }
    child.on('error', (err) => {
      file?.end();
      console.error(err.message);
      done(1);
    });
    child.on('close', (code) => {
      file?.end();
      done(code ?? 1);
    });
  });
}

function appUnavailable() {
  if (process.platform !== 'linux') return 'the end-to-end test runs on Linux only';
  if (!has('WebKitWebDriver')) return 'WebKitWebDriver is not installed (webkit2gtk-driver)';
  if (!process.env.DISPLAY && !has('xvfb-run')) return 'no display and no xvfb-run';
  return null;
}

function parseArgs(args) {
  const options = { cores: ['one', 'all'], app: true, build: true, strict: false, out: null, help: false };
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '-h' || arg === '--help') options.help = true;
    else if (arg === '--cores' && ['one', 'all'].includes(args[i + 1])) options.cores = [args[++i]];
    else if (arg === '--no-app') options.app = false;
    else if (arg === '--no-build') options.build = false;
    else if (arg === '--strict') options.strict = true;
    else if (arg === '--out' && args[i + 1]) options.out = resolve(args[++i]);
    else throw new Error(`unknown option ${arg}`);
  }
  return options;
}

const USAGE = 'usage: measure-performance.mjs [--cores one|all] [--no-app] [--no-build] [--out DIR] [--strict]';

async function main(argv) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (err) {
    console.error(`${err.message}\n${USAGE}`);
    process.exitCode = 2;
    return;
  }
  if (options.help) {
    console.log(USAGE);
    return;
  }
  const stamp = new Date().toISOString().slice(0, 16).replace(/[-:]/g, '').replace('T', '-');
  const out = options.out ?? join(ROOT, 'release', 'performance', stamp);
  mkdirSync(out, { recursive: true });
  const system = systemInfo();
  const appMissing = options.app ? appUnavailable() : 'left out (--no-app)';

  // Built first, on all cores, so no run measures the compiler.
  if (options.build) {
    const builds = [['cargo', ['test', ...CORE_TEST, '--no-run']]];
    if (!appMissing) {
      builds.push(['npm', ['run', 'e2e:build']]);
      builds.push(['cargo', ['build', '--release', '--locked', '-p', 'rapidlocate-app', '--example', 'e2e_fixtures']]);
    }
    for (const [command, args] of builds) {
      if ((await run(command, args)) !== 0) {
        console.error(`✗ build failed: ${command} ${args.join(' ')}`);
        process.exitCode = 1;
        return;
      }
    }
  }

  const runs = [];
  for (const cores of options.cores) {
    const one = cores === 'one';
    const title = one ? 'One core' : `All cores (${system.cores})`;
    const wrap = (command, args) => (one ? onOneCore(process.platform, command, args) : { command, args, how: '' });
    const env = one ? { RAYON_NUM_THREADS: '1', TOKIO_WORKER_THREADS: '1' } : {};
    const how = one
      ? onOneCore(process.platform, 'cargo', []).how
      : `All ${system.cores} logical cores, as the app uses them.`;

    const coreFile = join(out, `${cores}-core.jsonl`);
    writeFileSync(coreFile, '');
    const coreRun = wrap('cargo', ['test', ...CORE_TEST, '--', '--ignored', '--test-threads=1', '--nocapture']);
    const coreCode = await run(coreRun.command, coreRun.args, {
      env: { ...env, RAPIDLOCATE_BUDGETS_OUT: coreFile, RAPIDLOCATE_BUDGETS_MEASURE_ONLY: '1' },
      log: join(out, `${cores}-core.log`),
    });
    const core = { rows: parseCoreResults(readFileSync(coreFile, 'utf8')) };
    if (coreCode !== 0) core.error = `exit code ${coreCode}`;

    let app = { skipped: appMissing };
    if (!appMissing) {
      const appFile = join(out, `${cores}-app.json`);
      // Remove any previous run's timings when reusing --out so a crash never reads stale data.
      rmSync(appFile, { force: true });
      const display = process.env.DISPLAY ? [] : ['xvfb-run', '-a'];
      const [command, ...args] = [...display, 'npm', 'run', '-s', 'test:e2e'];
      const appRun = wrap(command, args);
      const appCode = await run(appRun.command, appRun.args, {
        env: { ...env, RAPIDLOCATE_E2E_TIMINGS: appFile, RAPIDLOCATE_E2E_DIR: join(out, `${cores}-e2e`) },
        log: join(out, `${cores}-app.log`),
      });
      app = existsSync(appFile) ? { rows: appResults(JSON.parse(readFileSync(appFile, 'utf8'))) } : { rows: [] };
      // Only treat a non-zero exit as a budget miss when a budgeted row actually missed;
      // failures in security or accessibility checks must still fail the report.
      const appMissed = app.rows.some((r) => verdict(r) === 'missed');
      if (appCode !== 0 && (!app.rows.length || !appMissed)) app.error = `exit code ${appCode}`;
    }
    runs.push({ cores, title, how, core, app });
  }

  const report = renderReport({ system, runs });
  writeFileSync(join(out, 'report.md'), report);
  writeFileSync(join(out, 'report.json'), JSON.stringify({ system, runs }, null, 2));
  if (process.env.GITHUB_STEP_SUMMARY) writeFileSync(process.env.GITHUB_STEP_SUMMARY, report, { flag: 'a' });
  console.log(`\nReport: ${relative(process.cwd(), join(out, 'report.md'))}`);

  const failed = runs.some((r) => r.core.error || r.app.error);
  const all = runs.find((r) => r.cores === 'all');
  const missed = all && [...all.core.rows, ...(all.app.rows ?? [])].some((r) => verdict(r) === 'missed');
  if (failed || (options.strict && missed)) process.exitCode = 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) await main(process.argv.slice(2));
