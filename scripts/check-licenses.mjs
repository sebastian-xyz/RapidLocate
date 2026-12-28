#!/usr/bin/env node
// npm licence check: every package in package-lock.json must use a licence that is
// compatible with AGPL-3.0. Rust crates are checked by cargo-deny.

import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const ALLOWED = new Set([
  '0BSD',
  'Apache-2.0',
  'BlueOak-1.0.0',
  'BSD-2-Clause',
  'BSD-3-Clause',
  'CC-BY-4.0',
  'CC0-1.0',
  'ISC',
  'MIT',
  'MIT-0',
  'MPL-2.0',
  'Python-2.0',
  'Unlicense',
  'AGPL-3.0-only',
]);

/** Evaluates SPDX license expressions (`A OR B`, `A AND B`, parentheses) with standard
 * precedence (`AND` binds tighter than `OR`). */
export function isAllowed(expression, allowed = ALLOWED) {
  const tokens = String(expression ?? '')
    .trim()
    .match(/\(|\)|\bAND\b|\bOR\b|[^\s()]+/gi);
  if (!tokens || tokens.length === 0) return false;
  let pos = 0;

  function parseOr() {
    let left = parseAnd();
    if (left === null) return null;
    while (pos < tokens.length && tokens[pos].toUpperCase() === 'OR') {
      pos += 1;
      const right = parseAnd();
      if (right === null) return null;
      left = left || right;
    }
    return left;
  }

  function parseAnd() {
    let left = parseAtom();
    if (left === null) return null;
    while (pos < tokens.length && tokens[pos].toUpperCase() === 'AND') {
      pos += 1;
      const right = parseAtom();
      if (right === null) return null;
      left = left && right;
    }
    return left;
  }

  function parseAtom() {
    if (pos >= tokens.length) return null;
    const tok = tokens[pos];
    if (tok === '(') {
      pos += 1;
      const inner = parseOr();
      if (inner === null || tokens[pos] !== ')') return null;
      pos += 1;
      return inner;
    }
    if (tok === ')' || tok.toUpperCase() === 'AND' || tok.toUpperCase() === 'OR') return null;
    pos += 1;
    return allowed.has(tok);
  }

  const result = parseOr();
  return result === true && pos === tokens.length;
}

export function findLicenseProblems(lock) {
  return Object.entries(lock.packages ?? {})
    .filter(([path, pkg]) => path !== '' && !pkg.link)
    .filter(([, pkg]) => !isAllowed(pkg.license))
    .map(
      ([path, pkg]) =>
        `${path.replace(/^.*node_modules\//, '')}@${pkg.version}: ${pkg.license ?? 'no licence declared'}`,
    );
}

function extractInstalledLicense(manifest) {
  if (typeof manifest.license === 'string') return manifest.license.trim() || undefined;
  if (manifest.license && typeof manifest.license === 'object' && typeof manifest.license.type === 'string') {
    return manifest.license.type.trim() || undefined;
  }
  if (Array.isArray(manifest.licenses)) {
    const parts = manifest.licenses
      .map((l) => (typeof l === 'string' ? l : l?.type))
      .filter((s) => typeof s === 'string' && s.trim())
      .map((s) => s.trim());
    if (parts.length === 1) return parts[0];
    if (parts.length > 1) return `(${parts.join(' OR ')})`;
  }
  return undefined;
}

/**
 * Verifies every locked package against its installed `node_modules/.../package.json` manifest
 * so a tampered `package-lock.json` cannot mask a disallowed or mismatched license.
 */
export function findInstalledLicenseProblems(lock, rootDir, allowed = ALLOWED) {
  const problems = [];
  const resolvedRoot = resolve(rootDir);

  for (const [pkgPath, pkg] of Object.entries(lock.packages ?? {})) {
    if (pkgPath === '' || pkg.link) continue;
    const pathName = pkgPath.replace(/^.*node_modules\//, '');
    const expectedName = pkg.name ?? pathName;
    const label = `${expectedName}@${pkg.version}`;

    const resolvedPkgDir = resolve(resolvedRoot, pkgPath);
    if (!pkgPath.startsWith('node_modules/') || !resolvedPkgDir.startsWith(`${resolvedRoot}${sep}`)) {
      problems.push(`${label} (${pkgPath}): package path must stay inside node_modules`);
      continue;
    }

    const manifestPath = join(resolvedPkgDir, 'package.json');
    if (!existsSync(manifestPath)) {
      if (pkg.optional && !existsSync(resolvedPkgDir)) continue;
      problems.push(`${label} (${pkgPath}): missing installed package.json`);
      continue;
    }

    let installed;
    try {
      installed = JSON.parse(readFileSync(manifestPath, 'utf8'));
    } catch (err) {
      problems.push(`${label} (${pkgPath}): failed to parse installed package.json (${err.message})`);
      continue;
    }

    if (installed.name !== undefined && installed.name !== expectedName) {
      problems.push(
        `${label} (${pkgPath}): installed name "${installed.name}" does not match lockfile "${expectedName}"`,
      );
    }
    if (installed.version !== pkg.version) {
      problems.push(
        `${label} (${pkgPath}): installed version "${installed.version ?? 'missing'}" does not match lockfile "${pkg.version}"`,
      );
    }

    const installedLicense = extractInstalledLicense(installed);
    const lockLicense = typeof pkg.license === 'string' ? pkg.license.trim() || undefined : undefined;
    if (!isAllowed(installedLicense, allowed)) {
      problems.push(
        `${label} (${pkgPath}): installed licence "${installedLicense ?? 'no licence declared'}" is outside the allowlist${
          lockLicense && lockLicense !== installedLicense ? ` (lockfile declares "${lockLicense}")` : ''
        }`,
      );
    } else if (installedLicense !== lockLicense) {
      problems.push(
        `${label} (${pkgPath}): installed licence "${installedLicense}" does not match lockfile "${lockLicense ?? 'no licence declared'}"`,
      );
    }
  }

  return problems;
}

function main() {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
  const problems = [...findLicenseProblems(lock)];
  if (existsSync(join(root, 'node_modules'))) {
    problems.push(...findInstalledLicenseProblems(lock, root));
  }
  for (const p of problems) console.error(`✗ ${p}`);
  console.log(problems.length ? `${problems.length} licence problem(s) found.` : 'All npm licences are allowed.');
  process.exitCode = problems.length ? 1 : 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main();
