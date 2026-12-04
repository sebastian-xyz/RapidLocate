import { describe, expect, it } from 'vitest';

import {
  checkDependencies,
  compareVersions,
  isAffectedByOsv,
  newEntries,
  parseCargoLock,
  parsePackageLock,
  satisfies,
  validateExceptions,
  verifyException,
} from './check-dependency-age.mjs';

const CARGO_LOCK = `
version = 4

[[package]]
name = "rapidlocate-core"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "some-git-crate"
version = "0.3.0"
source = "git+https://example.com/x#deadbeef"
`;

const PACKAGE_LOCK = JSON.stringify({
  lockfileVersion: 3,
  packages: {
    '': { name: 'rapidlocate' },
    'node_modules/react': {
      version: '19.3.1',
      resolved: 'https://registry.npmjs.org/react/-/react-19.3.1.tgz',
    },
    'node_modules/@scope/pkg': {
      version: '1.0.0',
      resolved: 'https://registry.npmjs.org/@scope/pkg/-/pkg-1.0.0.tgz',
    },
    'node_modules/a/node_modules/react': {
      version: '19.3.1',
      resolved: 'https://registry.npmjs.org/react/-/react-19.3.1.tgz',
    },
    'node_modules/local': { link: true, resolved: 'packages/local' },
  },
});

const NOW = new Date('2026-12-01T12:00:00Z');
const daysAgo = (d) => new Date(NOW.getTime() - d * 86_400_000).toISOString();

function fakeRegistry(published, extra = {}) {
  return async (url, init) => {
    if (url in extra) return typeof extra[url] === 'function' ? extra[url](init) : extra[url];
    const crate = url.match(/crates\/([^/]+)\/([^/]+)$/);
    if (crate) return { version: { created_at: published[`cargo:${crate[1]}@${crate[2]}`] } };
    const name = decodeURIComponent(url.replace('https://registry.npmjs.org/', ''));
    const times = Object.fromEntries(
      Object.entries(published)
        .filter(([k]) => k.startsWith(`npm:${name}@`))
        .map(([k, v]) => [k.split('@').pop(), v]),
    );
    return { time: times };
  };
}

describe('lockfile parsing', () => {
  it('keeps only crates.io packages from Cargo.lock', () => {
    expect(parseCargoLock(CARGO_LOCK)).toEqual([{ ecosystem: 'cargo', name: 'serde', version: '1.0.229' }]);
  });

  it('reads npm packages including scoped and nested ones, once each', () => {
    expect(parsePackageLock(PACKAGE_LOCK)).toEqual([
      { ecosystem: 'npm', name: 'react', version: '19.3.1' },
      { ecosystem: 'npm', name: '@scope/pkg', version: '1.0.0' },
    ]);
  });

  it('finds entries that are new compared with the base', () => {
    const base = [{ ecosystem: 'npm', name: 'react', version: '19.3.0' }];
    expect(newEntries(parsePackageLock(PACKAGE_LOCK), base)).toHaveLength(2);
  });
});

describe('versions and ranges', () => {
  it('orders semver including pre-releases and build metadata', () => {
    expect(compareVersions('1.2.10', '1.2.9')).toBe(1);
    expect(compareVersions('1.0.0-beta.2', '1.0.0-beta.10')).toBe(-1);
    expect(compareVersions('1.0.0-rc.1', '1.0.0')).toBe(-1);
    expect(compareVersions('1.2.1+spec-1.1.0', '1.2.1')).toBe(0);
  });

  it('evaluates npm ranges', () => {
    expect(satisfies('7.0.6', '>=7.0.0 <7.1.0')).toBe(true);
    expect(satisfies('7.1.2', '>=7.0.0 <7.1.0')).toBe(false);
    expect(satisfies('6.0.5', '<6.0.6 || >=7.0.0 <7.0.5')).toBe(true);
    expect(satisfies('2.5.0', '2.0.0 - 2.4.9')).toBe(false);
  });

  it('evaluates caret, tilde and Cargo requirements', () => {
    expect(satisfies('1.2.3', '^1.2.3')).toBe(true);
    expect(satisfies('1.9.0', '1.2.3')).toBe(true);
    expect(satisfies('2.0.0', '^1.2.3')).toBe(false);
    expect(satisfies('1.2.2', '^1.2.3')).toBe(false);
    expect(satisfies('0.3.1', '^0.3')).toBe(true);
    expect(satisfies('0.4.0', '^0.3.1')).toBe(false);
    expect(satisfies('1.3.0', '~1.2.3')).toBe(false);
    expect(satisfies('1.5.0', '>=1.2, <2')).toBe(true);
  });

  it('evaluates OSV ranges', () => {
    const affected = { ranges: [{ type: 'SEMVER', events: [{ introduced: '0' }, { fixed: '0.38.4' }] }] };
    expect(isAffectedByOsv('0.38.3', affected)).toBe(true);
    expect(isAffectedByOsv('0.38.4', affected)).toBe(false);
    const lastAffected = {
      ranges: [{ type: 'SEMVER', events: [{ introduced: '1.0.0' }, { last_affected: '1.2.0' }] }],
    };
    expect(isAffectedByOsv('1.2.0', lastAffected)).toBe(true);
    expect(isAffectedByOsv('1.2.1', lastAffected)).toBe(false);
  });
});

describe('exceptions', () => {
  const valid = {
    ecosystem: 'npm',
    name: 'cross-spawn',
    version: '7.1.2',
    replaces: '7.0.6',
    advisory: 'GHSA-ghv9-86vm-4v8m',
    reason: 'test',
    expires: '2026-12-13',
  };

  it('rejects incomplete entries and malformed advisory ids', () => {
    expect(validateExceptions([valid])).toEqual([]);
    expect(validateExceptions([{ ...valid, advisory: 'CVE-2026-1' }])).toHaveLength(1);
    expect(validateExceptions([{ ...valid, replaces: undefined }])).toHaveLength(1);
  });

  const npmAdvisory = {
    'https://registry.npmjs.org/-/npm/v1/security/advisories/bulk': {
      'cross-spawn': [
        { url: 'https://github.com/advisories/GHSA-ghv9-86vm-4v8m', vulnerable_versions: '>=7.0.0 <7.1.0' },
      ],
    },
  };

  it('accepts an npm exception only when the advisory confirms the fix', async () => {
    await expect(verifyException(valid, fakeRegistry({}, npmAdvisory))).resolves.toEqual({ ok: true });
    await expect(verifyException({ ...valid, version: '7.0.5' }, fakeRegistry({}, npmAdvisory))).resolves.toMatchObject(
      { ok: false },
    );
    await expect(
      verifyException({ ...valid, replaces: '6.0.0' }, fakeRegistry({}, npmAdvisory)),
    ).resolves.toMatchObject({ ok: false });
  });

  it('accepts a version a security fix requires, and only then', async () => {
    const fix = {
      ...valid,
      ecosystem: 'cargo',
      name: 'url',
      version: '2.5.9',
      replaces: '2.5.8',
      advisory: 'RUSTSEC-2026-0592',
    };
    const needed = { ...fix, name: 'form_urlencoded', version: '1.2.3', replaces: '1.2.2', requiredBy: 'url@2.5.9' };
    const registry = (req) =>
      fakeRegistry(
        {},
        {
          'https://api.osv.dev/v1/vulns/RUSTSEC-2026-0592': {
            affected: [
              {
                package: { ecosystem: 'crates.io', name: 'url' },
                ranges: [{ type: 'SEMVER', events: [{ introduced: '0' }, { fixed: '2.5.9' }] }],
              },
            ],
          },
          'https://crates.io/api/v1/crates/url/2.5.9/dependencies': {
            dependencies: [{ crate_id: 'form_urlencoded', req, kind: 'normal' }],
          },
        },
      );
    await expect(verifyException(needed, registry('^1.2.3'), [fix, needed])).resolves.toEqual({ ok: true });
    await expect(verifyException(needed, registry('^1.2.2'), [fix, needed])).resolves.toMatchObject({
      ok: false,
      reason: expect.stringMatching(/also accepts 1.2.2/),
    });
    await expect(verifyException(needed, registry('^1.2.3'), [needed])).resolves.toMatchObject({ ok: false });
  });

  it('accepts a cargo exception confirmed by OSV', async () => {
    const ex = {
      ...valid,
      ecosystem: 'cargo',
      name: 'quick-xml',
      version: '0.38.4',
      replaces: '0.38.3',
      advisory: 'RUSTSEC-2026-0001',
    };
    const osv = {
      'https://api.osv.dev/v1/vulns/RUSTSEC-2026-0001': {
        affected: [
          {
            package: { ecosystem: 'crates.io', name: 'quick-xml' },
            ranges: [{ type: 'SEMVER', events: [{ introduced: '0' }, { fixed: '0.38.4' }] }],
          },
        ],
      },
    };
    await expect(verifyException(ex, fakeRegistry({}, osv))).resolves.toEqual({ ok: true });
  });

  it('verifies a YANKED cargo exception against crates.io', async () => {
    const ex = {
      ...valid,
      ecosystem: 'cargo',
      name: 'pin-project-lite',
      version: '0.2.19',
      replaces: '0.2.17',
      advisory: 'YANKED',
    };
    const crates = (versions) => fakeRegistry({}, { 'https://crates.io/api/v1/crates/pin-project-lite': { versions } });

    await expect(
      verifyException(
        ex,
        crates([
          { num: '0.2.19', yanked: false, created_at: daysAgo(0) },
          { num: '0.2.18', yanked: true, created_at: daysAgo(13) },
          { num: '0.2.17', yanked: true, created_at: daysAgo(200) },
        ]),
        [],
        { now: NOW },
      ),
    ).resolves.toEqual({ ok: true });

    await expect(
      verifyException(
        ex,
        crates([
          { num: '0.2.19', yanked: false, created_at: daysAgo(0) },
          { num: '0.2.17', yanked: false, created_at: daysAgo(200) },
        ]),
        [],
        { now: NOW },
      ),
    ).resolves.toMatchObject({ ok: false, reason: expect.stringMatching(/not yanked/) });

    await expect(
      verifyException(
        ex,
        crates([
          { num: '0.2.19', yanked: false, created_at: daysAgo(0) },
          { num: '0.2.18', yanked: false, created_at: daysAgo(20) },
          { num: '0.2.17', yanked: true, created_at: daysAgo(200) },
        ]),
        [],
        { now: NOW },
      ),
    ).resolves.toMatchObject({ ok: false, reason: expect.stringMatching(/already satisfies/) });
  });
});

describe('checkDependencies', () => {
  const entries = [
    { ecosystem: 'cargo', name: 'serde', version: '1.0.229' },
    { ecosystem: 'npm', name: 'react', version: '19.3.1' },
    { ecosystem: 'npm', name: 'cross-spawn', version: '7.1.2' },
  ];
  const published = {
    'cargo:serde@1.0.229': daysAgo(100),
    'npm:react@19.3.1': daysAgo(3),
    'npm:cross-spawn@7.1.2': daysAgo(2),
  };
  const exception = {
    ecosystem: 'npm',
    name: 'cross-spawn',
    version: '7.1.2',
    replaces: '7.0.6',
    advisory: 'GHSA-ghv9-86vm-4v8m',
    reason: 'test',
    expires: '2026-12-13',
  };
  const advisory = {
    'https://registry.npmjs.org/-/npm/v1/security/advisories/bulk': {
      'cross-spawn': [
        { url: 'https://github.com/advisories/GHSA-ghv9-86vm-4v8m', vulnerable_versions: '>=7.0.0 <7.1.0' },
      ],
    },
  };

  it('flags young versions and lets verified security fixes through', async () => {
    const result = await checkDependencies({
      entries,
      exceptions: [exception],
      now: NOW,
      fetchJson: fakeRegistry(published, advisory),
    });
    expect(result.tooYoung.map((e) => e.name)).toEqual(['react']);
    expect(result.excused.map((e) => e.name)).toEqual(['cross-spawn']);
    expect(result.problems).toEqual([]);
  });

  it('fails closed when the advisory database is unreachable', async () => {
    const offline = {
      'https://registry.npmjs.org/-/npm/v1/security/advisories/bulk': () => {
        throw new Error('offline');
      },
    };
    const result = await checkDependencies({
      entries,
      exceptions: [exception],
      now: NOW,
      fetchJson: fakeRegistry(published, offline),
    });
    expect(result.tooYoung.find((e) => e.name === 'cross-spawn')?.exceptionRejected).toMatch(/fail closed/);
  });

  it('ignores expired exceptions and reports them as stale', async () => {
    const later = new Date('2026-12-20T00:00:00Z');
    const result = await checkDependencies({
      entries: [],
      exceptions: [exception],
      now: later,
      fetchJson: fakeRegistry({}),
    });
    expect(result.staleExceptions).toHaveLength(1);
  });

  it('rejects deprecated npm versions as unmaintained', async () => {
    const registry = async (url, init) =>
      init?.headers?.Accept?.includes('install-v1')
        ? { versions: { '19.3.1': { deprecated: 'no longer maintained' } } }
        : { time: { '19.3.1': daysAgo(100) } };
    const result = await checkDependencies({ entries: [entries[1]], now: NOW, fetchJson: registry });
    expect(result.deprecated).toMatchObject([{ name: 'react', message: 'no longer maintained' }]);
  });

  it('uses the cache instead of the registry', async () => {
    const cache = new Map([['cargo:serde@1.0.229', new Date(daysAgo(30))]]);
    const fetchJson = () => {
      throw new Error('should not be called');
    };
    // (Cargo versions have no deprecation to look up.)
    const result = await checkDependencies({ entries: [entries[0]], now: NOW, fetchJson, cache });
    expect(result.tooYoung).toEqual([]);
  });
});
