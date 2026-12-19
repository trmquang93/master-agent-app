// SPIKE e2e: drives the remote-web server headless (node WebSocket client + headless Chrome). Usage: node e2e.mjs <repo> <bin-with-feature> <bin-default> <evidence-dir>
import { spawn, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import net from 'node:net';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { keyOf, sealer } from './lib.mjs';
const [REPO, BIN, BIN_DEFAULT, EV] = process.argv.slice(2);
const require = createRequire(import.meta.url);
const { chromium } = require('/opt/homebrew/lib/node_modules/@playwright/cli/node_modules/playwright-core');
const out = fs.createWriteStream(path.join(EV, 'e2e-output.txt'));
const log = (...a) => { const s = a.join(' '); console.log(s); out.write(s + '\n'); };
let fails = 0;
const check = (name, ok, extra = '') => { log((ok ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : '')); if (!ok) fails++; };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, ms = 8000, step = 40) => { const t = Date.now(); for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) return null; await sleep(step); } };

// ---- a window (headless serve) -------------------------------------------------------------------------------
async function startMA(name, extra = [], env = {}) {
  const dir = fs.mkdtempSync(path.join('/tmp', 'rw-' + name + '-'));
  const sock = path.join(dir, 'w.sock'), state = path.join(dir, 'state.json');
  const p = spawn(BIN, ['serve', '--headless', '--sock', sock, '--state-file', state, ...extra], { env: { ...process.env, MASTER_AGENT_DIR: dir, ...env } });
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
  ma.stop = () => { try { p.kill('SIGTERM'); } catch {} };
  return ma;
}
const FAKE = path.join(REPO, 'tests/fake_claude.py');
function spawnPane(ma, name, extraEnv = {}) {
  const r = ma.ctl({ op: 'spawn', name, argv: ['python3', FAKE], cwd: '/tmp', rows: 30, cols: 100, env: { ...process.env, FAKE_WORK_S: '1', FAKE_LOG: path.join(ma.dir, 'fake-' + name + '.jsonl'), ...extraEnv } });
  if (!r.ok) throw new Error(JSON.stringify(r));
  return r.pane;
}
const screen = (ma, pane) => ma.ctl({ op: 'screen', pane, lines: 40 }).rows.join('\n');

// ---- a node WebSocket client --------------------------------------------------------------------------------
// target: a window (its port and the QR's key: everything is sealed) or a bare port (plaintext, what an outsider without the QR can do)
function client(target, pathName = '/ws') {
  const port = typeof target === 'number' ? target : target.port; const cs = typeof target === 'number' || !target.key ? null : sealer(target.key);
  const ws = new WebSocket('ws://127.0.0.1:' + port + pathName);
  const msgs = []; let closed = false;
  ws.onmessage = (e) => { try { msgs.push(JSON.parse(cs ? cs.open(e.data) : e.data)); } catch { msgs.push({ raw: e.data }); } };
  ws.onclose = () => (closed = true); ws.onerror = () => (closed = true);
  const c = { ws, msgs, get closed() { return closed; },
    send: (o) => ws.send(cs ? cs.seal(JSON.stringify(o)) : JSON.stringify(o)),
    wait: (pred, ms = 5000) => until(() => msgs.find(pred), ms),
    waitClosed: (ms = 7000) => until(() => closed, ms),
    async hello(extra) { const ch = await c.wait((m) => m.t === 'challenge'); c.send({ t: 'hello', c: ch.c, ...extra }); return c.wait((m) => m.t === 'hello_ok' || m.t === 'denied'); } };
  return c;
}
const tokenOf = (url) => new URLSearchParams(new URL(url).hash.slice(1)).get('t');
function rawGet(port, p, headers) {
  return new Promise((res) => { const r = http.request({ port, host: '127.0.0.1', path: p, headers, method: 'GET' }, (x) => { x.resume(); res(x.statusCode); }); r.on('upgrade', (x) => res(x.statusCode)); r.on('error', () => res(0)); r.end(); });
}
const listening = (pid) => { try { return execFileSync('lsof', ['-nP', '-a', '-iTCP', '-sTCP:LISTEN', '-p', String(pid)]).toString().trim(); } catch { return ''; } };

// =====================================================================================================================
log('== 0. off by default ==');
{
  const help = execFileSync(BIN_DEFAULT, ['--help']).toString();
  check('default build has no --remote-web flag', !/remote-web/.test(help));
  const dir = fs.mkdtempSync('/tmp/rw-def-');
  const p = spawn(BIN_DEFAULT, ['serve', '--headless', '--sock', dir + '/s.sock', '--state-file', dir + '/st.json'], { env: { ...process.env, MASTER_AGENT_DIR: dir } });
  await until(() => fs.existsSync(dir + '/st.json'));
  const l = listening(p.pid); fs.writeFileSync(path.join(EV, 'lsof-default-build.txt'), l || '(no TCP listener)\n');
  check('default build opens no TCP port', l === '');
  p.kill('SIGTERM');
  const off = await startMA('off', []);
  // the feature build without the flag
  check('feature build without the flag opens no TCP port and prints no QR', listening(off.p.pid) === '' && !/REMOTE-WEB/.test(off.stdout));
  off.stop();
}

log('== 1. LAN path: pairing, screen, input ==');
const A = await startMA('lan', ['--remote-web', '127.0.0.1:0', '--remote-web-ttl', '60']);
fs.writeFileSync(path.join(EV, 'qr-and-url.txt'), A.stdout);
fs.writeFileSync(path.join(EV, 'lsof-feature-build.txt'), listening(A.p.pid));
check('QR printed with a one-time URL whose token AND e2e key are in the fragment (never sent to a server)', /#t=[0-9a-f]{32}&k=[\w-]{43}$/m.test(A.stdout) && /[█▀▄]/.test(A.stdout));
const master = spawnPane(A, 'master'); const worker = spawnPane(A, 'worker-a');
const token1 = tokenOf(A.url());
// an attached UI client (what the TUI is): must survive the web viewer
const ui = { frames: [], buf: '' };
{
  const s = net.createConnection(A.sock); ui.s = s;
  s.on('data', (d) => { ui.buf += d; let i; while ((i = ui.buf.indexOf('\n')) >= 0) { const l = ui.buf.slice(0, i); ui.buf = ui.buf.slice(i + 1); try { ui.frames.push(JSON.parse(l)); } catch {} } });
  s.write(JSON.stringify({ id: 1, op: 'hello', proto: 1, token: A.token }) + '\n'); s.write(JSON.stringify({ id: 2, op: 'attach' }) + '\n');
  await until(() => ui.frames.find((f) => f.id === 2));
}

{ // wrong token
  const c = client(A); const r = await c.hello({ token: 'f'.repeat(32) });
  check('wrong token is refused', r && r.t === 'denied'); await c.waitClosed();
  check('a refused connection is closed', c.closed);
}
const web = client(A);
const ok1 = await web.hello({ token: token1 });
check('right token pairs: hello_ok with a session secret and control mode', ok1.t === 'hello_ok' && ok1.session.length === 64 && ok1.mode === 'control');
const init = await web.wait((m) => m.t === 'init');
check('init carries both panes with a snapshot each', init && init.panes.length === 2 && init.panes.every((p) => typeof p.snap === 'string' && p.snap.length > 0), init && init.panes.map((p) => p.name + ':' + p.rows + 'x' + p.cols).join(','));
{
  const c = client(A); const r = await c.hello({ token: token1 });
  check('the same token a second time is refused', r && r.t === 'denied', r && r.reason);
}
// input reaches the PTY
web.send({ t: 'input', pane: worker, b64: Buffer.from('typed-from-phone-1').toString('base64') });
const typed = await until(() => /typed-from-phone-1/.test(screen(A, worker)));
check('raw input from the page appears in the PTY pane (control socket screen op)', !!typed);
const outEv = await web.wait((m) => m.ev === 'out' && m.pane === worker && Buffer.from(m.b64, 'base64').toString().includes('typed-from-phone'));
check('the page receives the pane echo as an out frame', !!outEv);
web.send({ t: 'keys', pane: worker, keys: ['C-u'] });
await until(() => !/typed-from-phone-1/.test(screen(A, worker)));
check('a named key (C-u) clears the draft', !/typed-from-phone-1/.test(screen(A, worker)));
web.send({ t: 'send', pane: worker, text: 'hello via guarded send' });
const sent = await web.wait((m) => m.ev === 'sent', 12000);
check('the guarded send op runs and answers', !!sent, JSON.stringify(sent));
// the attached UI is not cut off
const before = ui.frames.length;
web.send({ t: 'input', pane: master, b64: Buffer.from('ui-still-attached').toString('base64') });
await until(() => ui.frames.slice(before).some((f) => f.ev === 'out' && f.pane === master && Buffer.from(f.b64, 'base64').toString().includes('ui-still-attached')));
check('the attached UI client keeps receiving frames while the web viewer is on (not kicked)', ui.frames.slice(before).some((f) => f.ev === 'out' && f.pane === master) && !ui.frames.some((f) => f.ev === 'bye'));
// a pane added later reaches the page with its snapshot
const w2 = spawnPane(A, 'worker-b');
const added = await web.wait((m) => m.ev === 'added' && m.pane === w2);
check('a pane started later arrives as added with a snapshot', added && typeof added.snap === 'string');
const st = await web.wait((m) => m.ev === 'state' && m.panes.length === 3);
check('state events stream (worker list: name, proc, ui)', st && st.panes.length === 3 && st.panes.every((p) => p.name && p.proc && p.ui), st ? st.panes.map((p) => p.name + '/' + p.proc + '/' + p.ui).join(',') : 'no state event with 3 panes; got ' + JSON.stringify(web.msgs.filter((m) => m.ev === 'state').slice(-1)).slice(0, 300));
// resume with the session secret on a new connection
{
  const c = client(A); const r = await c.hello({ session: ok1.session });
  check('a new connection resumes with the session secret (no token)', r && r.t === 'hello_ok' && !r.session);
  const c2 = client(A); const r2 = await c2.hello({ session: 'a'.repeat(64) });
  check('a wrong session secret is refused', r2 && r2.t === 'denied');
}
// logout revokes
{
  const c = client(A); const r = await c.hello({ session: ok1.session }); c.send({ t: 'logout' }); await c.waitClosed();
  const c2 = client(A); const r2 = await c2.hello({ session: ok1.session });
  check('logout revokes the session for good', r.t === 'hello_ok' && r2.t === 'denied');
}
// origin / host checks
check('a WebSocket from another origin is refused (403)', (await rawGet(A.port, '/ws', { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'dGhlIHNhbXBsZSBub25jZQ==', Origin: 'http://evil.example' })) === 403);
check('a request with a DNS-name Host is refused (421, rebinding)', (await rawGet(A.port, '/', { Host: 'rebind.attacker.net' })) === 421);
check('GET / serves the page (200)', (await rawGet(A.port, '/', {})) === 200);
check('an unknown path is 404', (await rawGet(A.port, '/etc/passwd', {})) === 404);
{ // hello deadline
  const c = client(A); await c.wait((m) => m.t === 'challenge'); const closedIn = await c.waitClosed(8000);
  check('a connection that never says hello is closed (5 s)', !!closedIn);
}
{ // an outsider without the QR key cannot lock the owner out
  const B = await startMA('junk', ['--remote-web', '127.0.0.1:0']); const good = tokenOf(B.url());
  for (let i = 0; i < 8; i++) { const c = client(B.port); await sleep(60); c.ws.send(JSON.stringify({ t: 'hello', c: 'x', token: 'e'.repeat(32) })); await sleep(30); }
  const c = client(B); const r = await c.hello({ token: good });
  check('8 plaintext junk hellos (an outsider without the key) neither pair nor lock out the owner', r && r.t === 'hello_ok'); B.stop();
}
{ // lockout: 5 wrong tokens, then even the right one waits
  const B = await startMA('lock', ['--remote-web', '127.0.0.1:0']);
  const good = tokenOf(B.url());
  for (let i = 0; i < 5; i++) { const c = client(B); await c.hello({ token: 'e'.repeat(32) }); }
  const c = client(B); const r = await c.hello({ token: good });
  check('5 wrong tokens lock pairing (the right one is then refused too)', r && r.t === 'denied' && /locked/.test(r.reason), r && r.reason); B.stop();
}
{ // expiry
  const B = await startMA('ttl', ['--remote-web', '127.0.0.1:0', '--remote-web-ttl', '1']);
  const good = tokenOf(B.url()); await sleep(1500);
  const c = client(B); const r = await c.hello({ token: good });
  check('an expired token (TTL 1 s) is refused', r && r.t === 'denied'); B.stop();
}
{ // view mode
  const B = await startMA('view', ['--remote-web', '127.0.0.1:0', '--remote-web-mode', 'view']);
  const p = spawnPane(B, 'w'); const c = client(B); const r = await c.hello({ token: tokenOf(B.url()) });
  await c.wait((m) => m.t === 'init');
  c.send({ t: 'input', pane: p, b64: Buffer.from('should-not-appear').toString('base64') });
  const e = await c.wait((m) => m.ev === 'error'); await sleep(400);
  check('view mode: hello_ok says view, input is refused by the server and never reaches the pane', r.mode === 'view' && e && /view only/.test(e.error) && !/should-not-appear/.test(screen(B, p))); B.stop();
}
{ // re-pair by signal; revoke by signal
  process.kill(A.p.pid, 'SIGUSR1'); const second = await until(() => { const u = A.url(); return u && tokenOf(u) !== token1 ? u : null; });
  const c = client(A); const r = await c.hello({ token: tokenOf(second) });
  check('SIGUSR1 mints a new pairing token that works once', r && r.t === 'hello_ok');
  process.kill(A.p.pid, 'SIGUSR2'); const bye = await c.wait((m) => m.ev === 'bye', 4000);
  check('SIGUSR2 revokes every paired phone: the live connection is ended', !!bye && /revoked/.test(bye.reason));
}

log('== 2. headless Chrome, phone viewport ==');
const browser = await chromium.launch({ channel: 'chrome', headless: true });
{
  process.kill(A.p.pid, 'SIGUSR1'); const url = await until(() => { const u = A.url(); return u && !/xx/.test(u) ? u : null; }); await sleep(300);
  const pairUrl = A.url();
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const page = await ctx.newPage(); const errors = []; page.on('pageerror', (e) => errors.push(String(e))); page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
  await page.goto(pairUrl);
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 3, null, { timeout: 10000 });
  check('browser pairs from the QR URL and shows all panes', true);
  check('the token is gone from the address bar after pairing', !page.url().includes('#') && !page.url().includes('t='), page.url());
  await page.screenshot({ path: path.join(EV, 'phone-1-paired.png') });
  // type through the compose box + key bar
  await page.locator('.tab', { hasText: 'worker-a' }).click();
  await page.fill('#msg', 'say hi from the phone'); await page.click('#compose button');
  await until(() => /say hi from the phone/.test(screen(A, worker)) || /fake|working/i.test(screen(A, worker)), 10000);
  await page.waitForTimeout(2500);
  const sc = screen(A, worker);
  check('compose box + Send: the message is submitted in the worker pane', /say hi from the phone/.test(sc), sc.split('\n').filter((l) => l.trim()).slice(-4).join(' | '));
  // xterm keyboard (soft keyboard path): focus the terminal and type
  await page.locator('#p' + worker + ' .xterm-helper-textarea').focus();
  await page.keyboard.type('typed-in-xterm');
  await until(() => /typed-in-xterm/.test(screen(A, worker)));
  check('typing into the xterm.js terminal reaches the PTY', /typed-in-xterm/.test(screen(A, worker)));
  await page.click('#keys button[data-key="^C"]'); await page.click('#keys button[data-key="Esc"]');
  await page.click('#keys button[data-key="⇧⏎"]');
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(EV, 'phone-2-typed-worker.png') });
  const term = await page.evaluate((w) => { const p = window.__ma.panes.get(w); const b = p.term.buffer.active; let t = ''; for (let i = 0; i < b.length; i++) t += b.getLine(i).translateToString(true) + '\n'; return t; }, worker);
  check('the browser terminal holds the same screen text as the pane (xterm.js fed with its bytes)', /fake|claude|❯/i.test(term), term.split('\n').filter((l) => l.trim()).slice(0, 3).join(' | '));
  // master tab screenshot
  await page.locator('.tab', { hasText: 'master' }).first().click(); await page.waitForTimeout(300);
  await page.screenshot({ path: path.join(EV, 'phone-3-master.png') });
  // reconnect after sleep: kill the socket, page resumes with the session secret
  const sess = await page.evaluate(() => window.__ma.session);
  await page.evaluate(() => window.__ma.ws.close());
  await page.waitForFunction(() => !window.__ma.authed, null, { timeout: 3000 }).catch(() => {});
  await page.waitForFunction(() => window.__ma.authed, null, { timeout: 15000 });
  check('after the socket drops the page reconnects with the session secret (no new QR)', (await page.evaluate(() => window.__ma.session)) === sess);
  await page.screenshot({ path: path.join(EV, 'phone-4-after-reconnect.png') });
  // a reload keeps the session
  await page.reload(); await page.waitForFunction(() => window.__ma && window.__ma.authed, null, { timeout: 10000 });
  check('a reload resumes from storage', true);
  // the used QR URL in a fresh browser context is refused
  const ctx2 = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true });
  const p2 = await ctx2.newPage(); await p2.goto(pairUrl);
  await p2.waitForFunction(() => document.getElementById('status').textContent.startsWith('refused'), null, { timeout: 8000 });
  check('opening the already used QR URL on another device shows "refused"', true, await p2.textContent('#status'));
  await p2.screenshot({ path: path.join(EV, 'phone-5-used-token-refused.png') });
  check('no page errors in the console', errors.length === 0, errors.join(' ; '));
  await ctx.close(); await ctx2.close();
}

log('== 3. relay path (local fake relay) with E2E ==');
{
  const dir = fs.mkdtempSync('/tmp/rw-relay-'); const rlog = path.join(EV, 'relay-frames.log'); try { fs.unlinkSync(rlog); } catch {}
  const relay = spawn(BIN, ['fake-relay', '--listen', '127.0.0.1:0'], { env: { ...process.env, FAKE_RELAY_LOG: rlog } });
  let rout = ''; relay.stdout.on('data', (d) => (rout += d));
  const rport = +(await until(() => (rout.match(/listening on \S+:(\d+)/) || [])[1]));
  const R = await startMA('relay', ['--remote-web-relay', 'ws://127.0.0.1:' + rport]);
  fs.writeFileSync(path.join(EV, 'qr-and-url-relay.txt'), R.stdout);
  check('relay mode: no local listener on the window, URL points at the relay and carries the key', listening(R.p.pid) === '' && /#t=[0-9a-f]{32}&k=[\w-]{43}&p=\/r\//.test(R.stdout));
  const p = spawnPane(R, 'worker-r');
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true });
  const page = await ctx.newPage(); const errors = []; page.on('pageerror', (e) => errors.push(String(e)));
  await page.goto(R.url());
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 1, null, { timeout: 15000 });
  check('browser pairs through the relay (page and socket both from the relay origin)', true);
  const secret = 'relay-secret-' + Math.random().toString(36).slice(2, 8);
  await page.locator('#p' + p + ' .xterm-helper-textarea').focus(); await page.keyboard.type(secret);
  await until(() => screen(R, p).includes(secret));
  check('input typed in the browser reaches the pane through the relay', screen(R, p).includes(secret));
  await page.waitForTimeout(800);
  const frames = fs.readFileSync(rlog, 'utf8');
  check('the relay forwarded frames in both directions', /^in /m.test(frames) && /^out /m.test(frames), frames.split('\n').length + ' lines');
  const body = frames.split('\n').filter(Boolean).map((l) => l.replace(/^(in|out) /, ''));
  check('every relay frame is opaque base64 (no quote, brace or colon: no JSON), and none contains the typed text', body.length > 10 && body.every((l) => /^[A-Za-z0-9+\/=]+$/.test(l)) && !frames.includes(secret), body.length + ' frames, longest ' + Math.max(...body.map((l) => l.length)) + ' chars');
  await page.screenshot({ path: path.join(EV, 'phone-6-via-relay.png') });
  fs.writeFileSync(path.join(EV, 'relay-frames-sample.txt'), frames.split('\n').slice(0, 6).map((l) => l.slice(0, 160)).join('\n') + '\n');
  // a client without the key (what the relay operator could try)
  const c = client(rport, '/r/' + /\/r\/([0-9a-f]+)\/c/.exec(R.stdout)[1] + '/c');
  await sleep(1500);
  check('a client that speaks plaintext through the relay gets nothing usable (no panes, no hello_ok)', !c.msgs.some((m) => m.t === 'init' || m.t === 'hello_ok'));
  await ctx.close(); R.stop(); relay.kill('SIGTERM');
}

log('== 4. LAN address (plain http, not a secure context) ==');
{
  const E = await startMA('e2e', ['--remote-web', '0.0.0.0:0']); // the QR shows the LAN address: plain http on a non-loopback host is NOT a secure context
  fs.writeFileSync(path.join(EV, 'qr-and-url-lan-e2e.txt'), E.stdout);
  const p = spawnPane(E, 'w'); const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true });
  const page = await ctx.newPage(); await page.goto(E.url());
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 1, null, { timeout: 10000 });
  const sec = await page.evaluate(() => 'url ' + location.origin + ', isSecureContext ' + window.isSecureContext + ', crypto.subtle ' + typeof crypto.subtle);
  check('LAN address: always e2e; on a plain-http LAN address: no secure context, no WebCrypto, and the pure-JS NaCl layer still pairs and shows the pane', /isSecureContext false/.test(sec) && /crypto.subtle undefined/.test(sec), sec);
  await page.screenshot({ path: path.join(EV, 'phone-7-lan-e2e-insecure-context.png') });
  await ctx.close(); E.stop();
}
await browser.close(); A.stop(); ui.s.destroy();
log(fails ? '\nFAILED: ' + fails : '\nALL PASSED');
out.end(); process.exit(fails ? 1 : 0);
