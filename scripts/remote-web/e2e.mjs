// End-to-end for the LAN remote: a node ws client speaking the sealed protocol to a real headless window, the standalone TUI in a PTY (tui.mjs), and headless Chrome.
// (The phone page's own screens are phone.mjs; the listener table is listeners.sh.)
// usage: node e2e.mjs <evidence-dir>
import { spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import { startMA, spawnPane, screen, chromium, until, sleep, sealer, keyOf, BIN } from './harness.mjs';
const EV = path.resolve(process.argv[2] || '.local/qa-evidence/remote-web-lan/e2e'); fs.mkdirSync(EV, { recursive: true });
const out = fs.createWriteStream(path.join(EV, 'e2e-output.txt'));
const log = (...a) => { const s = a.join(' '); console.log(s); out.write(s + '\n'); };
let fails = 0;
const check = (name, ok, extra = '') => { log((ok ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : '')); if (!ok) fails++; };

// target: a window (its port and the QR's key: everything is sealed) or a bare port (plaintext: what an outsider without the QR can do)
function client(target) {
  const port = typeof target === 'number' ? target : target.port; const cs = typeof target === 'number' || !target.key ? null : sealer(target.key);
  const ws = new WebSocket('ws://127.0.0.1:' + port + '/ws');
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
const rawGet = (port, p, headers) => new Promise((res) => { const r = http.request({ port, host: '127.0.0.1', path: p, headers, method: 'GET' }, (x) => { x.resume(); res(x.statusCode); }); r.on('upgrade', (x) => res(x.statusCode)); r.on('error', () => res(0)); r.end(); });
const listening = (pid) => { try { return execFileSync('lsof', ['-nP', '-a', '-iTCP', '-sTCP:LISTEN', '-p', String(pid)]).toString().trim(); } catch { return ''; } };
const fakeLog = (ma, name) => { try { return fs.readFileSync(path.join(ma.dir, 'fake-' + name + '.jsonl'), 'utf8'); } catch { return ''; } };

log('== 0. compiled in, off until asked ==');
{
  check('--help lists --remote-web (the feature is in the shipped binary)', /--remote-web/.test(execFileSync(BIN, ['--help']).toString()));
  const dir = fs.mkdtempSync('/tmp/rw-off-');
  const p = spawn(BIN, ['serve', '--headless', '--sock', dir + '/s.sock', '--state-file', dir + '/st.json'], { env: { ...process.env, MASTER_AGENT_DIR: dir } });
  let so = ''; p.stdout.on('data', (d) => (so += d)); p.stderr.on('data', (d) => (so += d));
  await until(() => fs.existsSync(dir + '/st.json')); await sleep(500);
  const l = listening(p.pid); fs.writeFileSync(path.join(EV, 'lsof-no-flag.txt'), l || '(no TCP listener)\n');
  check('without the flag the window opens no TCP port and prints no pairing', l === '' && !/REMOTE-WEB/.test(so));
  p.kill('SIGTERM');
}

log('== 1. the protocol, as a phone speaks it ==');
const A = await startMA('lan');
fs.writeFileSync(path.join(EV, 'headless-pairing.txt'), A.stdout);
check('the one-time URL carries the token AND the e2e key in the fragment (never sent to a server)', /#t=[0-9a-f]{32}&k=[\w-]{43}$/m.test(A.stdout));
check('it listens on exactly the chosen address, not a wildcard', /127\.0\.0\.1:\d+/.test(listening(A.p.pid)) && !/\*:\d+/.test(listening(A.p.pid)), listening(A.p.pid).split('\n').pop());
const master = spawnPane(A, 'master'); const worker = spawnPane(A, 'worker-a');
const token1 = tokenOf(A.url());
const ui = { frames: [], buf: '' }; // an attached UI client: must survive the phone
{
  const s = net.createConnection(A.sock); ui.s = s;
  s.on('data', (d) => { ui.buf += d; let i; while ((i = ui.buf.indexOf('\n')) >= 0) { const l = ui.buf.slice(0, i); ui.buf = ui.buf.slice(i + 1); try { ui.frames.push(JSON.parse(l)); } catch { /* not json */ } } });
  s.write(JSON.stringify({ id: 1, op: 'hello', proto: 1, token: A.token }) + '\n'); s.write(JSON.stringify({ id: 2, op: 'attach' }) + '\n');
  await until(() => ui.frames.find((f) => f.id === 2));
}
{ const c = client(A); const r = await c.hello({ token: 'f'.repeat(32) }); check('a wrong token is refused, and the connection is closed', r && r.t === 'denied' && !!(await c.waitClosed())); }
const web = client(A);
const ok1 = await web.hello({ token: token1, label: 'e2e phone' });
check('the right token pairs: hello_ok with a session secret, control mode, a device id', ok1.t === 'hello_ok' && ok1.session.length === 64 && ok1.mode === 'control' && ok1.device > 0);
const init = await web.wait((m) => m.t === 'init');
check('init carries both panes with a snapshot each, and the items board', init && init.panes.length === 2 && init.panes.every((p) => typeof p.snap === 'string' && p.snap.length > 0) && !!init.items);
{ const c = client(A); const r = await c.hello({ token: token1 }); check('the same token a second time is refused', r && r.t === 'denied'); }
web.send({ t: 'input', pane: worker, b64: Buffer.from('typed-from-phone-1').toString('base64') });
check('raw input reaches the PTY pane', !!(await until(() => /typed-from-phone-1/.test(screen(A, worker)))));
check('the page gets the pane echo as an out frame', !!(await web.wait((m) => m.ev === 'out' && m.pane === worker && Buffer.from(m.b64, 'base64').toString().includes('typed-from-phone'))));
web.send({ t: 'keys', pane: worker, keys: ['C-u'] });
check('a named key (C-u) clears the draft', !!(await until(() => !/typed-from-phone-1/.test(screen(A, worker)))));
web.send({ t: 'send', pane: worker, text: 'hello via guarded send' });
const sent = await web.wait((m) => m.ev === 'sent', 12000);
check('the guarded send runs, answers ok, and fake claude got the text', !!sent && sent.ok === true && /hello via guarded send/.test(fakeLog(A, 'worker-a')), JSON.stringify(sent).slice(0, 120));
{ const before = ui.frames.length; web.send({ t: 'input', pane: master, b64: Buffer.from('ui-still-attached').toString('base64') });
  await until(() => ui.frames.slice(before).some((f) => f.ev === 'out' && f.pane === master));
  check('an attached UI keeps receiving frames while the phone is on (not kicked)', ui.frames.slice(before).some((f) => f.ev === 'out' && f.pane === master) && !ui.frames.some((f) => f.ev === 'bye')); }
const w2 = spawnPane(A, 'worker-b');
check('a pane started later arrives as added, with a snapshot', !!(await web.wait((m) => m.ev === 'added' && m.pane === w2 && typeof m.snap === 'string')));
const st = await web.wait((m) => m.ev === 'state' && m.panes.length === 3);
check('state events stream (name, proc, ui, dialog_options) for every pane', st && st.panes.every((p) => p.name && p.proc && p.ui && Array.isArray(p.dialog_options)));
// the phone's own settings and the device list
web.send({ t: 'me', label: 'Renamed phone' });
const dev = await web.wait((m) => m.ev === 'devices' && m.devices.some((d) => d.label === 'Renamed phone'));
check('a phone renames itself and the device list shows it connected, with its mode and expiry', !!dev && dev.devices[0].connected === true && dev.devices[0].mode === 'control' && dev.devices[0].expires_in_s > 6 * 86400, JSON.stringify(dev && dev.devices[0]));
// the dialog: choices on the state, an answer by choice, a stale answer refused
{
  const pp = spawnPane(A, 'perm', { FAKE_MODE: 'permission' });
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === pp)?.ui === 'idle', 10000);
  const sr = A.ctl({ op: 'send', pane: pp, text: 'push it' });
  const dlg = await web.wait((m) => m.ev === 'state' && m.panes.some((p) => p.pane === pp && p.ui === 'permission' && p.dialog_options.length === 4), 12000);
  const s = dlg && dlg.panes.find((p) => p.pane === pp);
  if (!s) throw new Error('no permission state: send said ' + JSON.stringify(sr) + '; ' + JSON.stringify(web.msgs.filter((m) => m.ev === 'state').slice(-1)).slice(0, 400));
  check('a permission dialog reaches the phone with its four choices and the cursor on the first', !!s && sr.ok && s.dialog_options[0].cursor === true && s.dialog_options[3].text === 'No', s && JSON.stringify(s.dialog_options.map((o) => o.n + ':' + o.text.slice(0, 14))));
  web.send({ t: 'answer', pane: pp, title: s.dialog_title, choice: 1, text: 'No such option' });
  const bad = await web.wait((m) => m.ev === 'answered' && m.ok === false);
  check('an answer for a screen the phone did not see is refused and types nothing', bad && bad.code === 'dialog' && !/"choice"/.test(fakeLog(A, 'perm')), JSON.stringify(bad));
  web.send({ t: 'answer', pane: pp, title: s.dialog_title, choice: 2, text: s.dialog_options[2].text });
  const good = await web.wait((m) => m.ev === 'answered' && m.ok === true);
  await until(() => /"dialog": "permission", "choice": 3/.test(fakeLog(A, 'perm')));
  check('answering choice 3 moves the highlight and confirms: fake claude logged choice 3', !!good && /"dialog": "permission", "choice": 3/.test(fakeLog(A, 'perm')), fakeLog(A, 'perm').split('\n').filter((l) => /choice/.test(l)).join(' '));
}
// the chat from a transcript
{
  const tpath = path.join(A.dir, 'chat.jsonl');
  const cp = spawnPane(A, 'chat', { FAKE_TOOLS: '1', FAKE_TRANSCRIPT: tpath });
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === cp)?.ui === 'idle', 10000);
  web.send({ t: 'feed', pane: cp });
  check('a worker without a known transcript answers feed with none', !!(await web.wait((m) => m.ev === 'feed' && m.pane === cp && m.none === true)));
  A.ctl({ op: 'hook', pane: cp, event: 'SessionStart', payload: { session_id: 'e2e', transcript_path: tpath } });
  const sr2 = A.ctl({ op: 'send', pane: cp, text: 'list the sources' });
  if (!sr2.ok) log('send to chat pane: ' + JSON.stringify(sr2));
  await until(() => fs.existsSync(tpath) && /end_turn/.test(fs.readFileSync(tpath, 'utf8')), 15000);
  web.send({ t: 'feed', pane: cp });
  const f = await web.wait((m) => m.ev === 'feed' && m.pane === cp && m.items);
  const kinds = f.items.map((i) => i.k).join(',');
  check('feed gives the turn: user, claude, tool, result, answer', kinds === 'user,assistant,tool,result,assistant', kinds);
  check('the tool result had a token in it: redacted before it leaves the Mac', !JSON.stringify(f).includes('ghp_') && /\[redacted\]/.test(JSON.stringify(f)));
  const nFeed = () => web.msgs.filter((m) => m.ev === 'feed' && m.pane === cp).length, n0 = nFeed();
  web.send({ t: 'feed', pane: cp, after: f.offset });
  web.send({ t: 'ping', ts: 1 }); await web.wait((m) => m.ev === 'pong'); await sleep(200); // the ping is answered after the feed was handled
  check('a phone that is up to date gets no answer', nFeed() === n0);
}
// pictures attached to a message
{
  const IMGS = path.join(A.dir, 'remote-images'), listImgs = () => (fs.existsSync(IMGS) ? fs.readdirSync(IMGS) : []);
  const pngBytes = (n = 64) => Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]), Buffer.from('IHDR'), Buffer.from([0, 0, 0, 7, 0, 0, 0, 5, 8, 2, 0, 0, 0]), Buffer.alloc(n, 9)]);
  const b64 = (b) => Buffer.from(b).toString('base64');
  const ip = spawnPane(A, 'pics', { FAKE_IMAGES: '1' });
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === ip)?.ui === 'idle', 10000);
  const sentFor = async (pane, text, images) => { const n = web.msgs.length; web.send({ t: 'send', pane, text, images }); return web.wait((m) => m.ev === 'sent' && m.pane === pane && web.msgs.indexOf(m) >= n, 15000); };
  const png = pngBytes();
  const s1 = await sentFor(ip, 'describe this', [b64(png)]);
  const line = () => fakeLog(A, 'pics').split('\n').filter(Boolean).map((l) => JSON.parse(l)).find((e) => e.images);
  const got = await until(line, 8000);
  check('a picture sent with words: the guarded send answers ok and the pane gets the words and the saved path', !!s1 && s1.ok === true && s1.images === 1 && !!got && /^describe this\n\n\/.*remote-images\/[0-9a-f]{32}\.png$/.test(got.text), got && JSON.stringify(got.text));
  const f = got && got.images[0];
  check('the saved file is exactly the bytes the page sent, private (0600) in a private folder (0700), with a name the Mac made', !!f && fs.readFileSync(f.path).equals(png) && f.mode === '0o600' && (fs.statSync(IMGS).mode & 0o777) === 0o700 && /^[0-9a-f]{32}\.png$/.test(path.basename(f.path)), f && f.mode + ' ' + path.basename(f.path));
  check('fake claude read it from the path and got a png of the size the bytes say (7x5)', !!f && f.kind === 'png' && f.size.join('x') === '7x5' && f.bytes === png.length, f && JSON.stringify(f));
  // a picture alone is a message too
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === ip)?.ui === 'idle', 10000);
  const s2 = await sentFor(ip, '', [b64(png)]);
  check('a picture with no words is a message of one path', !!s2 && s2.ok === true && fakeLog(A, 'pics').split('\n').filter(Boolean).map((l) => JSON.parse(l)).some((e) => e.images && /^\/.*\.png$/.test(e.text)));
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === ip)?.ui === 'idle', 10000);
  // refusals: nothing is typed, nothing is saved
  const before = listImgs().length, logBefore = fakeLog(A, 'pics');
  const html = b64('<html><script>alert(1)</script></html>'), heic = b64(Buffer.concat([Buffer.from([0, 0, 0, 0x18]), Buffer.from('ftypheic'), Buffer.alloc(32)]));
  const refuse = async (what, images, re, text = 'x') => { const r = await sentFor(ip, text, images); check('refused: ' + what, !!r && r.ok === false && r.code === 'image' && re.test(r.error), r && r.error); };
  await refuse('html under a picture name', [b64(png), html], /image 2: not a PNG, JPEG, WebP or GIF/);
  await refuse('a HEIC photo, with what to do instead', [heic], /HEIC.*JPEG/);
  await refuse('five pictures', Array(5).fill(b64(png)), /at most 4/);
  await refuse('a picture over 5 MB', [b64(Buffer.concat([png, Buffer.alloc(5 * 1024 * 1024)]))], /over 5 MB/);
  await refuse('3 pictures of 2.9 MB are over 8 MB together', Array(3).fill(b64(Buffer.concat([png, Buffer.alloc(2.9 * 1024 * 1024)]))), /8 MB together/);
  await refuse('bytes that are not base64', ['%%%'], /not valid image data/);
  check('none of the refused messages saved a file or typed anything', listImgs().length === before && fakeLog(A, 'pics') === logBefore, listImgs().length + ' files');
  // the guard: a busy pane, a dialog, a draft on the Mac: refused, and no file is left behind
  const busy = spawnPane(A, 'pics-busy', { FAKE_IMAGES: '1', FAKE_WORK_S: '600' });
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === busy)?.ui === 'idle', 10000);
  A.ctl({ op: 'send', pane: busy, text: 'work' }); await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === busy)?.ui === 'busy', 10000);
  const n0 = listImgs().length;
  const rb = await sentFor(busy, 'look', [b64(png)]);
  check('a busy pane refuses the message (busy) and no file is left behind', !!rb && rb.ok === false && rb.code === 'busy' && listImgs().length === n0, rb && rb.code + ' files ' + listImgs().length);
  const dl = spawnPane(A, 'pics-dialog', { FAKE_IMAGES: '1', FAKE_MODE: 'trust' });
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === dl)?.ui === 'trust', 10000);
  const rd = await sentFor(dl, 'look', [b64(png)]);
  check('a pane at a dialog refuses the message (trust) and no file is left behind', !!rd && rd.ok === false && (rd.code === 'trust' || rd.code === 'dialog') && listImgs().length === n0, rd && rd.code + ' files ' + listImgs().length);
  web.send({ t: 'input', pane: ip, b64: b64('half typed on the Mac') });
  await until(() => /half typed on the Mac/.test(screen(A, ip)), 5000); await sleep(400);
  const rt = await sentFor(ip, 'look', [b64(png)]);
  check('text typed on the Mac refuses the message (draft) and no file is left behind', !!rt && rt.ok === false && rt.code === 'draft' && listImgs().length === n0, rt && rt.code + ' files ' + listImgs().length);
  web.send({ t: 'keys', pane: ip, keys: ['C-u'] });
  // a client cannot choose the name or the folder: extra fields are ignored, a path in a name never reaches the disk
  const s3 = await (async () => { await until(() => !/half typed/.test(screen(A, ip)), 5000); const n = web.msgs.length; web.send({ t: 'send', pane: ip, text: 'sneaky', images: [{ name: '../../../tmp/evil.png', type: 'image/png', b64: b64(png) }] }); return web.wait((m) => m.ev === 'sent' && web.msgs.indexOf(m) >= n); })();
  check('an image given as an object with a file name is refused: only the bytes count, a name is never used', !!s3 && s3.ok === false && s3.code === 'image' && !fs.existsSync('/tmp/evil.png'));
  // a message of image size needs the paired control phone; the same 6 MB from a phone that only views ends its connection, as does one from a socket that has not paired
  const big = Buffer.concat([png, Buffer.alloc(3 * 1024 * 1024, 5)]);
  await until(() => A.ctl({ op: 'list' }).panes.find((p) => p.pane === ip)?.ui === 'idle', 10000);
  const t0 = Date.now(), s4 = await sentFor(ip, 'a 3 MB picture', [b64(big)]);
  check('a 3 MB picture passes the sealed channel in one message and is saved whole', !!s4 && s4.ok === true && !!(await until(() => { const l = fakeLog(A, 'pics').split('\n').filter(Boolean).map((x) => JSON.parse(x)).filter((e) => e.images); return l.length && l[l.length - 1].images[0].bytes === big.length; }, 8000)), (Date.now() - t0) + ' ms');
}
// resume, logout
{ const c = client(A); const r = await c.hello({ session: ok1.session }); check('a new connection resumes with the session secret (no token, no new secret)', r && r.t === 'hello_ok' && !r.session);
  const c2 = client(A); const r2 = await c2.hello({ session: 'a'.repeat(64) }); check('a wrong session secret is refused', r2 && r2.t === 'denied'); c.ws.close(); }
{ const c = client(A); const r = await c.hello({ session: ok1.session }); c.send({ t: 'logout' }); await c.waitClosed();
  const c2 = client(A); const r2 = await c2.hello({ session: ok1.session });
  check('logout revokes that phone for good (its session no longer resumes)', r.t === 'hello_ok' && r2.t === 'denied'); }
check('a WebSocket from another origin is refused (403)', (await rawGet(A.port, '/ws', { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'dGhlIHNhbXBsZSBub25jZQ==', Origin: 'http://evil.example' })) === 403);
check('a request with a DNS-name Host is refused (421, rebinding)', (await rawGet(A.port, '/', { Host: 'rebind.attacker.net' })) === 421);
check('GET / serves the page (200); an unknown path is 404', (await rawGet(A.port, '/', {})) === 200 && (await rawGet(A.port, '/etc/passwd', {})) === 404);
{ const r = await new Promise((res) => http.get({ port: A.port, host: '127.0.0.1', path: '/' }, (x) => { x.resume(); res(x.headers['content-security-policy']); }));
  check('the page comes with a strict CSP (default-src none, own scripts only, no framing)', /default-src 'none'/.test(r) && /script-src 'self'/.test(r) && /frame-ancestors 'none'/.test(r), r); }
{ const c = client(A); await c.wait((m) => m.t === 'challenge'); check('a connection that never says hello is closed', !!(await c.waitClosed(8000))); }
{ const B = await startMA('junk'); const good = tokenOf(B.url());
  for (let i = 0; i < 8; i++) { const c = client(B.port); await sleep(60); c.ws.send(JSON.stringify({ t: 'hello', c: 'x', token: 'e'.repeat(32) })); await sleep(30); }
  const c = client(B); const r = await c.hello({ token: good });
  check('8 plaintext junk hellos (an outsider without the key) neither pair nor lock out the owner', r && r.t === 'hello_ok'); B.stop(); }
{ const B = await startMA('lock'); const good = tokenOf(B.url());
  for (let i = 0; i < 5; i++) { const c = client(B); await c.hello({ token: 'e'.repeat(32) }); }
  const c = client(B); const r = await c.hello({ token: good });
  check('5 wrong tokens lock pairing (the right one is then refused too)', r && r.t === 'denied' && /locked/.test(r.reason), r && r.reason); B.stop(); }
{ const B = await startMA('ttl', ['--remote-web-ttl', '1']); const good = tokenOf(B.url()); await sleep(1500);
  const c = client(B); const r = await c.hello({ token: good }); check('an expired token is refused', r && r.t === 'denied'); B.stop(); }
{ const B = await startMA('view', ['--remote-web-mode', 'view']); const p = spawnPane(B, 'w'); const c = client(B); const r = await c.hello({ token: tokenOf(B.url()) });
  await c.wait((m) => m.t === 'init');
  c.send({ t: 'input', pane: p, b64: Buffer.from('should-not-appear').toString('base64') });
  c.send({ t: 'answer', pane: p, title: 'x', choice: 0, text: 'x' });
  await c.wait((m) => m.ev === 'error'); await sleep(400);
  const errs = c.msgs.filter((m) => m.ev === 'error');
  check('view mode: input and answer are both refused by the server and never reach the pane', r.mode === 'view' && errs.length === 2 && errs.every((e) => /view only/.test(e.error)) && !/should-not-appear/.test(screen(B, p)), errs.map((e) => e.for).join(','));
  c.send({ t: 'feed', pane: p }); check('view mode may still read the feed', !!(await c.wait((m) => m.ev === 'feed')));
  { const n = c.msgs.length; c.send({ t: 'send', pane: p, text: 'look', images: [Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]).toString('base64')] });
    const e = await c.wait((m) => m.ev === 'error' && m.for === 'send' && c.msgs.indexOf(m) >= n);
    check('view mode: a message with a picture is refused by the server (view only), nothing is saved', !!e && /view only/.test(e.error) && !fs.existsSync(path.join(B.dir, 'remote-images')), e && e.error); }
  { c.send({ t: 'ping', ts: 1, pad: 'x'.repeat(300 * 1024) }); check('view mode: a frame over 256 KB ends the connection (the bigger frame is for control only)', !!(await c.waitClosed(5000))); }
  c.send({ t: 'me', mode: 'control' }); await sleep(300);
  c.send({ t: 'input', pane: p, b64: Buffer.from('still-not').toString('base64') }); await sleep(400);
  check('a phone cannot raise itself from view to control', !/still-not/.test(screen(B, p))); B.stop(); }

log('== 2. headless Chrome as a phone ==');
const browser = await chromium.launch({ channel: 'chrome', headless: true });
{
  const C = await startMA('chrome'); spawnPane(C, 'w1');
  const pairUrl = C.url();
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const page = await ctx.newPage(); const errors = []; page.on('pageerror', (e) => errors.push(String(e))); page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
  await page.goto(pairUrl);
  await page.waitForSelector('#pair input[type=radio], #pair .btn');
  await page.click('#pair .btn.primary');
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 1, null, { timeout: 10000 });
  check('the browser pairs from the QR URL and shows the worker', true);
  check('the token and key are gone from the address bar after pairing', !page.url().includes('#t=') && !page.url().includes('k='), page.url());
  const sess = await page.evaluate(() => window.__ma.session);
  await page.evaluate(() => window.__ma.ws.close());
  await page.waitForFunction(() => window.__ma.authed, null, { timeout: 15000 });
  check('after the socket drops the page reconnects with its session secret (no new QR)', (await page.evaluate(() => window.__ma.session)) === sess);
  await page.reload(); await page.waitForFunction(() => window.__ma && window.__ma.authed, null, { timeout: 10000 });
  check('a reload resumes from storage', true);
  await page.screenshot({ path: path.join(EV, 'chrome-paired.png') });
  const ctx2 = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true }); const p2 = await ctx2.newPage(); await p2.goto(pairUrl);
  await p2.waitForSelector('#pair .btn.primary').catch(() => {});
  await p2.click('#pair .btn.primary').catch(() => {});
  await p2.waitForFunction(() => /does not work/.test(document.getElementById('pair').textContent), null, { timeout: 8000 });
  check('the already used QR URL on another device is refused with an explanation', true);
  check('no console errors or page errors', errors.length === 0, errors.join(' ; '));
  await ctx.close(); await ctx2.close(); C.stop();
}
{ // the LAN address the QR really carries: plain http on a non-loopback host is not a secure context, so the pure-JS NaCl layer is what runs
  const dir = fs.mkdtempSync('/tmp/rw-lanaddr-'); const sock = dir + '/s.sock', state = dir + '/st.json';
  const p = spawn(BIN, ['serve', '--headless', '--sock', sock, '--state-file', state, '--remote-web'], { env: { ...process.env, MASTER_AGENT_DIR: dir } });
  let so = ''; p.stdout.on('data', (d) => (so += d)); p.stderr.on('data', (d) => (so += d));
  await until(() => /REMOTE-WEB pairing/.test(so) || /remote-web:/.test(so), 8000);
  fs.writeFileSync(path.join(EV, 'lan-address.txt'), so + '\n' + listening(p.pid) + '\n');
  const url = (so.match(/REMOTE-WEB pairing[^:]*: (http\S+)/) || [])[1];
  if (!url) { check('--remote-web alone picks this Mac\'s LAN address', false, so.trim().slice(0, 200)); } else {
    check('--remote-web alone listens on this Mac\'s private LAN address, never *', /^http:\/\/(192\.168|10\.|172\.(1[6-9]|2\d|3[01]))\./.test(url) && !/\*:\d+/.test(listening(p.pid)), url.replace(/#.*/, '') + ' | ' + listening(p.pid).split('\n').pop());
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true }); const page = await ctx.newPage(); await page.goto(url);
    await page.click('#pair .btn.primary').catch(() => {});
    await page.waitForFunction(() => window.__ma && window.__ma.authed, null, { timeout: 10000 });
    const sec = await page.evaluate(() => 'origin ' + location.origin + ', isSecureContext ' + window.isSecureContext + ', crypto.subtle ' + typeof crypto.subtle);
    check('over the LAN address (not a secure context, no WebCrypto) the e2e layer still pairs and shows the page', /isSecureContext false/.test(sec) && /crypto.subtle undefined/.test(sec), sec);
    await page.screenshot({ path: path.join(EV, 'chrome-lan-address.png') }); await ctx.close();
  }
  p.kill('SIGTERM');
}
await browser.close(); A.stop(); ui.s.destroy();
log(fails ? '\nFAILED: ' + fails : '\nALL PASSED');
out.end(); process.exit(fails ? 1 : 0);
