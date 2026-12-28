import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { describe, expect, it } from 'vitest';

import { findI18nProblems, findMissingKeys, findStyleProblems, flatten } from './check-i18n.mjs';
import { findInstalledLicenseProblems, findLicenseProblems, isAllowed } from './check-licenses.mjs';

describe('check-i18n', () => {
  it('finds keys the code uses but no locale has', () => {
    const source = flatten({ a: { here: 'x', many_one: 'one', many_other: 'more' } });
    const code = "t('a.here'); t(\"a.many\", { count }); t('a.gone'); t(`a.${dynamic}`); format('a.not')";
    expect(findMissingKeys(code, source)).toEqual(['a.gone']);
  });

  it('flattens nested keys', () => {
    expect(flatten({ a: { b: 'x' }, c: 'y' })).toEqual({ 'a.b': 'x', c: 'y' });
  });

  it('reports missing, extra and mismatched keys and untranslated error codes', () => {
    const problems = findI18nProblems({
      locales: {
        en: { greet: 'Hi {{name}}', only: 'x', errors: { io: 'Failed: {{path}}' } },
        de: { greet: 'Hallo {{nom}}', extra: 'y', errors: { io: 'Fehler: {{path}}' } },
      },
      errorCodes: ['io', 'internal'],
    });
    expect(problems).toEqual([
      'en: missing errors.internal',
      'de: greet uses {{nom}} instead of {{name}}',
      'de: missing only',
      'de: extra does not exist in en',
    ]);
  });

  it('keeps the typography', () => {
    expect(
      findStyleProblems({
        en: { a: 'Open …', b: 'Wait...', c: 'Say "hi"', d: ' padded' },
        de: { a: 'Öffnen …', b: '„Hallo“', c: 'zwei  Leerzeichen' },
      }),
    ).toEqual([
      'en: b uses "..." instead of "…"',
      'en: c uses straight quotes instead of “…”',
      'en: d has stray spaces',
      'de: c has stray spaces',
    ]);
  });

  it('passes for the real locale files and error codes', () => {
    const root = join(import.meta.dirname, '..');
    const locales = Object.fromEntries(
      readdirSync(join(root, 'locales')).map((l) => [
        l,
        JSON.parse(readFileSync(join(root, 'locales', l, 'common.json'), 'utf8')),
      ]),
    );
    const errorCodes = JSON.parse(readFileSync(join(root, 'src', 'bindings', 'errorCodes.json'), 'utf8'));
    expect(findI18nProblems({ locales, errorCodes })).toEqual([]);
    expect(findStyleProblems(locales)).toEqual([]);
  });
});

describe('check-licenses', () => {
  it('evaluates SPDX expressions', () => {
    expect(isAllowed('MIT')).toBe(true);
    expect(isAllowed('(MIT OR GPL-2.0)')).toBe(true);
    expect(isAllowed('MIT AND GPL-2.0')).toBe(false);
    expect(isAllowed('SSPL-1.0')).toBe(false);
    expect(isAllowed(undefined)).toBe(false);
  });

  it('lists packages outside the allowlist', () => {
    const lock = {
      packages: {
        '': { license: 'AGPL-3.0-only' },
        'node_modules/ok': { version: '1.0.0', license: 'MIT' },
        'node_modules/bad': { version: '2.0.0', license: 'SSPL-1.0' },
      },
    };
    expect(findLicenseProblems(lock)).toEqual(['bad@2.0.0: SSPL-1.0']);
  });

  it('validates installed node_modules manifests against package-lock.json', () => {
    const root = mkdtempSync(join(tmpdir(), 'rapidlocate-licenses-'));
    const writeManifest = (relPath, manifest) => {
      const dir = join(root, relPath);
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'package.json'), JSON.stringify(manifest));
    };

    try {
      writeManifest('node_modules/clean', { name: 'clean', version: '1.0.0', license: 'MIT' });
      writeManifest('node_modules/legacy-obj', { name: 'legacy-obj', version: '1.0.0', license: { type: 'ISC' } });
      writeManifest('node_modules/tampered', { name: 'tampered', version: '1.0.0', license: 'GPL-3.0-only' });
      writeManifest('node_modules/mismatched', { name: 'mismatched', version: '1.0.0', license: 'Apache-2.0' });
      writeManifest('node_modules/wrong-ver', { name: 'wrong-ver', version: '2.0.0', license: 'MIT' });

      const cleanLock = {
        packages: {
          '': { license: 'AGPL-3.0-only' },
          'node_modules/clean': { version: '1.0.0', license: 'MIT' },
          'node_modules/legacy-obj': { version: '1.0.0', license: 'ISC' },
          'node_modules/absent-opt': { version: '1.0.0', license: 'MIT', optional: true },
        },
      };
      expect(findInstalledLicenseProblems(cleanLock, root)).toEqual([]);

      const tamperedLock = {
        packages: {
          '': { license: 'AGPL-3.0-only' },
          'node_modules/tampered': { version: '1.0.0', license: 'MIT' },
          'node_modules/mismatched': { version: '1.0.0', license: 'MIT' },
          'node_modules/wrong-ver': { version: '1.0.0', license: 'MIT' },
          'node_modules/missing-req': { version: '1.0.0', license: 'MIT' },
        },
      };
      expect(findInstalledLicenseProblems(tamperedLock, root)).toEqual([
        expect.stringMatching(/tampered@1\.0\.0.*GPL-3\.0-only.*outside the allowlist.*lockfile declares "MIT"/),
        expect.stringMatching(/mismatched@1\.0\.0.*Apache-2\.0.*does not match lockfile "MIT"/),
        expect.stringMatching(/wrong-ver@1\.0\.0.*installed version "2\.0\.0" does not match lockfile "1\.0\.0"/),
        expect.stringMatching(/missing-req@1\.0\.0.*missing installed package\.json/),
      ]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
