import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

import { checkRelease, FILES, readVersions, releaseNotes, setVersion } from './set-version.mjs';

const root = join(import.meta.dirname, '..');
const real = () => Object.fromEntries(FILES.map((name) => [name, readFileSync(join(root, name), 'utf8')]));

describe('set-version', () => {
  it('finds the version in every file of the repository, all the same', () => {
    const versions = Object.values(readVersions(real()));
    expect(versions).not.toContain(null);
    expect(new Set(versions).size).toBe(1);
  });

  it('writes a version everywhere and releases the changelog', () => {
    const files = real();
    const changed = setVersion(files, '1.2.3-beta.1', '2026-12-24');
    const after = { ...files, ...changed };
    expect(new Set(Object.values(readVersions(after)))).toEqual(new Set(['1.2.3-beta.1']));
    expect(after['CHANGELOG.md']).toContain('## [Unreleased]\n\n## [1.2.3-beta.1] – 2026-12-24\n');
    expect(checkRelease(after, 'v1.2.3-beta.1')).toEqual([]);
    // Nothing else in the files changes.
    expect(changed['Cargo.toml'].replace('1.2.3-beta.1', 'X')).toBe(
      files['Cargo.toml'].replace(/(version = ")[^"]+/, '$1X'),
    );
  });

  it('keeps the JSON files as they are formatted', () => {
    const files = real();
    const current = readVersions(files)['package.json'];
    const same = setVersion({ ...files, 'CHANGELOG.md': '## [Unreleased]\n' }, current, '2026-01-01');
    for (const name of ['package.json', 'package-lock.json', 'src-tauri/tauri.conf.json', 'Cargo.lock']) {
      expect(same[name], name).toBe(files[name]);
    }
  });

  it('takes the release notes from the changelog', () => {
    const changelog =
      '# Changelog\n\n## [Unreleased]\n\n## [1.1.0] – 2027-01-02\n\n### Added\n\n- B\n\n## [1.0.0] – 2026-12-24\n\n- A\n';
    expect(releaseNotes(changelog, '1.1.0')).toBe('### Added\n\n- B');
    expect(releaseNotes(changelog, '1.0.0')).toBe('- A');
    expect(releaseNotes(changelog, '2.0.0')).toBeNull();
  });

  it('refuses what is no release', () => {
    const files = real();
    expect(() => setVersion(files, '1.2', '2026-01-01')).toThrow('not a version');
    expect(checkRelease(files, 'latest')).toEqual(['latest is not a version tag (v1.2.3)']);
    const problems = checkRelease(files, 'v9.9.9');
    expect(problems).toContain('package.json says 0.1.0, the tag v9.9.9');
    expect(problems).toContain('CHANGELOG.md has no section for 9.9.9');
  });
});
