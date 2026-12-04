#!/usr/bin/env node
// Translation check: every locale has exactly the keys of the English source,
// keeps the same {{placeholders}}, every error code from the Rust core
// (src/bindings/errorCodes.json, written by `cargo test`) has a message, and every key the
// code asks for with a plain string – t('a.b') – exists (keys built at run time are skipped),
// and the texts keep the project's typography (… and typographic quotes).

import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const SOURCE_LANGUAGE = 'en';

/** Flattens nested translation objects into `a.b.c` → text. */
export function flatten(obj, prefix = '') {
  return Object.entries(obj).reduce((out, [k, v]) => {
    const path = prefix ? `${prefix}.${k}` : k;
    return typeof v === 'object' && v !== null ? { ...out, ...flatten(v, path) } : { ...out, [path]: v };
  }, {});
}

const placeholders = (text) => [...String(text).matchAll(/\{\{\s*(\w+)\s*\}\}/g)].map((m) => m[1]).sort();

/**
 * @param {{ locales: Record<string, object>, errorCodes: string[] }} input
 * @returns {string[]} problems, empty when everything is fine
 */
export function findI18nProblems({ locales, errorCodes }) {
  const problems = [];
  const source = flatten(locales[SOURCE_LANGUAGE] ?? {});
  for (const code of errorCodes) {
    if (!(`errors.${code}` in source)) problems.push(`${SOURCE_LANGUAGE}: missing errors.${code}`);
  }
  for (const [lang, tree] of Object.entries(locales)) {
    if (lang === SOURCE_LANGUAGE) continue;
    const target = flatten(tree);
    for (const k of Object.keys(source)) {
      if (!(k in target)) problems.push(`${lang}: missing ${k}`);
      else if (placeholders(source[k]).join() !== placeholders(target[k]).join()) {
        problems.push(
          `${lang}: ${k} uses {{${placeholders(target[k]).join('}}, {{')}}} instead of {{${placeholders(source[k]).join('}}, {{')}}}`,
        );
      }
    }
    for (const k of Object.keys(target)) {
      if (!(k in source)) problems.push(`${lang}: ${k} does not exist in ${SOURCE_LANGUAGE}`);
    }
  }
  return problems;
}

/** Typographic quotes per language: what a text opens and closes a quotation with. */
const QUOTES = { en: '“…”', de: '„…“' };

/**
 * Typography: the ellipsis character instead of three dots, typographic quotes instead of
 * straight ones, no stray spaces.
 * @param {Record<string, object>} locales
 * @returns {string[]} problems
 */
export function findStyleProblems(locales) {
  const problems = [];
  for (const [lang, tree] of Object.entries(locales)) {
    for (const [key, text] of Object.entries(flatten(tree))) {
      const at = `${lang}: ${key}`;
      if (typeof text !== 'string') continue;
      if (text.includes('...')) problems.push(`${at} uses "..." instead of "…"`);
      if (text.includes('"'))
        problems.push(`${at} uses straight quotes instead of ${QUOTES[lang] ?? 'typographic ones'}`);
      if (text !== text.trim() || text.includes('  ')) problems.push(`${at} has stray spaces`);
    }
  }
  return problems;
}

/**
 * Keys used as string literals in `t('…')` / `t("…")` calls that the source language lacks.
 * A plural key `x` exists if `x_one`/`x_other` do.
 * @param {string} code @param {Record<string, unknown>} source flattened source locale
 */
export function findMissingKeys(code, source) {
  const used = [...code.matchAll(/\bt\(\s*(['"])([\w.-]+)\1/g)].map((m) => m[2]);
  return [...new Set(used)].filter((k) => !(k in source) && !(`${k}_one` in source || `${k}_other` in source));
}

/** All .ts/.tsx files below `dir`, tests and generated bindings left out. */
function sourceFiles(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === 'bindings' ? [] : sourceFiles(path);
    return /\.tsx?$/.test(entry.name) && !entry.name.includes('.test.') ? [path] : [];
  });
}

function main() {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const localesDir = join(root, 'locales');
  const locales = Object.fromEntries(
    readdirSync(localesDir).map((lang) => [
      lang,
      JSON.parse(readFileSync(join(localesDir, lang, 'common.json'), 'utf8')),
    ]),
  );
  const errorCodes = JSON.parse(readFileSync(join(root, 'src', 'bindings', 'errorCodes.json'), 'utf8'));
  const problems = [...findI18nProblems({ locales, errorCodes }), ...findStyleProblems(locales)];
  const source = flatten(locales[SOURCE_LANGUAGE] ?? {});
  for (const file of sourceFiles(join(root, 'src'))) {
    for (const key of findMissingKeys(readFileSync(file, 'utf8'), source)) {
      problems.push(`${file.slice(root.length + 1)}: t('${key}') has no text in ${SOURCE_LANGUAGE}`);
    }
  }
  for (const p of problems) console.error(`✗ ${p}`);
  console.log(
    problems.length
      ? `${problems.length} translation problem(s).`
      : `Translations complete: ${Object.keys(locales).join(', ')}.`,
  );
  process.exitCode = problems.length ? 1 : 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main();
