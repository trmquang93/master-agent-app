// SPIKE latency: keystroke -> echo frame, over loopback (so: server + relay processing only, no Wi-Fi / WAN RTT). usage: node latency.mjs <repo> <bin> <evidence-dir>
import { spawn, execFileSync } from 'node:child_process'; import { createRequire } from 'node:module'; import fs from 'node:fs'; import path from 'node:path';
const [REPO, BIN, EV] = process.argv.slice(2); const require = createRequire(import.meta.url);
const nacl = require(path.join(REPO, 'crates/master-agent/web/nacl.js'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, ms = 8000) => { const t = Date.now(); for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) return null; await sleep(5); } };
async function boot(extra) {
  const dir = fs.mkdtempSync('/tmp/rw-lat-'); const sock = dir + '/s', state = dir + '/st';
  const p = spawn(BIN, ['serve', '--headless', '--sock', sock, '--state-file', state, ...extra], { env: { ...process.env, MASTER_AGENT_DIR: dir } }); let o = ''; p.stdout.on('data', (d) => (o += d));
  await until(() => /REMOTE-WEB pairing/.test(o)); const token = JSON.parse(fs.readFileSync(state, 'utf8')).token;
  const ctl = (j) => JSON.parse(execFileSync(BIN, ['ctl', '--sock', sock, JSON.stringify(j)], { env: { ...process.env, MASTER_AGENT_TOKEN: token } }).toString());
  const pane = ctl({ op: 'spawn', name: 'cat', argv: ['/bin/cat'], cwd: '/tmp', rows: 24, cols: 80, env: { PATH: process.env.PATH } }).pane;
  return { p, o: () => o, pane };
}
const b64 = (u8) => Buffer.from(u8).toString('base64');
function sealer(key) { const salt = crypto.getRandomValues(new Uint8Array(15)); let c = 0, peer = -1; return {
  seal(t) { const n = new Uint8Array(24); n[0] = 2; n.set(salt, 1); new DataView(n.buffer).setUint32(20, c++); const ct = nacl.secretbox(new TextEncoder().encode(t), n, key); const o = new Uint8Array(24 + ct.length); o.set(n); o.set(ct, 24); return b64(o); },
  open(s) { const b = Buffer.from(s, 'base64'); const n = new Uint8Array(b.subarray(0, 24)); const p = nacl.secretbox.open(new Uint8Array(b.subarray(24)), n, key); return new TextDecoder().decode(p); } }; }
async function measure(label, url, wsUrl, key, pane) {
  const tok = new URLSearchParams(new URL(url).hash.slice(1)).get('t'); const cs = key ? sealer(key) : null;
  const ws = new WebSocket(wsUrl); const got = []; const dec = (d) => JSON.parse(cs ? cs.open(d) : d); const enc = (o) => (cs ? cs.seal(JSON.stringify(o)) : JSON.stringify(o));
  ws.onmessage = (e) => got.push(dec(e.data)); await until(() => ws.readyState === 1);
  const ch = await until(() => got.find((m) => m.t === 'challenge')); ws.send(enc({ t: 'hello', c: ch.c, token: tok })); await until(() => got.find((m) => m.t === 'init'));
  const xs = [];
  for (let i = 0; i < 60; i++) { const ch1 = String.fromCharCode(97 + (i % 26)); const mark = got.length; const t0 = performance.now();
    ws.send(enc({ t: 'input', pane, b64: Buffer.from(ch1).toString('base64') }));
    await until(() => got.slice(mark).find((m) => m.ev === 'out' && Buffer.from(m.b64, 'base64').toString().includes(ch1)), 3000); xs.push(performance.now() - t0); await sleep(20); }
  xs.sort((a, b) => a - b); const q = (p) => xs[Math.min(xs.length - 1, Math.floor(p * xs.length))].toFixed(1);
  const line = label + ': n=' + xs.length + '  p50 ' + q(0.5) + ' ms  p95 ' + q(0.95) + ' ms  max ' + xs[xs.length - 1].toFixed(1) + ' ms'; console.log(line); ws.close(); return line; }
const lines = [];
{ const A = await boot(['--remote-web', '127.0.0.1:0']); const url = A.o().match(/pairing[^:]*: (http\S+)/)[1]; const port = new URL(url).port;
  lines.push(await measure('LAN direct, plain   (keystroke -> pty echo -> page)', url, 'ws://127.0.0.1:' + port + '/ws', null, A.pane)); A.p.kill('SIGTERM'); }
{ const R = spawn(BIN, ['fake-relay', '--listen', '127.0.0.1:0']); let ro = ''; R.stdout.on('data', (d) => (ro += d)); const rp = +(await until(() => (ro.match(/:(\d+)/) || [])[1]));
  const A = await boot(['--remote-web-relay', 'ws://127.0.0.1:' + rp]); const url = A.o().match(/pairing[^:]*: (http\S+)/)[1]; const f = new URLSearchParams(new URL(url).hash.slice(1));
  const key = new Uint8Array(Buffer.from(f.get('k').replace(/-/g, '+').replace(/_/g, '/'), 'base64'));
  lines.push(await measure('via relay + e2e    (two extra hops, NaCl seal/open, local relay)', url, 'ws://127.0.0.1:' + rp + f.get('p'), key, A.pane)); A.p.kill('SIGTERM'); R.kill('SIGTERM'); }
fs.writeFileSync(EV + '/latency.txt', lines.join('\n') + '\n(loopback: add the real Wi-Fi RTT, ~2-10 ms, and for a relay the phone->relay->Mac WAN RTT)\n'); process.exit(0);
