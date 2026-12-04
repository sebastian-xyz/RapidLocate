// End-to-end: the real app, driven through WebDriver, from the welcome screen to written
// sidecars and back, plus timings against the performance budgets.
//
//   npm run e2e:build   # the app with the frontend built in (release: timings need it)
//   npm run test:e2e    # needs WebKitWebDriver (Debian/Ubuntu: webkit2gtk-driver) and a display
//
// Photos, track and app data are generated into a temporary folder; the app runs with its
// own XDG folders, so the test never sees or changes your settings.

import { execFileSync, spawn } from 'node:child_process';
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { mkdir, mkdtemp } from 'node:fs/promises';
import { createServer as createHttpServer } from 'node:http';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';

import { audit } from './a11y.mjs';
import { KEY, literal, WebDriver } from './webdriver.mjs';

const ROOT = resolve(import.meta.dirname, '..');
const APP = process.env.RAPIDLOCATE_APP ?? join(ROOT, 'target', 'release', 'rapidlocate-app');
/** Photos in the timing folder: the time slider budget is for 5,000. */
const MANY = Number(process.env.RAPIDLOCATE_E2E_PHOTOS ?? 5000);
// Budgets for one slider step at 5,000 photos, parts of the 16 ms frame. The
// typical case (median) is checked everywhere. Outliers (p95 within a frame) only with
// RAPIDLOCATE_E2E_STRICT=1 on reference hardware: shared CI machines and Xvfb stall now and
// then by themselves, as the baseline row shows. Drawing is only reported.
const FRAME_MS = 16;
const STRICT = process.env.RAPIDLOCATE_E2E_STRICT === '1';
/** One positions round trip, Rust and IPC (median). */
const POSITIONS_BUDGET_MS = Number(process.env.RAPIDLOCATE_E2E_POSITIONS_MS ?? 6);
/** JavaScript run by one slider step: React and the store (median). */
const STEP_BUDGET_MS = Number(process.env.RAPIDLOCATE_E2E_STEP_MS ?? 4);
/** From starting the app to its first screen; includes WebDriver's own start here. */
const START_BUDGET_MS = Number(process.env.RAPIDLOCATE_E2E_START_MS ?? 1000);

let work, fixtures, driver, driverBase, wd;
const timings = {};
/** Accessibility violations per screen. */
const violations = {};

/** Where to keep a picture of every checked screen, for the guide (docs/images). */
const SCREENS = process.env.RAPIDLOCATE_E2E_SCREENS;

async function checkAccessibility(screen) {
  const found = await audit(wd);
  if (found.length > 0) violations[screen] = found;
  if (SCREENS) {
    await mkdir(SCREENS, { recursive: true });
    const name = screen.replace(/[^a-z0-9]+/gi, '-').toLowerCase();
    writeFileSync(join(SCREENS, `${name}.png`), await wd.screenshot());
  }
}

const button = (text) => `//button[contains(normalize-space(.), ${literal(text)})]`;
/** A minimal Immich on this computer (plain HTTP is allowed to localhost only): a phone's
 * photos as track, and an album of two camera photos without position, which keeps the
 * positions written to it. */
function fakeImmich() {
  const uuid = (n) => `00000000-0000-4000-8000-00000000000${n}`;
  const phone = (minute) => ({
    id: uuid(minute),
    exifInfo: {
      latitude: 38.7139,
      longitude: -9.1394,
      make: 'Google',
      model: 'Pixel 9',
      dateTimeOriginal: `2026-11-14T09:0${minute}:00.000Z`,
      timeZone: 'Europe/Lisbon',
    },
  });
  const positions = new Map();
  const camera = (n) => {
    const pos = positions.get(uuid(n));
    return {
      id: uuid(n),
      originalFileName: `DSCF700${n}.RAF`,
      localDateTime: `2026-11-14T10:0${n}:00.000Z`,
      exifInfo: {
        ...(pos ?? {}),
        make: 'FUJIFILM',
        model: 'X-T5',
        dateTimeOriginal: `2026-11-14T10:0${n}:00.000Z`,
        timeZone: null,
      },
    };
  };
  // A grey pixel as preview.
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mN0cOD4DwAEYAHhQ3WhGQAAAABJRU5ErkJggg==',
    'base64',
  );
  const server = createHttpServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      const json = (value, status = 200) => {
        res.statusCode = status;
        res.setHeader('Content-Type', 'application/json');
        res.end(JSON.stringify(value));
      };
      const url = new URL(req.url, 'http://localhost');
      if (url.pathname === '/api/server/version') return json({ major: 2, minor: 5, patch: 0 });
      if (req.headers['x-api-key'] !== 'immich-test-key') return json({}, 401);
      if (url.pathname === '/api/albums') return json([{ id: uuid(9), albumName: 'Lisbon trip', assetCount: 2 }]);
      if (url.pathname === '/api/search/metadata') {
        const album = JSON.parse(body).albumIds !== undefined;
        return json({ assets: { items: album ? [camera(1), camera(2)] : [phone(5), phone(8)], nextPage: null } });
      }
      const asset = url.pathname.match(/^\/api\/assets\/([0-9a-f-]{36})(\/thumbnail)?$/);
      if (asset && asset[2]) {
        res.setHeader('Content-Type', 'image/png');
        return res.end(png);
      }
      if (asset && req.method === 'PUT') {
        const { latitude, longitude } = JSON.parse(body);
        positions.set(asset[1], { latitude, longitude });
        return json({});
      }
      if (asset) return json(camera(Number(asset[1].at(-1))));
      json({}, 404);
    });
  });
  server.positions = positions;
  return new Promise((done) => server.listen(0, '127.0.0.1', () => done(server)));
}

/** The fake Immich, for the whole run. */
let immich;

const sidecars = (folder) => readdirSync(folder).filter((f) => f.toLowerCase().endsWith('.xmp'));

describe('RapidLocate', { timeout: 300_000 }, () => {
  before(async () => {
    // RAPIDLOCATE_E2E_DIR keeps screenshots and timings where CI can pick them up.
    const parent = process.env.RAPIDLOCATE_E2E_DIR ? resolve(process.env.RAPIDLOCATE_E2E_DIR) : tmpdir();
    await mkdir(parent, { recursive: true });
    work = await mkdtemp(join(parent, 'rapidlocate-e2e-'));
    const out = execFileSync(
      'cargo',
      ['run', '-q', '--release', '-p', 'rapidlocate-app', '--example', 'e2e_fixtures', '--', work, String(MANY)],
      { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] },
    );
    fixtures = JSON.parse(out.trim().split('\n').at(-1));
    immich = await fakeImmich();

    const port = await freePort();
    driver = spawn('WebKitWebDriver', [`--port=${port}`], {
      stdio: 'ignore',
      env: {
        ...process.env,
        TAURI_WEBVIEW_AUTOMATION: 'true',
        // No keychain on a test machine: keys stay in memory for this run.
        RAPIDLOCATE_TEST_KEYCHAIN: 'memory',
        XDG_DATA_HOME: fixtures.data,
        XDG_CACHE_HOME: join(work, 'cache'),
        XDG_CONFIG_HOME: join(work, 'config'),
        LANGUAGE: 'en',
      },
    });
    driverBase = `http://127.0.0.1:${port}`;
    await until(() => fetch(`${driverBase}/status`).then((r) => r.ok), 'WebKitWebDriver');
    wd = await WebDriver.start(driverBase, APP);
  });

  after(async () => {
    await wd?.quit();
    driver?.kill();
    immich?.close();
    report();
  });

  it('greets on first start and opens a recent folder', () =>
    step('welcome', async () => {
      await wd.waitForText('Welcome to RapidLocate');
      await checkAccessibility('welcome');
      await wd.clickWhenReady(button("Let's go"));
      await wd.waitForText('Recently opened');
      await checkAccessibility('open');
      await wd.clickWhenReady(button('lisbon'));
      // The saved session brings the track back: 10 photos along it, the RAW too, 2 a day later.
      await wd.waitForText('11 of 13 photos have a location');
      await wd.waitForText('Camera clock');
      await checkAccessibility('match');
    }));

  it('places a photo by searched coordinates, with undo and redo', () =>
    step('match', async () => {
      await wd.clickWhenReady(button('IMG_9001.jpg'));
      await wd.clickWhenReady(`//button[@title='Search']`);
      const field = await wd.waitFor(
        () => wd.find(`//input[@aria-label='Search place or coordinates']`),
        'search field',
      );
      // Coordinates are read locally; only names and addresses would go to the search service.
      await wd.type(field, '38.7223, -9.1393');
      await wd.clickWhenReady(`//form[@role='search']//button[@type='submit']`);
      await wd.waitForText('38.7223° N, 9.1393° W');
      await checkAccessibility('place search');
      writeFileSync(join(work, 'search.png'), await wd.screenshot());
      await wd.clickWhenReady(`//button[normalize-space(.)='Place here']`);
      await wd.waitForText('12 of 13 photos have a location');
      await wd.waitForText('Set by hand');

      await wd.clickWhenReady(`//button[starts-with(@aria-label, 'Undo')]`);
      await wd.waitForText('11 of 13 photos have a location');
      await wd.clickWhenReady(`//button[starts-with(@aria-label, 'Redo')]`);
      await wd.waitForText('12 of 13 photos have a location');
    }));

  it('writes sidecars and takes them back', () =>
    step('apply', async () => {
      await wd.clickWhenReady(`//nav${button('Apply')}`);
      await wd.waitForText('From 1 place, offline');
      await checkAccessibility('apply');
      writeFileSync(join(work, 'apply.png'), await wd.screenshot());
      await wd.clickWhenReady(button('Write 12 photos'));
      await wd.waitForText('12 photos now have a location');
      await checkAccessibility('applied');
      const written = sidecars(fixtures.lisbon);
      assert.equal(written.length, 12);
      assert.ok(written.includes('DSCF0011.xmp'), 'RAW sidecar without the RAW extension');
      const manual = readFileSync(join(fixtures.lisbon, 'IMG_9001.jpg.xmp'), 'utf8');
      assert.match(manual, /exif:GPSLatitude="38,43\.338/);
      // Place names from the GeoNames data the fixtures put in place, offline.
      assert.match(manual, /photoshop:City="Lisbon"/);
      assert.match(manual, /Iptc4xmpCore:Location="Alfama"/);

      await wd.clickWhenReady(`//button[normalize-space(.)='Undo']`);
      await wd.waitForText('Undone: 0 sidecars restored, 12 removed.');
      assert.deepEqual(sidecars(fixtures.lisbon), []);
    }));

  it('saves a place and keeps photos taken there private', () =>
    step('privacy', async () => {
      // The coordinates placed by hand earlier are offered as recently used, and saved.
      await wd.clickWhenReady(`//nav${button('Match')}`);
      await wd.clickWhenReady(`//button[@title='Search']`);
      // (Section titles are uppercase on screen; found by their label.)
      await wd.waitFor(() => wd.find(`//section[@aria-label='Recently used']`), 'the recently used places');
      await wd.clickWhenReady(`//button[starts-with(@aria-label, 'Save ') and contains(@aria-label, 'as place')]`);
      await wd.waitFor(() => wd.find(`//section[@aria-label='Saved places']`), 'the saved places');
      await wd.clickWhenReady(`//button[@title='Search']`); // closed again

      // Made a zone that writes no location.
      await wd.clickWhenReady(`//button[@aria-label='Settings']`);
      await wd.clickWhenReady(`//label[contains(., 'Privacy zone')]/input`);
      await checkAccessibility('settings');
      // (The photo list has a filter of the same name.)
      await wd.clickWhenReady(`//div[@role='dialog']//button[@role='radio' and normalize-space(.)='No location']`);
      await wd.waitForText('written without location');
      writeFileSync(join(work, 'privacy-settings.png'), await wd.screenshot());
      await wd.clickWhenReady(`//div[@role='dialog']${button('Done')}`);

      await wd.clickWhenReady(`//nav${button('Apply')}`);
      await wd.waitForText('in a privacy zone, without location');
      writeFileSync(join(work, 'privacy-apply.png'), await wd.screenshot());
      await wd.clickWhenReady(`//button[starts-with(normalize-space(.), 'Write ')]`);
      await wd.waitForText('now have a location');
      assert.ok(!existsSync(join(fixtures.lisbon, 'IMG_9001.jpg.xmp')), 'the photo placed at home has no sidecar');
      assert.ok(sidecars(fixtures.lisbon).length > 0, 'the others were written');
      await wd.clickWhenReady(`//button[normalize-space(.)='Undo']`);
      await wd.waitForText('Undone:');
      assert.deepEqual(sidecars(fixtures.lisbon), []);

      // Removed again, so the next steps write everywhere.
      await wd.clickWhenReady(`//button[@aria-label='Settings']`);
      await wd.clickWhenReady(`//button[starts-with(@aria-label, 'Remove ')]`);
      await wd.waitForText('No saved places yet.');
      await wd.clickWhenReady(`//div[@role='dialog']${button('Done')}`);
    }));

  it('also writes into the image files itself and takes it back', () =>
    step('embed', async () => {
      const latitude = (name) =>
        execFileSync('exiftool', ['-n', '-s3', '-GPSLatitude', join(fixtures.lisbon, name)], {
          encoding: 'utf8',
        }).trim();
      // ExifTool reads the files here; it is only the fallback for other formats.
      await wd.waitForText('Other files with ExifTool');
      await wd.clickWhenReady(`//label[contains(., 'Also into the image files')]/input`);
      await wd.waitForText('of them also into their files');
      writeFileSync(join(work, 'embed.png'), await wd.screenshot());
      await wd.clickWhenReady(`//button[starts-with(normalize-space(.), 'Write ')]`);
      await wd.waitForText('also in the files');
      assert.match(latitude('IMG_0001.jpg'), /^38\.7/);
      assert.match(latitude('DSCF0011.dng'), /^38\.7/);

      await wd.clickWhenReady(`//button[normalize-space(.)='Undo']`);
      await wd.waitForText('image files got their earlier position back');
      assert.equal(latitude('IMG_0001.jpg'), '');
      assert.deepEqual(sidecars(fixtures.lisbon), []);
      // Off again for the next steps.
      await wd.clickWhenReady(`//label[contains(., 'Also into the image files')]/input`);
    }));

  it('finds the camera clock from phone photos in the same folder', () =>
    step('suggestion', async () => {
      await wd.clickWhenReady(`//nav${button('Open photos')}`);
      await wd.clickWhenReady(button('mixed'));
      await wd.waitForText('8 of 14 photos have a location');
      await wd.clickWhenReady(button('Use the 8 photos with location in this folder as track'));
      await wd.waitForText('from 6 photo pairs');
      writeFileSync(join(work, 'suggestion.png'), await wd.screenshot());
      await wd.clickWhenReady(`//div[@role='status']//button[normalize-space(.)='Apply']`);
      await wd.waitForText('Applied');
      await wd.waitForText('14 of 14 photos have a location');
    }));

  it('shows the sources, their coverage and priority, and refuses unencrypted keys', () =>
    step('sources', async () => {
      await wd.clickWhenReady(button('Sources …'));
      await wd.waitForText('GPS sources');
      await checkAccessibility('sources');
      const coverage = () => wd.execute(`return document.body.innerText.match(/\\d+ of 6 photos covered/)?.[0]`);
      const before = await wd.waitFor(coverage, 'the coverage summary');
      // Switching the only source off leaves every photo uncovered; on again, all is back.
      await wd.clickWhenReady(`//button[@role='switch' and @aria-label='Use mixed']`);
      await wd.waitForText('0 of 6 photos covered');
      await wd.clickWhenReady(`//button[@role='switch' and @aria-label='Use mixed']`);
      await wd.waitFor(async () => (await coverage()) === before, 'the coverage to come back');

      await wd.clickWhenReady(`//button[@role='tab' and contains(., 'Dawarich')]`);
      await wd.waitForText('Server address');
      await checkAccessibility('sources: Dawarich');
      // A public server over plain HTTP: refused before anything is sent.
      await wd.type(await wd.find(`//input[@type='url']`), 'http://dawarich.example.org');
      await wd.type(await wd.find(`//input[@type='password']`), 'not-a-real-key');
      await wd.clickWhenReady(`//form${button('Connect')}`);
      await wd.waitForText('is not encrypted');
      writeFileSync(join(work, 'sources.png'), await wd.screenshot());

      // Immich: version and key are checked; the phone's photos in the folder's time are listed.
      await wd.clickWhenReady(`//button[@role='tab' and contains(., 'Immich')]`);
      await wd.waitForText('asset.read');
      await wd.type(await wd.find(`//input[@type='url']`), `http://localhost:${immich.address().port}`);
      await wd.type(await wd.find(`//input[@type='password']`), 'immich-test-key');
      await wd.clickWhenReady(`//form${button('Connect')}`);
      await wd.waitForText('Google Pixel 9');
      writeFileSync(join(work, 'immich.png'), await wd.screenshot());
      // Connected and added as track; taken off again so the next steps see the folder alone.
      await wd.clickWhenReady(`//button[starts-with(@aria-label, 'Remove Immich')]`);
      await wd.waitFor(async () => (await coverage()) === before, 'the coverage without Immich');
      await wd.clickWhenReady(button('Done'));
      await wd.waitForText('14 of 14 photos have a location');
    }));

  it('selects the photos of a stretch of time on the timeline', () =>
    step('timeline', async () => {
      const drag = (type, at) =>
        wd.execute(`
          const area = document.querySelector('[role=group][aria-label=Timeline] .cursor-crosshair');
          const r = area.getBoundingClientRect();
          area.dispatchEvent(new PointerEvent('${type}', {
            bubbles: true, pointerId: 1, isPrimary: true, clientY: r.top + 4, clientX: r.left + r.width * ${at},
          }));`);
      await drag('pointerdown', 0.01);
      await drag('pointermove', 0.99);
      await drag('pointerup', 0.99);
      // The six camera photos; the phone's know where they were taken.
      await wd.waitForText('6 selected');
      writeFileSync(join(work, 'timeline.png'), await wd.screenshot());
    }));

  it('shifts the clock of one camera on its own', () =>
    step('cameras', async () => {
      const cameraSelect = `document.querySelector('select[aria-label="Photos the slider moves"]')`;
      const optionText = () =>
        wd.execute(`return [...${cameraSelect}.options].find((o) => o.text.startsWith('RapidLocate Test Body')).text`);
      // Camera and phone are told apart; the camera first follows the shift for all.
      await wd.waitFor(optionText, 'the camera in the scope list');
      await wd.execute(`
        const select = ${cameraSelect};
        select.selectedIndex = [...select.options].findIndex((o) => o.text.startsWith('RapidLocate Test Body'));
        select.dispatchEvent(new Event('change', { bubbles: true }));`);
      const reset = `//button[@aria-label='Use the shift of all cameras']`;
      await wd.waitFor(() => wd.find(`${reset}[@disabled]`), 'reset to be off without an own shift');
      // Its own suggestion, from its photos alone: the same, so already applied.
      await wd.waitForText('from 6 photo pairs');
      await wd.waitForText('Applied');

      await wd.clickWhenReady(button('+1 s'));
      await wd.waitFor(async () => (await optionText()).includes('·'), 'the camera to get a shift of its own');
      writeFileSync(join(work, 'cameras.png'), await wd.screenshot());
      await wd.clickWhenReady(`//div[@role='status']//button[normalize-space(.)='Apply']`);
      await wd.waitForText('Applied');
      await wd.clickWhenReady(`${reset}[not(@disabled)]`);
      await wd.waitFor(async () => !(await optionText()).includes('·'), 'the camera to follow all again');
      await wd.waitForText('14 of 14 photos have a location');
    }));

  it('opens an Immich album, writes a position back and takes it back', () =>
    step('immich', async () => {
      await wd.clickWhenReady(`//nav${button('Open photos')}`);
      await wd.clickWhenReady(button('Choose album or time'));
      await wd.waitForText('Lisbon trip');
      await checkAccessibility('Immich');
      await wd.clickWhenReady(`//label[contains(., 'Lisbon trip')]`);
      await wd.clickWhenReady(`//div[@role='dialog']//button[@type='submit']`);
      await wd.waitForText('0 of 2 photos have a location');

      await wd.clickWhenReady(button('DSCF7001.RAF'));
      await wd.clickWhenReady(`//button[@title='Search']`);
      const field = await wd.waitFor(() => wd.find(`//input[@aria-label='Search place or coordinates']`), 'search');
      await wd.type(field, '38.7223, -9.1393');
      await wd.clickWhenReady(`//form[@role='search']//button[@type='submit']`);
      await wd.clickWhenReady(`//button[normalize-space(.)='Place here']`);
      await wd.waitForText('1 of 2 photos have a location');

      await wd.clickWhenReady(`//nav${button('Apply')}`);
      await wd.waitForText('Into Immich');
      await wd.clickWhenReady(button('Write 1 photo'));
      await wd.waitForText('1 position written to Immich');
      assert.deepEqual([...immich.positions.values()], [{ latitude: 38.7223, longitude: -9.1393 }]);
      writeFileSync(join(work, 'immich-written.png'), await wd.screenshot());

      // It had no position before: Immich cannot remove one, and undo says so.
      await wd.clickWhenReady(`//button[normalize-space(.)='Undo']`);
      await wd.waitForText('keeps the new one');
      await wd.clickWhenReady(`//nav${button('Open photos')}`);
      await wd.clickWhenReady(button('mixed'));
      await wd.waitForText('14 of 14 photos have a location');
    }));

  it('shows what track cleaning does to the loaded track', () =>
    step('cleaning', async () => {
      await wd.clickWhenReady(`//button[@aria-label='Settings']`);
      await wd.waitForText('Inaccurate points');
      await wd.waitForText('Of 8 points: 0 inaccurate and 0 jumps dropped');
      const effect = () => wd.execute(`return document.querySelector('[role=dialog] p[role=status]').innerText`);
      const before = await effect();
      // A wide stay radius pins the phone photos together; the track is rebuilt at once.
      await wd.execute(`
        const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim() === 'Stays');
        const slider = document.getElementById(label.htmlFor);
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(slider, '200');
        slider.dispatchEvent(new Event('input', { bubbles: true }));`);
      await wd.waitFor(async () => (await effect()) !== before, 'cleaning to change the track');
      writeFileSync(join(work, 'cleaning.png'), await wd.screenshot());
      await wd.clickWhenReady(`//div[@role='dialog']${button('Defaults')}`);
      await wd.waitFor(async () => (await effect()) === before, 'the defaults to come back');
      await wd.clickWhenReady(`//div[@role='dialog']${button('Done')}`);
      await wd.waitForText('14 of 14 photos have a location');
    }));

  it(`keeps the time slider within budget at ${MANY} photos`, () =>
    step('timing', async () => {
      await wd.clickWhenReady(`//nav${button('Open photos')}`);
      const opened = Date.now();
      await wd.clickWhenReady(button('timing'));
      await wd.waitForText(`${MANY} of ${MANY} photos have a location`, 60_000);
      timings.openFolderMs = Date.now() - opened;
      // Let previews and map tiles settle: they compete for the same cores as the slider.
      await wd.waitFor(
        () =>
          wd.execute(`
            const count = () => performance.getEntriesByType('resource').length;
            const before = count();
            await new Promise((r) => setTimeout(r, 1000));
            return count() === before;`),
        'the page to settle',
        30_000,
      );

      // Rust + IPC for one slider position, as the slider calls it once per frame.
      const rounds = await wd.execute(`
        const invoke = window.__TAURI_INTERNALS__.invoke;
        const all = (shiftS) => [{ scope: { kind: 'all' }, shiftS }];
        for (let i = 0; i < 20; i++) await invoke('positions', { shifts: all(-i), fallbackOffsetMinutes: null });
        const times = [];
        for (let i = 0; i < 100; i++) {
          const start = performance.now();
          const bytes = await invoke('positions', { shifts: all(i * 7), fallbackOffsetMinutes: null });
          times.push(performance.now() - start);
          if (bytes.byteLength !== ${MANY} * 24) throw new Error('unexpected size ' + bytes.byteLength);
        }
        return times;`);
      timings.positions = stats(rounds);

      // Dragging: one slider step per frame. The time spent in the step itself, and the gaps
      // between frames next to those of a slider nobody listens to (what this display can do).
      const drag = await wd.execute(`
        const drag = async (input) => {
          const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
          const stamps = [], steps = [];
          await new Promise((done) => {
            let i = 0;
            const frame = (time) => {
              stamps.push(time);
              if (++i > 90) return done();
              setValue.call(input, String(i * 20));
              const start = performance.now();
              input.dispatchEvent(new Event('input', { bubbles: true }));
              steps.push(performance.now() - start);
              requestAnimationFrame(frame);
            };
            requestAnimationFrame(frame);
          });
          return { steps, gaps: stamps.slice(1).map((t, k) => t - stamps[k]) };
        };
        const slider = document.getElementById('shift-slider');
        const app = await drag(slider);
        slider.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }));
        const plain = Object.assign(document.createElement('input'), { type: 'range', max: '9999' });
        document.body.append(plain);
        const baseline = await drag(plain);
        plain.remove();
        return { steps: app.steps, gaps: app.gaps, baseline: baseline.gaps };`);
      timings.sliderStep = stats(drag.steps);
      timings.dragFrames = stats(drag.gaps);
      timings.baselineFrames = stats(drag.baseline);

      // Scrolling the photo list and zooming the map with all photos: frame gaps, reported next
      // to the baseline above. Not checked: without a GPU they say little about a laptop.
      const motion = await wd.execute(`
        const frames = (count, each) =>
          new Promise((done) => {
            const stamps = [];
            let i = 0;
            const frame = (time) => {
              stamps.push(time);
              if (++i > count) return done(stamps.slice(1).map((t, k) => t - stamps[k]));
              each(i);
              requestAnimationFrame(frame);
            };
            requestAnimationFrame(frame);
          });
        const list = document.querySelector('ul[aria-label="Photos"]').parentElement;
        const scroll = await frames(90, (i) => (list.scrollTop = i * 400));
        list.scrollTop = 0;
        const canvas = document.querySelector('.maplibregl-canvas');
        const box = canvas.getBoundingClientRect();
        const zoom = await frames(60, (i) =>
          canvas.dispatchEvent(
            new WheelEvent('wheel', {
              deltaY: i <= 30 ? -60 : 60,
              clientX: box.x + box.width / 2,
              clientY: box.y + box.height / 2,
              bubbles: true,
              cancelable: true,
            }),
          ),
        );
        return { scroll, zoom };`);
      timings.listScrollFrames = stats(motion.scroll);
      timings.mapZoomFrames = stats(motion.zoom);

      // A picture mid-drag: the live layer must show the pins.
      await wd.execute(`
        const input = document.getElementById('shift-slider');
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '600');
        input.dispatchEvent(new Event('input', { bubbles: true }));`);
      await new Promise((r) => setTimeout(r, 500));
      writeFileSync(join(work, 'dragging.png'), await wd.screenshot());
      await wd.execute(
        `document.getElementById('shift-slider').dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))`,
      );

      for (const [name, budget] of [
        ['positions', POSITIONS_BUDGET_MS],
        ['sliderStep', STEP_BUDGET_MS],
      ]) {
        const { median, p95 } = timings[name];
        assert.ok(median <= budget, `${name}: median ${median.toFixed(1)} ms, budget ${budget} ms`);
        if (p95 > FRAME_MS) {
          const message = `${name}: p95 ${p95.toFixed(1)} ms, longer than a frame`;
          if (STRICT) assert.fail(message);
          console.warn(`warning: ${message} (not checked without RAPIDLOCATE_E2E_STRICT=1)`);
        }
      }
    }));

  // The webview is treated as untrusted (SECURITY.md): what it must not be
  // able to do, tried through the IPC directly.
  it('refuses what the webview may not do', () =>
    step('security', async () => {
      const probe = (body) =>
        wd.execute(`
          const { invoke, convertFileSrc } = window.__TAURI_INTERNALS__;
          return (async () => { ${body} })().then(
            (value) => ({ ok: true, value }),
            (error) => ({ ok: false, error: String(error?.message ?? JSON.stringify(error)) }),
          );`);

      // No program to run: the ExifTool path is not taken from the webview.
      const saved = await probe(`
        const settings = await invoke('get_settings');
        return invoke('save_settings', { settings: { ...settings, exiftoolPath: '/bin/sh' } });`);
      assert.equal(saved.ok, true, saved.error);
      assert.notEqual(saved.value.exiftoolPath, '/bin/sh');

      // No folder the user did not choose.
      const opened = await probe(`return invoke('open_folder', { path: '/etc' });`);
      assert.equal(opened.ok, false);

      // Only the core permissions the app needs (no menus, no reading image files).
      for (const command of ['plugin:menu|new', 'plugin:image|from_path', 'plugin:event|emit']) {
        const refused = await probe(`return invoke(${JSON.stringify(command)}, {});`);
        assert.equal(refused.ok, false, `${command} must be refused`);
        assert.match(refused.error, /not allowed|denied|permission/i, command);
      }

      // Previews only inside opened folders, also not through a symbolic link out of one.
      const outside = join(work, 'outside');
      mkdirSync(outside, { recursive: true });
      copyFileSync(join(fixtures.lisbon, 'IMG_0001.jpg'), join(outside, 'secret.jpg'));
      const link = join(fixtures.lisbon, 'link.jpg');
      symlinkSync(join(outside, 'secret.jpg'), link);
      try {
        // Loaded as an image, as the app does (fetch would need CORS headers).
        const loads = async (path) => {
          const answer = await probe(`
            const image = new Image();
            return new Promise((done) => {
              image.onload = () => done(true);
              image.onerror = () => done(false);
              image.src = convertFileSrc(${JSON.stringify(path)}, 'preview') + '?size=256';
            });`);
          assert.equal(answer.ok, true, answer.error);
          return answer.value;
        };
        assert.equal(await loads(join(fixtures.lisbon, 'IMG_0001.jpg')), true);
        assert.equal(await loads(join(outside, 'secret.jpg')), false);
        assert.equal(await loads(link), false);
        assert.equal(await loads(`${fixtures.lisbon}/../outside/secret.jpg`), false);
      } finally {
        rmSync(link);
      }

      // The window does not leave the app.
      await wd.execute(`window.location.href = 'https://example.com/'; return true;`);
      await new Promise((r) => setTimeout(r, 500));
      assert.match(
        await wd.execute('return window.location.href'),
        /^(tauri:\/\/localhost|https?:\/\/tauri\.localhost)/,
      );

      // App folders are for this user only (Unix).
      const data = join(fixtures.data, 'io.github.sebastian-xyz.rapidlocate');
      assert.equal(statSync(data).mode & 0o077, 0, 'app data folder is private');
    }));

  // Last: it starts the app anew, as RapidReady's "Open in RapidLocate" does.
  it('opens photos handed over at start and selects them', () =>
    step('launch', async () => {
      await wd.quit();
      const started = Date.now();
      wd = await WebDriver.start(driverBase, APP, [
        join(fixtures.lisbon, 'IMG_0001.jpg'),
        join(fixtures.lisbon, 'IMG_0002.jpg'),
      ]);
      // The first screen: the app's navigation is there (the budget is 1 s on a laptop).
      await wd.waitFor(() => wd.execute(`return document.querySelector('nav') !== null`), 'the first screen');
      timings.startMs = Date.now() - started;
      if (timings.startMs > START_BUDGET_MS) {
        const message = `start: ${timings.startMs} ms to the first screen, budget ${START_BUDGET_MS} ms`;
        if (STRICT) assert.fail(message);
        console.warn(`warning: ${message} (not checked without RAPIDLOCATE_E2E_STRICT=1)`);
      }
      await wd.waitForText('of 13 photos have a location');
      await wd.waitForText('2 selected');
      writeFileSync(join(work, 'launch.png'), await wd.screenshot());
    }));

  // After everything: the light theme too, then no screen may have shown a violation.
  it('is accessible in both themes', () =>
    step('accessibility', async () => {
      // The help opens with F1 and closes with Escape.
      await wd.execute(`document.activeElement?.blur()`);
      await wd.press(KEY.f1);
      await wd.waitForText('Keyboard');
      await checkAccessibility('help');
      await wd.press(KEY.escape);
      await wd.waitFor(
        () => wd.execute(`return document.querySelector('[role=dialog]') === null`),
        'the help to close',
      );

      // Keyboard only: the settings open from their button, Tab stays inside the dialog,
      // Escape closes it and the focus goes back to the button.
      const focused = () =>
        wd.execute(`
          const el = document.activeElement;
          return { inDialog: !!el?.closest('[role=dialog]'), label: el?.getAttribute('aria-label') ?? '' };`);
      await wd.execute(`document.querySelector('button[aria-label="Settings"]').focus()`);
      await wd.press(KEY.enter);
      await wd.waitForText('Appearance');
      for (let i = 0; i < 40; i++) {
        await wd.press(KEY.tab);
        assert.equal((await focused()).inDialog, true, `Tab ${i + 1} left the dialog`);
      }
      for (let i = 0; i < 5; i++) {
        await wd.press([KEY.shift, KEY.tab]);
        assert.equal((await focused()).inDialog, true, `Shift+Tab ${i + 1} left the dialog`);
      }
      await wd.press(KEY.escape);
      await wd.waitFor(async () => (await focused()).label === 'Settings', 'the focus back on Settings');
      assert.equal(await wd.execute(`return document.querySelector('[role=dialog]') === null`), true);

      await wd.clickWhenReady(`//button[@aria-label='Settings']`);
      await wd.clickWhenReady(`//div[@role='dialog']//button[@role='radio' and normalize-space(.)='Light']`);
      await checkAccessibility('settings, light');
      await wd.clickWhenReady(`//div[@role='dialog']${button('Done')}`);
      await checkAccessibility('match, light');
      await wd.clickWhenReady(`//nav${button('Apply')}`);
      await wd.waitForText('Alfama, Lisbon'); // the tiles, with their colours
      await checkAccessibility('apply, light');
      await wd.clickWhenReady(`//button[@aria-label='Settings']`);
      await wd.clickWhenReady(`//div[@role='dialog']//button[@role='radio' and normalize-space(.)='Dark']`);
      await wd.clickWhenReady(`//div[@role='dialog']${button('Done')}`);
      const report = Object.entries(violations)
        .map(
          ([screen, found]) =>
            `${screen}:\n${found.map((v) => `  ${v.impact} ${v.id}: ${v.help}\n    ${v.targets.join('\n    ')}`).join('\n')}`,
        )
        .join('\n');
      assert.equal(report, '', `accessibility violations:\n${report}`);
    }));
});

/** Runs a test step; on failure keeps a screenshot next to the test data. */
async function step(name, body) {
  try {
    await body();
  } catch (error) {
    if (wd) {
      const file = join(work, `failed-${name}.png`);
      writeFileSync(file, await wd.screenshot().catch(() => Buffer.alloc(0)));
      error.message += `\n  screenshot: ${file}`;
    }
    throw error;
  }
}

function stats(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const at = (q) => sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
  return { median: at(0.5), p95: at(0.95), max: sorted.at(-1), n: sorted.length };
}

/** Prints the timings, and adds them to the GitHub job summary when run in Actions. */
function report() {
  if (Object.keys(timings).length === 0) return;
  const ms = (v) => `${v.toFixed(1)} ms`;
  const lines = [
    `| Timing (${MANY} photos) | median | p95 | max |`,
    '| --- | --- | --- | --- |',
    ...['positions', 'sliderStep', 'dragFrames', 'listScrollFrames', 'mapZoomFrames', 'baselineFrames']
      .filter((k) => timings[k])
      .map((k) => `| ${k} | ${ms(timings[k].median)} | ${ms(timings[k].p95)} | ${ms(timings[k].max)} |`),
    timings.openFolderMs ? `| open folder | ${ms(timings.openFolderMs)} | | |` : '',
    timings.startMs ? `| start to first screen | ${ms(timings.startMs)} | | |` : '',
  ];
  const table = lines.filter(Boolean).join('\n');
  console.log(`\n${table}\n`);
  // With the budgets, for scripts/measure-performance.mjs (RAPIDLOCATE_E2E_TIMINGS names the file).
  const budgets = {
    positions: POSITIONS_BUDGET_MS,
    sliderStep: STEP_BUDGET_MS,
    startMs: START_BUDGET_MS,
    frameMs: FRAME_MS,
  };
  const result = JSON.stringify({ photos: MANY, budgets, timings }, null, 2);
  writeFileSync(join(work, 'timings.json'), result);
  if (process.env.RAPIDLOCATE_E2E_TIMINGS) writeFileSync(process.env.RAPIDLOCATE_E2E_TIMINGS, result);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${table}\n`);
}

function freePort() {
  return new Promise((done, fail) => {
    const server = createServer();
    server.on('error', fail);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });
}

async function until(check, what, timeoutMs = 10_000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (await check().catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`${what} did not start`);
}
