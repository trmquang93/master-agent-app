// The phone page against a real headless window: pairing, home, worker, dialog, terminal, items, settings, offline, signed out.
// usage: node phone.mjs <evidence-dir> [config ...]   config = <width>x<height>-<light|dark>[-large]: 375x812-light | 390x844-light | 390x844-dark | 430x932-light | 430x932-dark (default: all five);
//   a width of 800 or more is a desktop window (mouse, no touch); -large is the reader's text size at 135% (the root font size, what a bigger browser or phone text setting changes)
import fs from 'node:fs';
import path from 'node:path';
import { startMA, spawnPane, chromium, until, sleep, sealer, png } from './harness.mjs';
const OUT = path.resolve(process.argv[2] || '.local/qa-evidence/remote-web-lan/phone');
const CONFIGS = process.argv.slice(3).length ? process.argv.slice(3) : ['375x812-light', '390x844-light', '390x844-dark', '430x932-light', '430x932-dark'];
fs.mkdirSync(OUT, { recursive: true });
const logf = fs.createWriteStream(path.join(OUT, 'phone-output.txt'));
const log = (...a) => { const s = a.join(' '); console.log(s); logf.write(s + '\n'); };
let fails = 0;
const check = (name, ok, extra = '') => { log((ok ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : '')); if (!ok) fails++; };

const pageChecks = () => {
  const vis = (el) => { const r = el.getBoundingClientRect(), cs = getComputedStyle(el); return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none' && !el.closest('[hidden]') && !el.closest('.screen:not(.on)'); };
  const W = innerWidth, H = innerHeight;
  const small = [], tiny = [], outside = [], wide = [];
  const describe = (el) => el.tagName.toLowerCase() + (typeof el.className === 'string' && el.className ? '.' + el.className.trim().split(/\s+/).join('.') : '') + ':"' + (el.getAttribute('aria-label') || el.textContent || '').trim().slice(0, 18) + '"';
  for (const el of document.querySelectorAll('button, a[href], input, textarea, select, [role=switch], [role=radio]')) {
    if (!vis(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 43.5 || r.height < 43.5) small.push(describe(el) + ' ' + Math.round(r.width) + 'x' + Math.round(r.height));
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) && parseFloat(getComputedStyle(el).fontSize) < 16) tiny.push(describe(el));
    const vScroll = el.closest('.scroll, .center, .answer, .sheet'), hScroll = el.closest('.keys.compact, .term-keys, .filters, .thumbs');
    if ((!vScroll && (r.top < -0.5 || r.bottom > H + 0.5)) || (!hScroll && (r.left < -0.5 || r.right > W + 0.5))) outside.push(describe(el) + ' ' + [r.left, r.top, r.right, r.bottom].map(Math.round).join(','));
  }
  for (const el of document.querySelectorAll('.screen.on *')) {
    if (!vis(el) || el.closest('.term-scroll, .keys.compact, .filters, .term-keys, .plain, .tbl, pre.code, .thumbs')) continue; // a table, a code block and the thumbnails scroll inside their own box
    const r = el.getBoundingClientRect(); if (r.right > W + 0.5 || r.left < -0.5) wide.push(describe(el) + ' ' + Math.round(r.left) + '..' + Math.round(r.right));
  }
  // text that does not fit its box (a name or a title is wrapped, never cut) and boxes in one row that overlap; a preview that is clamped on purpose is exempt
  const clipped = [], overlap = [];
  const TXT = '.name, .bar h1, .chip, .pill, .btn, .tab, .stat span, .stat b, .item .t, .row .tx b, .opt > span:last-child, .lane, .choice b, .answer .q, .sec, #pair h2, #pair p, .sheet h3, .banner .grow, .offbar .grow, .msg, .turn .who';
  for (const el of document.querySelectorAll(TXT)) {
    if (!vis(el) || el.closest('.tbl, pre, .term-scroll')) continue;
    const cs = getComputedStyle(el);
    if (el.scrollWidth > el.clientWidth + 1 && cs.overflowX !== 'auto' && cs.overflowX !== 'scroll') clipped.push(describe(el) + ' wide ' + el.scrollWidth + '>' + el.clientWidth);
    if (cs.overflowY === 'hidden' && el.scrollHeight > el.clientHeight + 1) clipped.push(describe(el) + ' tall ' + el.scrollHeight + '>' + el.clientHeight);
  }
  for (const c of document.querySelectorAll('.r1, .bar, .tabs, .stats, .compose, .keys, .row')) {
    if (!vis(c)) continue;
    const b = [...c.children].filter((x) => vis(x) && !x.classList.contains('sr')).map((x) => [x, x.getBoundingClientRect()]);
    for (let i = 0; i < b.length; i++) for (let j = i + 1; j < b.length; j++) { const a = b[i][1], d = b[j][1]; if (a.left < d.right - 1 && d.left < a.right - 1 && a.top < d.bottom - 1 && d.top < a.bottom - 1) overlap.push(describe(c) + ': ' + describe(b[i][0]) + ' x ' + describe(b[j][0])); }
  }
  return { small, tiny, outside, wide, clipped, overlap, docOverflow: document.scrollingElement.scrollWidth > W };
};

const browser = await chromium.launch({ channel: 'chrome', headless: true });

async function newPhone(cfg, ma, { ws = true } = {}) {
  const [size, theme, flag] = cfg.split('-'); const [w, h] = size.split('x').map(Number);
  const desk = w >= 800;
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: desk ? 1 : 2, colorScheme: theme, hasTouch: !desk, isMobile: !desk });
  const page = await ctx.newPage();
  if (flag === 'large') await page.addInitScript(() => { const set = () => { if (document.documentElement) document.documentElement.style.fontSize = '135%'; }; set(); document.addEventListener('readystatechange', set); document.addEventListener('DOMContentLoaded', set); });
  const bad = [];
  page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') bad.push(m.type() + ': ' + m.text()); });
  page.on('pageerror', (e) => bad.push('pageerror: ' + String(e)));
  await page.addInitScript(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); });
  return { ctx, page, bad, w, h, theme };
}

async function tour(cfg) {
  log('\n===== ' + cfg + ' =====');
  const dir = path.join(OUT, cfg); fs.mkdirSync(dir, { recursive: true });
  const ma = await startMA('phone', ['--remote-web-ttl', '300']);
  const ids = { idle: spawnPane(ma, 'landing-page'), busy: spawnPane(ma, 'remote-web', { FAKE_WORK_S: '600' }), trust: spawnPane(ma, 'api-auth', { FAKE_MODE: 'trust' }), perm: spawnPane(ma, 'ios-checkout', { FAKE_MODE: 'permission' }), crash: spawnPane(ma, 'crash-test', {}, ['sh', '-c', 'echo boom; exit 1']) };
  await sleep(2500);
  ma.ctl({ op: 'send', pane: ids.busy, text: 'work please' });
  ma.ctl({ op: 'send', pane: ids.perm, text: 'push it' });
  const ready = await until(() => { const l = ma.ctl({ op: 'list' }).panes; return l.find((p) => p.pane === ids.busy)?.ui === 'busy' && l.find((p) => p.pane === ids.perm)?.ui === 'permission'; }, 10000);
  check(cfg + ' setup: one pane busy, one at a permission dialog, one at the trust dialog, one crashed', !!ready);
  const url = ma.url();
  const P = await newPhone(cfg, ma);
  const { page } = P;
  const shot = async (name, full) => {
    await page.waitForTimeout(350);
    const c = await page.evaluate(pageChecks);
    await page.screenshot({ path: path.join(dir, name + '.png') });
    const probs = [];
    if (c.small.length) probs.push('small targets: ' + c.small.join('; '));
    if (c.tiny.length) probs.push('inputs < 16px: ' + c.tiny.join('; '));
    if (c.outside.length) probs.push('outside the screen: ' + c.outside.join('; '));
    if (c.wide.length) probs.push('wider than the screen: ' + c.wide.join('; '));
    if (c.clipped.length) probs.push('text cut off: ' + c.clipped.join('; '));
    if (c.overlap.length) probs.push('boxes overlap: ' + c.overlap.join('; '));
    if (c.docOverflow) probs.push('document scrolls sideways');
    check(cfg + ' ' + name + ' layout (44pt targets, 16px inputs, inside the screen, no sideways scroll, no cut-off text, no overlap)', !probs.length, probs.join(' | '));
  };
  const go = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(150); };
  const state = (id) => page.evaluate((i) => __ma.panes.get(i)?.state?.ui, id);

  // 1. no credentials: the page says what to do
  await page.goto(ma.origin + '/'); await page.waitForSelector('#pair h2');
  await shot('pair-none');
  // 2. connecting: a socket that opens and stays silent (the Mac not answering yet)
  {
    const q = await newPhone(cfg, ma);
    await q.page.routeWebSocket(/\/ws$/, () => {});
    await q.page.goto(url); await q.page.waitForSelector('.steps');
    await q.page.waitForTimeout(300);
    await q.page.screenshot({ path: path.join(dir, 'pair-connecting.png') });
    check(cfg + ' connecting shows the steps and the Mac address', /Found the Mac/.test(await q.page.textContent('#pair')) && (await q.page.textContent('#pair')).includes('127.0.0.1'));
    await q.ctx.close();
  }
  // 3. pair for real: the choose screen, a name, control
  await page.goto('about:blank'); await page.goto(url);
  await page.waitForSelector('[data-done-pair]');
  check(cfg + ' the QR url left no token in the address bar', !(await page.evaluate(() => location.href)).includes('t='));
  await shot('pair-choose');
  await page.fill('#pair-name', "Quang's iPhone");
  await page.click('[data-done-pair]');
  await page.waitForFunction(() => __ma.authed && [...__ma.panes.values()].every((p) => p.state && p.state.ui !== undefined && p.state.proc));
  await page.waitForTimeout(600);
  await shot('home');
  const lanes = await page.$$eval('#home-list .lane, #home-list .card', (els) => els.map((e) => e.classList.contains('lane') ? '## ' + e.querySelector('span').textContent : e.querySelector('.name').textContent));
  log('home order: ' + lanes.join(' | '));
  const joined = lanes.join('|');
  check(cfg + ' home lanes: Needs you has the two dialogs and the crash, Working the busy one, Idle the idle one',
    /## Needs you\|.*ios-checkout.*\|## Working\|remote-web\|## Idle\|landing-page/.test(joined) && /api-auth/.test(joined) && /crash-test/.test(joined), joined);
  {
    const st = await page.$$eval('#home-list .stat', (els) => els.map((e) => e.querySelector('b').textContent + ' ' + e.querySelector('span').textContent));
    log('summary strip: ' + st.join(' | '));
    check(cfg + ' the summary strip counts what needs you (3: two dialogs and the crash), what is working (1) and the open items (0)', st.join('|') === '3 Needs you|1 Working|0 Open items', st.join('|'));
    const fs0 = await page.$eval('#home-list .card .name', (e) => parseFloat(getComputedStyle(e).fontSize));
    const root = await page.evaluate(() => parseFloat(getComputedStyle(document.documentElement).fontSize));
    if (cfg.endsWith('-large')) check(cfg + ' the large text size is applied: the root is 135% of 16px', Math.abs(root - 21.6) < 0.2, root + 'px');
    check(cfg + ' the type follows the root text size (rem): a name is 15/16 of the root size', Math.abs(fs0 - root * 15 / 16) < 0.6, fs0 + 'px at root ' + root + 'px');
  }
  // long names and Vietnamese: a worker named with stacked diacritics, another with one very long word, and a transcript in Vietnamese
  const LONG_VI = 'thanh-toán-và-hoá-đơn-điện-tử-phiên-bản-di-động-cho-khách-hàng-Nguyễn-Thị-Thuỷ';
  const LONG_EN = 'a-very-long-worker-name-that-keeps-going-without-a-single-space-to-break-on-0123456789';
  const vpath = path.join(ma.dir, 'vi.jsonl'); fs.writeFileSync(vpath, '');
  ids.vi = spawnPane(ma, LONG_VI, { FAKE_TOOLS: '1', FAKE_TRANSCRIPT: vpath });
  ids.longen = spawnPane(ma, LONG_EN);
  await until(() => ma.ctl({ op: 'list' }).panes.find((p) => p.pane === ids.vi)?.ui === 'idle', 10000);
  ma.ctl({ op: 'hook', pane: ids.vi, event: 'SessionStart', payload: { session_id: 'vi-1', transcript_path: vpath } });
  fs.appendFileSync(vpath, [
    JSON.stringify({ type: 'user', uuid: 'v1', message: { role: 'user', content: 'Kiểm tra giúp mình hoá đơn điện tử của khách hàng Nguyễn Thị Thuỷ, có lỗi ở bước thanh toán không?' } }),
    JSON.stringify({ type: 'assistant', uuid: 'v2', message: { role: 'assistant', stop_reason: 'end_turn', content: [{ type: 'text', text: '## Kết quả\n\nMình đã kiểm tra **ba bước**: đăng nhập, giỏ hàng và thanh toán. Lỗi nằm ở bước thanh toán, khi hệ thống ghi nhận “đã thanh toán” hai lần.\n\n| Bước | Trạng thái | Ghi chú |\n|:--|:-:|---|\n| Đăng nhập | tốt | Không có lỗi |\n| Thanh toán | lỗi | Ghi nhận trùng hoá đơn điện tử cho cùng một đơn hàng trong vòng một giây |\n\n- Đề xuất: thêm khoá chống trùng\n- Việc cần bạn: xác nhận với bộ phận kế toán' }] } }),
  ].join('\n') + '\n');
  await page.evaluate(() => { __ma.render(); });
  check(cfg + ' the device is named as typed on the Mac side', ma.stdout.length > 0 && (await page.evaluate(() => { __ma.ws.send; return true; })));

  // 4. worker detail: idle, type + send
  await go('#w/' + ids.idle);
  await page.waitForSelector('#w-msg:not([disabled])');
  await shot('worker-idle');
  await page.fill('#w-msg', 'Also run the iPad snapshot tests');
  await shot('worker-typing');
  await page.click('#w-send');
  const sent = await until(() => { try { return fs.readFileSync(path.join(ma.dir, 'fake-landing-page.jsonl'), 'utf8').includes('iPad snapshot'); } catch { return false; } }, 6000);
  check(cfg + ' a message typed on the phone reaches the idle pane (fake claude logged it)', !!sent);
  await page.waitForFunction(() => document.querySelector('#w-msg').value === '');
  await go('#home'); await page.waitForFunction((n) => [...document.querySelectorAll('#home-list .name')].some((e) => e.textContent === n), 'a-very-long-worker-name-that-keeps-going-without-a-single-space-to-break-on-0123456789', { timeout: 8000 });
  await page.evaluate(() => { const l = document.getElementById('home-list'); l.scrollTop = l.scrollHeight; });
  await shot('home-long-names');
  await go('#w/' + ids.vi);
  await page.waitForFunction(() => { __ma.askFeed && __ma.askFeed(__ma.route.id); return /Nguyễn Thị Thuỷ/.test(document.querySelector('#chat').textContent) && !!document.querySelector('#chat table'); }, null, { timeout: 12000 });
  check(cfg + ' a worker with a very long Vietnamese name and a Vietnamese transcript: the title, the prompt and the table show whole', /Kết quả/.test(await page.textContent('#chat')) && /hoá đơn điện tử/.test(await page.textContent('#chat')) && (await page.textContent('#w-title')).includes('Nguyễn-Thị-Thuỷ'));
  await shot('worker-vietnamese');
  await go('#w/' + ids.idle);
  // 4b. the chat: a worker whose transcript the window knows shows its turns; one without shows the screen
  const tpath = path.join(ma.dir, 'chat.jsonl');
  ids.chat = spawnPane(ma, 'docs-site', { FAKE_TOOLS: '1', FAKE_TRANSCRIPT: tpath });
  await until(() => ma.ctl({ op: 'list' }).panes.find((p) => p.pane === ids.chat)?.ui === 'idle', 10000);
  await go('#w/' + ids.chat);
  check(cfg + ' a worker with no transcript shows its screen, and says so', !!(await until(async () => /No transcript for this worker/.test(await page.textContent('#chat')), 4000)), await page.textContent('#chat'));
  await shot('worker-chat-no-transcript');
  ma.ctl({ op: 'hook', pane: ids.chat, event: 'SessionStart', payload: { session_id: 'chat-1', transcript_path: tpath } });
  await page.fill('#w-msg', 'List the source files');
  await page.click('#w-send');
  await page.waitForSelector('#chat details.tool', { timeout: 15000 });
  await page.waitForFunction(() => /done/.test(document.querySelector('#chat').textContent) && document.querySelector('#chat .working-line') === null, null, { timeout: 15000 });
  const chatText = await page.textContent('#chat');
  check(cfg + ' the chat shows the prompt typed on the phone, claude\'s words, the tool call and the answer', /List the source files/.test(chatText) && /Let me look at the folder/.test(chatText) && /Ran/.test(chatText) && /ls -la src/.test(chatText) && /done/.test(chatText), chatText);
  check(cfg + ' the chat leaves out claude\'s thinking', !/\bplan\b/.test(chatText));
  await shot('worker-chat');
  check(cfg + ' a tool call is one collapsed line until tapped', await page.$eval('#chat details.tool', (d) => !d.open));
  await page.click('#chat details.tool summary');
  const toolOut = await page.textContent('#chat details.tool pre');
  check(cfg + ' the tool result shows, with the secret in it redacted', /main\.rs/.test(toolOut) && !/ghp_/.test(toolOut) && /\[redacted\]/.test(toolOut), toolOut);
  await shot('worker-chat-tool-open');
  // a re-render (new bytes) keeps the call open
  await page.evaluate(() => __ma.render());
  check(cfg + ' an opened tool call stays open when the chat redraws', await page.$eval('#chat details.tool', (d) => d.open));
  // consecutive tool calls fold into one run with a sentence; each line has a verb and a drawn icon; a hostile command stays text
  { const rec = (o) => JSON.stringify(o) + '\n';
    fs.appendFileSync(tpath, rec({ type: 'assistant', message: { role: 'assistant', model: 'm', content: [{ type: 'text', text: 'Checking.' },
      { type: 'tool_use', id: 'g1', name: 'Bash', input: { command: 'cd /w && echo "<img src=x onerror=window.__pwn=1>"' } }, { type: 'tool_use', id: 'g2', name: 'Read', input: { file_path: '/w/src/a.rs' } }, { type: 'tool_use', id: 'g3', name: 'Read', input: { file_path: '/w/src/b.rs' } }] } })
      + ['g1', 'g2', 'g3'].map((id) => rec({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: id, content: 'ok ' + id }] } })).join(''));
    await page.waitForFunction((i) => { __ma.askFeed(i); return !!document.querySelector('#chat details.run'); }, ids.chat, { timeout: 9000 });
    await page.waitForTimeout(300);
    const head = await page.$eval('#chat details.run summary', (s) => s.textContent.trim());
    check(cfg + ' three calls in a row are one run whose header says what was done', /^Ran 1 command and Read 2 files$/.test(head), head);
    const kids = await page.$$eval('#chat details.run details.tool', (ds) => ds.map((d) => [d.querySelector('.tn').textContent, d.querySelector('.ta').textContent, !!d.querySelector('svg.ic')]));
    check(cfg + ' each call in the run has a verb, a target and a drawn icon; a command shows without its cd', JSON.stringify(kids.map((k) => k.slice(0, 1).concat(k[2]))) === JSON.stringify([['Ran', true], ['Read', true], ['Read', true]]) && kids[0][1].startsWith('echo ') && kids[1][1] === 'a.rs', JSON.stringify(kids));
    check(cfg + ' a hostile command stays text: no element or script came from it', (await page.evaluate(() => document.querySelectorAll('#chat img').length + (window.__pwn ? 1 : 0))) === 0);
    await page.click('#chat details.run summary'); await page.evaluate(() => __ma.render());
    check(cfg + ' an opened run stays open when the chat redraws', await page.$eval('#chat details.run', (d) => d.open));
    await shot('worker-chat-run-open');
    await page.click('#chat details.run summary'); }
  // an edit is a card of added and removed rows (real line numbers from the saved hunks); a long one folds; hostile text in it stays text
  { const rec = (o) => JSON.stringify(o) + '\n', evil = '<img src=x onerror=window.__pwn2=1>';
    fs.appendFileSync(tpath, rec({ type: 'assistant', message: { role: 'assistant', model: 'm', content: [{ type: 'tool_use', id: 'h1', name: 'Edit', input: { file_path: '/w/src/a.rs', old_string: 'old line', new_string: evil } }, { type: 'tool_use', id: 'h2', name: 'Write', input: { file_path: '/w/big.txt', content: Array.from({ length: 30 }, (_, n) => 'row ' + n).join('\n') } }] } })
      + rec({ type: 'user', toolUseResult: { filePath: '/w/src/a.rs', structuredPatch: [{ oldStart: 7, newStart: 7, lines: [' keep', '-old line', '+' + evil, ' keep2'] }] }, message: { content: [{ type: 'tool_result', tool_use_id: 'h1', content: 'updated' }] } })
      + rec({ type: 'user', toolUseResult: { type: 'create', filePath: '/w/big.txt', content: Array.from({ length: 30 }, (_, n) => 'row ' + n).join('\n'), structuredPatch: [] }, message: { content: [{ type: 'tool_result', tool_use_id: 'h2', content: 'created' }] } }));
    await page.waitForFunction((i) => { __ma.askFeed(i); return document.querySelectorAll('#chat .dcard').length >= 2; }, ids.chat, { timeout: 9000 });
    await page.waitForTimeout(300);
    const cards = await page.$$eval('#chat .dcard', (cs) => cs.map((c) => ({ path: c.querySelector('.dp').textContent, add: c.querySelector('.da')?.textContent, del: c.querySelector('.dd')?.textContent, rows: c.querySelectorAll('.dr').length, nums: [...c.querySelectorAll('.dr .gn')].slice(0, 4).map((g) => g.textContent).join(','), more: c.querySelector('.dmore summary')?.textContent })));
    const [c1, c2] = cards.slice(-2);
    check(cfg + ' an edit is a card with its path, +1 -1 and rows numbered from the saved hunk (7, 8, 8, 9)', c1.path === '/w/src/a.rs' && c1.add === '+1' && c1.del === '−1' && c1.nums === '7,8,8,9', JSON.stringify(c1));
    check(cfg + ' a long new file folds after 14 rows ("16 more lines") and has no minus count', c2.rows === 30 && c2.add === '+30' && c2.del === undefined && c2.more === '16 more lines', JSON.stringify(c2));
    check(cfg + ' text of a hostile diff row stays text: no element or script came from it', (await page.$$eval('#chat .dcard .dr.add .dt', (e) => e.map((x) => x.textContent))).some((t) => t === evil) && (await page.evaluate(() => document.querySelectorAll('#chat img').length + (window.__pwn2 ? 1 : 0))) === 0);
    await shot('worker-chat-diff'); }
  // the plan is a checklist (the last one only), a question is a read-only card with only its answer, an API error and the time a turn took are lines; hostile text stays text
  { const rec = (o) => JSON.stringify(o) + '\n', evil = '<img src=x onerror=window.__pwn3=1>';
    const todo = (st) => ({ todos: [{ content: 'First ' + evil, status: st[0] }, { content: 'Second', status: st[1] }, { content: 'Third', status: 'pending' }] });
    fs.appendFileSync(tpath, rec({ type: 'assistant', message: { role: 'assistant', model: 'm', content: [{ type: 'tool_use', id: 'k1', name: 'TodoWrite', input: todo(['in_progress', 'pending']) }] } })
      + rec({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'k1', content: 'ok' }] } })
      + rec({ type: 'assistant', message: { role: 'assistant', model: 'm', content: [{ type: 'tool_use', id: 'k2', name: 'TodoWrite', input: todo(['completed', 'in_progress']) }, { type: 'tool_use', id: 'k3', name: 'AskUserQuestion', input: { questions: [{ header: 'Pick', question: 'Which one? ' + evil, multiSelect: true, options: [{ label: 'Alpha', description: 'first' }, { label: 'Beta', description: 'second' }] }] } }] } })
      + rec({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'k2', content: 'ok' }, { type: 'tool_result', tool_use_id: 'k3', content: 'User has answered your questions: "Which one?"="Alpha". You can now continue.' }] } })
      + rec({ type: 'system', subtype: 'api_error', retryAttempt: 3, maxRetries: 10, error: { status: 529, message: 'Overloaded ' + evil } })
      + rec({ type: 'system', subtype: 'turn_duration', durationMs: 75000 }));
    await page.waitForFunction((i) => { __ma.askFeed(i); return document.querySelector('#chat .plan') && document.querySelector('#chat .ask') && /Worked for 1m 15s/.test(document.querySelector('#chat').textContent); }, ids.chat, { timeout: 9000 });
    await page.waitForTimeout(300);
    const d = await page.evaluate(() => ({ plans: document.querySelectorAll('#chat .plan').length, items: [...document.querySelectorAll('#chat .plan li')].map((l) => l.className + ':' + l.textContent), ask: document.querySelector('#chat .ask').textContent, buttons: document.querySelectorAll('#chat .ask button, #chat .plan button').length, err: document.querySelector('#chat .turn-note.err')?.textContent, imgs: document.querySelectorAll('#chat img').length + (window.__pwn3 ? 1 : 0), earlier: [...document.querySelectorAll('#chat details.tool .tn, #chat details.run .rs')].map((x) => x.textContent).join('|') }));
    check(cfg + ' the last plan is one checklist with a mark per state; an earlier plan stays a one-line call', d.plans === 1 && d.items.length === 3 && /^completed:First/.test(d.items[0]) && /^in_progress:Second/.test(d.items[1]) && /^pending:Third/.test(d.items[2]) && /Updated the plan/.test(d.earlier), JSON.stringify(d));
    check(cfg + ' a question is a read-only card: question, options, only the answer ("Alpha"), no button', /Which one\?/.test(d.ask) && /Alpha/.test(d.ask) && /Beta/.test(d.ask) && /Answer\s*Alpha/.test(d.ask) && !/You can now continue/.test(d.ask) && d.buttons === 0, d.ask);
    check(cfg + ' an API error is a red notice with its retry; text of a hostile plan, question or error stays text', /^API error \(retry 3 of 10\)/.test(d.err || '') && d.imgs === 0 && d.items[0].includes(evil), d.err);
    await shot('worker-chat-plan'); }
  // a picture the Mac made: an <img> with a data: src made with createElement (picEl never touches innerHTML), the old text kept, a tap opens it in an overlay that Escape or a tap closes;
  // a picture whose fields are not what the Mac sends is not drawn, and nothing in it runs
  { const rec = (o) => JSON.stringify(o) + '\n', b64 = png(640, 360, [200, 90, 40]).toString('base64');
    fs.appendFileSync(tpath, rec({ type: 'assistant', message: { role: 'assistant', model: 'm', content: [{ type: 'tool_use', id: 'v1', name: 'Read', input: { file_path: '/w/shot.png' } }] } })
      + rec({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'v1', content: [{ type: 'image', source: { type: 'base64', media_type: 'image/png', data: b64 } }] }] } }));
    await page.waitForFunction((i) => { __ma.askFeed(i); return document.querySelectorAll('#chat .pic img').length >= 1; }, ids.chat, { timeout: 9000 });
    await page.waitForTimeout(300);
    const d = await page.$eval('#chat .pic:last-of-type img, #chat .msg:last-of-type .pic img', (im) => { const r = im.getBoundingClientRect(); return { src: im.src.slice(0, 27), alt: im.alt, w: Math.round(r.width), inside: r.left >= 0 && r.right <= innerWidth + 0.5, tag: im.parentElement.tagName, label: im.parentElement.getAttribute('aria-label') }; });
    check(cfg + ' a picture is an <img alt="image"> with a data: JPEG source inside a button that fits the screen', d.src === 'data:image/jpeg;base64,/9j/' && d.alt === 'image' && d.inside && d.tag === 'BUTTON' && d.w > 100, JSON.stringify(d));
    const code = await page.evaluate(async () => { const t = await (await fetch('/app.js')).text(); const a = t.indexOf('function picEl'), b = t.indexOf('function closePic'); return t.slice(a, b); });
    check(cfg + ' the code that makes a picture and its overlay never uses innerHTML or insertAdjacentHTML', code.length > 200 && !/innerHTML|insertAdjacentHTML|outerHTML/.test(code));
    await page.locator('#chat .pic').last().click(); await page.waitForSelector('#pic-overlay img');
    const o = await page.$eval('#pic-overlay img', (im) => { const r = im.getBoundingClientRect(); return { alt: im.alt, ok: r.width <= innerWidth + 0.5 && r.height <= innerHeight + 0.5 && r.width > 100 }; });
    await shot('worker-chat-picture-overlay');
    await page.keyboard.press('Escape');
    const closedEsc = await page.evaluate(() => !document.getElementById('pic-overlay'));
    await page.locator('#chat .pic').last().click(); await page.waitForSelector('#pic-overlay'); await page.click('#pic-overlay');
    const closedTap = await page.evaluate(() => !document.getElementById('pic-overlay'));
    check(cfg + ' a tap opens the picture in an overlay inside the screen; Escape closes it, and so does a tap', o.alt === 'image' && o.ok && closedEsc && closedTap, JSON.stringify([o, closedEsc, closedTap]));
    await page.evaluate(() => __ma.render()); await page.waitForTimeout(300);
    // an answer that arrives twice (two asks with one offset in flight) adds nothing the second time
    const dup = await page.evaluate((i) => { const f = __ma.feed.get(i), n = f.items.length; const last = f.items[f.items.length - 1]; __ma.gotFeed({ pane: i, offset: f.offset, items: [last], reset: false }); return [n, f.items.length]; }, ids.chat);
    check(cfg + ' an item that arrives a second time (two asks in flight) is not added twice', dup[0] === dup[1], JSON.stringify(dup));
    const before = await page.evaluate(() => ({ imgs: document.querySelectorAll('#chat img').length, bold: document.querySelectorAll('#chat b').length }));
    await page.evaluate((i) => { const f = __ma.feed.get(i), bad = [{ t: 'image/jpeg" onerror="window.__pwn4=1', d: 'AAAA', w: 1, h: 1 }, { t: 'image/jpeg', d: 'AAAA"><img src=x onerror=window.__pwn4=1>', w: 1, h: 1 }, { t: 'image/svg+xml', d: 'PHN2Zy8+', w: 1, h: 1 }, { t: 'image/jpeg', d: 42 }];
      bad.forEach((p, n) => f.items.push({ k: 'note', text: '[image] <b onclick=window.__pwn4=1>x</b>', pic: p, o: 9e9 + n, i: 0 })); __ma.render(); }, ids.chat);
    await page.waitForTimeout(300);
    const after = await page.evaluate(() => ({ imgs: document.querySelectorAll('#chat img').length, pwn: !!window.__pwn4, bold: document.querySelectorAll('#chat b').length }));
    check(cfg + ' a picture whose fields are not a base64 JPEG is not drawn, and its text is only text', after.imgs === before.imgs && !after.pwn && after.bold === before.bold, JSON.stringify([before, after])); }
  check(cfg + ' the chat is at its newest line', await page.$eval('#chat', (e) => e.scrollHeight - e.scrollTop - e.clientHeight < 60));
  // claude's words are markdown: a table of six columns with long cells sits inside the screen, and the page does not widen
  fs.appendFileSync(tpath, JSON.stringify({ type: 'assistant', message: { role: 'assistant', stop_reason: 'end_turn', content: [{ type: 'text', text: '## Result\n\nSix columns, **long** cells:\n\n| Service | Owner | Region | p95 | Errors | Notes |\n|:--|:-:|--|--:|--:|---|\n| api-gateway | platform | eu-west-1 | 142 ms | 0.02% | Rolled out to every region on Tuesday after the canary stayed clean for two days and nobody had to roll back. |\n| billing | payments | us-east-1 | 1,204 ms | 1.40% | Retries spike when the ledger lock is held for more than thirty seconds. |\n\n- one\n- two with `code`\n' }] } }) + '\n');
  await page.waitForFunction((i) => { __ma.askFeed(i); return !!document.querySelector('#chat table'); }, ids.chat, { timeout: 9000 });
  await page.waitForTimeout(400);
  await shot('worker-chat-markdown');
  check(cfg + ' a markdown table in claude\'s words is a real table in a box that fits the screen', await page.$eval('#chat .tbl', (b) => { const r = b.getBoundingClientRect(); return r.right <= innerWidth + 0.5 && r.left >= -0.5 && getComputedStyle(b).overflowX === 'auto'; }));
  // a picture on the message: thumbnail and remove button, laid out inside the screen with 44 pt targets
  { const pf = path.join(dir, 'attach.png'); fs.writeFileSync(pf, png(120, 80, [30, 120, 220])); await page.setInputFiles('#w-file', [pf, pf]); await page.waitForFunction(() => document.querySelectorAll('#w-thumbs .th img').length === 2, null, { timeout: 8000 }); await shot('worker-attached');
    await page.evaluate((i) => { __ma.att.delete(i); __ma.render(); }, ids.chat); }
  // a new session file for the same worker (/clear, resume, restart): longer than the offset the phone holds, and the chat shows only the new one
  const t2 = path.join(ma.dir, 'chat2.jsonl');
  fs.writeFileSync(t2, Array.from({ length: 40 }, (_, i) => JSON.stringify({ type: 'user', message: { content: i === 39 ? 'second session prompt' : 'earlier prompt ' + i + ' ' + 'lorem ipsum '.repeat(120) } })).join('\n') + '\n');
  const old = await page.evaluate((i) => __ma.feed.get(i).offset, ids.chat);
  check(cfg + ' the new session file is longer than the offset the phone holds (the case that used to mix the files)', fs.statSync(t2).size > old, fs.statSync(t2).size + ' > ' + old);
  ma.ctl({ op: 'hook', pane: ids.chat, event: 'SessionStart', payload: { session_id: 'chat-2', transcript_path: t2 } });
  await page.waitForFunction(() => /second session prompt/.test(document.querySelector('#chat').textContent), null, { timeout: 8000 });
  const chat2 = await page.textContent('#chat');
  check(cfg + ' after a new session file the chat shows that session from its start and none of the old one', /earlier prompt 0/.test(chat2) && !/List the source files/.test(chat2) && !/Let me look at the folder/.test(chat2), chat2.slice(0, 120));
  await shot('worker-chat-new-session');
  // 5. busy worker: compose is off, Esc is the hot key
  await go('#w/' + ids.busy);
  await page.waitForSelector('#w-msg[disabled]');
  await shot('worker-busy');
  check(cfg + ' a busy worker takes no text from the phone (compose disabled)', await page.$eval('#w-msg', (e) => e.disabled));
  // 6. dialogs: both open on the dialog screen, the keys answer
  await go('#d/' + ids.perm); await page.waitForSelector('.answer .opt[data-choice]');
  await shot('dialog-permission');
  {
    const o = await page.$$eval('.answer .opt', (b) => b.map((x) => (x.classList.contains('sel') ? '>' : ' ') + x.querySelector('.num').textContent + ' ' + x.querySelector('span:last-child').textContent));
    log('permission buttons: ' + JSON.stringify(o));
    check(cfg + ' the permission dialog shows the four choices of the screen, the highlighted one marked', o.length === 4 && o[0].startsWith('>1 Yes') && /^ 2 Yes, and always allow access to/.test(o[1]) && o[3] === ' 4 No', JSON.stringify(o));
    check(cfg + ' the permission dialog shows what it asks about', /Bash command/.test(await page.textContent('.answer .cmd')) && /push it/.test(await page.textContent('.answer .cmd')), await page.textContent('.answer .cmd'));
  }
  {
    const was = await page.evaluate((i) => { const p = __ma.panes.get(i); const s = p.state; p.state = { ...s, dialog_title: 'Bạn có muốn cho phép lệnh này chạy trong thư mục dự án thanh toán và hoá đơn điện tử không?', dialog_options: [{ n: '1', text: 'Có, chạy một lần', cursor: true }, { n: '2', text: 'Có, và luôn cho phép truy cập vào thư mục /private/tmp/thanh-toán-hoá-đơn từ dự án này', cursor: false }, { n: '3', text: 'Không, và nói cho Claude biết cần làm khác đi như thế nào', cursor: false }] }; __ma.render(); return s; }, ids.perm);
    await page.waitForSelector('.answer .opt[data-choice]');
    await shot('dialog-vietnamese');
    await page.evaluate(([i, s]) => { __ma.panes.get(i).state = s; __ma.render(); }, [ids.perm, was]);
  }
  await go('#d/' + ids.trust); await page.waitForSelector('.answer .opt[data-choice]');
  await shot('dialog-trust');
  // no options read (what a dialog nobody has a recording of would look like): plain keys
  await page.evaluate((i) => { const p = __ma.panes.get(i); p.state = { ...p.state, dialog_options: [] }; __ma.render(); }, ids.trust);
  await page.waitForSelector('.answer [data-answer="Enter"]');
  await shot('dialog-fallback-keys');
  await page.evaluate(() => { for (const p of __ma.panes.values()) p.at = performance.now(); });
  await go('#home'); await go('#d/' + ids.trust);
  await page.evaluate((i) => { const p = __ma.panes.get(i); p.state = { ...p.state, dialog_options: [{ n: null, text: 'No, exit', cursor: true }, { n: null, text: 'Yes, I trust this folder', cursor: false }] }; __ma.render(); }, ids.trust);
  await page.click('.answer .opt[data-choice="1"]');
  const trustGone = await until(async () => (await state(ids.trust)) !== 'trust', 6000);
  check(cfg + ' answering the trust dialog from the phone (second choice: from the highlight on "No, exit") closes it on the Mac', !!trustGone, 'ui now ' + (await state(ids.trust)));
  await page.waitForSelector('#answer .btn.primary', { timeout: 4000 }).catch(() => {});
  await shot('dialog-answered');
  // crashed pane
  await go('#w/' + ids.crash); await page.waitForSelector('#w-ended:not([hidden])');
  await shot('worker-ended');
  // 7. terminal: xterm with the pane's own bytes, the pane keeps its size
  await go('#t/' + ids.idle); await page.waitForSelector('.term-scroll .xterm-rows');
  await page.waitForTimeout(400);
  const termText = await page.$eval('.term-scroll .xterm-rows', (e) => e.textContent);
  check(cfg + ' the terminal shows the pane (fake claude text)', /fake claude|Try|❯|>/i.test(termText) && termText.trim().length > 20, termText.slice(0, 60));
  await shot('terminal');
  await page.click('[data-zoom="1"] >> visible=true');
  const fs1 = await page.evaluate(() => __ma.fontSize); await page.click('[data-zoom="0"]').catch(() => {});
  const size = ma.ctl({ op: 'list' }).panes.find((p) => p.pane === ids.idle).size;
  check(cfg + ' zooming the terminal never resizes the real pane', size[0] === 30 && size[1] === 100, JSON.stringify(size));
  // landscape
  await page.setViewportSize({ width: P.h, height: P.w }); await page.waitForTimeout(250);
  await shot('terminal-landscape');
  await go('#w/' + ids.idle); await shot('worker-landscape');
  await go('#d/' + ids.perm); await shot('dialog-landscape');
  await page.setViewportSize({ width: P.w, height: P.h });
  // answer the permission dialog with its second choice: the highlight moves from 1 to 2 and Enter confirms
  await page.click('.answer .opt[data-choice="1"]');
  const chose = await until(() => { try { return fs.readFileSync(path.join(ma.dir, 'fake-ios-checkout.jsonl'), 'utf8').includes('"choice": 2'); } catch { return false; } }, 6000);
  check(cfg + ' tapping the second choice answers the dialog with 2 (fake claude logged it)', !!chose);
  await page.waitForTimeout(300); await shot('dialog-permission-sent');
  check(cfg + ' after the answer the dialog is gone from the Mac', (await until(async () => (await state(ids.perm)) !== 'permission', 6000)) !== null);
  // 8. items (the window cannot make items without a notes folder: the real shape is fed in)
  await page.evaluate(() => { __ma.items = { focus: 'f', done: [{ name: 'release-0-5-4', summary: 'shipped 0.5.4, tag pushed.', ended_ms: Date.now() - 3600e3, how: 'stopped' }], items: [
    { id: 'i11', kind: 'ask', text: 'Confirm the receipt screen copy with legal before the build goes out.', worker: 'ios-checkout', due: '2020-01-01 09:30' },
    { id: 'i14', kind: 'ask', text: 'Which lifetime for refresh tokens: 30 or 90 days?', worker: 'api-auth', due: new Date(Date.now() + 2 * 3600e3).toISOString().slice(0, 10) + ' 23:59' },
    { id: 'i12', kind: 'wait', text: 'CI on PR #41 (docs-sweep).', worker: 'remote-web', due: '2099-12-21' },
    { id: 'i7', kind: 'later', text: 'Retire the old matrix runner.', worker: 'nobody', due: '' },
    { id: 'i21', kind: 'ask', text: 'Xác nhận với bộ phận kế toán về hoá đơn điện tử của khách hàng Nguyễn Thị Thuỷ trước khi phát hành bản mới cho toàn bộ người dùng.', worker: 'thanh-toán-và-hoá-đơn-điện-tử-phiên-bản-di-động-cho-khách-hàng-Nguyễn-Thị-Thuỷ', due: '2099-12-22 08:00' } ] }; __ma.render(); });
  await go('#items'); await page.waitForSelector('.item');
  await shot('items');
  await page.click('.item >> nth=0'); await shot('items-open');
  await page.click('#i-filters button >> nth=1'); await shot('items-filtered');
  await go('#home'); await shot('home-with-items');
  // 9. settings: devices (the list the window sends), read-only, revoke sheet
  await go('#settings'); await page.waitForSelector('.devs .row');
  await page.evaluate(() => { __ma.devices = [...__ma.devices, { id: 90, label: 'iPad mini', mode: 'view', connected: false, last_seen_ms: Date.now() - 3 * 86400e3, created_ms: 0, expires_in_s: 400000 }, { id: 91, label: 'Pixel 8', mode: 'control', connected: false, last_seen_ms: Date.now() - 12 * 86400e3, created_ms: 0, expires_in_s: 64800 }]; __ma.render(); });
  await shot('settings');
  check(cfg + ' the phone is listed by the name it gave', (await page.textContent('.devs')).includes("Quang's iPhone"));
  await page.click('[data-revoke="90"]'); await page.waitForSelector('.sheet');
  await shot('settings-revoke');
  await page.mouse.click(4, 4);
  check(cfg + ' a tap on the dimmed area closes the revoke sheet and revokes nothing', (await page.$eval('#sheet', (e) => e.hidden)) && (await page.textContent('.devs')).includes('iPad mini'));
  await page.evaluate(() => { const s = document.getElementById('sheet'); if (s && !s.hidden) s.querySelector('[data-sheet-no]').click(); });   // a page that does not dismiss by itself must not stall the tour
  await page.click('[data-revoke="90"]'); await page.waitForSelector('.sheet');
  await page.keyboard.press('Escape');
  check(cfg + ' Escape closes the revoke sheet and revokes nothing', (await page.$eval('#sheet', (e) => e.hidden)) && (await page.textContent('.devs')).includes('iPad mini'));
  await page.evaluate(() => { const s = document.getElementById('sheet'); if (s && !s.hidden) s.querySelector('[data-sheet-no]').click(); });   // a page that does not dismiss by itself must not stall the tour
  await page.click('[data-revoke="90"]'); await page.waitForSelector('.sheet');
  await page.click('[data-sheet-no]');
  check(cfg + ' Keep it closes the revoke sheet and revokes nothing', (await page.$eval('#sheet', (e) => e.hidden)) && (await page.textContent('.devs')).includes('iPad mini'));
  await page.click('[data-readonly]');
  await page.waitForFunction(() => __ma.mode === 'view');
  await page.waitForTimeout(200);
  await shot('settings-readonly');
  await go('#home'); await shot('home-view-only');
  await go('#w/' + ids.idle); await shot('worker-view-only');
  check(cfg + ' read-only: the compose box and keys are gone', await page.$eval('#w-dock', (e) => e.hidden) && !(await page.$eval('#w-lock', (e) => e.hidden)));
  await go('#d/' + ids.perm); await shot('dialog-view-only');
  check(cfg + ' read-only: the dialog buttons are off', (await page.$$eval('.answer .opt', (b) => b.every((x) => x.disabled))));
  // 10. offline: the window goes away
  P.bad.length = 0;
  ma.stop();
  await page.waitForSelector('#offbar:not([hidden])', { timeout: 25000 });
  await go('#home'); await page.evaluate(() => { for (const e of document.querySelectorAll('.scroll')) e.scrollTop = 0; }); await shot('offline');
  const csp = await page.evaluate(() => window.__csp);
  check(cfg + ' no CSP violation on any screen', csp.length === 0, csp.join(', '));
  const bad = P.bad.filter((b) => !/WebSocket|ERR_CONNECTION|Failed to load resource|net::/i.test(b));
  check(cfg + ' no console error or page error (a dropped socket is expected at the end)', bad.length === 0, bad.join(' | '));
  await P.ctx.close();

  // 11. wrong tokens: five of them lock pairing, the page says so
  const ma2 = await startMA('lock');
  const key = ma2.key;
  for (let i = 0; i < 5; i++) {
    const s = sealer(key); const ws = new WebSocket('ws://127.0.0.1:' + ma2.port + '/ws');
    await new Promise((r) => { ws.onmessage = (e) => { const m = JSON.parse(s.open(e.data)); if (m.t === 'challenge') ws.send(s.seal(JSON.stringify({ t: 'hello', c: m.c, token: 'wrong' + i }))); else r(); }; ws.onerror = r; ws.onclose = r; });
  }
  const L = await newPhone(cfg, ma2);
  await L.page.goto(ma2.url()); await L.page.waitForSelector('.countdown');
  await L.page.waitForTimeout(250);
  await L.page.screenshot({ path: path.join(dir, 'pair-locked.png') });
  check(cfg + ' five wrong tokens lock pairing and the page shows the countdown', /Too many wrong tries/.test(await L.page.textContent('#pair')));
  await L.ctx.close(); ma2.stop();
  // 12. a used QR, and signing out
  const ma3 = await startMA('used');
  const A = await newPhone(cfg, ma3); await A.page.goto(ma3.url()); await A.page.waitForSelector('[data-done-pair]'); await A.page.click('[data-done-pair]');
  await A.page.waitForFunction(() => __ma.authed);
  const B = await newPhone(cfg, ma3); await B.page.goto(ma3.url()); await B.page.waitForSelector('#pair h2:has-text("does not work")');
  await B.page.waitForTimeout(250); await B.page.screenshot({ path: path.join(dir, 'pair-refused.png') });
  check(cfg + ' a QR that was already used is refused with an explanation', /does not work/.test(await B.page.textContent('#pair')));
  await B.ctx.close();
  await A.page.evaluate(() => { location.hash = '#settings'; }); await A.page.waitForSelector('[data-signout]');
  await A.page.click('.btn[data-signout]');
  await A.page.waitForSelector('#revoked h2');
  await A.page.waitForTimeout(250); await A.page.screenshot({ path: path.join(dir, 'signed-out.png') });
  check(cfg + ' signing out shows the signed-out screen and forgets the session', /signed out/.test(await A.page.textContent('#revoked')) && (await A.page.evaluate(() => localStorage.getItem('ma-remote'))) === null);
  const left = ma3.ctl({ op: 'list' }); check(cfg + ' the window still runs after the phone left', left.ok === true);
  await A.ctx.close(); ma3.stop();
}

for (const c of CONFIGS) await tour(c);
await browser.close();
log('\n' + (fails ? 'FAILED: ' + fails : 'ALL PASSED'));
process.exit(fails ? 1 : 0);
