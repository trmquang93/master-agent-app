// Latency and idle cost of the remote server. usage: node bench.mjs <bin> <label> <evidence-file>
// Latency: keystroke -> pty echo -> page, over loopback (server processing only, no Wi-Fi RTT). Idle cost: the CPU time the whole process uses in 10 s
// with one paired phone connected that does nothing but ping every 5 s (what the real page does), and with no phone.
import { spawn, execFileSync } from 'node:child_process'; import fs from 'node:fs';
import { sealer, keyOf } from './lib.mjs';
const [BIN, LABEL, OUT] = process.argv.slice(2);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, ms = 8000) => { const t = Date.now(); for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) return null; await sleep(5); } };
const cpuMs = (pid) => { const t = execFileSync('ps', ['-o', 'cputime=', '-p', String(pid)]).toString().trim(); const [m, s] = t.split(':'); return (+m * 60 + parseFloat(s)) * 1000; };
const dir = fs.mkdtempSync('/tmp/rw-bench-'); const sock = dir + '/s', state = dir + '/st';
const p = spawn(BIN, ['serve', '--headless', '--sock', sock, '--state-file', state, '--remote-web', '127.0.0.1:0'], { env: { ...process.env, MASTER_AGENT_DIR: dir } });
let o = ''; p.stdout.on('data', (d) => (o += d));
await until(() => /REMOTE-WEB pairing/.test(o)); const token = JSON.parse(fs.readFileSync(state, 'utf8')).token;
const ctl = (j) => JSON.parse(execFileSync(BIN, ['ctl', '--sock', sock, JSON.stringify(j)], { env: { ...process.env, MASTER_AGENT_TOKEN: token } }).toString());
const pane = ctl({ op: 'spawn', name: 'cat', argv: ['/bin/cat'], cwd: '/tmp', rows: 24, cols: 80, env: { PATH: process.env.PATH } }).pane;
const url = o.match(/pairing[^:]*: (http\S+)/)[1]; const port = new URL(url).port; const key = keyOf(url); const tok = new URLSearchParams(new URL(url).hash.slice(1)).get('t');
const lines = [];
// no phone connected
const c0 = cpuMs(p.pid); await sleep(10000); lines.push(LABEL + ' idle, no phone:        ' + (cpuMs(p.pid) - c0).toFixed(0) + ' ms CPU in 10 s');
const cs = sealer(key); const ws = new WebSocket('ws://127.0.0.1:' + port + '/ws'); const got = [];
ws.onmessage = (e) => got.push(JSON.parse(cs.open(e.data))); await until(() => ws.readyState === 1);
const enc = (x) => cs.seal(JSON.stringify(x));
const ch = await until(() => got.find((m) => m.t === 'challenge')); ws.send(enc({ t: 'hello', c: ch.c, token: tok })); await until(() => got.find((m) => m.t === 'init'));
// one paired phone, quiet (the spike's page did not ping; the real one does: it is cheaper to ping than to poll)
const pinger = setInterval(() => ws.send(enc({ t: 'ping', ts: Date.now() })), 5000);
const c1 = cpuMs(p.pid); await sleep(10000); lines.push(LABEL + ' idle, 1 phone paired:  ' + (cpuMs(p.pid) - c1).toFixed(0) + ' ms CPU in 10 s'); clearInterval(pinger);
const xs = [];
for (let i = 0; i < 60; i++) { const ch1 = String.fromCharCode(97 + (i % 26)); const mark = got.length; const t0 = performance.now();
  ws.send(enc({ t: 'input', pane, b64: Buffer.from(ch1).toString('base64') }));
  await until(() => got.slice(mark).find((m) => m.ev === 'out' && Buffer.from(m.b64, 'base64').toString().includes(ch1)), 3000); xs.push(performance.now() - t0); await sleep(20); }
xs.sort((a, b) => a - b); const q = (f) => xs[Math.min(xs.length - 1, Math.floor(f * xs.length))].toFixed(1);
lines.push(LABEL + ' latency keystroke -> echo on the page: n=' + xs.length + '  p50 ' + q(0.5) + ' ms  p95 ' + q(0.95) + ' ms  max ' + xs[xs.length - 1].toFixed(1) + ' ms');
fs.appendFileSync(OUT, lines.join('\n') + '\n'); console.log(lines.join('\n')); ws.close(); p.kill('SIGTERM'); process.exit(0);
