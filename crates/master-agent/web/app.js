// master-agent remote: the phone page. Pairs with the one-time token in the URL fragment, then shows the workers, their items and terminals.
// Everything the page shows comes from the window over one sealed WebSocket; nothing is fetched from anywhere else.
(() => {
  'use strict';
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
  const S = {
    ws: null, authed: false, everAuthed: false, cipher: null, mode: 'control', device: 0, final: false,
    panes: new Map(), master: null, items: { items: [], done: [] }, devices: [], you: 0,
    net: { attempt: 0, lostAt: 0, nextAt: 0, latency: null, timer: 0, ping: 0, lastRx: 0 },
    feed: new Map(), feedGen: 0, follow: new Map(), unseen: new Map(), att: new Map(), attBusy: 0, imgErr: '', sending: null, tools: new Set(), pair: { state: 'none' }, answered: null, guard: null, kind: 'all', open: new Set(), fontSize: 11,
  };
  window.__ma = S; // test hook: the headless browser reads this (and S.render() after it sets state the window could not make in a test)

  // --- bytes <-> base64 ---
  const b2s = (u8) => { let s = ''; for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000)); return btoa(s); };
  const s2b = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
  const urlb = (s) => s2b(s.replace(/-/g, '+').replace(/_/g, '/'));

  // --- credentials: the fragment once, then storage; the token is never left in the address bar or the history ---
  const frag = new URLSearchParams(location.hash.slice(1));
  let token = frag.get('t');
  let keyB64 = frag.get('k');
  if (token || keyB64) history.replaceState(null, '', location.pathname);
  if (!token) {
    try { const j = JSON.parse(localStorage.getItem('ma-remote') || '{}'); keyB64 = j.k || null; S.session = j.session || null; } catch (e) { /* none */ }
  }

  // --- E2E: NaCl secretbox, nonce = dir(1) | salt(15) | counter(8) ---
  function mkCipher(key) {
    const salt = crypto.getRandomValues(new Uint8Array(15));
    let ctr = 0, peerSalt = null, peerCtr = -1;
    return {
      seal(text) {
        const n = new Uint8Array(24); n[0] = 2; n.set(salt, 1);
        new DataView(n.buffer).setUint32(16, Math.floor(ctr / 2 ** 32)); new DataView(n.buffer).setUint32(20, ctr >>> 0); ctr++;
        const ct = nacl.secretbox(new TextEncoder().encode(text), n, key);
        const out = new Uint8Array(24 + ct.length); out.set(n); out.set(ct, 24); return b2s(out);
      },
      open(b64) {
        const b = s2b(b64); const n = b.subarray(0, 24);
        const c = new DataView(n.buffer, n.byteOffset).getUint32(16) * 2 ** 32 + new DataView(n.buffer, n.byteOffset).getUint32(20);
        if (n[0] !== 1) throw new Error('direction');
        const s = Array.from(n.subarray(1, 16)).join(',');
        if ((peerSalt && peerSalt !== s) || c <= peerCtr) throw new Error('replay');
        const p = nacl.secretbox.open(b.subarray(24), n, key);
        if (!p) throw new Error('bad key');
        peerSalt = s; peerCtr = c; return new TextDecoder().decode(p);
      },
    };
  }

  // --- the connection ---
  function tx(obj) {
    if (!S.ws || S.ws.readyState !== 1 || !S.cipher) return false;
    S.ws.send(S.cipher.seal(JSON.stringify(obj)));
    return true;
  }
  function connect() {
    clearTimeout(S.net.timer);
    if (S.final || !keyB64) return;
    if (S.ws) { S.ws.onclose = null; S.ws.onmessage = null; try { S.ws.close(); } catch (e) { /* closed */ } }
    S.authed = false;
    try { S.cipher = mkCipher(urlb(keyB64)); } catch (e) { return signedOut('This link is broken. Show a new QR in the master-agent window.'); }
    const ws = new WebSocket((location.protocol === 'https:' ? 'wss:' : 'ws:') + '//' + location.host + '/ws');
    S.ws = ws; S.gotChallenge = false;
    ws.onopen = () => { if (S.pair.state === 'connecting') { S.pair.found = true; render(); } };
    ws.onmessage = (e) => {
      let m;
      try { m = JSON.parse(S.cipher.open(e.data)); } catch (err) {
        // the first message is the server's challenge: if it does not open, the key is not the Mac's (it started again, or revoked everything)
        if (!S.gotChallenge) { ws.onclose = null; ws.close(); return signedOut('The Mac has a new key since this phone paired.'); }
        ws.close(); return;
      }
      S.gotChallenge = true; S.net.lastRx = Date.now();
      onMsg(m);
    };
    ws.onclose = () => { if (ws === S.ws) lost(); };
  }
  function lost() {
    S.authed = false; clearInterval(S.net.ping);
    if (S.final) return;
    S.net.attempt++;
    if (!S.net.lostAt) S.net.lostAt = Date.now();
    const wait = Math.min(1000 * 2 ** (S.net.attempt - 1), 15000);
    S.net.nextAt = Date.now() + wait;
    S.net.timer = setTimeout(connect, wait);
    render();
  }
  function onMsg(m) {
    if (m.t === 'challenge') {
      const hello = { t: 'hello', c: m.c, label: guessName() };
      if (token) hello.token = token; else if (S.session) hello.session = S.session;
      S.pair.hello = true; tx(hello); render();
    } else if (m.t === 'hello_ok') {
      const fresh = !!m.session;
      S.authed = true; S.everAuthed = true; S.mode = m.mode; S.device = m.device; token = null;
      S.net.attempt = 0; S.net.lostAt = 0; S.feedGen++;
      if (m.session) { S.session = m.session; localStorage.setItem('ma-remote', JSON.stringify({ session: m.session, k: keyB64 })); }
      S.net.ping = setInterval(ping, 5000); ping();
      S.pair = fresh ? { state: 'choose', grant: m.mode } : { state: 'done' };
      render();
    } else if (m.t === 'denied') {
      if (/^locked/.test(m.reason || '')) { S.pair = { state: 'locked', until: Date.now() + 60000 }; clearTimeout(S.net.timer); return render(); }
      if (token) { S.final = true; S.pair = { state: 'refused' }; return render(); }
      signedOut('The Mac no longer knows this phone: it was revoked on the Mac, or its seven days ran out.');
    } else if (m.t === 'init') {
      for (const p of S.panes.values()) { p.term.dispose(); p.el?.remove(); }
      S.panes.clear();
      for (const info of m.panes) addPane(info);
      S.master = m.master; S.items = m.items || { items: [], done: [] };
      render();
    } else if (m.ev) onEvent(m);
  }
  function ping() { tx({ t: 'ping', ts: performance.now() }); }
  setInterval(() => { // a connection that has been silent too long is gone (a phone that slept, a Wi-Fi that changed)
    if (S.authed && Date.now() - S.net.lastRx > 18000) { S.ws.close(); }
    if (S.pair.state === 'locked' && Date.now() >= S.pair.until) { S.pair = { state: 'connecting' }; connect(); }
    if (!S.authed && S.net.lostAt) renderOff();
    if (S.pair.state === 'locked') render();
  }, 1000);

  function guessName() {
    const ua = navigator.userAgent;
    return /iPad/.test(ua) ? 'iPad' : /iPhone/.test(ua) ? 'iPhone' : /Android/.test(ua) ? 'Android phone' : 'Phone';
  }

  // --- panes: one terminal each (not opened until its terminal screen is shown), fed with the pane's own bytes ---
  function addPane(info) {
    const term = new Terminal({ rows: info.rows, cols: info.cols, scrollback: 1000, fontSize: S.fontSize, cursorBlink: false, allowProposedApi: true, disableStdin: true,
      fontFamily: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace', theme: { background: '#000000', foreground: '#e6e6e6' } });
    if (info.snap) term.write(s2b(info.snap));
    const p = { id: info.pane, name: info.name, rows: info.rows, cols: info.cols, state: info.state || {}, at: performance.now(), term, el: null, exited: false };
    S.panes.set(info.pane, p);
  }
  function onEvent(m) {
    const p = S.panes.get(m.pane);
    switch (m.ev) {
      case 'out': if (p) { p.term.write(s2b(m.b64)); dirty(); feedSoon(p.id); } break;
      case 'added': addPane(m); render(); break;
      case 'removed': if (p) { p.term.dispose(); p.el?.remove(); S.panes.delete(m.pane); render(); } break;
      case 'exit': if (p) { p.exited = true; render(); } break;
      case 'reset': if (p) { p.term.reset(); p.term.resize(m.cols, m.rows); p.rows = m.rows; p.cols = m.cols; p.exited = false; dirty(); } break;
      case 'state': for (const st of m.panes) { const q = S.panes.get(st.pane); if (q) { q.state = st; q.at = performance.now(); feedSoon(q.id); } } dirty(); break;
      case 'items': S.items = m; render(); break;
      case 'feed': gotFeed(m); break;
      case 'mode': S.mode = m.mode; render(); break;
      case 'pong': S.net.latency = Math.max(1, Math.round(performance.now() - m.ts)); renderConn(); break;
      case 'devices': S.devices = m.devices; S.you = m.you; render(); break;
      case 'bye':
        S.final = true; clearInterval(S.net.ping);
        if (/revoked/.test(m.reason || '')) { signedOut('The Mac ended this session.'); } else { S.final = false; S.ws.close(); }
        break;
      case 'sent':
        S.sending = null;
        if (m.ok) { S.guard = null; S.att.delete(m.pane); S.imgErr = ''; const t = $('#w-msg'); if (t && S.sentText != null && t.value === S.sentText) { t.value = ''; t.style.height = 'auto'; } toast(m.images ? 'Sent with ' + m.images + (m.images === 1 ? ' picture' : ' pictures') : 'Sent'); } else { S.guard = { pane: m.pane, text: m.error || 'The Mac refused it.' }; }
        render(); break;
      case 'answered':
        if (!m.ok) { S.answered = null; S.dlgErr = m.code === 'dialog' ? 'The dialog changed while you tapped. Nothing was sent: look at the options again.' : (m.error || 'The Mac refused it.'); }
        render(); break;
      case 'error': S.sending = null; S.guard = { pane: S.route.id, text: (m.for || '') + ': ' + (m.error || 'refused') }; render(); break;
      case 'quit': S.final = true; signedOut('The master-agent window was closed.'); break;
    }
  }
  function signedOut(why) {
    S.final = true; S.authed = false; clearInterval(S.net.ping); clearTimeout(S.net.timer);
    if (S.ws) { S.ws.onclose = null; try { S.ws.close(); } catch (e) { /* closed */ } }
    localStorage.removeItem('ma-remote'); S.session = null;
    S.revoked = why; render();
  }

  // --- what the panes tell: state, last line, plain screen ---
  const kindOf = (p) => {
    const st = p.state || {};
    if (p.exited || (st.proc && st.proc !== 'alive')) return st.exit_status === 0 ? 'done' : 'dead';
    return ['busy', 'idle', 'trust', 'dialog', 'permission', 'held'].includes(st.ui) ? st.ui : 'starting';
  };
  const isDialog = (k) => ['trust', 'dialog', 'permission', 'held'].includes(k);
  const lane = (p) => { const k = kindOf(p); return isDialog(k) || k === 'dead' ? 'needs' : k === 'busy' || k === 'starting' ? 'working' : k === 'idle' ? 'idle' : 'done'; };
  const DOT = { busy: ['busy', '<span class="spin">⠹</span>'], starting: ['other', '◌'], idle: ['idle', '○'], trust: ['dialog', '!'], dialog: ['dialog', '!'], permission: ['dialog', '!'], held: ['dialog', '!'], dead: ['dead', '✗'], done: ['done', '✓'] };
  const dot = (k) => '<span class="dot ' + DOT[k][0] + '" aria-hidden="true">' + DOT[k][1] + '</span>';
  // icons: plain strokes drawn for this page (the colour is the text colour around them)
  const SV = (d, cls = 'ic') => '<svg class="' + cls + '" viewBox="0 0 24 24" aria-hidden="true">' + d + '</svg>';
  const PATH = {
    workers: '<rect x="3.5" y="4" width="17" height="6.5" rx="2"/><rect x="3.5" y="13.5" width="17" height="6.5" rx="2"/>',
    items: '<path d="M4 7l1.8 1.8L9 5.5M4 16.5l1.8 1.8L9 15M13 7.5h7M13 17h7"/>',
    settings: '<path d="M4 8h9M17 8h3M4 16h3M11 16h9"/><circle cx="15" cy="8" r="2"/><circle cx="9" cy="16" r="2"/>',
    qr: '<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><path d="M14 14h2v2h-2zM19 14h1M14 19h1M17 18h3v2"/>',
    mac: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M9 20h6M12 16v4"/>',
    no: '<path d="M6 6l12 12M18 6L6 18"/>',
    bang: '<path d="M12 6v8M12 18h.01"/>',
    lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
    list: '<path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01"/>',
  };
  const WORD = { busy: 'working', starting: 'starting', idle: 'idle', trust: 'needs you', dialog: 'needs you', permission: 'needs you', held: 'needs you', dead: 'ended with an error', done: 'done' };
  // the tile letter of a worker: its first character as a person reads it (a Vietnamese name keeps its marks)
  const initial = (s) => { s = String(s || '').trim(); try { return [...new Intl.Segmenter().segment(s)][0]?.segment || '·'; } catch (e) { return Array.from(s)[0] || '·'; } };
  const age = (ms) => { const s = Math.max(0, Math.round(ms / 1000)); return s < 60 ? s + 's' : s < 3600 ? Math.floor(s / 60) + 'm' : s < 86400 ? Math.floor(s / 3600) + 'h' : Math.floor(s / 86400) + 'd'; };
  const sinceOf = (p) => (p.state.ended_ms != null && kindOf(p) !== 'busy' && (kindOf(p) === 'dead' || kindOf(p) === 'done') ? p.state.ended_ms : (p.state.since_ms || 0)) + (performance.now() - p.at);
  function rows(p, n) {
    const b = p.term.buffer.active, out = [];
    for (let y = Math.max(0, b.length - n); y < b.length; y++) out.push((b.getLine(y)?.translateToString(true) || '').replace(/\s+$/, ''));
    while (out.length && !out[out.length - 1]) out.pop();
    return out;
  }
  const chrome = /^[\s─│╭╮╰╯┌┐└┘├┤┬┴┼═║╔╗╚╝▌▐█▀▄·•⏵]*$|\? for shortcuts|esc to interrupt|^\s*[>❯]\s|⏵⏵|shift\+tab|ctrl\+/i;
  function lastLine(p) {
    const k = kindOf(p), st = p.state;
    if (isDialog(k) && st.dialog_title) return st.dialog_title;
    if (k === 'dead' || k === 'done') return 'ended' + (st.exit_status != null ? ' (status ' + st.exit_status + ')' : '');
    const r = rows(p, 60);
    for (let i = r.length - 1; i >= 0; i--) if (!chrome.test(r[i]) && (r[i].match(/[\p{L}\p{N}]/gu) || []).length >= 3) return r[i].trim();
    return k === 'starting' ? 'starting…' : '';
  }
  // the screen as text, without the rules between its parts and with the empty stretches folded
  function plain(p, n = 40) {
    const out = [];
    for (const l of rows(p, 400)) {
      if (/^[─╌━\s]+$/.test(l) && l.trim()) continue;
      if (!l.trim() && (!out.length || !out[out.length - 1])) continue;
      out.push(l.trim() ? l : '');
    }
    return out.slice(-n).join('\n');
  }
  const itemsOf = (p) => (S.items.items || []).filter((i) => i.worker === p.name);

  // --- routes: #home #w/<pane> #d/<pane> #t/<pane> #items #settings ---
  function parseRoute() {
    const [v, id] = location.hash.slice(1).split('/');
    return { v: ['home', 'w', 'd', 't', 'items', 'settings'].includes(v) ? v : 'home', id: id ? +id : null };
  }
  function show(id) { $$('.screen').forEach((s) => s.classList.toggle('on', s.id === id)); document.body.dataset.screen = id.slice(2); }

  // --- drawing ---
  let pending = 0;
  function dirty() { if (!pending) pending = setTimeout(() => { pending = 0; render(); }, 250); }
  function render() {
    clearTimeout(pending); pending = 0;
    S.route = parseRoute();
    const r = S.route;
    document.body.classList.toggle('offline', !S.authed && S.everAuthed && !S.revoked);
    renderOff();
    if (S.revoked) { show('s-revoked'); return renderRevoked(); }
    if (!S.authed && !S.everAuthed) { show('s-pair'); return renderPair(); }
    if (S.pair.state === 'choose') { show('s-pair'); return renderPair(); }
    if ((r.v === 'w' || r.v === 'd' || r.v === 't') && !S.panes.has(r.id)) { location.hash = '#home'; return; }
    if (r.v === 'w') { const k = kindOf(S.panes.get(r.id)); if (isDialog(k) && !S.answered) { location.hash = '#d/' + r.id; return; } }
    if (r.v === 'd') { const k = kindOf(S.panes.get(r.id)); if (!isDialog(k) && !(S.answered && S.answered.pane === r.id)) { location.hash = '#w/' + r.id; return; } }
    const screen = { home: 's-home', w: 's-worker', d: 's-dialog', t: 's-terminal', items: 's-items', settings: 's-settings' }[r.v];
    show(screen);
    const rk = r.v + '/' + r.id; S.fresh = rk !== S.rk; S.rk = rk;
    if (S.fresh) { S.dlgErr = null; if (r.v === 'w') { S.follow.set(r.id, true); S.unseen.set(r.id, 0); } }
    renderTabs(); renderConn();
    ({ home: renderHome, w: renderWorker, d: renderDialog, t: renderTerminal, items: renderItems, settings: renderSettings })[r.v]();
    S.fresh = false;
  }
  // a chat opens on its newest line and follows the end until the reader scrolls up on purpose (then new items leave the place alone and "jump to latest"
  // shows); a send always goes back to the end. Any other list keeps the place the user scrolled to.
  const gap = (el) => el.scrollHeight - el.scrollTop - el.clientHeight;
  const following = (el) => (el.id === 'chat' && S.route?.v === 'w' ? S.follow.get(S.route.id) !== false : gap(el) < 40);
  const keep = (el, f) => {
    const y = el.scrollTop, chat = el.classList.contains('chat'), stick = chat && (S.fresh || following(el));
    const h0 = el.scrollHeight; f();
    // touch the scroll position only when it has to move: setting it ends an iOS momentum scroll that is still running
    if (stick) el.scrollTop = el.scrollHeight; else if (el.scrollHeight !== h0 || el.scrollTop !== y) el.scrollTop = y;
    if (el.id === 'chat') renderJump();
  };
  const toEnd = (id) => { S.follow.set(id, true); S.unseen.set(id, 0); const c = $('#chat'); c.scrollTop = c.scrollHeight; renderJump(); };
  function renderJump() {
    const b = $('#w-jump'), id = S.route?.id, c = $('#chat');
    const off = S.route?.v === 'w' && S.follow.get(id) === false && gap(c) > 60, n = S.unseen.get(id) || 0;
    b.hidden = !off; if (off) b.textContent = n ? '↓ ' + n + ' new' : '↓ Latest';
  }

  function renderOff() {
    const o = $('#offbar');
    if (!S.everAuthed || S.authed || S.revoked) { o.hidden = true; return; }
    const lost = Math.round((Date.now() - S.net.lostAt) / 1000), next = Math.max(0, Math.round((S.net.nextAt - Date.now()) / 1000));
    o.hidden = false;
    o.innerHTML = '<span class="dot busy"></span><div class="grow"><b>Reconnecting…</b>Lost the connection ' + lost + ' s ago. Attempt ' + Math.max(1, S.net.attempt) + ', next try in ' + next + ' s. Is the Mac awake, on this Wi-Fi, with the window open?</div><button class="btn sm quiet" data-retry>Retry now</button>';
  }
  function renderConn() {
    const live = S.authed;
    const h = live ? '<span class="pill live"><i class="dot idle"></i>Live<span class="ms">' + (S.net.latency ?? '—') + ' ms</span></span>' : '<span class="pill warn"><i class="dot busy"></i>Reconnecting</span>';
    $$('[data-conn]').forEach((n) => { n.innerHTML = h; });
  }
  function renderTabs() {
    const needs = [...S.panes.values()].filter((p) => lane(p) === 'needs').length;
    const cur = S.route.v === 'items' ? 'items' : S.route.v === 'settings' ? 'settings' : 'home';
    const t = [['home', '#home', SV(PATH.workers, ''), 'Workers', needs ? '<span class="badge">' + needs + '</span>' : ''], ['items', '#items', SV(PATH.items, ''), 'Items', ''], ['settings', '#settings', SV(PATH.settings, ''), 'Settings', '']];
    const h = t.map(([id, href, g, name, badge]) => '<a class="tab' + (id === cur ? ' on' : '') + '" href="' + href + '"' + (id === cur ? ' aria-current="page"' : '') + '><span class="g">' + g + '</span>' + name + badge + '</a>').join('');
    $$('[data-tabs]').forEach((n) => { n.innerHTML = h; });
  }

  // pairing
  function renderPair() {
    const p = S.pair, el = $('#pair');
    let h;
    if (p.state === 'none' || (!keyB64 && !S.session)) {
      h = '<div class="head"><div class="hero">' + SV(PATH.qr, '') + '</div><h2>Scan the QR in the Mac</h2><p>Pair this phone with the master-agent window. What passes between them is encrypted end to end.</p></div>' +
        '<ol class="how"><li><div><b>Open the remote panel</b><span>In the master-agent window press <b>Ctrl-]</b> then <b>m</b>.</span></div></li><li><div><b>Start remote control</b><span>A QR appears. It works once, for two minutes.</span></div></li><li><div><b>Scan it with this phone\'s camera</b><span>This page opens and pairs by itself.</span></div></li></ol>';
    } else if (p.state === 'connecting' || p.state === undefined) {
      const failing = S.net.attempt >= 2;
      const step = (done, busy, t, sm) => '<li>' + (done ? '<span class="stp done" aria-hidden="true">✓</span>' : busy ? '<span class="stp busy" aria-hidden="true"><span class="spin">⠹</span></span>' : '<span class="stp" aria-hidden="true"></span>') + '<div>' + t + '<small>' + sm + '</small></div></li>';
      h = '<div class="head"><div class="hero busy" aria-hidden="true">' + SV(PATH.mac, '') + '</div><h2>Pairing with ' + esc(location.hostname) + '</h2><p>You scanned the QR in the master-agent window. This takes a few seconds.</p></div><ul class="steps">' +
        step(p.found, !p.found && !failing, 'Found the Mac', esc(location.host) + ' · same Wi-Fi · direct') +
        step(S.gotChallenge, false, 'Encrypted channel (e2e)', 'the key came in the QR, it is never sent over the network') +
        step(S.authed, S.gotChallenge && !S.authed, 'Waiting for the Mac to accept this phone', 'one-time code, used once') +
        step(false, false, 'Load workers', '') + '</ul>' +
        (failing ? '<div class="note alert">Cannot reach the Mac. Is this phone on the same Wi-Fi as the Mac, and is remote control still on in the window?</div>' : '');
    } else if (p.state === 'choose') {
      const ctl = p.grant === 'control';
      h = '<h2>Paired with ' + esc(location.hostname) + '</h2><p>The QR on the Mac allowed <b>' + (ctl ? 'control' : 'view only') + '</b>. Pick what this phone may do. You can only go down later, not up.</p>' +
        '<div role="radiogroup" aria-label="What this phone may do">' +
        '<button class="choice" role="radio" aria-checked="' + (ctl && !p.pick) + '" data-pick="control"' + (ctl ? '' : ' disabled') + '><i class="rd"></i><div><b>Control</b><span class="d">Read, type, answer dialogs, press keys.</span></div></button>' +
        '<button class="choice" role="radio" aria-checked="' + (!ctl || p.pick === 'view') + '" data-pick="view"><i class="rd"></i><div><b>View only</b><span class="d">Read workers, items and terminals. No input at all: the Mac refuses it, not just this page.</span></div></button></div>' +
        '<label class="field"><span>Name of this phone (shown on the Mac)</span><input class="input" id="pair-name" value="' + esc(p.name ?? guessName()) + '" maxlength="40" autocapitalize="words" autocomplete="off"></label>' +
        '<div class="note">Whoever holds this phone sees what the panes show, secrets that a terminal prints included. Choose View only when someone else may pick it up.</div><div class="grow"></div><button class="btn primary" data-done-pair>Open workers</button>';
    } else if (p.state === 'refused') {
      h = '<div class="head"><div class="hero bad" aria-hidden="true">' + SV(PATH.no, '') + '</div><h2>This QR does not work</h2><p>A QR works once, for one phone, for two minutes. It was already used, or it expired. Someone else may have scanned it first.</p></div><div class="note alert">If it was not you: revoke every phone in the Mac\'s phone panel (Ctrl-] m, then d) before you show a new QR.</div><div class="grow"></div><p>Show a new QR in the master-agent window and scan it again.</p>';
    } else if (p.state === 'locked') {
      const left = Math.max(0, Math.ceil((p.until - Date.now()) / 1000));
      h = '<div class="head"><div class="hero bad" aria-hidden="true">' + SV(PATH.bang, '') + '</div><h2>Too many wrong tries</h2><p>The Mac stopped answering new pairings for a minute.</p></div><div class="countdown">0:' + String(left).padStart(2, '0') + '</div><div class="grow"></div><button class="btn quiet" disabled>Trying again in ' + left + ' s</button>';
    }
    if (el.dataset.h !== h) { el.dataset.h = h; el.innerHTML = h; }
  }
  function renderRevoked() {
    $('#revoked').innerHTML = '<div class="head"><div class="hero bad" aria-hidden="true">' + SV(PATH.no, '') + '</div><h2>This phone was signed out</h2><p>' + esc(S.revoked) + ' No data stays on the phone except this page.</p></div><div class="grow"></div><p>Show a QR in the master-agent window (Ctrl-] m) and scan it to pair again.</p>';
  }

  // home
  function card(p, extra = []) {
    const k = kindOf(p), st = p.state, its = itemsOf(p);
    const tags = [];
    if (isDialog(k)) tags.push('<span class="chip red">' + esc(k) + '</span>');
    if (st.draft) tags.push('<span class="chip">✎ unsent text</span>');
    if (its.length) tags.push('<span class="chip ask">' + its.length + (its.length === 1 ? ' item' : ' items') + '</span>');
    tags.push(...extra);
    const href = isDialog(k) ? '#d/' + p.id : '#w/' + p.id;
    return '<a class="card ' + (lane(p) === 'needs' ? 'needs ' : '') + (p.id === S.master ? 'master ' : '') + (k === 'done' ? 'dimmed ' : '') + (S.authed ? '' : 'stale') + '" href="' + href + '"><span class="av" aria-hidden="true">' + esc(initial(p.name)) + '<i class="ring ' + DOT[k][0] + '"></i></span><div class="cb"><div class="r1"><span class="name">' + esc(p.name) + '</span><span class="age">' + age(sinceOf(p)) + '</span><span class="sr">, ' + WORD[k] + '</span></div><div class="r2">' + esc(lastLine(p)) + '</div>' + (tags.length ? '<div class="tags">' + tags.join('') + '</div>' : '') + '</div><i class="chev" aria-hidden="true"></i></a>';
  }
  function renderHome() {
    $('#home-view').hidden = S.mode !== 'view';
    const all = [...S.panes.values()], master = all.find((p) => p.id === S.master);
    const by = { needs: [], working: [], idle: [], done: [] };
    for (const p of all) if (p !== master) by[lane(p)].push(p);
    const names = { needs: 'Needs you', working: 'Working', idle: 'Idle', done: 'Done' };
    let h = '';
    if (master) {
      const open = (S.items.items || []).length, over = (S.items.items || []).filter((i) => dueOf(i).over).length;
      h += card(master, open ? ['<span class="chip ask">' + open + ' open items</span>'].concat(over ? ['<span class="chip red">' + over + ' overdue</span>'] : []) : []);
    }
    for (const l of ['needs', 'working', 'idle', 'done']) {
      const ended = l === 'done' ? (S.items.done || []) : [];
      if (!by[l].length && !ended.length) continue;
      h += '<div class="lane ' + l + '"><span>' + names[l] + '</span><span class="n">' + (by[l].length + ended.length) + '</span></div>' + by[l].map((p) => card(p)).join('');
      for (const e of ended) h += '<div class="card dimmed"><span class="av" aria-hidden="true">' + esc(initial(e.name)) + '<i class="ring done"></i></span><div class="cb"><div class="r1"><span class="name">' + esc(e.name) + '</span><span class="age">' + (e.ended_ms ? age(Date.now() - e.ended_ms) : '') + '</span><span class="sr">, done</span></div><div class="r2">' + esc(e.how || 'stopped') + ': ' + esc(e.summary) + '</div></div></div>';
    }
    if (all.length) {
      // the summary strip: what needs you, what is working, what is open (Orca's stat cards)
      const nq = all.filter((p) => lane(p) === 'needs').length, nw = all.filter((p) => lane(p) === 'working').length, ni = (S.items.items || []).length;
      h = '<div class="stats"><div class="stat' + (nq ? ' q' : '') + '"><b>' + nq + '</b><span>Needs you</span></div><div class="stat"><b>' + nw + '</b><span>Working</span></div><div class="stat"><b>' + ni + '</b><span>Open items</span></div></div>' + h;
    } else h = '<div class="empty"><div class="hero" aria-hidden="true">' + SV(PATH.workers, '') + '</div><b>No workers yet</b>They show up here when the master starts them.</div>';
    keep($('#home-list'), () => { $('#home-list').innerHTML = h; });
  }

  // worker detail
  const KEYS = [['Esc', ['Esc'], 'Escape'], ['Tab', ['Tab'], 'Tab'], ['⇧⏎', 'shift-enter', 'Shift Enter, new line'], ['⌫', ['Backspace'], 'Backspace'], ['^C', ['C-c'], 'Control C', 1], ['^D', ['C-d'], 'Control D', 1],
    ['←', ['Left'], 'Left'], ['↑', ['Up'], 'Up'], ['↓', ['Down'], 'Down'], ['→', ['Right'], 'Right'], ['⏎', ['Enter'], 'Enter']];
  const keyBtn = (l, a, hold) => '<button class="key' + (hold ? ' hold' : '') + '" data-key="' + esc(l) + '" aria-label="' + esc(a) + (hold ? ' (hold)' : '') + '">' + esc(l) + '</button>';
  function sendKey(pane, spec) {
    if (spec === 'shift-enter') tx({ t: 'input', pane, b64: b2s(new Uint8Array([0x1b, 0x0d])) });
    else tx({ t: 'keys', pane, keys: spec });
  }
  function renderWorker() {
    const p = S.panes.get(S.route.id), k = kindOf(p), view = S.mode === 'view', ended = k === 'dead' || k === 'done';
    $('#w-title').innerHTML = dot(k) + esc(p.name) + '<small' + (k === 'busy' ? ' class="busy"' : '') + '>' + (ended ? esc(lastLine(p)) : k + ' · ' + age(sinceOf(p))) + '</small>';
    $('#w-term').href = '#t/' + p.id; $('#w-lock-term').href = '#t/' + p.id;
    $('#w-view').hidden = !view; $('#w-dock').hidden = view; $('#w-lock').hidden = !view;
    const e = $('#w-ended'); e.hidden = !ended; e.innerHTML = ended ? '<span class="dim mono">' + esc(lastLine(p)) + ' · the pane is closed: nothing can be sent</span>' : '';
    const g = S.guard && S.guard.pane === p.id ? S.guard.text : '';
    $('#w-guard').hidden = !g; $('#w-guard-t').innerHTML = g ? '<b>Not sent.</b> ' + esc(g) : '';
    const ta = $('#w-msg'), busy = k === 'busy';
    ta.disabled = busy || ended; ta.placeholder = busy ? 'Busy: wait' : ended ? 'Ended' : 'Message'; ta.setAttribute('aria-label', 'Message ' + p.name);   // one short line: a long worker name would be cut (the name is in the header)
    $('#w-send').disabled = busy || ended || S.sending === p.id;
    $('#w-attach').disabled = busy || ended || (S.att.get(p.id) || []).length >= MAX_PICS;
    renderThumbs(p.id);
    const keys = $('#w-keys'); if (!keys.dataset.on) { keys.dataset.on = 1; keys.innerHTML = KEYS.map(([l, , a, h]) => keyBtn(l, a, h)).join('') + '<button class="key x" aria-label="Fewer keys" data-collapse>▾</button>'; }
    $$('.key', keys).forEach((b) => { b.disabled = ended; b.classList.toggle('hot', busy && b.dataset.key === 'Esc'); });
    // the conversation from the worker's transcript; the pane's own screen as text when there is none (or nothing in it yet)
    const f = S.feed.get(p.id);
    if (!f || f.gen !== S.feedGen) askFeed(p.id);
    const chat = f && f.items.length ? chatHtml(p, f) : plainHtml(p, f);
    keep($('#chat'), () => { if (S.chatHtml !== chat) { $('#chat').innerHTML = chat; S.chatHtml = chat; hydrate($('#chat')); } });
  }
  function plainHtml(p, f) {
    const txt = plain(p), why = !f || f.state === 'loading' ? 'Loading the conversation…' : 'No transcript for this worker (yet): the pane’s screen';
    return '<div class="plain-h"><span>' + why + '</span><a href="#t/' + p.id + '">Open terminal</a></div><pre class="plain">' + (esc(txt) || '<span class="dim">(nothing on the screen yet)</span>') + '</pre>';
  }
  // --- the chat: turns from the transcript feed; a tool call is one collapsed line with its result inside ---
  const feedAt = new Map();
  function askFeed(id) {
    const f = S.feed.get(id) || { items: [], offset: null, state: 'loading', gen: -1, more: false };
    // another session file (a /clear, a resume, a restart): its records are not a continuation of what the phone has
    const src = S.panes.get(id)?.state.transcript || '';
    if (f.src !== undefined && f.src !== src) { f.items = []; f.offset = null; f.more = false; }
    f.src = src; f.gen = S.feedGen; f.asked = performance.now(); S.feed.set(id, f);
    tx(f.offset == null ? { t: 'feed', pane: id } : { t: 'feed', pane: id, after: f.offset });
  }
  // the pane printed or changed state: ask what the transcript has added, at most about once a second (a worker with no transcript, every 3 s)
  function feedSoon(id) {
    if (S.route?.v !== 'w' || S.route.id !== id || !S.authed || feedAt.get(id)) return;
    const f = S.feed.get(id); if (f && f.state === 'none' && performance.now() - f.asked < 3000) return;
    feedAt.set(id, setTimeout(() => { feedAt.delete(id); if (S.route?.v === 'w' && S.route.id === id && S.authed) askFeed(id); }, 800));
  }
  function gotFeed(m) {
    const f = S.feed.get(m.pane) || { items: [], offset: null, state: 'loading', gen: S.feedGen, more: false };
    S.feed.set(m.pane, f);
    if (m.none) { f.state = 'none'; f.items = []; f.offset = null; } else {
      f.state = 'ok'; f.offset = m.offset;
      if (m.reset) { f.items = m.items; f.more = !!m.more; } else {
        // two asks with the same offset can be in flight together (an answer with pictures takes longer): an item the phone holds is not added twice
        const have = new Set(f.items.map((i) => i.o + '.' + i.i)), add = m.items.filter((i) => !have.has(i.o + '.' + i.i));
        f.items = f.items.concat(add).slice(-400);
        const fresh = add.filter((i) => i.k !== 'result').length;
        if (fresh && S.follow.get(m.pane) === false) S.unseen.set(m.pane, (S.unseen.get(m.pane) || 0) + fresh);
      }
    }
    if (S.route?.v === 'w' && S.route.id === m.pane) render();
  }
  // claude's words are markdown: each one is built as DOM nodes by md.js from the text kept in data-md (the string above is only what tells a change)
  const hydrate = (root) => {
    for (const n of $$('.md-src', root)) n.replaceWith(window.mdRender(n.dataset.md));
    for (const n of $$('.pic-src', root)) { const el = picEl(PICS.get(n.dataset.pic)); if (el) n.replaceWith(el); else n.remove(); }
  };
  // a picture the Mac made (a small JPEG in the feed, for a phone that may control): an <img> made with createElement and a data: src, only when the two fields are what
  // the Mac sends (a JPEG and plain base64); tap opens it in an overlay. The text "[image]" of the item stays for a page that cannot draw it.
  const PICS = new Map();
  const picOk = (p) => p && p.t === 'image/jpeg' && typeof p.d === 'string' && p.d.length > 0 && p.d.length < 400000 && /^[A-Za-z0-9+/]+={0,2}$/.test(p.d);
  const picKey = (i, n) => i.o + '.' + i.i + '.' + n;
  const picHtml = (list, i) => (list || []).map((p, n) => { if (!picOk(p)) return ''; PICS.set(picKey(i, n), p); return '<span class="pic-src" data-pic="' + picKey(i, n) + '"></span>'; }).join('');
  function picEl(p) {
    if (!picOk(p)) return null;
    const src = 'data:image/jpeg;base64,' + p.d, b = document.createElement('button'), im = document.createElement('img');
    b.type = 'button'; b.className = 'pic'; b.setAttribute('aria-label', 'Open the picture');
    im.alt = 'image'; im.src = src; im.decoding = 'async';
    if (Number.isFinite(p.w) && Number.isFinite(p.h) && p.w > 0 && p.h > 0) { im.width = Math.min(p.w, 4096); im.height = Math.min(p.h, 4096); }
    b.appendChild(im); b.addEventListener('click', () => openPic(src));
    return b;
  }
  function openPic(src) {
    closePic();
    const o = document.createElement('div'), im = document.createElement('img'), x = document.createElement('button');
    o.id = 'pic-overlay'; o.setAttribute('role', 'dialog'); o.setAttribute('aria-label', 'Picture');
    im.alt = 'image'; im.src = src; x.type = 'button'; x.className = 'pic-close'; x.setAttribute('aria-label', 'Close'); x.textContent = '×';
    o.append(im, x); o.addEventListener('click', closePic); document.body.appendChild(o); x.focus();
  }
  function closePic() { const o = document.getElementById('pic-overlay'); if (o) o.remove(); }
  const IMG_PATH = /\S*remote-images\/[0-9a-f]{32}\.(?:png|jpg|gif|webp)/g;
  const para = (t) => t.split(/\n{2,}/).map((x) => '<p>' + esc(x).replace(IMG_PATH, '<span class="imgchip">📷 picture</span>').replace(/`([^`\n]+)`/g, '<code>$1</code>').replace(/\n/g, '<br>') + '</p>').join('');
  // a tool call is one line: a drawn icon, a verb in the tense of its state, what it acted on and a mark; consecutive calls fold into a run with a
  // one-sentence header. The verbs, the grouping and the sentence follow the tool lines of Orca's chat (MIT, see THIRD_PARTY_NOTICES); the icons are drawn here.
  const TOOL_ICON = {
    read: '<path d="M7 3h7l4 4v14H7z"/><path d="M14 3v4h4M10 13h5M10 17h5"/>',
    edit: '<path d="M4 20l1-4L16 5l3 3L8 19z"/><path d="M14 7l3 3"/>',
    search: '<circle cx="11" cy="11" r="6"/><path d="M16 16l4 4"/>',
    list: '<path d="M3 7h6l2 2h10v10H3z"/>',
    run: '<path d="M4 6h16v12H4z"/><path d="M8 10l3 2-3 2M13 14h3"/>',
    fetch: '<circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c3 3 3 13 0 16M12 4c-3 3-3 13 0 16"/>',
    web: '<circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c3 3 3 13 0 16M12 4c-3 3-3 13 0 16"/>',
    mcp: '<path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"/>',
    agent: '<rect x="5" y="8" width="14" height="10" rx="3"/><path d="M12 4v4M9 13h.01M15 13h.01"/>',
    todo: '<path d="M4 7l2 2 3-3M4 16l2 2 3-3M12 8h8M12 17h8"/>',
    ask: '<circle cx="12" cy="12" r="8"/><path d="M9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.7.4-1 .9-1 1.7M12 17h.01"/>',
    other: '<circle cx="12" cy="12" r="3"/><path d="M12 4v3M12 17v3M4 12h3M17 12h3"/>',
  };
  // [while it runs, done, did not work]
  const TOOL_VERB = {
    read: ['Reading', 'Read', 'Tried to read'], edit: ['Editing', 'Edited', 'Tried to edit'], search: ['Searching', 'Searched', 'Tried to search'],
    list: ['Listing', 'Listed', 'Tried to list'], run: ['Running', 'Ran', 'Ran'], fetch: ['Fetching', 'Fetched', 'Tried to fetch'],
    web: ['Searching the web for', 'Searched the web for', 'Tried to search the web for'], mcp: ['Using', 'Used', 'Tried to use'],
    agent: ['Running agent', 'Ran agent', 'Tried to run agent'], ask: ['Asking', 'Asked', 'Tried to ask'], todo: ['Updating the plan', 'Updated the plan', 'Tried to update the plan'],
  };
  // [one, many] for a run header, [running, done]
  const RUN_WORDS = {
    read: [['Reading 1 file', 'Reading N files'], ['Read 1 file', 'Read N files']], edit: [['Editing 1 file', 'Editing N files'], ['Edited 1 file', 'Edited N files']],
    search: [['Searching 1 time', 'Searching N times'], ['Searched 1 time', 'Searched N times']], list: [['Listing 1 directory', 'Listing N directories'], ['Listed 1 directory', 'Listed N directories']],
    run: [['Running 1 command', 'Running N commands'], ['Ran 1 command', 'Ran N commands']], fetch: [['Fetching 1 page', 'Fetching N pages'], ['Fetched 1 page', 'Fetched N pages']],
    web: [['Searching the web', 'Searching the web N times'], ['Searched the web', 'Searched the web N times']], mcp: [['Using 1 integration', 'Using N integrations'], ['Used 1 integration', 'Used N integrations']],
    ask: [['Asking 1 question', 'Asking N questions'], ['Asked 1 question', 'Asked N questions']], agent: [['Running 1 agent', 'Running N agents'], ['Ran 1 agent', 'Ran N agents']], todo: [['Updating the plan', 'Updating the plan N times'], ['Updated the plan', 'Updated the plan N times']],
    other: [['Using 1 tool', 'Using N tools'], ['Used 1 tool', 'Used N tools']],
  };
  const toolCat = (i) => (TOOL_ICON[i.cat] ? i.cat : 'other');
  const runSentence = (calls, res) => {
    const n = new Map(), live = new Set();
    for (const c of calls) { const k = toolCat(c); n.set(k, (n.get(k) || 0) + 1); if (!res.get(c.id)) live.add(k); }
    const parts = [...n].map(([k, c]) => RUN_WORDS[k][live.has(k) ? 0 : 1][c === 1 ? 0 : 1].replace('N', c));
    return parts.length < 3 ? parts.join(' and ') : parts.slice(0, -1).join(', ') + ', and ' + parts[parts.length - 1];
  };
  // a diff card: the path, +added -removed, the rows (a gutter only when the file positions are known); the rows after the first 14 fold
  const DIFF_OPEN = 14;
  const diffOf = (i, res) => { const r = res.get(i.id); return i.cat === 'edit' && r && !r.err ? (r.diff || i.diff || null) : null; };
  function diffCard(d) {
    const known = d.rows.some((r) => r[1] != null), w = known ? String(Math.max(...d.rows.map((r) => r[1] || 0))).length : 0;
    const row = (r) => r[0] === 'g' ? '<div class="dgap">⋯</div>' : '<div class="dr ' + (r[0] === '+' ? 'add' : r[0] === '-' ? 'del' : 'ctx') + '">' + (known ? '<span class="gn w' + Math.min(w, 7) + '">' + (r[1] == null ? '' : r[1]) + '</span>' : '') + '<span class="op">' + (r[0] === ' ' || r[0] === 'g' ? '' : r[0]) + '</span><span class="dt">' + esc(r[2]) + '</span></div>';
    const head = d.rows.slice(0, DIFF_OPEN).map(row).join(''), rest = d.rows.slice(DIFF_OPEN);
    return '<div class="dcard"><div class="dh"><span class="dp">' + esc(d.path) + '</span>' + (d.add ? '<span class="da">+' + d.add + '</span>' : '') + (d.del ? '<span class="dd">−' + d.del + '</span>' : '') + '</div><div class="drows">' + head + (rest.length ? '<details class="dmore"><summary>' + rest.length + ' more lines</summary>' + rest.map(row).join('') + '</details>' : '') + (d.cut ? '<div class="dgap">cut — the rest is in the file</div>' : '') + '</div></div>';
  }
  // the plan: the last TodoWrite of the chat is a checklist card; earlier ones stay as one-line tool calls. The questions of AskUserQuestion are a read-only card
  // (the answer is given in the dialog). Their shape follows Orca's task list; the marks are drawn here.
  const TODO_MARK = { completed: '<path d="M5 12l4 4 10-10"/>', in_progress: '<circle cx="12" cy="12" r="5"/>', pending: '<circle cx="12" cy="12" r="7"/>' };
  function planCard(i) {
    const done = i.todos.filter((t) => t.status === 'completed').length;
    return '<div class="plan"><div class="ph">' + SV(TOOL_ICON.todo, 'ic ti') + '<span class="tn">Plan</span><span class="ta">' + done + ' of ' + i.todos.length + ' done</span></div><ul>' +
      i.todos.map((t) => '<li class="' + t.status + '">' + SV(TODO_MARK[t.status] || TODO_MARK.pending, 'ic tm') + '<span>' + esc(t.text) + '</span></li>').join('') + '</ul></div>';
  }
  const ASK_ICON = '<circle cx="12" cy="12" r="8"/><path d="M9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.7.4-1 .9-1 1.7M12 17h.01"/>';
  // the result of AskUserQuestion reads: User has answered your questions: "q"="a", "q2"="b". ...  only the answers are shown
  const answers = (r) => (r && !r.err && r.text ? [...r.text.matchAll(/"="([^"]*)"|"\s*=\s*"([^"]*)"/g)].map((m) => m[1] ?? m[2]).join(', ') : '');
  function askCard(i, res) {
    const r = res.get(i.id);
    return '<div class="ask"><div class="ph">' + SV(ASK_ICON, 'ic ti') + '<span class="tn">Asked</span><span class="ta">' + (r ? (r.err ? 'no answer' : 'answered') : 'waiting for an answer') + '</span></div>' +
      i.ask.map((q) => '<div class="aq">' + (q.h ? '<span class="ah">' + esc(q.h) + '</span>' : '') + '<p>' + esc(q.q) + '</p><ul>' +
        q.opts.map((o) => '<li><b>' + esc(o.l) + '</b>' + (o.d ? '<span>' + esc(o.d) + '</span>' : '') + '</li>').join('') + '</ul>' + (q.multi ? '<span class="dim">more than one can be chosen</span>' : '') + '</div>').join('') +
      (answers(r) ? '<div class="aa"><span>Answer</span>' + esc(answers(r)) + '</div>' : '') + '<div class="dim an">Answer it from the dialog</div></div>';
  }
  const picsOf = (i, res) => { const r = res.get(i.id); return r && !r.err && r.pics && r.pics.some(picOk) ? r.pics : null; };
  function toolLine(i, res) {
    const r = res.get(i.id), key = i.o + '.' + i.i, cat = toolCat(i), v = TOOL_VERB[cat];
    const st = !r ? '<span class="ts">…</span>' : r.err ? '<span class="ts bad">✗ error</span>' : '<span class="ts">✓</span>';
    const word = v ? v[!r ? 0 : r.err ? 2 : 1] : i.name, what = i.target != null ? i.target : i.input;
    const full = i.input && i.input !== what ? '<div class="tfull">' + esc(i.input) + '</div>' : '';
    return '<details class="tool' + (r && r.err ? ' failed' : '') + (diffOf(i, res) ? ' hasdiff' : '') + '" data-k="' + key + '"' + (S.tools.has(key) ? ' open' : '') + '><summary>' + SV(TOOL_ICON[cat], 'ic ti') + '<span class="tn">' + esc(word) + '</span><span class="ta">' + esc(what) + '</span>' + st + '</summary>' + full + '<pre>' + (r ? esc(r.text || '(no output)') + (r.cut ? '\n…' : '') : 'running…') + '</pre></details>' + (r && !r.err ? picHtml(r.pics, r) : '') + (diffOf(i, res) ? diffCard(diffOf(i, res)) : '');
  }
  function toolRun(calls, res) {
    if (calls.length === 1) return toolLine(calls[0], res);
    const key = 'r' + calls[0].o + '.' + calls[0].i, bad = calls.filter((c) => res.get(c.id)?.err).length;
    return '<details class="run" data-k="' + key + '"' + (S.tools.has(key) ? ' open' : '') + '><summary>' + SV(TOOL_ICON[toolCat(calls[0])], 'ic ti') + '<span class="rs">' + esc(runSentence(calls, res)) + '</span>' + (bad ? '<span class="ts bad">' + bad + ' failed</span>' : '') + '</summary>' + calls.map((c) => toolLine(c, res)).join('') + '</details>';
  }
  function chatHtml(p, f) {
    const res = new Map(); for (const i of f.items) if (i.k === 'result') res.set(i.id, i);
    PICS.clear();
    const turns = []; let cur = null;
    for (const i of f.items) {
      if (i.k === 'result') continue;
      if (i.k === 'user') { turns.push({ user: true, items: [i] }); cur = null; continue; }
      if (i.k === 'note' && picOk(i.pic)) {
        const last = turns[turns.length - 1];
        if (cur) cur.items.push(i); else if (last && last.user) last.items.push(i); else { cur = { items: [i] }; turns.push(cur); }
        continue;
      }
      if (i.k === 'note') { turns.push({ note: i.text, err: i.err, items: [] }); cur = null; continue; }
      if (!cur) { cur = { items: [] }; turns.push(cur); }
      cur.items.push(i);
    }
    let h = f.more ? '<div class="turn-note top">Earlier turns are in the terminal</div>' : '';
    const lastPlan = f.items.reduce((a, i, n) => (i.k === 'tool' && i.todos ? n : a), -1);
    for (const t of turns) {
      if (t.note) { h += '<div class="turn-note' + (t.err ? ' err' : '') + '">' + esc(t.note) + '</div>'; continue; }
      h += '<div class="turn' + (t.user ? ' user' : '') + '"><div class="who">' + (t.user ? (t.items[0].from ? 'from ' + esc(t.items[0].from) : 'you') : 'claude') + '</div>';
      let calls = [];
      const flush = () => { if (calls.length) h += toolRun(calls, res); calls = []; };
      for (const i of t.items) {
        const plan = i.k === 'tool' && i.todos && f.items.indexOf(i) === lastPlan, ask = i.k === 'tool' && i.ask;
        if (i.k === 'tool' && !diffOf(i, res) && !plan && !ask && !picsOf(i, res)) { calls.push(i); continue; }
        flush();
        if (plan) { h += planCard(i); continue; }
        if (ask) { h += askCard(i, res); continue; }
        if (i.k === 'tool') { h += toolLine(i, res); continue; }
        if (i.k === 'note') h += '<div class="msg">' + picHtml([i.pic], i) + '</div>';
        else if (i.k === 'assistant') h += '<div class="msg"><div class="md-src" data-md="' + esc(i.text) + '"></div>' + (i.cut ? '<p class="dim">…</p>' : '') + '</div>';
        else h += '<div class="msg">' + para(i.text) + (i.cut ? '<p class="dim">…</p>' : '') + '</div>';
      }
      flush();
      h += '</div>';
    }
    if (kindOf(p) === 'busy') h += '<div class="working-line"><span class="dot busy"><span class="spin">⠹</span></span>working…</div>';
    return h;
  }
  document.addEventListener('toggle', (e) => { const d = e.target; if (d.matches && d.matches('details.tool[data-k], details.run[data-k]')) { if (d.open) S.tools.add(d.dataset.k); else S.tools.delete(d.dataset.k); } }, true);
  function toast(t) { const el = $('#toast'); el.textContent = t; el.classList.add('on'); clearTimeout(toast.t); toast.t = setTimeout(() => el.classList.remove('on'), 1400); }

  // dialog
  function renderDialog() {
    const p = S.panes.get(S.route.id), k = kindOf(p), view = S.mode === 'view', a = S.answered && S.answered.pane === p.id ? S.answered : null;
    $('#d-title').innerHTML = (a && !isDialog(k) ? '<span class="dot idle">✓</span>' : dot(k === 'busy' || !isDialog(k) ? 'dialog' : k)) + esc(p.name) + '<small>' + (a && !isDialog(k) ? 'answered' : 'needs you') + '</small>';
    $('#d-term').href = '#t/' + p.id; $('#d-view').hidden = !view;
    keep($('#d-chat'), () => { $('#d-chat').innerHTML = '<div class="plain-h"><span>What the pane shows now</span><a href="#t/' + p.id + '">See it in the terminal</a></div><pre class="plain">' + esc(plain(p, 24)) + '</pre>'; });
    const el = $('#answer');
    if (a && !isDialog(k)) {
      el.style.borderTopColor = ''; el.innerHTML = '<div class="q"><span class="dot idle">✓</span><span>Answered “' + esc(a.key) + '” from this phone</span></div><p class="dim hint">The dialog closed on the Mac too. If both of you answered, the first one counts.</p><a class="btn primary" href="#home">Back to workers</a>';
      return;
    }
    const title = p.state.dialog_title || 'The session waits for you';
    const opts = p.state.dialog_options || [];
    const off = view ? ' disabled' : '';
    const key = (k, label, cls) => '<button class="' + (cls || 'opt') + '" data-answer="' + esc(k) + '"' + off + '>' + label + '</button>';
    const ctx = dialogContext(p);
    let h = '<div class="q"><span class="dot dialog" aria-hidden="true">!</span><span>' + esc(title) + '</span></div>' + (ctx ? '<pre class="cmd">' + esc(ctx) + '</pre>' : '') +
      (view ? '<div class="lock">' + SV(PATH.lock) + '<span>View only: buttons are off.</span></div>' : '') + (S.dlgErr ? '<div class="guard"><span class="dot dialog">!</span><div class="grow">' + esc(S.dlgErr) + '</div></div>' : '');
    if (a) { // answered, and the dialog is still there: claude has not moved on yet
      h += '<div class="working-line"><span class="dot busy"><span class="spin">⠹</span></span>sent “' + esc(a.key) + '”: waiting for claude…</div>';
    } else if (opts.length >= 2) {
      // the choices as the screen shows them: the one with the highlight is the dialog's own default
      h += '<div class="opts-land">' + opts.map((o, i) => '<button class="opt' + (o.cursor ? ' sel' : '') + '" data-choice="' + i + '"' + off + '><span class="num">' + esc(o.n ?? i + 1) + '</span><span>' + esc(o.text) + '</span></button>').join('') + '</div>';
    } else {
      // the options could not be read from the screen: plain keys for the highlighted choice
      h += (view ? '' : '<p class="dim hint">The options are in the terminal: move to one, then confirm.</p>') +
        '<div class="opts-land">' + key('Up', '<span class="num">↑</span><span>Up</span>') + key('Down', '<span class="num">↓</span><span>Down</span>') + key('Enter', '<span class="num">⏎</span><span>Enter: confirm the highlighted choice</span>') + '</div>' +
        (k === 'permission' || k === 'dialog' ? '<div class="alt mb">' + ['1', '2', '3', '4'].map((n) => key(n, n, 'btn quiet sm')).join('') + '</div>' : '');
    }
    h += '<div class="alt"><a class="btn quiet sm" href="#t/' + p.id + '">See it in the terminal</a>' + key('Esc', 'Esc', 'btn quiet sm') + '</div>';
    el.innerHTML = h;
  }
  // what a tool permission asks about (the command, the file): the lines above the question, back to the rule that opens the box
  function dialogContext(p) {
    const t = (p.state.dialog_title || '').trim(); if (!t || kindOf(p) !== 'permission') return '';
    const r = rows(p, 60).map((l) => l.replace(/^[│|\s]+|[│|\s]+$/g, ''));
    let i = r.length - 1; while (i >= 0 && !r[i].startsWith(t)) i--;
    if (i < 0) return '';
    const out = [];
    for (let j = i - 1; j >= 0 && out.length < 10; j--) { if (/^─{8,}$/.test(r[j])) break; if (/^[╌─]+$/.test(r[j])) continue; out.unshift(r[j]); }
    return out.join('\n').replace(/^\n+|\n+$/g, '').replace(/\n{2,}/g, '\n');
  }
  function choose(i) {
    const p = S.panes.get(S.route.id), o = p && (p.state.dialog_options || [])[i];
    if (!o || S.mode !== 'control') return;
    S.dlgErr = null; S.answered = { pane: p.id, key: o.text };
    tx({ t: 'answer', pane: p.id, title: p.state.dialog_title || '', choice: i, text: o.text });
    const id = p.id;
    setTimeout(() => { if (S.answered && S.answered.pane === id) { S.answered = null; render(); } }, 8000);
    render();
  }
  function answer(key) {
    const id = S.route.id;
    if (S.mode !== 'control') return;
    tx({ t: 'keys', pane: id, keys: [key] });
    if (key === 'Up' || key === 'Down') return; // moving the highlight answers nothing
    S.answered = { pane: id, key };
    setTimeout(() => { if (S.answered && S.answered.pane === id) { S.answered = null; render(); } }, 8000);
    render();
  }

  // terminal
  function renderTerminal() {
    const p = S.panes.get(S.route.id);
    $('#t-title').innerHTML = esc(p.name) + '<small>' + p.cols + '×' + p.rows + '</small>';
    const back = isDialog(kindOf(p)) ? '#d/' + p.id : '#w/' + p.id;
    $('#t-back').href = back; $('#t-back2').href = back;
    const sc = $('#term-scroll');
    if (!p.el) { p.el = document.createElement('div'); p.term.open(p.el); if (p.term.textarea) { p.term.textarea.readOnly = true; p.term.textarea.setAttribute('inputmode', 'none'); p.term.textarea.tabIndex = -1; } }
    if (p.el.parentNode !== sc) { sc.textContent = ''; sc.appendChild(p.el); }
    p.term.options.fontSize = S.fontSize;
    const keys = $('#term-keys');
    if (!keys.dataset.on) { keys.dataset.on = 1; keys.innerHTML = ['Esc', 'Tab', '⇧⏎', '↑', '↓', '←', '→', '⏎', '^C', '^D'].map((l) => { const e = KEYS.find((x) => x[0] === l); return keyBtn(l, e[2], e[3]); }).join(''); }
    $$('.key', keys).forEach((b) => { b.disabled = S.mode !== 'control'; });
  }
  function zoom(d) {
    if (d === 0) { // fit the pane's width to the screen: the page scales, the pane keeps its size
      const p = S.panes.get(S.route.id), sc = $('#term-scroll'); if (!p) return;
      const scr = p.el.querySelector('.xterm-screen'); if (!scr) return;
      S.fontSize = Math.max(5, Math.min(20, Math.floor(S.fontSize * (sc.clientWidth - 16) / scr.offsetWidth)));
    } else S.fontSize = Math.min(20, Math.max(5, S.fontSize + d));
    for (const p of S.panes.values()) p.term.options.fontSize = S.fontSize;
  }

  // items
  function dueOf(i) {
    const m = /^(\d{4})-(\d\d)-(\d\d)(?:[ T](\d\d):(\d\d))?/.exec(i.due || '');
    if (!m) return { grp: 'none', label: 'no due', over: false };
    const d = new Date(+m[1], +m[2] - 1, +m[3], m[4] ? +m[4] : 23, m[5] ? +m[5] : 59), now = new Date();
    const day0 = new Date(now.getFullYear(), now.getMonth(), now.getDate()), dd = new Date(d.getFullYear(), d.getMonth(), d.getDate());
    const over = d < now, today = +dd === +day0;
    return { grp: over ? 'over' : today ? 'today' : 'later', label: m[4] ? (today ? m[4] + ':' + m[5] : m[2] + '-' + m[3] + ' ' + m[4] + ':' + m[5]) : (today ? 'today' : m[2] + '-' + m[3]), over, t: +d };
  }
  function renderItems() {
    const all = S.items.items || [], kinds = [...new Set(all.map((i) => i.kind))];
    if (S.kind !== 'all' && !kinds.includes(S.kind)) S.kind = 'all';
    $('#i-n').textContent = all.length || '';
    $('#i-filters').hidden = !all.length;
    $('#i-filters').innerHTML = ['all', ...kinds].map((k) => '<button aria-pressed="' + (S.kind === k) + '" data-kind="' + esc(k) + '">' + esc(k === 'all' ? 'All' : k) + ' ' + (k === 'all' ? all.length : all.filter((i) => i.kind === k).length) + '</button>').join('');
    const shown = all.filter((i) => S.kind === 'all' || i.kind === S.kind).map((i) => ({ i, d: dueOf(i) })).sort((a, b) => (a.d.t ?? Infinity) - (b.d.t ?? Infinity));
    let h = '';
    for (const [g, name, cls] of [['over', 'Overdue', 'needs'], ['today', 'Today', 'items'], ['later', 'Upcoming', 'done'], ['none', 'No due date', 'done']]) {
      const l = shown.filter((x) => x.d.grp === g); if (!l.length) continue;
      h += '<div class="lane ' + cls + '"><span>' + name + '</span><span class="n">' + l.length + '</span></div>' + l.map(({ i, d }) => {
        const w = [...S.panes.values()].find((p) => p.name === i.worker);
        return '<button class="item' + (S.open.has(i.id) ? ' open' : '') + '" data-item="' + esc(i.id) + '"><div class="r1"><span>' + esc(i.id) + '</span><span class="chip ' + (i.kind === 'ask' ? 'ask' : i.kind === 'wait' ? 'wait' : 'later') + '">' + esc(i.kind) + '</span><span class="grow"></span><span class="due' + (d.over ? ' over' : '') + '">' + esc(d.label) + '</span></div><p class="t">' + esc(i.text) + '</p>' + (w ? '<div class="ft"><a class="btn sm quiet" href="#w/' + w.id + '">Open ' + esc(w.name) + '</a></div>' : '') + '</button>';
      }).join('');
    }
    if (!all.length) h = '<div class="empty"><div class="hero" aria-hidden="true">' + SV(PATH.list, '') + '</div><b>No open items</b>The master adds one when it waits for you or for something outside.</div>';
    keep($('#i-list'), () => { $('#i-list').innerHTML = h; });
  }

  // settings
  const ago = (ms) => age(Date.now() - ms) + ' ago';
  let fp = '';
  function fingerprint() { if (!fp && keyB64) { try { fp = Array.from(nacl.hash(urlb(keyB64)).subarray(0, 2)).map((b) => b.toString(16).padStart(2, '0')).join(''); } catch (e) { fp = '----'; } } return fp; }
  function renderSettings() {
    if (S.fresh) tx({ t: 'devices' }); // the list is the window's: ask again each time the page is opened
    const me = S.devices.find((d) => d.id === S.you) || { label: guessName(), mode: S.mode };
    const view = S.mode === 'view';
    let h = '<div class="sec">This phone</div><div class="group"><div class="row"><div class="tx"><b>' + esc(me.label) + '<span class="this">THIS</span></b><span>' + (view ? 'View only' : 'Control') + (me.expires_in_s ? ' · stays signed in ' + age(me.expires_in_s * 1000) + ' from the last visit' : '') + '</span></div></div>' +
      '<div class="row"><div class="tx"><b>Read-only</b><span>Turn the phone into a viewer. Going back to control needs a new QR from the Mac.</span></div><button class="sw" role="switch" aria-checked="' + view + '" aria-label="Read-only" data-readonly' + (view ? ' disabled' : '') + '></button></div></div>';
    h += '<div class="sec">Paired phones</div><div class="group devs">' + (S.devices.length ? S.devices.map((d) => {
      const mine = d.id === S.you;
      return '<div class="row"><div class="tx"><b>' + esc(d.label) + (mine ? '<span class="this">THIS</span>' : '') + '</b><span>' + (d.mode === 'view' ? 'View only' : 'Control') + ' · LAN · ' + (d.connected ? 'now' : ago(d.last_seen_ms)) + '</span></div>' +
        (mine ? '<button class="revoke" data-signout>Sign out</button>' : (view ? '' : '<button class="revoke" data-revoke="' + d.id + '" data-label="' + esc(d.label) + '">Revoke</button>')) + '</div>';
    }).join('') : '<div class="row"><div class="tx"><span>Loading…</span></div></div>') + '</div><div class="note">Revoking ends the session on that phone within a second. A revoked phone needs a new QR.' + (view ? ' A view only phone cannot revoke others.' : '') + '</div>';
    h += '<div class="sec">Connection</div><div class="kv"><div><span>Route</span><span>LAN direct · ' + esc(location.host) + '</span></div><div><span>Latency</span><span>' + (S.net.latency ?? '—') + ' ms</span></div><div><span>Encryption</span><span>e2e · key ' + esc(fingerprint()) + '</span></div></div>' +
      '<button class="btn danger" data-signout>Sign out of this phone</button><div class="settings-end"></div>';
    const sc = $('#set'); if (sc.dataset.h !== h) { sc.dataset.h = h; keep(sc, () => { sc.innerHTML = h; }); }
    renderSheet();
  }
  function renderSheet() {
    const sh = $('#sheet'), r = S.sheet;
    sh.hidden = !r;
    if (r) sh.innerHTML = '<div class="sheet" role="dialog" aria-modal="true" aria-label="Revoke ' + esc(r.label) + '"><div class="grab"></div><h3>Revoke “' + esc(r.label) + '”?</h3><p>It loses access to the workers right away and needs a new QR to come back. Panes and items are not touched.</p><button class="btn danger" data-revoke-yes>Revoke ' + esc(r.label) + '</button><button class="btn quiet" data-sheet-no>Keep it</button></div>';
  }

  // --- interactions ---
  document.addEventListener('click', (e) => {
    if (e.target.id === 'sheet' && S.sheet) { S.sheet = null; renderSheet(); return; }   // the dimmed area around a sheet closes it, nothing is done
    const t = e.target.closest('button, a');
    if (!t) return;
    if (t.hasAttribute('data-retry')) { S.net.attempt = 0; connect(); }
    else if (t.dataset.pick) { S.pair.pick = t.dataset.pick; S.pair.name = $('#pair-name')?.value; renderPair(); }
    else if (t.hasAttribute('data-done-pair')) {
      const name = ($('#pair-name').value || '').trim(), pick = S.pair.pick || (S.pair.grant === 'control' ? 'control' : 'view');
      tx({ t: 'me', label: name || guessName(), mode: pick === 'view' ? 'view' : undefined });
      S.pair = { state: 'done' }; if (!/^#(home|w|d|t|items|settings)/.test(location.hash)) location.hash = '#home'; render();
    }
    else if (t.dataset.kind) { S.kind = t.dataset.kind; renderItems(); }
    else if (t.dataset.item) { if (e.target.closest('a')) return; const id = t.dataset.item; S.open.has(id) ? S.open.delete(id) : S.open.add(id); renderItems(); }
    else if (t.hasAttribute('data-readonly') && !t.disabled) { tx({ t: 'me', mode: 'view' }); }
    else if (t.hasAttribute('data-signout')) { tx({ t: 'logout' }); signedOut('You signed out on this phone.'); }
    else if (t.dataset.revoke) { S.sheet = { id: +t.dataset.revoke, label: t.dataset.label }; renderSheet(); }
    else if (t.hasAttribute('data-revoke-yes')) { tx({ t: 'revoke', device: S.sheet.id }); S.sheet = null; renderSheet(); }
    else if (t.hasAttribute('data-sheet-no')) { S.sheet = null; renderSheet(); }
    else if (t.dataset.choice !== undefined && !t.disabled) choose(+t.dataset.choice);
    else if (t.dataset.answer && !t.disabled) answer(t.dataset.answer);
    else if (t.hasAttribute('data-send')) { /* the send button has its own id */ }
    else if (t.id === 'w-send') sendText();
    else if (t.dataset.rm) { const l = S.att.get(S.route.id) || []; S.att.set(S.route.id, l.filter((x) => String(x.id) !== t.dataset.rm)); S.imgErr = ''; render(); }
    else if (t.hasAttribute('data-collapse')) $('#w-keys').classList.toggle('compact');
    else if (t.dataset.key && !t.classList.contains('hold') && !t.disabled) { const k = KEYS.find((x) => x[0] === t.dataset.key); if (k && S.route.id != null) { t.classList.add('hot'); setTimeout(() => t.classList.remove('hot'), 160); sendKey(S.route.id, k[1]); } }
    else if (t.dataset.zoom !== undefined) { zoom(+t.dataset.zoom); }
  });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && document.getElementById('pic-overlay')) closePic(); else if (e.key === 'Escape' && S.sheet) { S.sheet = null; renderSheet(); } });
  function sendText() {
    const ta = $('#w-msg'), v = ta.value, id = S.route.id, pics = (id != null && S.att.get(id)) || [];
    if ((!v.trim() && !pics.length) || id == null) return toast('Nothing to send');
    if (S.attBusy) return toast('Still preparing the pictures');
    S.sentText = v; S.guard = null; S.imgErr = '';
    const m = { t: 'send', pane: id, text: v };
    if (pics.length) { m.images = pics.map((x) => x.b64); S.sending = id; clearTimeout(S.sendT); S.sendT = setTimeout(() => { if (S.sending === id) { S.sending = null; render(); } }, 40000); }
    if (!tx(m)) { S.sending = null; return toast('Not connected'); }
    toEnd(id); // whatever the reader was looking at, a send goes back to the end and follows the answer
    render();
  }

  // --- pictures: picked, pasted or dropped; shrunk and re-encoded here (a photo is a few MB, and a re-encode drops its EXIF: place, camera), sent sealed with the message ---
  const MAX_PICS = 4, MAX_PIC_BYTES = 5 * 1024 * 1024, MAX_PICS_TOTAL = 8 * 1024 * 1024, MAX_EDGE = 2048;
  function sniffPic(h) {
    const at = (i, s) => [...s].every((c, k) => h[i + k] === c.charCodeAt(0));
    if (h[0] === 0x89 && at(1, 'PNG')) return 'png';
    if (h[0] === 0xff && h[1] === 0xd8 && h[2] === 0xff) return 'jpeg';
    if (at(0, 'GIF8')) return 'gif';
    if (at(0, 'RIFF') && at(8, 'WEBP')) return 'webp';
    if (at(4, 'ftyp') && ['heic', 'heix', 'hevc', 'hevx', 'heim', 'heis', 'mif1', 'msf1'].some((b) => at(8, b))) return 'heic';
    return null;
  }
  const canvasBlob = (cv, type, q) => new Promise((res) => cv.toBlob(res, type, q));
  async function prepPic(file) {
    const nm = (file.name || 'picture').slice(0, 40);
    if (file.size > 60 * 1024 * 1024) throw new Error(nm + ' is too big to use (' + Math.round(file.size / 1048576) + ' MB)');
    const kind = sniffPic(new Uint8Array(await file.slice(0, 16).arrayBuffer()));
    if (!kind) throw new Error(nm + ' is not a picture the Mac takes (PNG, JPEG, WebP, GIF, or a photo)');
    let bmp;
    try { bmp = await createImageBitmap(file); } catch (e) {
      throw new Error(kind === 'heic' ? nm + ' is a HEIC photo this browser cannot open. Choose it as JPEG (Photos: Share, Options, Most Compatible).' : nm + ' could not be opened as a picture');
    }
    if (bmp.width * bmp.height > 120e6) { bmp.close(); throw new Error(nm + ' has too many pixels (' + bmp.width + ' x ' + bmp.height + ')'); }
    const draw = (edge) => { const k = Math.min(1, edge / Math.max(bmp.width, bmp.height)), cv = document.createElement('canvas'); cv.width = Math.max(1, Math.round(bmp.width * k)); cv.height = Math.max(1, Math.round(bmp.height * k)); return cv; };
    let bytes, mime;
    if ((kind === 'gif' || kind === 'png') && file.size <= MAX_PIC_BYTES && Math.max(bmp.width, bmp.height) <= MAX_EDGE) { bytes = new Uint8Array(await file.arrayBuffer()); mime = 'image/' + kind; } // as it is: an animation stays one, a screenshot stays sharp
    else {
      if (kind === 'gif') { bmp.close(); throw new Error(nm + ' is a GIF over ' + (MAX_PIC_BYTES >> 20) + ' MB'); }
      for (const [edge, type, q] of kind === 'png' ? [[MAX_EDGE, 'image/png'], [MAX_EDGE, 'image/jpeg', .85], [1280, 'image/jpeg', .8]] : [[MAX_EDGE, 'image/jpeg', .85], [1280, 'image/jpeg', .8], [800, 'image/jpeg', .7]]) {
        const cv = draw(edge), cx = cv.getContext('2d');
        if (type === 'image/jpeg') { cx.fillStyle = '#fff'; cx.fillRect(0, 0, cv.width, cv.height); }
        cx.drawImage(bmp, 0, 0, cv.width, cv.height);
        const b = await canvasBlob(cv, type, q);
        if (b && b.size <= MAX_PIC_BYTES) { bytes = new Uint8Array(await b.arrayBuffer()); mime = type; break; }
      }
      if (!bytes) { bmp.close(); throw new Error(nm + ' is too big even after shrinking it'); }
    }
    const t = document.createElement('canvas'), k = Math.min(1, 96 / Math.max(bmp.width, bmp.height)); t.width = Math.max(1, Math.round(bmp.width * k)); t.height = Math.max(1, Math.round(bmp.height * k));
    const tx2 = t.getContext('2d'); tx2.fillStyle = '#fff'; tx2.fillRect(0, 0, t.width, t.height); tx2.drawImage(bmp, 0, 0, t.width, t.height); bmp.close();
    return { id: ++prepPic.n, name: nm, bytes: bytes.length, mime, thumb: t.toDataURL('image/jpeg', 0.7), b64: b2s(bytes) };
  }
  prepPic.n = 0;
  async function addPics(files) {
    const id = S.route?.id; if (S.route?.v !== 'w' || id == null || S.mode === 'view') return;
    const list = S.att.get(id) || []; S.att.set(id, list); S.imgErr = '';
    const room = MAX_PICS - list.length - S.attBusy, picked = [...files].filter((f) => f.type.startsWith('image/') || !f.type || /.(png|jpe?g|gif|webp|heic|heif)$/i.test(f.name || ''));
    if (!picked.length && files.length) S.imgErr = 'That is not a picture the Mac takes (PNG, JPEG, WebP, GIF, or a photo).';
    if (picked.length > room) S.imgErr = 'At most ' + MAX_PICS + ' pictures in one message.';
    for (const f of picked.slice(0, Math.max(0, room))) {
      S.attBusy++; render();
      try {
        const p = await prepPic(f);
        if (list.reduce((n, x) => n + x.bytes, 0) + p.bytes > MAX_PICS_TOTAL) S.imgErr = 'The pictures are over ' + (MAX_PICS_TOTAL >> 20) + ' MB together; remove one first.';
        else list.push(p);
      } catch (e) { S.imgErr = String(e.message || e); }
      S.attBusy--;
    }
    render();
  }
  function renderThumbs(id) {
    const list = S.att.get(id) || [], box = $('#w-thumbs'), err = $('#w-imgerr');
    box.hidden = !list.length && !S.attBusy;
    const h = list.map((p, i) => '<div class="th"><img src="' + esc(p.thumb) + '" alt="Picture ' + (i + 1) + ': ' + esc(p.name) + '"><button class="x" data-rm="' + p.id + '" aria-label="Remove picture ' + (i + 1) + '">✕</button></div>').join('') + (S.attBusy ? '<div class="th"><div class="ph"><span class="spin">⠹</span></div></div>' : '');
    if (box.dataset.h !== h) { box.dataset.h = h; box.innerHTML = h; }
    err.hidden = !S.imgErr; err.textContent = S.imgErr;
  }
  $('#w-attach').addEventListener('click', () => { $('#w-file').value = ''; $('#w-file').click(); });
  $('#w-file').addEventListener('change', (e) => addPics(e.target.files));
  $('#w-msg').addEventListener('paste', (e) => { const fs = [...(e.clipboardData?.files || [])].filter((f) => f.type.startsWith('image/')); if (fs.length) { e.preventDefault(); addPics(fs); } });
  document.addEventListener('dragover', (e) => { if (e.dataTransfer && [...e.dataTransfer.types].includes('Files')) e.preventDefault(); });
  document.addEventListener('drop', (e) => { if (e.dataTransfer?.files?.length) { e.preventDefault(); addPics(e.dataTransfer.files); } });
  // ^C and ^D are one tap from ending or interrupting a claude session: they only fire after a 0.5 s hold
  let hold;
  document.addEventListener('pointerdown', (e) => {
    const k = e.target.closest('.key.hold'); if (!k || k.disabled) return;
    k.classList.add('holding');
    hold = setTimeout(() => { k.classList.remove('holding'); const spec = KEYS.find((x) => x[0] === k.dataset.key); if (spec && S.route.id != null) { sendKey(S.route.id, spec[1]); toast('Sent ' + k.dataset.key); } hold = null; }, 500);
  });
  const release = (e) => { const k = e.target.closest && e.target.closest('.key.hold'); $$('.key.holding').forEach((n) => n.classList.remove('holding')); if (hold) { clearTimeout(hold); hold = null; if (k) toast('Hold ' + k.dataset.key + ' to send'); } };
  document.addEventListener('pointerup', release); document.addEventListener('pointercancel', release);
  document.addEventListener('contextmenu', (e) => { if (e.target.closest('.key')) e.preventDefault(); });
  $('#w-msg').addEventListener('focus', () => $('#w-keys').classList.add('compact'));
  $('#w-msg').addEventListener('blur', () => $('#w-keys').classList.remove('compact'));
  $('#w-msg').addEventListener('input', (e) => { const t = e.target; t.style.height = 'auto'; t.style.height = Math.min(t.scrollHeight, 120) + 'px'; });
  // two-finger pinch on the terminal
  let pinch0;
  const dist = (e) => Math.hypot(e.touches[0].clientX - e.touches[1].clientX, e.touches[0].clientY - e.touches[1].clientY);
  document.addEventListener('touchstart', (e) => { if (e.touches.length === 2 && e.target.closest('.term-scroll')) pinch0 = [dist(e), S.fontSize]; });
  document.addEventListener('touchmove', (e) => { if (pinch0 && e.touches.length === 2) { S.fontSize = Math.min(20, Math.max(5, Math.round(pinch0[1] * dist(e) / pinch0[0]))); for (const p of S.panes.values()) p.term.options.fontSize = S.fontSize; } }, { passive: true });
  document.addEventListener('touchend', () => { pinch0 = null; });

  // --- braille spinner (the TUI's frames); not with reduced motion ---
  const FR = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
  let fr = 2;
  if (!matchMedia('(prefers-reduced-motion: reduce)').matches) setInterval(() => { fr++; $$('.spin').forEach((n) => { n.textContent = FR[fr % FR.length]; }); }, 100);

  // --- sleep / network: reconnect when the tab wakes ---
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) return;
    // a socket that slept may look open and be dead: no word from the Mac for a while means connect again now
    const stale = S.authed && Date.now() - S.net.lastRx > 8000;
    if ((!S.authed || stale) && !S.final && keyB64 && S.ws && (S.ws.readyState > 1 || stale)) { S.net.attempt = 0; connect(); } else render();
  });
  addEventListener('online', () => { if (!S.authed && !S.final && keyB64) connect(); });
  addEventListener('hashchange', () => { S.answered = S.route && parseRoute().v === 'd' ? S.answered : null; render(); });
  setInterval(() => { if (!document.hidden && S.authed && ['home', 'w', 'd'].includes(S.route?.v)) render(); }, 15000); // the ages tick

  S.render = render; S.askFeed = askFeed; S.gotFeed = gotFeed;
  // the chat: the reader's own scroll decides whether it follows; a size change (the box grows, the keyboard opens) keeps the end in view while it does
  $('#chat').addEventListener('scroll', () => {
    if (S.route?.v !== 'w') return;
    const at = gap($('#chat')) < 40; S.follow.set(S.route.id, at); if (at) S.unseen.set(S.route.id, 0);
    renderJump();
  }, { passive: true });
  $('#w-jump').addEventListener('click', () => toEnd(S.route.id));
  const pin = () => { const c = $('#chat'); if (S.route?.v === 'w' && S.follow.get(S.route.id) !== false && c.offsetParent) c.scrollTop = c.scrollHeight; };
  if (window.ResizeObserver) { new ResizeObserver(pin).observe($('#chat')); new ResizeObserver(() => $('#app').style.setProperty('--dockh', $('#w-dock').offsetHeight + 'px')).observe($('#w-dock')); }
  // iOS Safari does not shrink the page when the keyboard opens: it covers the bottom of it. The page sizes itself to what is really visible.
  const vv = window.visualViewport;
  if (vv) {
    const fit = () => { const a = $('#app'); a.style.top = vv.offsetTop + 'px'; a.style.height = vv.height + 'px'; a.style.bottom = 'auto'; if (vv.offsetTop) window.scrollTo(0, 0); pin(); };
    vv.addEventListener('resize', fit); vv.addEventListener('scroll', fit); fit();
  }
  S.route = parseRoute();
  if (!keyB64) { S.pair = { state: 'none' }; render(); }
  else { S.pair = { state: token ? 'connecting' : 'resume' }; render(); connect(); }
})();
