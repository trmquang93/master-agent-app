/* master-agent remote: mockup behaviour. No backend, fake data, no build step.
   Routes are hashes: #screen/state.  Query: ?theme=light|dark  ?sim (fake iPhone safe areas)  ?clean (no mock helpers)  ?still (no animation)  ?bare (no desktop stage) */
(() => {
  const q = new URLSearchParams(location.search);
  const root = document.documentElement;
  if (q.get('theme')) root.dataset.theme = q.get('theme');
  if (q.has('sim')) root.dataset.sim = '';
  if (q.has('clean')) root.dataset.clean = '';
  if (q.has('still')) root.dataset.still = '';
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];

  /* every screen and state: the stage list, the router defaults, and tools/capture.mjs (reads window.MOCK_ROUTES) */
  const ROUTES = [
    ['1 Pair', [['pair/connecting', 'connecting'], ['pair/choose', 'control or view only'], ['pair/refused', 'QR already used'], ['pair/expired', 'QR expired'], ['pair/locked', 'too many tries']]],
    ['2 Home', [['home', 'master + workers'], ['home/view', 'view only']]],
    ['3 Worker', [['worker', 'chat + keys'], ['worker/busy', 'busy'], ['worker/typing', 'typing (keyboard up)'], ['worker/refused', 'send refused by the guard'], ['worker/view', 'view only']]],
    ['4 Dialog', [['dialog/permission', 'permission'], ['dialog/trust', 'trust folder'], ['dialog/view', 'view only'], ['dialog/sent', 'answered']]],
    ['5 Terminal', [['terminal', 'xterm drill-down (rotate for landscape)']]],
    ['6 Items', [['items', 'open items'], ['items/open', 'item expanded'], ['items/empty', 'none']]],
    ['7 Settings', [['settings', 'on the LAN'], ['settings/relay', 'via relay + Home Screen app'], ['settings/revoke', 'revoke a phone']]],
    ['8 Offline', [['offline/reconnecting', 'reconnecting'], ['offline/relay-down', 'relay down'], ['offline/mac-away', 'Mac not connected'], ['offline/revoked', 'signed out']]],
  ];
  window.MOCK_ROUTES = ROUTES;
  const DEFAULT = { pair: 'connecting', worker: 'chat', dialog: 'permission', offline: 'reconnecting', home: '', items: '', settings: '', terminal: '' };
  const SCREENS = Object.keys(DEFAULT);

  /* ---- shared pieces ---- */
  const CONN = {
    default: ['live', 'LAN · 38 ms', 'live'],
    'settings/relay': ['live', 'relay · 96 ms', 'live'],
    'offline/reconnecting': ['reconnecting', 'LAN · —', 'warn'],
    'offline/relay-down': ['offline', 'relay · —', 'down'],
    'offline/mac-away': ['mac away', 'relay · 74 ms', 'warn'],
    'offline/revoked': ['signed out', '', 'down'],
  };
  const conn = (k) => { const c = CONN[k] || CONN.default; return '<b class="' + c[2] + '">' + c[0] + '</b>' + (c[1] ? '<br>' + c[1] + ' · e2e' : ''); };

  const tabs = (screen) => {
    const t = [['home', '#home', '▤', 'Workers', '<span class="badge">3</span>'], ['items', '#items', '≡', 'Items', ''], ['settings', '#settings', '⚙︎', 'Settings', '']];
    return '<nav class="tabs" aria-label="Sections">' + t.map(([id, href, g, name, badge]) => '<a class="tab' + (id === screen ? ' on' : '') + '" href="' + href + '"' + (id === screen ? ' aria-current="page"' : '') + '><span class="g">' + g + '</span>' + name + badge + '</a>').join('') + '</nav>';
  };

  const key = (label, aria, cls) => '<button class="key ' + (cls || '') + '" data-key="' + label + '" aria-label="' + aria + ((cls || '').includes('hold') ? ' (hold)' : '') + '">' + label + '</button>';
  const KEYS = [['Esc', 'Escape'], ['Tab', 'Tab'], ['⇧⏎', 'Shift Enter, new line'], ['⌫', 'Backspace'], ['^C', 'Control C', 'hold'], ['^D', 'Control D', 'hold'],
    ['←', 'Left'], ['↑', 'Up'], ['↓', 'Down'], ['→', 'Right'], ['⏎', 'Enter']];
  const keysHTML = (state) => KEYS.map(([l, a, c]) => key(l, a, (c || '') + (state === 'busy' && l === 'Esc' ? ' hot' : ''))).join('') + '<button class="key x" aria-label="Fewer keys" data-collapse>▾</button>';
  const keysCompact = () => KEYS.map(([l, a, c]) => key(l, a, c)).join('');
  const termKeys = () => ['Esc', 'Tab', '⇧⏎', '↑', '↓', '←', '→', '⏎', '^C', '^D'].map((l) => key(l, l, l === '^C' || l === '^D' ? 'hold' : '')).join('');

  /* the fake terminal: 100 columns like the Mac pane, claude's own look */
  const W = 100;
  const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;');
  const seg = (c, t) => (c ? '<span class="' + c + '">' + esc(t) + '</span>' : esc(t));
  const line = (...segs) => segs.map(([c, t]) => seg(c, t)).join('');
  const pad = (t, n) => ['', ' '.repeat(Math.max(0, n - [...t].length))];
  const yrow = (c, t) => line(['y', '│ '], [c, t], pad(t, W - 4), ['y', ' │']);
  const term = () => [
    line(['c b', '> '], ['b', 'Fix the receipt screen crash on iPad, then push the branch.']),
    '',
    line(['', '⏺ I\'ll reproduce the crash first, then fix it.']),
    '',
    line(['g', '⏺ '], ['b', 'Bash'], ['', "(xcodebuild test -scheme Receipt -destination 'platform=iOS Simulator,name=iPad')"]),
    line(['d', "  ⎿  Test Case 'testRotateToLandscape' failed (0.412 seconds)"]),
    line(['d', '     Fatal error: Index out of range at ReceiptView.swift:44']),
    '',
    line(['g', '⏺ '], ['b', 'Update'], ['', '(Sources/Receipt/ReceiptView.swift)']),
    line(['d', '  ⎿  Updated Sources/Receipt/ReceiptView.swift with 6 additions and 2 removals']),
    line(['d', '      41  '], ['', '  let columns = sizeClass == .regular ? 3 : 2']),
    line(['d', '      42  '], ['r', '-   let width = geo.size.width / CGFloat(columns - 1)']),
    line(['d', '      42  '], ['g', '+   guard columns > 0 else { return EmptyView() }']),
    line(['d', '      43  '], ['g', '+   let width = geo.size.width / CGFloat(columns)']),
    '',
    line(['g', '⏺ '], ['b', 'Bash'], ['', '(xcodebuild test -scheme Receipt …)']),
    line(['d', '  ⎿  Test Suite \'ReceiptTests\' passed (12 tests, 0 failures)']),
    '',
    line(['', '⏺ Tests pass on the iPad simulator. Pushing the branch so CI can run.']),
    '',
    line(['y', '╭' + '─'.repeat(W - 2) + '╮']),
    yrow('b', 'Bash command'),
    yrow('', '  git push origin fix/receipt-crash'),
    yrow('d', '  Push the fix branch'),
    yrow('', ''),
    yrow('', 'Do you want to proceed?'),
    yrow('c b', '❯ 1. Yes'),
    yrow('', "  2. Yes, and don't ask again for git push commands in /Users/quangtran/Projects/ios-checkout"),
    yrow('', '  3. No, and tell Claude what to do differently (esc)'),
    line(['y', '╰' + '─'.repeat(W - 2) + '╯']),
  ].join('\n');

  const INJECT = { keys: (s) => keysHTML(s.state), 'keys-compact': keysCompact, term, termkeys: termKeys, conn: (s) => conn(s.screen + '/' + s.state) };

  /* ---- router ---- */
  const toast = (t) => { const el = $('.screen.on .toast'); if (!el) return; el.textContent = t; el.classList.add('on'); clearTimeout(toast.t); toast.t = setTimeout(() => el.classList.remove('on'), 1400); };
  const parse = () => { const [screen, ...r] = (location.hash.slice(1) || 'home').split('/'); const s = SCREENS.includes(screen) ? screen : 'home'; return { screen: s, state: r.join('/') || DEFAULT[s] }; };
  const route = () => {
    const s = parse();
    $$('.screen').forEach((el) => el.classList.toggle('on', el.dataset.screen === s.screen));
    const el = $('#s-' + s.screen);
    $$('[data-only]', el).forEach((n) => { n.hidden = !n.dataset.only.split(/\s+/).includes(s.state); });
    $$('[data-not]', el).forEach((n) => { n.hidden = n.dataset.not.split(/\s+/).includes(s.state); });
    $$('[data-inject]', el).forEach((n) => { const k = n.dataset.inject; n.innerHTML = k === 'tabs' ? tabs(s.screen) : INJECT[k](s); });
    $$('[data-view-off]', el).forEach((n) => { n.disabled = s.state === 'view'; });
    document.body.dataset.screen = s.screen; document.body.dataset.state = s.state;
    if (parent !== window) parent.postMessage({ mockRoute: s.state === DEFAULT[s.screen] ? s.screen : s.screen + '/' + s.state }, '*');
    $$('.chat', el).forEach((c) => { c.scrollTop = c.scrollHeight; });   // a chat opens on its newest turn
    zoom(null);
    spin();
  };
  addEventListener('hashchange', () => { if (!stage) route(); });

  /* ---- braille spinner (the TUI's frames); ?still = a fixed frame, reduced motion = none ---- */
  const FR = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
  let fr = 2; const spin = () => $$('.spin').forEach((n) => { n.textContent = FR[fr % FR.length]; });
  if (!q.has('still') && !matchMedia('(prefers-reduced-motion: reduce)').matches) setInterval(() => { fr++; spin(); }, 100);

  /* ---- interactions ---- */
  document.addEventListener('click', (e) => {
    const t = e.target.closest('button, a');
    if (!t) return;
    if (t.dataset.radio) { $$('[data-radio="' + t.dataset.radio + '"]').forEach((n) => n.setAttribute('aria-checked', String(n === t))); }
    else if (t.dataset.seg) { $$('[data-seg="' + t.dataset.seg + '"]').forEach((n) => n.setAttribute('aria-pressed', String(n === t))); }
    else if (t.getAttribute('role') === 'switch' && !t.disabled) { t.setAttribute('aria-checked', String(t.getAttribute('aria-checked') !== 'true')); }
    else if (t.hasAttribute('data-item')) { t.classList.toggle('open'); }
    else if (t.dataset.revoke) { location.hash = '#offline/revoked'; }
    else if (t.dataset.answer && !t.disabled) { location.hash = '#dialog/sent'; }
    else if (t.hasAttribute('data-send')) { const ta = $('.screen.on textarea:not([hidden])'); if (ta && ta.value) { ta.value = ''; toast('Sent'); } else toast('Nothing to send'); }
    else if (t.hasAttribute('data-collapse')) { $$('.screen.on .keys').forEach((n) => n.classList.toggle('compact')); }
    else if (t.dataset.key && !t.classList.contains('hold')) { t.classList.add('hot'); setTimeout(() => t.classList.remove('hot'), 160); toast('Sent ' + t.dataset.key); }
    else if (t.dataset.zoom !== undefined) { zoom(+t.dataset.zoom); }
  });
  /* ^C and ^D are one tap from ending or interrupting a claude session: they only fire after a 0.5 s hold */
  let hold;
  document.addEventListener('pointerdown', (e) => {
    const k = e.target.closest('.key.hold'); if (!k) return;
    k.classList.add('holding'); hold = setTimeout(() => { k.classList.remove('holding'); toast('Sent ' + k.dataset.key); hold = null; }, 500);
  });
  const release = (e) => { const k = e.target.closest && e.target.closest('.key.hold'); $$('.key.holding').forEach((n) => n.classList.remove('holding')); if (hold) { clearTimeout(hold); hold = null; if (k) toast('Hold ' + k.dataset.key + ' to send'); } };
  document.addEventListener('pointerup', release); document.addEventListener('pointercancel', release);

  /* terminal zoom: A- A+ fit, and a two-finger pinch. The pane's own size never changes (the phone must not resize the Mac's pane). */
  let size = 11;
  const zoom = (d) => {
    const p = $('pre.xterm'); if (!p) return;
    if (d === 0) { const sc = $('.term-scroll'); size = Math.max(5, Math.floor((sc.clientWidth - 16) / (W * 0.602))); }
    else if (d) size = Math.min(20, Math.max(5, size + d));
    p.style.setProperty('--tsize', size + 'px');
  };
  let pinch0;
  const dist = (e) => Math.hypot(e.touches[0].clientX - e.touches[1].clientX, e.touches[0].clientY - e.touches[1].clientY);
  document.addEventListener('touchstart', (e) => { if (e.touches.length === 2 && e.target.closest('.term-scroll')) pinch0 = [dist(e), size]; });
  document.addEventListener('touchmove', (e) => { if (pinch0 && e.touches.length === 2) { size = Math.min(20, Math.max(5, Math.round(pinch0[1] * dist(e) / pinch0[0]))); zoom(null); } }, { passive: true });
  document.addEventListener('touchend', () => { pinch0 = null; });

  /* ---- desktop stage: screen picker and a phone-sized frame (not on a phone, not in ?bare / ?clean) ---- */
  const stage = !q.has('bare') && !q.has('clean') && innerWidth >= 900;
  if (stage) {
    document.body.classList.add('stage');
    let w = 390, h = 844, theme = q.get('theme') || '', land = false;
    const sb = $('#stage');
    sb.innerHTML = '<nav><h1>master-agent remote</h1><p>Mockup of the phone page. Fake data, no backend. Click through the frame, or jump to any state.</p>' +
      ROUTES.map(([g, items]) => '<h2>' + g + '</h2>' + items.map(([r, label]) => '<a href="#' + r + '">' + label + '</a>').join('')).join('') + '</nav>' +
      '<main><div class="ctl" id="ctl"></div><iframe title="phone" id="frame"></iframe></main>';
    const frame = $('#frame');
    const load = () => { frame.src = 'index.html?bare&sim' + (theme ? '&theme=' + theme : '') + (location.hash || '#home'); };
    const draw = () => {
      frame.style.width = (land ? h : w) + 'px'; frame.style.height = (land ? w : h) + 'px'; load();
      $('#ctl').innerHTML = ['390', '430'].map((l) => '<button aria-pressed="' + (String(w) === l) + '" data-w="' + l + '">' + l + '</button>').join('') +
        ['auto', 'light', 'dark'].map((t) => '<button aria-pressed="' + ((theme || 'auto') === t) + '" data-t="' + t + '">' + t + '</button>').join('') +
        '<button aria-pressed="' + land + '" data-land>rotate</button>';
    };
    sb.addEventListener('click', (e) => {
      const b = e.target.closest('button'); if (!b) return;
      if (b.dataset.w) { w = +b.dataset.w; h = w === 390 ? 844 : 932; }
      if (b.dataset.t) theme = b.dataset.t === 'auto' ? '' : b.dataset.t;
      if ('land' in b.dataset) land = !land;
      draw();
    });
    addEventListener('hashchange', load);
    addEventListener('message', (e) => { if (e.data && e.data.mockRoute) $$('.stagebox nav a').forEach((a) => a.classList.toggle('on', a.getAttribute('href') === '#' + e.data.mockRoute)); });
    draw();
  } else { route(); }
})();
