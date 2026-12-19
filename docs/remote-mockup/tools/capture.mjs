// Captures every screen+state of the mockup headless (Chrome via playwright-core) and checks it.
//   node docs/remote-mockup/tools/capture.mjs <out-dir>
// Per capture it asserts: no console errors, nothing wider than the viewport (outside scroll areas), every tap target >= 44x44,
// every text input >= 16px, every control inside the safe area. It also checks the text-colour contrast of both themes.
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_CORE || '/opt/homebrew/lib/node_modules/@playwright/cli/node_modules/playwright-core');
const here = path.dirname(fileURLToPath(import.meta.url));
const index = pathToFileURL(path.join(here, '..', 'index.html')).href;
const out = path.resolve(process.argv[2] || '.local/qa-evidence/remote-mockup');
mkdirSync(out, { recursive: true });

const PORTRAIT = [[390, 844], [430, 932]];
const LANDSCAPE = [[844, 390], [932, 430]];
const LAND_ROUTES = ['terminal', 'worker', 'worker/typing', 'dialog/permission'];
const THEMES = ['light', 'dark'];
const slug = (r) => r.replace(/\//g, '-');

const browser = await chromium.launch({ channel: 'chrome', headless: true });
const report = []; let failures = 0;
const log = (s) => { report.push(s); console.log(s); };

const pageChecks = () => {
  const vis = (el) => { const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none' && !el.closest('[hidden]'); };
  const sel = 'button, a[href], input, textarea, select, summary, [role=switch], [role=radio]';
  const W = innerWidth, H = innerHeight, cs0 = getComputedStyle(document.documentElement);
  const px = (n) => parseFloat(getComputedStyle(document.documentElement).getPropertyValue(n)) || 0;
  const probe = document.createElement('div'); document.body.appendChild(probe);
  const safe = { t: 0, b: 0, l: 0, r: 0 };
  probe.style.cssText = 'position:fixed;visibility:hidden;padding:var(--sat) var(--sar) var(--sab) var(--sal)';
  const ps = getComputedStyle(probe); safe.t = parseFloat(ps.paddingTop); safe.r = parseFloat(ps.paddingRight); safe.b = parseFloat(ps.paddingBottom); safe.l = parseFloat(ps.paddingLeft); probe.remove();
  const small = [], tiny = [], outside = [], wide = [];
  for (const el of document.querySelectorAll(sel)) {
    if (!vis(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 43.5 || r.height < 43.5) small.push(describe(el) + ' ' + Math.round(r.width) + 'x' + Math.round(r.height));
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) && parseFloat(getComputedStyle(el).fontSize) < 16) tiny.push(describe(el));
    // content in a vertical scroller may sit below the fold; a horizontal scroller may hold keys off to the side. Everything else must sit in the safe rect.
    const vScroll = el.closest('.scroll, .center, .answer'), hScroll = el.closest('.keys.compact, .term-keys, .filters');
    const badV = !vScroll && (r.top < safe.t - 0.5 || r.bottom > H - safe.b + 0.5);
    const badH = !hScroll && (r.left < safe.l - 0.5 || r.right > W - safe.r + 0.5);
    if (badV || badH) outside.push(describe(el) + ' ' + [r.left, r.top, r.right, r.bottom].map(Math.round).join(','));
  }
  for (const el of document.querySelectorAll('.screen.on *')) {
    if (!vis(el) || el.closest('.term-scroll, .cmd, .keys.compact, .filters, .term-keys, details pre, .kbd, .sim-status, .sim-home')) continue;
    const r = el.getBoundingClientRect();
    if (r.right > W + 0.5 || r.left < -0.5) wide.push(describe(el) + ' ' + Math.round(r.left) + '..' + Math.round(r.right));
  }
  function describe(el) { return el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/).join('.') : '') + (el.dataset && el.dataset.key ? '[' + el.dataset.key + ']' : '') + ':"' + (el.getAttribute('aria-label') || el.textContent || '').trim().slice(0, 18) + '"'; }
  return { small, tiny, outside, wide, docOverflow: document.scrollingElement.scrollWidth > W, safe };
};

const lum = (hex) => { const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]; };
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

let total = 0;
for (const theme of THEMES) {
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, colorScheme: theme, hasTouch: true, isMobile: true });
  const page = await ctx.newPage();
  const errors = [];
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('pageerror', (e) => errors.push(String(e)));
  await page.goto(index + '?bare&sim&still&clean&theme=' + theme + '#home'); await page.waitForTimeout(100);
  const routes = (await page.evaluate(() => window.MOCK_ROUTES)).flatMap(([, items]) => items.map(([r]) => r));

  // contrast of the theme's colours
  const vars = await page.evaluate(() => { const g = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim(); return Object.fromEntries(['--bg', '--surface', '--fg', '--dim', '--busy-t', '--idle-t', '--alert-t', '--cyan', '--diff-add', '--diff-del', '--busy', '--idle', '--alert', '--other'].map((n) => [n, g(n)])); });
  const rows = [];
  for (const [fg, bgs, min] of [['--fg', ['--bg', '--surface'], 4.5], ['--dim', ['--bg', '--surface'], 4.5], ['--busy-t', ['--bg', '--surface'], 4.5], ['--idle-t', ['--bg', '--surface'], 4.5], ['--alert-t', ['--bg', '--surface'], 4.5], ['--cyan', ['--bg', '--surface'], 4.5], ['--diff-add', ['--surface'], 4.5], ['--diff-del', ['--surface'], 4.5], ['--busy', ['--bg'], 3], ['--idle', ['--bg'], 3], ['--alert', ['--bg'], 3], ['--other', ['--bg'], 3]])
    for (const b of bgs) { const r = ratio(vars[fg], vars[b]); const ok = r >= min; if (!ok) failures++; rows.push((ok ? 'ok   ' : 'FAIL ') + theme + ' ' + fg + ' ' + vars[fg] + ' on ' + b + ' ' + vars[b] + ' = ' + r.toFixed(2) + ' (>= ' + min + ')'); }
  rows.forEach(log);

  const shoot = async (w, h, route, tag) => {
    await page.setViewportSize({ width: w, height: h });
    errors.length = 0;
    await page.goto(index + '?bare&sim&still&clean&theme=' + theme + '#' + route);
    await page.evaluate((r) => { location.hash = '#' + r; }, route); // same-document navigations still run the router
    await page.waitForTimeout(60);
    const c = await page.evaluate(pageChecks);
    const dir = path.join(out, w + 'x' + h + '-' + theme); mkdirSync(dir, { recursive: true });
    const file = path.join(dir, slug(route) + '.png');
    await page.screenshot({ path: file });
    const bad = [];
    if (errors.length) bad.push('console errors: ' + errors.join(' | '));
    if (c.docOverflow) bad.push('document scrolls sideways');
    if (c.wide.length) bad.push('wider than the viewport: ' + c.wide.slice(0, 4).join('; '));
    if (c.small.length) bad.push('tap target < 44: ' + c.small.slice(0, 5).join('; '));
    if (c.tiny.length) bad.push('input font < 16px: ' + c.tiny.join('; '));
    if (c.outside.length) bad.push('outside the safe area: ' + c.outside.slice(0, 4).join('; '));
    if (['home', 'items', 'settings'].includes(route)) { // the same screen scrolled to its end
      await page.evaluate(() => { const s = document.querySelector('.screen.on .scroll'); if (s) s.scrollTop = s.scrollHeight; });
      await page.screenshot({ path: path.join(dir, slug(route) + '-scrolled.png') });
    }
    total++; if (bad.length) failures++;
    log((bad.length ? 'FAIL ' : 'ok   ') + w + 'x' + h + ' ' + theme + ' ' + route + (bad.length ? '\n       ' + bad.join('\n       ') : ''));
  };
  for (const [w, h] of PORTRAIT) for (const r of routes) await shoot(w, h, r);
  for (const [w, h] of LANDSCAPE) for (const r of LAND_ROUTES) await shoot(w, h, r);
  await ctx.close();
}

// contact sheets: every state, light and dark side by side
const routesAll = (() => null)();
const ctx2 = await browser.newContext({ viewport: { width: 1600, height: 900 }, deviceScaleFactor: 1 });
const sp = await ctx2.newPage();
const pg = await (await browser.newContext()).newPage();
await pg.goto(index + '?bare'); const groups = await pg.evaluate(() => window.MOCK_ROUTES);
const sheet = (size, per) => {
  const [w, h] = size.split('x').map(Number); const tw = 200, th = Math.round(200 * h / w);
  const tiles = groups.flatMap(([g, items]) => items.map(([r, label]) => '<figure><div class="pair"><img src="' + size + '-light/' + slug(r) + '.png" width="' + tw + '" height="' + th + '"><img src="' + size + '-dark/' + slug(r) + '.png" width="' + tw + '" height="' + th + '"></div><figcaption><b>' + g + '</b> ' + r + '<br>' + label + '</figcaption></figure>')).join('');
  return '<!doctype html><meta charset=utf-8><style>body{margin:0;padding:24px;background:#222;color:#eee;font:13px/1.35 ui-monospace,Menlo,monospace}h1{font-size:18px;margin:0 0 4px}p{margin:0 0 18px;color:#aaa}main{display:grid;grid-template-columns:repeat(' + per + ',max-content);gap:22px 26px}figure{margin:0}.pair{display:flex;gap:6px}img{display:block;border-radius:14px;outline:1px solid #444}figcaption{margin-top:6px;max-width:' + (tw * 2 + 6) + 'px}</style><h1>master-agent remote: mockup, ' + size + ' (light | dark)</h1><p>every screen and state</p><main>' + tiles + '</main>';
};
for (const [size, per] of [['390x844', 5], ['430x932', 5]]) {
  const f = path.join(out, 'contact-' + size + '.html'); writeFileSync(f, sheet(size, per));
  await sp.goto(pathToFileURL(f).href); await sp.waitForTimeout(300);
  await sp.setViewportSize({ width: 1600, height: 900 });
  await sp.screenshot({ path: path.join(out, 'contact-sheet-' + size + '.png'), fullPage: true });
}
{ // landscape sheet
  const rows = LAND_ROUTES.map((r) => '<figure>' + ['light', 'dark'].map((t) => '<img src="844x390-' + t + '/' + slug(r) + '.png" width="420">').join('') + '<figcaption>' + r + '</figcaption></figure>').join('');
  const f = path.join(out, 'contact-844x390.html');
  writeFileSync(f, '<!doctype html><meta charset=utf-8><style>body{margin:0;padding:24px;background:#222;color:#eee;font:13px ui-monospace,Menlo,monospace}figure{margin:0 0 18px}img{border-radius:12px;margin-right:8px;outline:1px solid #444}</style><h1 style="font-size:18px">landscape 844x390 (light | dark)</h1>' + rows);
  await sp.goto(pathToFileURL(f).href); await sp.waitForTimeout(300);
  await sp.screenshot({ path: path.join(out, 'contact-sheet-landscape.png'), fullPage: true });
}
await browser.close();
log('\n' + total + ' captures, ' + failures + ' failing checks');
writeFileSync(path.join(out, 'checks.txt'), report.join('\n') + '\n');
process.exit(failures ? 1 : 0);
