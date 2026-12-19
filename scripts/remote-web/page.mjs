// The three phone-page behaviours that a message needs on a real headless window, driven in headless Chrome at a 375 px phone and at a desktop width:
//   1. markdown in claude's words (headings, emphasis, code, lists, links, quotes, GitHub tables) built as DOM nodes, never as HTML from the transcript
//   2. images attached from the page: thumbnail, remove, paste/drop, the saved path in the message, refusals, nothing left behind
//   3. the chat follows the end after a send, does not yank a reader who scrolled up, shows "jump to latest"
// usage: node page.mjs <evidence-dir> [markdown|scroll|images ...]
import fs from 'node:fs';
import path from 'node:path';
import { startMA, spawnPane, chromium, until, sleep, png } from './harness.mjs';
const OUT = path.resolve(process.argv[2] || '.local/qa-evidence/remote-web-phone/page');
const PARTS = process.argv.slice(3).length ? process.argv.slice(3) : ['markdown', 'scroll', 'images'];
fs.mkdirSync(OUT, { recursive: true });
const logf = fs.createWriteStream(path.join(OUT, 'page-output.txt'));
const log = (...a) => { const s = a.join(' '); console.log(s); logf.write(s + '\n'); };
let fails = 0;
const check = (name, ok, extra = '') => { log((ok ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : '')); if (!ok) fails++; };

const VIEWS = { 'phone-375': { viewport: { width: 375, height: 812 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true }, 'desktop-1280': { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 } };
const browser = await chromium.launch({ channel: 'chrome', headless: true });

// ---- fixtures ----
export const MD = [
  '## Release status', '',
  'Here is **where each service stands**, *mostly green*, with ~~three~~ one open item: `retry_budget`. Read [the runbook](https://example.com/runbook) first, not [this one](javascript:window.__pwned=3) or https://example.com/bare/link.', '',
  '| Service | Owner | Region | p95 latency | Error rate | Notes |',
  '|:--|:-:|--|--:|--:|---|',
  '| api-gateway | platform | eu-west-1 | 142 ms | 0.02% | Rolled out to 100% of traffic on Tuesday after the canary stayed clean for 48 hours; no rollback needed. |',
  '| billing-worker | payments | us-east-1 | 1,204 ms | 1.40% | Retries spike when the ledger lock is held longer than 30 seconds, see ticket LEDGER-LOCK-4711 and billing-ledger-reconciliation-job for the full trace. |',
  '| search-indexer | discovery | ap-south-1 | 88 ms | 0.00% | ok |', '',
  'Steps:', '', '1. Pull `main`', '2. Run the suite:', '   - unit', '   - e2e', '3. Ship', '',
  '> Note: the dashboard lags by a minute.', '',
  '```rust', 'fn main() {', '', '    println!("a long line of code that must scroll inside its block and not widen the page at all, ever");', '}', '```', '',
  'Raw HTML stays text: <img src=x onerror="window.__pwned=1"> and <script>window.__pwned=2</script>',
].join('\n');
const userRec = (text) => JSON.stringify({ type: 'user', uuid: crypto.randomUUID(), message: { role: 'user', content: text } });
const asstRec = (text) => JSON.stringify({ type: 'assistant', uuid: crypto.randomUUID(), message: { role: 'assistant', stop_reason: 'end_turn', content: [{ type: 'text', text }] } });
async function window_(name, env = {}) {
  const ma = await startMA(name);
  const tpath = path.join(ma.dir, 'chat.jsonl'); fs.writeFileSync(tpath, '');
  const pane = spawnPane(ma, 'chat', { FAKE_TOOLS: '1', FAKE_TRANSCRIPT: tpath, FAKE_IMAGES: '1', ...env });
  await until(() => ma.ctl({ op: 'list' }).panes.find((p) => p.pane === pane)?.ui === 'idle', 10000);
  ma.ctl({ op: 'hook', pane, event: 'SessionStart', payload: { session_id: 'page', transcript_path: tpath } });
  return { ma, pane, tpath, add: (...recs) => fs.appendFileSync(tpath, recs.join('\n') + '\n') };
}
async function phone(w, view, hash) {
  const ctx = await browser.newContext({ ...VIEWS[view], colorScheme: 'light' });
  const page = await ctx.newPage(); const bad = [];
  page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') bad.push(m.type() + ': ' + m.text()); });
  page.on('pageerror', (e) => bad.push('pageerror: ' + String(e)));
  await page.addInitScript(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); });
  await page.goto(w.ma.url());
  await page.click('#pair .btn.primary');
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 1, null, { timeout: 10000 });
  await page.evaluate((h) => { location.hash = h; }, hash || '#w/' + w.pane);
  await page.waitForSelector('#s-worker.on');
  return { ctx, page, bad };
}
const nudge = (page, w) => page.evaluate((id) => { window.__ma.askFeed ? window.__ma.askFeed(id) : 0; }, w.pane);
const chatText = (page) => page.evaluate(() => document.getElementById('chat').innerText);
const waitChat = (page, w, re, ms = 9000) => until(async () => { await nudge(page, w); return re.test(await chatText(page)); }, ms, 250);
const dist = (page) => page.evaluate(() => { const c = document.getElementById('chat'); return Math.round(c.scrollHeight - c.scrollTop - c.clientHeight); });

// ---- 1. markdown ----
if (PARTS.includes('markdown')) {
  log('== markdown ==');
  for (const view of Object.keys(VIEWS)) {
    const w = await window_('md'); w.add(userRec('how is the release?'), asstRec(MD)); // a QR works once: one window per phone
    const { ctx, page, bad } = await phone(w, view);
    const ok = await waitChat(page, w, /Release status/);
    check(view + ': the answer reaches the chat', !!ok);
    await page.waitForTimeout(300);
    await page.evaluate(() => { const m = [...document.querySelectorAll('#chat .msg')].pop(); m && m.scrollIntoView({ block: 'start' }); });
    const r = await page.evaluate(() => {
      const c = document.getElementById('chat'), W = innerWidth, q = (s) => [...c.querySelectorAll(s)];
      const t = c.querySelector('table'), wrap = t && t.closest('div'), cells = t ? [...t.querySelectorAll('th, td')] : [];
      const rb = (e) => { const r = e.getBoundingClientRect(); return { l: r.left, r: r.right, w: r.width, h: r.height }; };
      const align = (el) => getComputedStyle(el).textAlign;
      const ths = t ? [...t.querySelectorAll('th')] : [], row1 = t ? [...t.querySelectorAll('tbody tr')[0]?.children || []] : [];
      const links = q('a'), lh = parseFloat(getComputedStyle(c.querySelector('.msg')).lineHeight);
      return {
        heading: !!c.querySelector('h1, h2, h3, h4'), strong: q('strong').length, em: q('em').length, del: q('del').length, code: q('p code, li code').length, pre: q('pre code').length,
        preText: (c.querySelector('pre code') || {}).textContent || '', nestedLi: q('ol > li > ul > li').length, quote: q('blockquote').length,
        cols: ths.length, rows: t ? t.querySelectorAll('tbody tr').length : 0, aligns: ths.map(align).join(','), rowAligns: row1.map(align).join(','),
        wrapBox: wrap ? rb(wrap) : null, wrapScrolls: wrap ? wrap.scrollWidth > wrap.clientWidth + 1 : false, wrapOverflowX: wrap ? getComputedStyle(wrap).overflowX : '',
        tableW: t ? rb(t).w : 0, longCellH: Math.max(0, ...cells.map((e) => rb(e).h)), lineH: lh,
        docOverflow: document.scrollingElement.scrollWidth > W, W,
        hrefs: links.map((a) => ({ href: a.getAttribute('href'), rel: a.rel, target: a.target, text: a.textContent })),
        imgs: q('img, script, iframe, object, form, input').length, pwned: window.__pwned === undefined ? null : window.__pwned,
        rawHtmlShown: c.innerText.includes('<img src=x onerror=') && c.innerText.includes('<script>window.__pwned=2</script>'),
        preBox: c.querySelector('pre') ? rb(c.querySelector('pre')) : null, preScrolls: c.querySelector('pre') ? c.querySelector('pre').scrollWidth > c.querySelector('pre').clientWidth + 1 : false,
      };
    });
    check(view + ': headings, bold, italic, strike, inline code, fenced code, nested list, blockquote are real elements', r.heading && r.strong >= 1 && r.em >= 1 && r.del >= 1 && r.code >= 2 && r.pre === 1 && r.nestedLi === 2 && r.quote === 1, JSON.stringify({ h: r.heading, s: r.strong, e: r.em, d: r.del, c: r.code, pre: r.pre, li: r.nestedLi, q: r.quote }));
    check(view + ': a fenced block keeps its blank line and its indentation', /fn main\(\) \{\n\n    println!/.test(r.preText));
    check(view + ': the GitHub table is a table: 6 columns, 3 body rows', r.cols === 6 && r.rows === 3, r.cols + ' cols, ' + r.rows + ' rows');
    check(view + ': column alignment follows the delimiter row (left, center, left, right, right, left)', r.aligns === 'left,center,left,right,right,left' && r.rowAligns === 'left,center,left,right,right,left', r.aligns + ' | ' + r.rowAligns);
    check(view + ': the table scrolls inside its own box and the box fits the screen (no page overflow)', !!r.wrapBox && r.wrapBox.r <= r.W + 0.5 && r.wrapBox.l >= -0.5 && !r.docOverflow && r.wrapOverflowX === 'auto', JSON.stringify(r.wrapBox) + ' overflowX=' + r.wrapOverflowX + ' docOverflow=' + r.docOverflow);
    if (view.startsWith('phone')) check(view + ': 6 columns do not fit 375 px, so the box scrolls sideways', r.wrapScrolls, 'table ' + Math.round(r.tableW) + ' px in a box of ' + Math.round(r.wrapBox?.w || 0));
    check(view + ': a long cell wraps (taller than two lines) instead of becoming one very wide line', r.longCellH > r.lineH * 2.2 && r.tableW < 2400, 'tallest cell ' + Math.round(r.longCellH) + ' px, table ' + Math.round(r.tableW) + ' px wide');
    check(view + ': a code block stays inside the screen' + (view.startsWith('phone') ? ' and its long line scrolls inside it' : ''), !!r.preBox && r.preBox.r <= r.W + 0.5 && (!view.startsWith('phone') || r.preScrolls));
    const http = r.hrefs.filter((h) => /^https?:/.test(h.href || ''));
    check(view + ': http(s) links open in a new tab with rel noopener; the javascript: link is plain text', http.length >= 2 && http.every((h) => /noopener/.test(h.rel) && h.target === '_blank') && !r.hrefs.some((h) => /^javascript:/i.test(h.href || '')) && /this one/.test(await chatText(page)), JSON.stringify(r.hrefs.map((h) => h.href)));
    check(view + ': raw HTML in the transcript is shown as text: no img, script, iframe, form; nothing ran', r.imgs === 0 && r.pwned === null && r.rawHtmlShown, 'elements=' + r.imgs + ' pwned=' + r.pwned);
    await page.screenshot({ path: path.join(OUT, view + '-markdown.png') });
    check(view + ': no console errors and no CSP violations', bad.length === 0 && (await page.evaluate(() => window.__csp.length)) === 0, bad.join(' ; '));
    await ctx.close(); w.ma.stop();
  }
}

// ---- 3. scroll ----
if (PARTS.includes('scroll')) {
  log('== scroll ==');
  const recs = []; for (let i = 1; i <= 24; i++) recs.push(userRec('question number ' + i), asstRec('Answer number ' + i + '. ' + 'This is a longer line of text so the chat needs several screens. '.repeat(4)));
  for (const view of Object.keys(VIEWS)) {
    const w = await window_('scroll'); w.add(...recs);
    const { ctx, page, bad } = await phone(w, view);
    await waitChat(page, w, /Answer number 24/);
    await page.waitForTimeout(400);
    check(view + ': opening a worker starts at the newest line', (await dist(page)) <= 4, 'distance from the end ' + (await dist(page)) + ' px');
    await page.screenshot({ path: path.join(OUT, view + '-scroll-1-open.png') });
    // the reader scrolls up on purpose; claude says something new
    await page.evaluate(() => { document.getElementById('chat').scrollTop = 300; });
    await page.waitForTimeout(250);
    const top0 = await page.evaluate(() => document.getElementById('chat').scrollTop);
    w.add(asstRec('NEWITEM-' + view + ' just arrived from claude.'));
    await waitChat(page, w, new RegExp('NEWITEM-' + view));
    await page.waitForTimeout(300);
    const top1 = await page.evaluate(() => document.getElementById('chat').scrollTop);
    check(view + ': a new item does not pull a reader who scrolled up', Math.abs(top1 - top0) <= 2, 'scrollTop ' + top0 + ' -> ' + top1);
    const jump = await page.evaluate(() => { const b = document.getElementById('w-jump'); if (!b) return null; const r = b.getBoundingClientRect(); const s = getComputedStyle(b); return { visible: !b.hidden && s.display !== 'none' && r.width > 0, w: r.width, h: r.height, inside: r.bottom <= innerHeight && r.right <= innerWidth, text: b.textContent }; });
    check(view + ': a "jump to latest" button shows, 44 pt, on screen', !!jump && jump.visible && jump.h >= 43.5 && jump.w >= 43.5 && jump.inside, JSON.stringify(jump));
    await page.screenshot({ path: path.join(OUT, view + '-scroll-2-scrolled-up.png') });
    if (jump && jump.visible) { await page.click('#w-jump'); await page.waitForTimeout(300); }
    check(view + ': the button takes the reader to the end and goes away', (await dist(page)) <= 4 && (await page.evaluate(() => { const b = document.getElementById('w-jump'); return !b || b.hidden || getComputedStyle(b).display === 'none'; })), 'distance ' + (await dist(page)));
    // up again, then send: the send must jump to the end at once and keep following the answer
    await page.evaluate(() => { document.getElementById('chat').scrollTop = 200; });
    await page.waitForTimeout(250);
    check(view + ': (setup) the reader is far from the end', (await dist(page)) > 300, 'distance ' + (await dist(page)));
    await page.fill('#w-msg', 'my new question ' + view);
    await page.click('#w-send');
    await page.waitForTimeout(150);
    check(view + ': sending jumps to the end at once', (await dist(page)) <= 4, 'distance ' + (await dist(page)));
    await waitChat(page, w, new RegExp('my new question ' + view), 12000);
    await page.waitForTimeout(500);
    check(view + ': my message and the working line are in view after the turn arrives', (await dist(page)) <= 4 && /my new question/.test(await chatText(page)), 'distance ' + (await dist(page)));
    await page.screenshot({ path: path.join(OUT, view + '-scroll-3-after-send.png') });
    w.add(asstRec('FOLLOW-' + view + ' answer after my send.'));
    await waitChat(page, w, new RegExp('FOLLOW-' + view));
    await page.waitForTimeout(400);
    check(view + ': after a send the chat keeps following new items', (await dist(page)) <= 4, 'distance ' + (await dist(page)));
    check(view + ': no console errors', bad.length === 0, bad.join(' ; '));
    await ctx.close(); w.ma.stop();
  }
}

// ---- 2. images ----
if (PARTS.includes('images')) {
  log('== images ==');
  const fx = path.join(OUT, 'fixtures'); fs.mkdirSync(fx, { recursive: true });
  const small = path.join(fx, 'small.png'), tiny2 = path.join(fx, 'second.png'), notimg = path.join(fx, 'notes.txt');
  fs.writeFileSync(small, png(64, 48, [30, 120, 220])); fs.writeFileSync(tiny2, png(40, 40, [220, 120, 30])); fs.writeFileSync(notimg, 'just some text, not a picture');
  const addInPage = (page, kind) => page.evaluate(async (kind) => { // a camera-roll style picture made in the page: a big photo-like jpeg or webp, handed to the real file input
    const cv = document.createElement('canvas'); cv.width = 4000; cv.height = 3000; const cx = cv.getContext('2d');
    for (let i = 0; i < 400; i++) { cx.fillStyle = 'hsl(' + ((i * 47) % 360) + ',70%,' + (30 + (i % 40)) + '%)'; cx.fillRect((i * 97) % 4000, (i * 61) % 3000, 700, 500); }
    const blob = await new Promise((r) => cv.toBlob(r, 'image/' + kind, 0.98)); const dt = new DataTransfer(); dt.items.add(new File([blob], 'IMG_0001.' + (kind === 'jpeg' ? 'jpg' : kind), { type: 'image/' + kind }));
    const inp = document.getElementById('w-file'); inp.files = dt.files; inp.dispatchEvent(new Event('change', { bubbles: true })); return blob.size;
  }, kind);
  for (const view of Object.keys(VIEWS)) {
    const w = await window_('img'); const { ma, pane } = w;
    const { ctx, page, bad } = await phone(w, view);
    const attach = await page.evaluate(() => { const b = document.getElementById('w-attach'), i = document.getElementById('w-file'); if (!b) return null; const r = b.getBoundingClientRect(); return { w: r.width, h: r.height, inside: r.right <= innerWidth && r.bottom <= innerHeight, accept: i && i.accept, multiple: i && i.multiple }; });
    check(view + ': an attach button, 44 pt, on screen, opens a picker for pictures (several at once)', !!attach && attach.w >= 43.5 && attach.h >= 43.5 && attach.inside && /image/.test(attach.accept || '') && attach.multiple, JSON.stringify(attach));
    if (!attach) { await ctx.close(); ma.stop(); continue; }
    await page.setInputFiles('#w-file', [small, tiny2]);
    await page.waitForFunction(() => document.querySelectorAll('#w-thumbs .th img').length === 2, null, { timeout: 8000 }).catch(() => {});
    const th = await page.evaluate(() => [...document.querySelectorAll('#w-thumbs .th')].map((t) => { const i = t.querySelector('img').getBoundingClientRect(), x = t.querySelector('.x').getBoundingClientRect(); return { src: t.querySelector('img').src.slice(0, 22), iw: i.width, xw: x.width, xh: x.height, apart: x.left >= i.right - 1 }; }));
    check(view + ': two pictures show as thumbnails, each with its own 44 pt remove button beside it', th.length === 2 && th.every((t) => t.src.startsWith('data:image/') && t.xw >= 43.5 && t.xh >= 43.5 && t.apart), JSON.stringify(th));
    await page.fill('#w-msg', 'what do these show?');
    await page.screenshot({ path: path.join(OUT, view + '-images-1-attached.png') });
    await page.click('#w-thumbs .th .x'); await page.waitForTimeout(150);
    check(view + ': the remove button takes that picture off the message', (await page.evaluate(() => document.querySelectorAll('#w-thumbs .th img').length)) === 1);
    await page.setInputFiles('#w-file', [notimg]); await page.waitForTimeout(400);
    const err = await page.evaluate(() => { const e = document.getElementById('w-imgerr'); return { shown: !e.hidden, text: e.textContent, n: document.querySelectorAll('#w-thumbs .th img').length }; });
    check(view + ': a file that is not a picture is refused with a clear message and adds nothing', err.shown && /not a picture/.test(err.text) && err.n === 1, JSON.stringify(err));
    await page.screenshot({ path: path.join(OUT, view + '-images-2-refused-file.png') });
    const jpgBytes = await addInPage(page, 'jpeg'); await page.waitForTimeout(1500);
    const big = await page.evaluate(async (pane) => { const l = __ma.att.get(pane) || [], p = l[l.length - 1]; if (!p) return null; const u = Uint8Array.from(atob(p.b64), (c) => c.charCodeAt(0)); const bm = await createImageBitmap(new Blob([u], { type: p.mime })); return { n: l.length, bytes: p.bytes, mime: p.mime, w: bm.width, h: bm.height, jfif: u[0] === 0xff && u[1] === 0xd8 }; }, pane);
    check(view + ': a big camera photo (' + (jpgBytes / 1e6).toFixed(1) + ' MB, 4000x3000) is shrunk to at most 2048 px and re-encoded before it is sent', !!big && big.n === 2 && Math.max(big.w, big.h) <= 2048 && big.bytes < 5 * 1024 * 1024 && big.jfif, JSON.stringify(big));
    // paste (a screenshot from the clipboard) and drop (a file from the desktop)
    await page.evaluate(async () => { const b = await new Promise((r) => { const c = document.createElement('canvas'); c.width = 80; c.height = 60; c.getContext('2d').fillRect(0, 0, 80, 60); c.toBlob(r, 'image/png'); }); const dt = new DataTransfer(); dt.items.add(new File([b], 'image.png', { type: 'image/png' }));
      document.getElementById('w-msg').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true })); });
    await page.waitForFunction(() => document.querySelectorAll('#w-thumbs .th img').length === 3, null, { timeout: 5000 }).catch(() => {});
    check(view + ': a picture pasted into the message box is attached', (await page.evaluate(() => document.querySelectorAll('#w-thumbs .th img').length)) === 3);
    await page.evaluate(async () => { const b = await new Promise((r) => { const c = document.createElement('canvas'); c.width = 50; c.height = 50; c.getContext('2d').fillRect(0, 0, 50, 50); c.toBlob(r, 'image/png'); }); const dt = new DataTransfer(); dt.items.add(new File([b], 'dropped.png', { type: 'image/png' }));
      document.body.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true })); });
    await page.waitForFunction(() => document.querySelectorAll('#w-thumbs .th img').length === 4, null, { timeout: 5000 }).catch(() => {});
    check(view + ': a picture dropped on the page is attached', (await page.evaluate(() => document.querySelectorAll('#w-thumbs .th img').length)) === 4);
    await page.setInputFiles('#w-file', [small]); await page.waitForTimeout(400);
    check(view + ': a fifth picture is refused (at most 4 per message) and the attach button is off', /At most 4/.test(await page.evaluate(() => document.getElementById('w-imgerr').textContent)) && (await page.evaluate(() => document.getElementById('w-attach').disabled)));
    await page.screenshot({ path: path.join(OUT, view + '-images-3-four.png') });
    // the Mac refuses what is not a picture, whatever the page says: put html in an attachment by hand and send it
    await page.evaluate((pane) => { const l = __ma.att.get(pane); l.length = 0; l.push({ id: 99, name: 'evil.png', bytes: 10, mime: 'image/png', thumb: 'data:image/png;base64,iVBORw0KGgo=', b64: btoa('<html><script>alert(1)</script></html>') }); __ma.render(); }, pane);
    await page.click('#w-send'); await page.waitForTimeout(800);
    const refused = await page.evaluate(() => ({ guard: document.getElementById('w-guard').hidden ? '' : document.getElementById('w-guard-t').textContent, thumbs: document.querySelectorAll('#w-thumbs .th').length }));
    check(view + ': the Mac refuses a file that is not an image by its bytes; the page says why and keeps the picture', /not a PNG, JPEG, WebP or GIF/.test(refused.guard) && refused.thumbs === 1, refused.guard);
    check(view + ': a refused message left no file on the Mac', !fs.existsSync(path.join(ma.dir, 'remote-images')) || fs.readdirSync(path.join(ma.dir, 'remote-images')).length === 0);
    // the real send: two pictures and words
    await page.evaluate((pane) => { __ma.att.get(pane).length = 0; __ma.render(); }, pane);
    await page.setInputFiles('#w-file', [small, tiny2]); await page.waitForFunction(() => document.querySelectorAll('#w-thumbs .th img').length === 2, null, { timeout: 8000 });
    await page.fill('#w-msg', 'what do these show? ' + view);
    await page.click('#w-send');
    const logOf = () => { try { return fs.readFileSync(path.join(ma.dir, 'fake-chat.jsonl'), 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)); } catch { return []; } };
    const got = await until(() => logOf().find((e) => e.images), 12000);
    check(view + ': the message reached the pane with the saved paths in it', !!got && got.images.length === 2 && /what do these show\?/.test(got.text) && got.images.every((i) => got.text.includes(i.path)), got && got.text.replace(/\n/g, ' | '));
    const imgDir = path.join(ma.dir, 'remote-images');
    check(view + ': the folder is private (0700) and the files are 0600 with names the Mac made (32 hex + extension), not the phone\'s', !!got && (fs.statSync(imgDir).mode & 0o777) === 0o700 && got.images.every((i) => i.mode === '0o600' && /^[0-9a-f]{32}\.png$/.test(path.basename(i.path)) && path.dirname(i.path) === fs.realpathSync(imgDir) || path.dirname(i.path) === imgDir), got && JSON.stringify(got.images.map((i) => path.basename(i.path) + ' ' + i.mode)) + ' dir ' + (fs.statSync(imgDir).mode & 0o777).toString(8));
    check(view + ': fake claude opened the files from the paths and saw exactly what the page sent (png 64x48, png 40x40)', !!got && got.images[0].kind === 'png' && got.images[0].size.join('x') === '64x48' && got.images[1].size.join('x') === '40x40', got && JSON.stringify(got.images.map((i) => i.kind + ' ' + (i.size || []).join('x') + ' ' + i.bytes + 'B')));
    await page.waitForFunction(() => /I see/.test(document.getElementById('chat').innerText), null, { timeout: 15000 }).catch(() => {});
    await page.waitForTimeout(500);
    const after = await page.evaluate(() => ({ thumbs: document.querySelectorAll('#w-thumbs .th').length, text: document.getElementById('w-msg').value, chat: document.getElementById('chat').innerText, jump: (document.getElementById('chat').scrollHeight - document.getElementById('chat').scrollTop - document.getElementById('chat').clientHeight) }));
    check(view + ': after the send the thumbnails and the text are cleared, the chat shows the turn and claude\'s answer about the pictures, at the end', after.thumbs === 0 && after.text === '' && /Image #1/.test(after.chat) && /I see: png 64x48/.test(after.chat) && after.jump <= 4, after.chat.replace(/\n+/g, ' | ').slice(-200));
    await page.screenshot({ path: path.join(OUT, view + '-images-4-sent.png') });
    check(view + ': no console errors and no CSP violations', bad.length === 0 && (await page.evaluate(() => window.__csp.length)) === 0, bad.join(' ; '));
    await ctx.close(); ma.stop();
  }
  { // a phone that may only view has no attach button and no message box; the server refuses it too (see e2e.mjs and the Rust tests)
    const ma = await startMA('imgview', ['--remote-web-mode', 'view']); const pane = spawnPane(ma, 'chat', { FAKE_IMAGES: '1' });
    await until(() => ma.ctl({ op: 'list' }).panes.find((p) => p.pane === pane)?.ui === 'idle', 10000);
    const { ctx, page } = await phone({ ma, pane }, 'phone-375');
    const v = await page.evaluate(() => { const vis = (id) => { const e = document.getElementById(id); if (!e) return false; const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).display !== 'none'; }; return { attach: vis('w-attach'), msg: vis('w-msg'), lock: vis('w-lock') }; });
    check('view only: no attach button and no message box, the lock note instead', !v.attach && !v.msg && v.lock, JSON.stringify(v));
    await ctx.close(); ma.stop();
  }
}
await browser.close();
log(fails ? '\nFAILED: ' + fails : '\nALL PASSED');
logf.end(); process.exit(fails ? 1 : 0);
