import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import { describe, expect, it } from 'vitest';

import { findI18nProblems, findMissingKeys, findStyleProblems, flatten } from './check-i18n.mjs';
import { findLicenseProblems, isAllowed } from './check-licenses.mjs';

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
});
