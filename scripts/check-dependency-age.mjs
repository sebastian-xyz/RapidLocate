#!/usr/bin/env node
// Supply-chain cooldown check.
//
// Every registry dependency in Cargo.lock and package-lock.json must have been
// published at least `--min-days` days ago (default 14). A younger version passes
// only if security/dependency-age-exceptions.json lists it AND an advisory database
// confirms that it fixes a vulnerability of the version it replaces – or that such a
// fix requires it ("requiredBy"). npm versions marked deprecated fail as unmaintained
// (crates flagged unmaintained by RustSec fail in `cargo deny`).
//
// Usage:
//   node scripts/check-dependency-age.mjs --base origin/main   # only entries changed since base (PRs)
//   node scripts/check-dependency-age.mjs --all                # every entry (nightly)
//
// No dependencies on purpose: this script guards the dependencies.

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const DEFAULT_MIN_DAYS = 14;
const DAY_MS = 24 * 60 * 60 * 1000;
const CRATES_IO_SOURCE = 'registry+https://github.com/rust-lang/crates.io-index';
const NPM_REGISTRY = 'https://registry.npmjs.org/';
const USER_AGENT = 'rapidlocate-dependency-age-check (https://github.com/sebastian-xyz/RapidLocate)';

const key = (e) => `${e.ecosystem}:${e.name}@${e.version}`;

// ---------------------------------------------------------------- lockfiles

/** Registry packages from a Cargo.lock (workspace members and git sources are skipped). */
export function parseCargoLock(text) {
  const entries = [];
  for (const block of text.split(/^\[\[package\]\]\s*$/m).slice(1)) {
    const field = (name) => block.match(new RegExp(`^${name} = "([^"]*)"`, 'm'))?.[1];
    if (field('source') === CRATES_IO_SOURCE) {
      entries.push({ ecosystem: 'cargo', name: field('name'), version: field('version') });
    }
  }
  return dedupe(entries);
}

/** Dependency graph edges from Cargo.lock (`cargo:name@version` -> Set of dependency crate names). */
export function parseCargoGraph(text) {
  const graph = new Map();
  for (const block of text.split(/^\[\[package\]\]\s*$/m).slice(1)) {
    const field = (name) => block.match(new RegExp(`^${name} = "([^"]*)"`, 'm'))?.[1];
    if (field('source') !== CRATES_IO_SOURCE) continue;
    const deps = new Set();
    const depsMatch = block.match(/^dependencies = \[([\s\S]*?)\]/m);
    if (depsMatch) {
      for (const m of depsMatch[1].matchAll(/"([^"]+)"/g)) {
        deps.add(m[1].split(/\s+/)[0]);
      }
    }
    graph.set(key({ ecosystem: 'cargo', name: field('name'), version: field('version') }), deps);
  }
  return graph;
}

/** Registry packages from an npm lockfile (v2/v3). Fails closed on non-registry sources
 * (tarballs, git URLs, alternate registries) and resolves npm aliases via `pkg.name`. */
export function parsePackageLock(text) {
  const lock = JSON.parse(text);
  const entries = [];
  for (const [path, pkg] of Object.entries(lock.packages ?? {})) {
    if (!path.includes('node_modules/') || pkg.link || pkg.inBundle) continue;
    if (!pkg.resolved?.startsWith(NPM_REGISTRY)) {
      throw new Error(`npm package at ${path} uses a disallowed or missing source: ${pkg.resolved ?? 'none'}`);
    }
    const pathName = path.slice(path.lastIndexOf('node_modules/') + 'node_modules/'.length);
    // npm aliases (e.g. "foo": "npm:real-pkg@1.0.0") store the published package name in `pkg.name`.
    const name = pkg.name ?? pathName;
    entries.push({ ecosystem: 'npm', name, version: pkg.version });
  }
  return dedupe(entries);
}

/** Dependency graph edges from package-lock.json (`npm:name@version` -> Set of dependency names). */
export function parsePackageLockGraph(text) {
  const lock = JSON.parse(text);
  const graph = new Map();
  for (const [path, pkg] of Object.entries(lock.packages ?? {})) {
    if (!path.includes('node_modules/') || pkg.link || pkg.inBundle) continue;
    const pathName = path.slice(path.lastIndexOf('node_modules/') + 'node_modules/'.length);
    const name = pkg.name ?? pathName;
    const k = key({ ecosystem: 'npm', name, version: pkg.version });
    let deps = graph.get(k);
    if (!deps) {
      deps = new Set();
      graph.set(k, deps);
    }
    for (const group of [pkg.dependencies, pkg.optionalDependencies, pkg.devDependencies]) {
      for (const [depName, spec] of Object.entries(group ?? {})) {
        deps.add(depName);
        if (typeof spec === 'string' && spec.startsWith('npm:')) {
          const target = spec.slice(4);
          const at = target.lastIndexOf('@');
          deps.add(at > 0 ? target.slice(0, at) : target);
        }
      }
    }
  }
  return graph;
}

function dedupe(entries) {
  return [...new Map(entries.map((e) => [key(e), e])).values()];
}

/** Entries of `current` that are not in `base`. */
export function newEntries(current, base) {
  const known = new Set(base.map(key));
  return current.filter((e) => !known.has(key(e)));
}

/** Entries to check when comparing against a base ref: newly added/changed entries plus any
 * currently locked entries referenced by either the base or current exception lists. */
export function entriesToCheck(current, base, exceptions = [], baseExceptions = []) {
  const referenced = new Set([...exceptions, ...baseExceptions].map(key));
  const fromExceptions = current.filter((e) => referenced.has(key(e)));
  return dedupe([...newEntries(current, base), ...fromExceptions]);
}

// ---------------------------------------------------------------- versions

/** Compares two semver strings; build metadata is ignored. */
export function compareVersions(a, b) {
  const parse = (v) => {
    const [core, pre] = v.split('+')[0].split(/-(.*)/s);
    return { nums: core.split('.').map(Number), pre: pre ? pre.split('.') : [] };
  };
  const x = parse(a);
  const y = parse(b);
  for (let i = 0; i < 3; i++) {
    const d = (x.nums[i] ?? 0) - (y.nums[i] ?? 0);
    if (d) return Math.sign(d);
  }
  if (!x.pre.length || !y.pre.length) return y.pre.length - x.pre.length === 0 ? 0 : x.pre.length ? -1 : 1;
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i++) {
    const p = x.pre[i];
    const q = y.pre[i];
    if (p === undefined) return -1;
    if (q === undefined) return 1;
    const pn = /^\d+$/.test(p);
    const qn = /^\d+$/.test(q);
    if (pn && qn && Number(p) !== Number(q)) return Math.sign(Number(p) - Number(q));
    if (pn !== qn) return pn ? -1 : 1;
    if (p !== q) return p < q ? -1 : 1;
  }
  return 0;
}

/**
 * Evaluates whether `version` satisfies a SemVer `range` using ecosystem-specific semantics:
 * - `npm` (default): bare full versions (`1.2.3`) are exact (`=1.2.3`); partial versions and
 *   x-ranges (`1.2`, `1.2.x`, `1.x`, `*`) expand to bounded ranges; hyphen ranges (`a - b`)
 *   treat partial upper bounds as exclusive upper increments (`1.2.3 - 2.3` -> `>=1.2.3 <2.4.0`).
 * - `cargo`: bare versions without wildcards (`1.2.3`, `1.2`, `1`) use Cargo caret semantics
 *   (`^1.2.3`, `^1.2`, `^1`), while `=1.2.3` is exact and explicit wildcards (`1.2.*`) are bounded.
 */
export function satisfies(version, range, ecosystem = 'npm') {
  const [vCore, vPre] = version.split('+')[0].split(/-(.*)/s);
  const vNums = vCore.split('.').map(Number);
  const hasPre = Boolean(vPre);
  return range.split('||').some((alternative) => {
    const text = alternative.trim();
    if (text === '') return !hasPre;
    const comparators = expandAlternative(text, ecosystem);
    if (comparators === null) return false;
    let preAllowed = !hasPre;
    for (const comparator of comparators) {
      const [, op = '=', bound] = comparator.match(/^(>=|<=|>|<|=)v?(.+)$/) ?? [];
      if (!bound) return false;
      const c = compareVersions(version, bound);
      const ok = { '>=': c >= 0, '<=': c <= 0, '>': c > 0, '<': c < 0, '=': c === 0 }[op] ?? false;
      if (!ok) return false;
      if (hasPre && !preAllowed) {
        const [bCore, bPre] = bound.split('+')[0].split(/-(.*)/s);
        if (bPre) {
          const bNums = bCore.split('.').map(Number);
          if (bNums[0] === vNums[0] && bNums[1] === vNums[1] && bNums[2] === vNums[2]) preAllowed = true;
        }
      }
    }
    return preAllowed;
  });
}

function parsePartial(raw) {
  const m = raw.match(/^v?(\d+|[*xX])(?:\.(\d+|[*xX]))?(?:\.(\d+|[*xX]))?(-[\w.-]+)?(?:\+[\w.-]+)?$/);
  if (!m) return null;
  const isWild = (part) => part === '*' || part === 'x' || part === 'X';
  const hasWildcard = isWild(m[1]) || isWild(m[2]) || isWild(m[3]);
  const major = isWild(m[1]) ? undefined : Number(m[1]);
  const minor = major === undefined || m[2] === undefined || isWild(m[2]) ? undefined : Number(m[2]);
  const patch = minor === undefined || m[3] === undefined || isWild(m[3]) ? undefined : Number(m[3]);
  const pre = patch !== undefined && m[4] ? m[4] : '';
  return { major, minor, patch, pre, hasWildcard };
}

function expandAlternative(text, ecosystem) {
  const hyphen = text.match(/^(\S+)\s+-\s+(\S+)$/);
  if (hyphen) {
    const lo = parsePartial(hyphen[1]);
    const hi = parsePartial(hyphen[2]);
    if (!lo || !hi) return null;
    const out = [];
    if (lo.major !== undefined) out.push(`>=${lo.major}.${lo.minor ?? 0}.${lo.patch ?? 0}${lo.pre}`);
    if (hi.major !== undefined) {
      if (hi.minor === undefined) out.push(`<${hi.major + 1}.0.0`);
      else if (hi.patch === undefined) out.push(`<${hi.major}.${hi.minor + 1}.0`);
      else out.push(`<=${hi.major}.${hi.minor}.${hi.patch}${hi.pre}`);
    }
    return out;
  }

  const parts = text
    .replace(/(>=|<=|>|<|=|\^|~)\s+/g, '$1')
    .split(/[\s,]+/)
    .filter(Boolean);
  const out = [];
  for (const part of parts) {
    const expanded = expandComparator(part, ecosystem);
    if (expanded === null) return null;
    out.push(...expanded);
  }
  return out;
}

function expandComparator(part, ecosystem) {
  const m = part.match(/^(>=|<=|>|<|=|\^|~)?(.+)$/);
  if (!m) return null;
  const [, op = '', rawVer] = m;
  const parsed = parsePartial(rawVer);
  if (!parsed) return null;
  const { major: a, minor: b, patch: c, pre, hasWildcard } = parsed;

  if (op === '>=') return a === undefined ? [] : [`>=${a}.${b ?? 0}.${c ?? 0}${pre}`];
  if (op === '<') return a === undefined ? null : [`<${a}.${b ?? 0}.${c ?? 0}${pre}`];
  if (op === '<=') {
    if (a === undefined) return [];
    if (b === undefined) return [`<${a + 1}.0.0`];
    if (c === undefined) return [`<${a}.${b + 1}.0`];
    return [`<=${a}.${b}.${c}${pre}`];
  }
  if (op === '>') {
    if (a === undefined) return null;
    if (b === undefined) return [`>=${a + 1}.0.0`];
    if (c === undefined) return [`>=${a}.${b + 1}.0`];
    return [`>${a}.${b}.${c}${pre}`];
  }
  if (op === '~') {
    if (a === undefined) return [];
    const lower = `>=${a}.${b ?? 0}.${c ?? 0}${pre}`;
    return [lower, b === undefined ? `<${a + 1}.0.0` : `<${a}.${b + 1}.0`];
  }
  if (op === '^' || (op === '' && ecosystem === 'cargo' && !hasWildcard)) {
    if (a === undefined) return [];
    const lower = `>=${a}.${b ?? 0}.${c ?? 0}${pre}`;
    if (a > 0 || b === undefined) return [lower, `<${a + 1}.0.0`];
    if (b > 0 || c === undefined) return [lower, `<0.${b + 1}.0`];
    return [lower, `<0.0.${c + 1}`];
  }
  // Exact (`=`) or npm bare version / x-range (and explicit Cargo wildcards like `1.2.*`).
  if (a === undefined) return [];
  if (b === undefined) return [`>=${a}.0.0`, `<${a + 1}.0.0`];
  if (c === undefined) return [`>=${a}.${b}.0`, `<${a}.${b + 1}.0`];
  return [`=${a}.${b}.${c}${pre}`];
}

/** Whether `version` is affected according to one OSV `affected` entry. */
export function isAffectedByOsv(version, affected) {
  if (affected.versions?.includes(version)) return true;
  return (affected.ranges ?? [])
    .filter((r) => r.type === 'SEMVER' || r.type === 'ECOSYSTEM')
    .some((r) => {
      let inside = false;
      const events = [...r.events].sort((p, q) => compareVersions(eventVersion(p), eventVersion(q)));
      for (const ev of events) {
        if (compareVersions(version, eventVersion(ev)) < 0) break;
        if (ev.introduced !== undefined) inside = true;
        if (ev.fixed !== undefined) inside = false;
        if (ev.last_affected !== undefined) inside = compareVersions(version, ev.last_affected) === 0;
      }
      return inside;
    });
}

const eventVersion = (ev) => {
  const v = ev.introduced ?? ev.fixed ?? ev.last_affected ?? '0.0.0';
  return v === '0' ? '0.0.0' : v;
};

// ---------------------------------------------------------------- registries

async function defaultFetchJson(url, init = {}) {
  let lastError;
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const res = await fetch(url, {
        ...init,
        headers: { 'User-Agent': USER_AGENT, Accept: 'application/json', ...init.headers },
        signal: AbortSignal.timeout(20_000),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status} for ${url}`);
      return await res.json();
    } catch (err) {
      lastError = err;
    }
  }
  throw lastError;
}

/** The deprecation message of an npm version, or null; Cargo has no such flag (RustSec's
 * unmaintained advisories are checked by `cargo deny`). Never cached: it can come any day. */
export async function deprecation(entry, fetchJson = defaultFetchJson) {
  if (entry.ecosystem !== 'npm') return null;
  const data = await fetchJson(NPM_REGISTRY + entry.name.replace('/', '%2f'), {
    headers: { Accept: 'application/vnd.npm.install-v1+json' },
  });
  return data.versions?.[entry.version]?.deprecated || null;
}

/** The requirement `parent` (name@version) places on `name`, from its registry metadata. */
async function requirement(ecosystem, parent, name, fetchJson) {
  if (ecosystem === 'cargo') {
    const data = await fetchJson(`https://crates.io/api/v1/crates/${parent.name}/${parent.version}/dependencies`);
    return (data.dependencies ?? []).find((d) => d.crate_id === name && d.kind !== 'dev')?.req ?? null;
  }
  const data = await fetchJson(`${NPM_REGISTRY}${parent.name.replace('/', '%2f')}/${parent.version}`);
  return data.dependencies?.[name] ?? data.optionalDependencies?.[name] ?? null;
}

/** Publication time of one entry, from crates.io or the npm registry. */
export async function publishedAt(entry, fetchJson = defaultFetchJson) {
  if (entry.ecosystem === 'cargo') {
    const data = await fetchJson(`https://crates.io/api/v1/crates/${entry.name}/${entry.version}`);
    return new Date(data.version.created_at);
  }
  const data = await fetchJson(NPM_REGISTRY + entry.name.replace('/', '%2f'));
  const time = data.time?.[entry.version];
  if (!time) throw new Error(`npm registry has no publish time for ${entry.name}@${entry.version}`);
  return new Date(time);
}

// ---------------------------------------------------------------- exceptions

const ADVISORY_ID = {
  cargo: /^(RUSTSEC-\d{4}-\d{4}|GHSA-[2-9cfghjmpqrvwx]{4}-[2-9cfghjmpqrvwx]{4}-[2-9cfghjmpqrvwx]{4}|YANKED)$/,
  npm: /^GHSA-[2-9cfghjmpqrvwx]{4}-[2-9cfghjmpqrvwx]{4}-[2-9cfghjmpqrvwx]{4}$/,
};

/** Structural checks of the exception list; returns a list of problems. */
export function validateExceptions(exceptions) {
  const problems = [];
  exceptions.forEach((ex, i) => {
    const where = `exception #${i + 1} (${ex.name ?? '?'})`;
    for (const field of ['ecosystem', 'name', 'version', 'replaces', 'advisory', 'reason', 'expires']) {
      if (typeof ex[field] !== 'string' || !ex[field].trim()) problems.push(`${where}: missing "${field}"`);
    }
    if (ex.ecosystem && !ADVISORY_ID[ex.ecosystem]) problems.push(`${where}: unknown ecosystem "${ex.ecosystem}"`);
    else if (ex.advisory && !ADVISORY_ID[ex.ecosystem].test(ex.advisory)) {
      problems.push(`${where}: "${ex.advisory}" is not a RUSTSEC, GHSA, or YANKED id`);
    }
    if (ex.requiredBy !== undefined && !/^.+@\d[\w.+-]*$/.test(String(ex.requiredBy))) {
      problems.push(`${where}: "requiredBy" must be name@version`);
    }
    if (ex.expires && Number.isNaN(Date.parse(`${ex.expires}T00:00:00Z`))) {
      problems.push(`${where}: "expires" must be YYYY-MM-DD`);
    }
  });
  return problems;
}

/**
 * Confirms with an advisory database that `ex.replaces` is vulnerable and `ex.version` is not
 * (or, for `cargo` + `YANKED`, confirms with crates.io that `ex.replaces` is yanked and no
 * non-yanked version between `ex.replaces` and `ex.version` already meets the cooldown).
 * npm: the registry's advisory endpoint (GitHub advisories, as used by `npm audit`).
 * cargo: OSV, which mirrors the RustSec database, or crates.io for `YANKED`.
 */
export async function verifyException(
  ex,
  fetchJson = defaultFetchJson,
  exceptions = [],
  { minDays = DEFAULT_MIN_DAYS, now = new Date(), baseKeys = null, currentKeys = null, currentGraph = null } = {},
) {
  if (baseKeys) {
    const targetKey = key(ex);
    const replacesKey = key({ ecosystem: ex.ecosystem, name: ex.name, version: ex.replaces });
    // Only require `replaces` in the base lockfile when `ex.version` is newly introduced,
    // so exception-only edits for an already-locked package do not fail spuriously.
    if (!baseKeys.has(targetKey) && !baseKeys.has(replacesKey)) {
      return { ok: false, reason: `replaces ${ex.replaces} was not present in the base lockfile` };
    }
  }
  if (ex.requiredBy) {
    return verifyRequired(ex, fetchJson, exceptions, { minDays, now, baseKeys, currentKeys, currentGraph });
  }
  if (ex.ecosystem === 'npm') {
    const body = JSON.stringify({ [ex.name]: [ex.replaces, ex.version] });
    const data = await fetchJson(`${NPM_REGISTRY}-/npm/v1/security/advisories/bulk`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body,
    });
    const advisory = (data[ex.name] ?? []).find((a) => a.url?.endsWith(`/${ex.advisory}`));
    if (!advisory) return { ok: false, reason: `${ex.advisory} not found for ${ex.name}` };
    return judge(
      ex,
      satisfies(ex.replaces, advisory.vulnerable_versions, 'npm'),
      satisfies(ex.version, advisory.vulnerable_versions, 'npm'),
    );
  }
  if (ex.advisory === 'YANKED') {
    const data = await fetchJson(`https://crates.io/api/v1/crates/${encodeURIComponent(ex.name)}`);
    const versions = data.versions ?? [];
    const oldVer = versions.find((v) => v.num === ex.replaces);
    const newVer = versions.find((v) => v.num === ex.version);
    if (!oldVer || !oldVer.yanked) return { ok: false, reason: `${ex.replaces} is not yanked on crates.io` };
    if (!newVer || newVer.yanked) return { ok: false, reason: `${ex.version} is missing or yanked on crates.io` };
    if (compareVersions(ex.version, ex.replaces) <= 0) {
      return { ok: false, reason: `${ex.version} is not newer than ${ex.replaces}` };
    }
    const safeOlder = versions.find(
      (v) =>
        !v.yanked &&
        !v.num.includes('-') &&
        compareVersions(v.num, ex.replaces) > 0 &&
        compareVersions(v.num, ex.version) < 0 &&
        (now - new Date(v.created_at)) / DAY_MS >= minDays,
    );
    if (safeOlder) {
      return { ok: false, reason: `non-yanked version ${safeOlder.num} already satisfies the ${minDays}-day cooldown` };
    }
    return { ok: true };
  }
  const vuln = await fetchJson(`https://api.osv.dev/v1/vulns/${ex.advisory}`);
  const affected = (vuln.affected ?? []).filter(
    (a) => a.package?.ecosystem === 'crates.io' && a.package?.name === ex.name,
  );
  if (!affected.length) return { ok: false, reason: `${ex.advisory} does not concern crate ${ex.name}` };
  const hits = (v) => affected.some((a) => isAffectedByOsv(v, a));
  return judge(ex, hits(ex.replaces), hits(ex.version));
}

/**
 * A version a security fix needs (`requiredBy`: the fixing `name@version`): that fix must have
 * a verified exception of its own, and its requirement must exclude the replaced version and
 * allow this one. No chains: the fix itself cannot be a `requiredBy` entry.
 */
async function verifyRequired(ex, fetchJson, exceptions, opts) {
  const at = ex.requiredBy.lastIndexOf('@');
  const [name, version] = [ex.requiredBy.slice(0, at), ex.requiredBy.slice(at + 1)];
  const parentKey = key({ ecosystem: ex.ecosystem, name, version });
  if (opts.currentKeys && !opts.currentKeys.has(parentKey)) {
    return { ok: false, reason: `requiredBy ${ex.requiredBy} is not present in the current lockfile` };
  }
  if (opts.currentGraph) {
    const deps = opts.currentGraph.get(parentKey);
    if (!deps) return { ok: false, reason: `requiredBy ${ex.requiredBy} is not present in the current lockfile` };
    if (!deps.has(ex.name)) {
      return { ok: false, reason: `${ex.requiredBy} does not depend on ${ex.name} in the current lockfile` };
    }
  }
  const fix = exceptions.find(
    (x) => x.ecosystem === ex.ecosystem && x.name === name && x.version === version && !x.requiredBy,
  );
  if (!fix) return { ok: false, reason: `requiredBy ${ex.requiredBy} has no exception of its own` };
  if (fix.advisory !== ex.advisory)
    return { ok: false, reason: `${ex.requiredBy} fixes ${fix.advisory}, not ${ex.advisory}` };
  const verdict = await verifyException(fix, fetchJson, exceptions, opts);
  if (!verdict.ok) return { ok: false, reason: `the fix it is required by is not verified: ${verdict.reason}` };
  const req = await requirement(ex.ecosystem, fix, ex.name, fetchJson);
  if (!req) return { ok: false, reason: `${ex.requiredBy} does not depend on ${ex.name}` };
  if (satisfies(ex.replaces, req, ex.ecosystem))
    return { ok: false, reason: `${ex.requiredBy} also accepts ${ex.replaces} (${req})` };
  if (!satisfies(ex.version, req, ex.ecosystem))
    return { ok: false, reason: `${ex.requiredBy} does not accept ${ex.version} (${req})` };
  return { ok: true };
}

function judge(ex, oldAffected, newAffected) {
  if (!oldAffected) return { ok: false, reason: `${ex.replaces} is not affected by ${ex.advisory}` };
  if (newAffected) return { ok: false, reason: `${ex.version} is still affected by ${ex.advisory}` };
  return { ok: true };
}

// ---------------------------------------------------------------- check

/**
 * @returns {Promise<{tooYoung: object[], excused: object[], deprecated: object[], staleExceptions: object[], problems: string[]}>}
 */
export async function checkDependencies({
  entries,
  exceptions = [],
  minDays = DEFAULT_MIN_DAYS,
  now = new Date(),
  fetchJson = defaultFetchJson,
  cache = new Map(),
  pause = () => Promise.resolve(),
  baseEntries,
  currentEntries,
  currentGraph = null,
  checkUnused = false,
}) {
  const problems = validateExceptions(exceptions);
  const active = exceptions.filter((ex) => new Date(`${ex.expires}T23:59:59Z`) >= now);
  const staleExceptions = exceptions.filter((ex) => !active.includes(ex));
  const baseKeys = baseEntries ? new Set(baseEntries.map(key)) : null;
  const currentKeys = currentEntries ? new Set(currentEntries.map(key)) : null;
  const matureKeys = new Set();
  const tooYoung = [];
  const excused = [];
  const deprecated = [];

  for (const entry of entries) {
    const message = await deprecation(entry, fetchJson);
    if (message) deprecated.push({ ...entry, message });
    let published = cache.get(key(entry));
    if (!published) {
      if (entry.ecosystem === 'cargo') await pause(); // crates.io asks for at most 1 request/s
      published = await publishedAt(entry, fetchJson);
      cache.set(key(entry), published);
    }
    const ageDays = (now - published) / DAY_MS;
    if (ageDays >= minDays) {
      matureKeys.add(key(entry));
      continue;
    }

    const finding = { ...entry, published: published.toISOString(), ageDays: Math.floor(ageDays) };
    const ex = active.find(
      (x) => x.ecosystem === entry.ecosystem && x.name === entry.name && x.version === entry.version,
    );
    if (!ex) {
      tooYoung.push(finding);
      continue;
    }
    let verdict;
    try {
      verdict = await verifyException(ex, fetchJson, active, { minDays, now, baseKeys, currentKeys, currentGraph });
    } catch (err) {
      verdict = { ok: false, reason: `advisory lookup failed (${err.message}); exceptions fail closed` };
    }
    if (verdict.ok) excused.push({ ...finding, advisory: ex.advisory });
    else tooYoung.push({ ...finding, exceptionRejected: verdict.reason });
  }

  if (checkUnused) {
    const lockedKeys = currentKeys ?? new Set(entries.map(key));
    const neededParents = new Set();
    for (const ex of active) {
      if (ex.requiredBy && ex.ecosystem && ex.name && ex.version) {
        const childKey = key(ex);
        if (lockedKeys.has(childKey) && !matureKeys.has(childKey)) {
          neededParents.add(`${ex.ecosystem}:${ex.requiredBy}`);
        }
      }
    }
    for (const ex of active) {
      if (!ex.ecosystem || !ex.name || !ex.version) continue;
      const exKey = key(ex);
      if (!lockedKeys.has(exKey)) {
        problems.push(`unused exception for ${ex.ecosystem} ${ex.name}@${ex.version}: not present in lockfiles`);
      } else if (matureKeys.has(exKey) && !neededParents.has(exKey)) {
        problems.push(
          `unused exception for ${ex.ecosystem} ${ex.name}@${ex.version}: package already meets the ${minDays}-day cooldown`,
        );
      }
    }
  }

  return { tooYoung, excused, deprecated, staleExceptions, problems };
}

/** Whether a checkDependencies() result represents a failing check. */
export function hasFailures(result) {
  return (
    result.tooYoung.length > 0 ||
    result.problems.length > 0 ||
    result.deprecated.length > 0 ||
    result.staleExceptions.length > 0
  );
}

// ---------------------------------------------------------------- CLI

function parseArgs(argv) {
  const args = { all: false, base: undefined, minDays: DEFAULT_MIN_DAYS };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--all') args.all = true;
    else if (argv[i] === '--base') args.base = argv[++i];
    else if (argv[i] === '--min-days') args.minDays = Number(argv[++i]);
    else throw new Error(`unknown argument ${argv[i]}`);
  }
  if (!args.all && !args.base) throw new Error('pass --all or --base <git-ref>');
  return args;
}

function gitShow(root, ref, file) {
  try {
    return execFileSync('git', ['show', `${ref}:${file}`], {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
  } catch {
    return null; // file did not exist at base
  }
}

async function main() {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const args = parseArgs(process.argv.slice(2));
  const lockfiles = [
    ['Cargo.lock', parseCargoLock, parseCargoGraph],
    ['package-lock.json', parsePackageLock, parsePackageLockGraph],
  ];

  const currentEntries = [];
  const baseEntries = args.base ? [] : undefined;
  const currentGraph = new Map();
  for (const [file, parse, parseGraph] of lockfiles) {
    const filePath = join(root, file);
    if (existsSync(filePath)) {
      const text = readFileSync(filePath, 'utf8');
      currentEntries.push(...parse(text));
      for (const [k, deps] of parseGraph(text)) {
        const existing = currentGraph.get(k);
        if (existing) {
          for (const d of deps) existing.add(d);
        } else {
          currentGraph.set(k, new Set(deps));
        }
      }
    }
    if (args.base) {
      const baseText = gitShow(root, args.base, file);
      if (baseText) baseEntries.push(...parse(baseText));
    }
  }

  const exceptionsRelPath = 'security/dependency-age-exceptions.json';
  const exceptionsFile = join(root, exceptionsRelPath);
  const exceptions = existsSync(exceptionsFile)
    ? (JSON.parse(readFileSync(exceptionsFile, 'utf8')).exceptions ?? [])
    : [];
  const baseExceptionsText = args.base ? gitShow(root, args.base, exceptionsRelPath) : null;
  const baseExceptions = baseExceptionsText ? (JSON.parse(baseExceptionsText).exceptions ?? []) : [];

  const entries = args.base ? entriesToCheck(currentEntries, baseEntries, exceptions, baseExceptions) : currentEntries;

  const cacheFile = join(root, '.cache', 'dependency-age.json');
  const cache = new Map(
    existsSync(cacheFile)
      ? Object.entries(JSON.parse(readFileSync(cacheFile, 'utf8'))).map(([k, v]) => [k, new Date(v)])
      : [],
  );

  console.log(`Checking ${entries.length} dependency versions (minimum age ${args.minDays} days)…`);
  const result = await checkDependencies({
    entries,
    exceptions,
    minDays: args.minDays,
    cache,
    pause: () => new Promise((r) => setTimeout(r, 1000)),
    baseEntries,
    currentEntries,
    currentGraph,
    checkUnused: true,
  });

  mkdirSync(dirname(cacheFile), { recursive: true });
  writeFileSync(
    cacheFile,
    JSON.stringify(Object.fromEntries([...cache].map(([k, v]) => [k, v.toISOString()])), null, 1),
  );

  for (const p of result.problems) console.error(`✗ ${p}`);
  for (const e of result.excused)
    console.log(`! ${e.ecosystem} ${e.name}@${e.version} is ${e.ageDays} days old, allowed: fixes ${e.advisory}`);
  for (const ex of result.staleExceptions)
    console.error(`✗ exception for ${ex.name}@${ex.version} expired on ${ex.expires}: remove it`);
  for (const e of result.tooYoung) {
    console.error(
      `✗ ${e.ecosystem} ${e.name}@${e.version} is only ${e.ageDays} days old (published ${e.published.slice(0, 10)})${e.exceptionRejected ? ` – exception rejected: ${e.exceptionRejected}` : ''}`,
    );
  }
  for (const e of result.deprecated)
    console.error(`✗ npm ${e.name}@${e.version} is deprecated (unmaintained): ${e.message}`);
  const failed = hasFailures(result);
  console.log(failed ? 'Dependency age check failed.' : 'Dependency age check passed.');
  process.exitCode = failed ? 1 : 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main().catch((err) => {
    console.error(`✗ ${err.message}`);
    process.exitCode = 2;
  });
}
