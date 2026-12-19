// The standalone window (the real TUI in a PTY) with --remote-web: the phone panel (prefix m) shows the pairing URL, a phone pairs, sees the master pane and types into it.
// usage: node tui.mjs <evidence-dir>
import fs from 'node:fs'; import path from 'node:path'; import { spawn } from 'node:child_process';
import { sealer, keyOf } from './lib.mjs'; import { BIN, REPO, sleep } from './harness.mjs';
const EV = path.resolve(process.argv[2] || '.local/qa-evidence/remote-web-lan/tui'); fs.mkdirSync(EV, { recursive: true });
const out = path.join(EV, 'tui-pty-output.bin');
const strip = (s) => s.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const host = spawn('python3', [path.join(REPO, 'scripts/remote-web/tui_host.py'), BIN, REPO, out, '30']);
let url = null;
for (let i = 0; i < 100 && !url; i++) { await sleep(200); try { const m = strip(fs.readFileSync(out, 'latin1')).match(/http:\/\/127\.0\.0\.1:\d+\/#t=[0-9a-f]{32}&k=[\w-]{43}/); if (m) url = m[0]; } catch { /* not there yet */ } }
const lines = [];
const check = (n, ok, x = '') => { lines.push((ok ? 'PASS ' : 'FAIL ') + n + (x ? '  [' + x + ']' : '')); };
const before = (() => { try { return strip(fs.readFileSync(out, 'latin1')); } catch { return ''; } })();
check('the window itself prints no pairing before the phone panel is opened (the QR is on demand)', !/#t=[0-9a-f]{32}/.test(before.split('prefix: Ctrl-]')[0] || ''));
check('the phone panel (prefix m) shows the pairing URL with the token and the key', !!url, url ? url.replace(/t=[0-9a-f]+/, 't=…').replace(/k=[\w-]+/, 'k=…') : 'none');
if (!url) { fs.writeFileSync(path.join(EV, 'tui-output.txt'), lines.join('\n') + '\n'); console.log(lines.join('\n')); host.kill('SIGTERM'); process.exit(1); }
const port = +new URL(url).port; const token = new URLSearchParams(new URL(url).hash.slice(1)).get('t');
const cs = sealer(keyOf(url)); const ws = new WebSocket('ws://127.0.0.1:' + port + '/ws'); const msgs = [];
ws.onmessage = (e) => msgs.push(JSON.parse(cs.open(e.data)));
const wait = async (p, ms = 6000) => { for (let t = 0; t < ms; t += 50) { const m = msgs.find(p); if (m) return m; await sleep(50); } return null; };
const ch = await wait((m) => m.t === 'challenge'); ws.send(cs.seal(JSON.stringify({ t: 'hello', c: ch.c, token, label: 'tui e2e' })));
const ok = await wait((m) => m.t === 'hello_ok'); const init = await wait((m) => m.t === 'init');
check('a phone pairs with the window', !!ok && ok.mode === 'control');
check('init shows the window\'s master pane (the fake claude screen) with its snapshot', init && init.panes.length >= 1 && Buffer.from(init.panes[0].snap, 'base64').toString().includes('Claude Code'), init && init.panes.map((p) => p.name + ' ' + p.rows + 'x' + p.cols).join(','));
check('the master id is in init', init && init.master >= 1, init && 'master=' + init.master);
ws.send(cs.seal(JSON.stringify({ t: 'input', pane: init.panes[0].pane, b64: Buffer.from('from-phone-into-tui').toString('base64') })));
await sleep(1500);
const tuiText = strip(fs.readFileSync(out, 'latin1'));
check('keystrokes from the phone show up in the real window (its PTY output, escapes stripped)', tuiText.includes('from-phone-into-tui'));
check('and echo back to the phone', !!(await wait((m) => m.ev === 'out' && Buffer.from(m.b64, 'base64').toString().includes('from-phone-into-tui'))));
const used = new WebSocket('ws://127.0.0.1:' + port + '/ws'); const um = []; used.onmessage = (e) => um.push(JSON.parse(cs.open(e.data)));
for (let t = 0; t < 3000 && !um.find((m) => m.t === 'challenge'); t += 50) await sleep(50);
used.send(cs.seal(JSON.stringify({ t: 'hello', c: um.find((m) => m.t === 'challenge').c, token })));
await sleep(500);
check('the QR the window showed works once: a second phone with it is refused', um.some((m) => m.t === 'denied'));
fs.writeFileSync(path.join(EV, 'tui-output.txt'), lines.join('\n') + '\n'); console.log(lines.join('\n'));
ws.close(); host.kill('SIGTERM'); await sleep(300); process.exit(lines.some((l) => l.startsWith('FAIL')) ? 1 : 0);
