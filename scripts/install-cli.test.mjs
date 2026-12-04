import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { arch, platform, tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const run = promisify(execFile);
const SCRIPT = join(import.meta.dirname, 'install-cli.sh');
const NAME = 'rapidlocate-9.9.9-x86_64-unknown-linux-musl';
const BINARY = '#!/bin/sh\necho "rapidlocate 9.9.9"\n';
const sha = (text) => createHash('sha256').update(text).digest('hex');

/** A release page as GitHub serves it: /latest redirects to the tag, assets under /download. */
function releases(sums) {
  return createServer((req, res) => {
    if (req.url === '/latest') {
      res.writeHead(302, { Location: '/tag/v9.9.9' });
      return res.end();
    }
    if (req.url === '/tag/v9.9.9') return res.end('release page');
    if (req.url === `/download/v9.9.9/${NAME}`) return res.end(BINARY);
    if (req.url === '/download/v9.9.9/SHA256SUMS') return res.end(sums());
    res.writeHead(404);
    res.end();
  });
}

describe.skipIf(platform() !== 'linux' || arch() !== 'x64')('install-cli.sh', () => {
  let server;
  let sums = () => `${sha(BINARY)}  ${NAME}\n${sha('other')}  RapidLocate_9.9.9_amd64.deb\n`;
  let base;

  beforeAll(async () => {
    server = releases(() => sums());
    await new Promise((done) => server.listen(0, '127.0.0.1', done));
    base = `http://127.0.0.1:${server.address().port}`;
  });
  afterAll(() => server.close());

  const install = (...args) => {
    const prefix = mkdtempSync(join(tmpdir(), 'rl-install-'));
    const env = { ...process.env, RAPIDLOCATE_DOWNLOAD_URL: base, NO_PROXY: '*', no_proxy: '*' };
    return { prefix, result: run('sh', [SCRIPT, '--prefix', prefix, ...args], { env }) };
  };

  it('installs the latest release after checking its checksum', async () => {
    const { prefix, result } = install();
    const { stdout } = await result;
    const installed = join(prefix, 'bin', 'rapidlocate');
    expect(readFileSync(installed, 'utf8')).toBe(BINARY);
    expect(statSync(installed).mode & 0o111).not.toBe(0);
    expect(stdout).toContain('✓ checksum');
    expect(stdout).toContain('rapidlocate 9.9.9');
  });

  it('refuses a file that does not match SHA256SUMS, and installs nothing', async () => {
    sums = () => `${sha('something else')}  ${NAME}\n`;
    const { prefix, result } = install('--version', '9.9.9');
    await expect(result).rejects.toThrow(/checksum mismatch/);
    expect(() => statSync(join(prefix, 'bin', 'rapidlocate'))).toThrow();
  });

  it('refuses a release whose SHA256SUMS does not list the file', async () => {
    sums = () => `${sha(BINARY)}  some-other-file\n`;
    const { result } = install('--version', 'v9.9.9');
    await expect(result).rejects.toThrow(/does not list/);
  });
});
