// Shared by the remote-web scripts: a headless window (serve --headless --remote-web), fake claude panes, a sealed ws client, headless Chrome.
import { spawn, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { keyOf, sealer } from './lib.mjs';
const require = createRequire(import.meta.url);
export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
export const BIN = process.env.MA_BIN || path.join(REPO, 'target/debug/master-agent');
export const { chromium } = require(process.env.PLAYWRIGHT_CORE || '/opt/homebrew/lib/node_modules/@playwright/cli/node_modules/playwright-core');
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const until = async (f, ms = 8000, step = 40) => { const t = Date.now(); for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) return null; await sleep(step); } };
export { keyOf, sealer };

// a window: headless serve with the remote on 127.0.0.1 (the address is the test's, the real default is the LAN address)
export async function startMA(name, extra = [], env = {}) {
  const dir = fs.mkdtempSync(path.join('/tmp', 'rw-' + name + '-'));
  const sock = path.join(dir, 'w.sock'), state = path.join(dir, 'state.json');
  const p = spawn(BIN, ['serve', '--headless', '--sock', sock, '--state-file', state, '--remote-web', '127.0.0.1:0', ...extra], { env: { ...process.env, MASTER_AGENT_DIR: dir, ...env } });
  let stdout = ''; p.stdout.on('data', (d) => (stdout += d)); p.stderr.on('data', (d) => (stdout += d));
  const ma = { name, dir, sock, state, p, get stdout() { return stdout; } };
  await until(() => fs.existsSync(state));
  ma.token = JSON.parse(fs.readFileSync(state, 'utf8')).token;
  ma.ctl = (obj) => JSON.parse(execFileSync(BIN, ['ctl', '--sock', sock, JSON.stringify(obj)], { env: { ...process.env, MASTER_AGENT_TOKEN: ma.token } }).toString());
  await until(() => /REMOTE-WEB pairing/.test(stdout));
  ma.url = () => { const ms = [...stdout.matchAll(/REMOTE-WEB pairing[^:]*: (http\S+)/g)]; return ms.length ? ms[ms.length - 1][1] : null; };
  ma.key = ma.url() ? keyOf(ma.url()) : null;
  ma.listen = (stdout.match(/listening on (\S+)/) || [])[1];
  ma.port = ma.listen ? +ma.listen.split(':').pop() : null;
  ma.origin = 'http://' + ma.listen;
  ma.stop = () => { try { p.kill('SIGTERM'); } catch { /* gone */ } };
  return ma;
}
export const FAKE = path.join(REPO, 'tests/fake_claude.py');
export function spawnPane(ma, name, extraEnv = {}, argv = ['python3', FAKE]) {
  const r = ma.ctl({ op: 'spawn', name, argv, cwd: '/tmp', rows: 30, cols: 100, env: { ...process.env, FAKE_WORK_S: '1', FAKE_LOG: path.join(ma.dir, 'fake-' + name + '.jsonl'), ...extraEnv } });
  if (!r.ok) throw new Error(JSON.stringify(r));
  return r.pane;
}
export const screen = (ma, pane) => ma.ctl({ op: 'screen', pane, lines: 40 }).rows.join('\n');
