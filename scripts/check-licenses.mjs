#!/usr/bin/env node
// npm licence check: every package in package-lock.json must use a licence that is
// compatible with AGPL-3.0. Rust crates are checked by cargo-deny.

import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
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

function main() {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
  const problems = findLicenseProblems(lock);
  for (const p of problems) console.error(`✗ ${p}`);
  console.log(
    problems.length
      ? `${problems.length} package(s) with a licence outside the allowlist.`
      : 'All npm licences are allowed.',
  );
  process.exitCode = problems.length ? 1 : 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main();
