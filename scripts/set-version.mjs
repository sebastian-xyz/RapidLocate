#!/usr/bin/env node
// Sets the version of RapidLocate everywhere it is written, and checks it before a release.
//
//   node scripts/set-version.mjs 1.0.0          # set it; the changelog's "Unreleased" becomes 1.0.0
//   node scripts/set-version.mjs --check v1.0.0 # CI: does the tag match every file?
//   node scripts/set-version.mjs --notes v1.0.0 # the changelog section, for the release page
//
// The version lives in package.json, package-lock.json, the Cargo workspace (and Cargo.lock),
// tauri.conf.json and the container tag in docker/compose.yml. One script keeps them equal.

import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

/** Files that carry the version, relative to the repository root. */
export const FILES = [
  'package.json',
  'package-lock.json',
  'Cargo.toml',
  'Cargo.lock',
  'src-tauri/tauri.conf.json',
  'docker/compose.yml',
  'CHANGELOG.md',
];

const CRATES = ['rapidlocate-app', 'rapidlocate-cli', 'rapidlocate-core', 'rapidlocate-testkit'];
const SEMVER = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

export function isVersion(text) {
  return SEMVER.test(text);
}

/** The version each file states (`null` where it cannot be found). */
export function readVersions(files) {
  const json = (name) => JSON.parse(files[name]);
  const lock = json('package-lock.json');
  const crate = (name) => files['Cargo.lock'].match(new RegExp(`name = "${name}"\\nversion = "([^"]+)"`))?.[1] ?? null;
  return {
    'package.json': json('package.json').version,
    'package-lock.json': lock.version,
    'package-lock.json (root package)': lock.packages?.['']?.version ?? null,
    'Cargo.toml': files['Cargo.toml'].match(/\[workspace\.package\][^[]*?\nversion = "([^"]+)"/)?.[1] ?? null,
    ...Object.fromEntries(CRATES.map((name) => [`Cargo.lock (${name})`, crate(name)])),
    'src-tauri/tauri.conf.json': json('src-tauri/tauri.conf.json').version,
    'docker/compose.yml': files['docker/compose.yml'].match(/rapidlocate-cli:([^\s"']+)/)?.[1] ?? null,
  };
}

/**
 * The files with `version` written into them. The changelog's "Unreleased" changes become the
 * section of this version, dated `date`, under a new empty "Unreleased".
 * @param {Record<string, string>} files contents by name (see FILES)
 * @returns {Record<string, string>} the changed contents
 */
export function setVersion(files, version, date) {
  if (!isVersion(version)) throw new Error(`not a version: ${version}`);
  // Text replacements, not JSON round trips: the files keep their formatting exactly.
  const topLevel = (text) => text.replace(/^( {2}"version": ")[^"]+"/m, `$1${version}"`);
  let cargoLock = files['Cargo.lock'];
  for (const name of CRATES) {
    cargoLock = cargoLock.replace(new RegExp(`(name = "${name}"\\nversion = ")[^"]+"`), `$1${version}"`);
  }
  const changelog = files['CHANGELOG.md'];
  if (!changelog.includes('## [Unreleased]')) throw new Error('CHANGELOG.md has no "## [Unreleased]" section');
  if (changelog.includes(`## [${version}]`)) throw new Error(`CHANGELOG.md already has a section for ${version}`);
  return {
    'package.json': topLevel(files['package.json']),
    'package-lock.json': topLevel(files['package-lock.json']).replace(
      /("packages": \{\n {4}"": \{[^}]*?\n {6}"version": ")[^"]+"/,
      `$1${version}"`,
    ),
    'Cargo.toml': files['Cargo.toml'].replace(/(\[workspace\.package\][^[]*?\nversion = ")[^"]+"/, `$1${version}"`),
    'Cargo.lock': cargoLock,
    'src-tauri/tauri.conf.json': topLevel(files['src-tauri/tauri.conf.json']),
    'docker/compose.yml': files['docker/compose.yml'].replace(/(rapidlocate-cli:)[^\s"']+/, `$1${version}`),
    'CHANGELOG.md': changelog.replace('## [Unreleased]', `## [Unreleased]\n\n## [${version}] – ${date}`),
  };
}

/**
 * What does not match a release tag such as `v1.0.0`: every file must state its version, and
 * the changelog must have its section.
 * @returns {string[]} problems, empty when the release may go ahead
 */
export function checkRelease(files, tag) {
  const version = tag.replace(/^v/, '');
  if (!isVersion(version)) return [`${tag} is not a version tag (v1.2.3)`];
  const problems = Object.entries(readVersions(files))
    .filter(([, found]) => found !== version)
    .map(([file, found]) => `${file} says ${found ?? 'nothing'}, the tag ${tag}`);
  if (!files['CHANGELOG.md'].includes(`## [${version}]`)) problems.push(`CHANGELOG.md has no section for ${version}`);
  return problems;
}

/** The changelog section of `version`, without its heading: the release notes. */
export function releaseNotes(changelog, version) {
  const start = changelog.indexOf(`## [${version}]`);
  if (start < 0) return null;
  const body = changelog.slice(changelog.indexOf('\n', start) + 1);
  const next = body.search(/^## \[/m);
  return (next < 0 ? body : body.slice(0, next)).trim();
}

function main(args) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const files = Object.fromEntries(FILES.map((name) => [name, readFileSync(join(root, name), 'utf8')]));
  if (args[0] === '--check' && args[1]) {
    const problems = checkRelease(files, args[1]);
    for (const p of problems) console.error(`✗ ${p}`);
    console.log(problems.length ? 'The release does not match.' : `Everything says ${args[1].replace(/^v/, '')}.`);
    process.exitCode = problems.length ? 1 : 0;
    return;
  }
  if (args[0] === '--notes' && args[1]) {
    const notes = releaseNotes(files['CHANGELOG.md'], args[1].replace(/^v/, ''));
    if (notes === null) {
      console.error(`✗ CHANGELOG.md has no section for ${args[1]}`);
      process.exitCode = 1;
    } else console.log(notes);
    return;
  }
  if (args.length !== 1 || !isVersion(args[0])) {
    console.error('usage: set-version.mjs <version> | --check <tag> | --notes <tag>');
    process.exitCode = 2;
    return;
  }
  const today = new Date().toISOString().slice(0, 10);
  const changed = setVersion(files, args[0], today);
  for (const [name, text] of Object.entries(changed)) writeFileSync(join(root, name), text);
  console.log(`Version ${args[0]} written to ${Object.keys(changed).length} files. Review the changelog, then commit.`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main(process.argv.slice(2));
