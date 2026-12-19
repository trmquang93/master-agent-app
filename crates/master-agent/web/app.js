// SPIKE page: pairs with the one-time token in the URL fragment, then shows every pane (xterm.js fed with the pane's own bytes) and the board.
(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const S = { ws: null, panes: new Map(), sel: null, mode: null, items: null, retry: 0, authed: false, cipher: null, closed: false };
  window.__ma = S; // test hook: the headless browser reads this

  // --- bytes <-> base64 ---
  const b2s = (u8) => { let s = ''; for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000)); return btoa(s); };
  const s2b = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
  const u2s = (u) => b2s(new TextEncoder().encode(u));
  const urlb = (s) => s2b(s.replace(/-/g, '+').replace(/_/g, '/'));

  // --- credentials: the fragment once, then storage ---
  const frag = new URLSearchParams(location.hash.slice(1));
  let token = frag.get('t');
  let keyB64 = frag.get('k');
  let wsPath = frag.get('p') || '/ws';
  if (location.hash) history.replaceState(null, '', location.pathname); // never leave the token in the address bar / history
  if (!token) { // a reload / reconnect: the session secret from the pairing
    try { const j = JSON.parse(localStorage.getItem('ma-remote') || '{}'); keyB64 = j.k || null; wsPath = j.p || wsPath; S.session = j.session || null; } catch (e) {}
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
  function status(text, on) { $('status').textContent = text; $('dot').className = on ? 'on' : ''; S.status = text; }
  function tx(obj) {
    if (!S.ws || S.ws.readyState !== 1) return false;
    const s = JSON.stringify(obj);
    S.ws.send(S.cipher ? S.cipher.seal(s) : s);
    return true;
  }
  function connect() {
    if (S.closed) return;
    S.authed = false;
    S.cipher = keyB64 ? mkCipher(urlb(keyB64)) : null;
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(proto + '//' + location.host + wsPath);
    S.ws = ws;
    status('connecting…', false);
    ws.onmessage = (e) => {
      let m;
      try { m = JSON.parse(S.cipher ? S.cipher.open(e.data) : e.data); } catch (err) { status('bad message: ' + err.message, false); ws.close(); return; }
      onMsg(m);
    };
    ws.onclose = () => {
      S.authed = false; status(S.denied ? 'refused: ' + S.denied : 'offline', false);
      if (!S.denied && !S.closed) setTimeout(connect, Math.min(1000 * 2 ** S.retry++, 15000));
    };
  }
  function onMsg(m) {
    if (m.t === 'challenge') {
      const hello = { t: 'hello', c: m.c };
      if (token) hello.token = token; else if (S.session) hello.session = S.session;
      tx(hello);
    } else if (m.t === 'hello_ok') {
      S.authed = true; S.retry = 0; S.mode = m.mode; token = null;
      if (m.session) { S.session = m.session; localStorage.setItem('ma-remote', JSON.stringify({ session: m.session, k: keyB64, p: wsPath })); }
      status('connected · ' + m.mode, true);
    } else if (m.t === 'denied') {
      S.denied = m.reason; status('refused: ' + m.reason, false);
      if (!token) localStorage.removeItem('ma-remote');
    } else if (m.t === 'init') {
      for (const p of S.panes.values()) p.term.dispose();
      S.panes.clear(); $('termwrap').textContent = '';
      for (const info of m.panes) addPane(info);
      S.master = m.master; S.items = m.items; renderItems();
      if (!S.panes.has(S.sel)) S.sel = S.master && S.panes.has(S.master) ? S.master : (S.panes.keys().next().value ?? null);
      render();
    } else if (m.ev) onEvent(m);
  }
  function addPane(info) {
    const el = document.createElement('div'); el.className = 'pane'; el.id = 'p' + info.pane; $('termwrap').appendChild(el);
    // the pane's own size: the phone never resizes a pane (that would resize the real one); the page scales it to fit
    const term = new Terminal({ rows: info.rows, cols: info.cols, scrollback: 2000, fontSize: 12, cursorBlink: false, allowProposedApi: true, theme: { background: '#000' } });
    term.open(el);
    if (info.snap) term.write(s2b(info.snap));
    term.onData((d) => tx({ t: 'input', pane: info.pane, b64: u2s(d) }));
    S.panes.set(info.pane, { id: info.pane, name: info.name, rows: info.rows, cols: info.cols, state: info.state || {}, term, el, exited: false });
  }
  function onEvent(m) {
    const p = S.panes.get(m.pane);
    switch (m.ev) {
      case 'out': if (p) p.term.write(s2b(m.b64)); break;
      case 'added': addPane(m); if (S.sel == null) S.sel = m.pane; render(); break;
      case 'removed': if (p) { p.term.dispose(); p.el.remove(); S.panes.delete(m.pane); if (S.sel === m.pane) S.sel = S.panes.keys().next().value ?? null; render(); } break;
      case 'exit': if (p) { p.exited = true; render(); } break;
      case 'reset': if (p) { p.term.reset(); p.term.resize(m.cols, m.rows); p.rows = m.rows; p.cols = m.cols; p.exited = false; fit(); } break;
      case 'state': for (const st of m.panes) { const q = S.panes.get(st.pane); if (q) q.state = st; } renderTabs(); break;
      case 'items': S.items = m; renderItems(); break;
      case 'bye': status(m.reason || 'closed', false); S.ws.close(); break;
      case 'error': $('err').textContent = m.for + ': ' + m.error; setTimeout(() => ($('err').textContent = ''), 4000); break;
      case 'sent': if (!m.ok) { $('err').textContent = m.error; setTimeout(() => ($('err').textContent = ''), 4000); } break;
      case 'quit': status('window closed', false); break;
    }
  }

  // --- drawing ---
  function renderTabs() {
    const t = $('tabs'); t.textContent = '';
    for (const p of S.panes.values()) {
      const b = document.createElement('button'); b.className = 'tab' + (p.id === S.sel ? ' sel' : ''); b.textContent = p.name + (p.id === S.master ? ' ★' : '');
      const ui = p.exited || (p.state && p.state.proc && p.state.proc !== 'alive') ? 'ended' : (p.state && p.state.ui) || '';
      const s = document.createElement('span'); s.className = 'b ' + ui; s.textContent = ui; b.appendChild(s);
      b.onclick = () => { S.sel = p.id; render(); };
      t.appendChild(b);
    }
  }
  function renderItems() {
    const b = $('board'); b.textContent = '';
    const items = (S.items && S.items.items) || [];
    const h = document.createElement('h4'); h.textContent = items.length ? 'Open items (' + items.length + ')' : 'No open items'; b.appendChild(h);
    for (const it of items) { const d = document.createElement('div'); d.className = 'item'; const k = document.createElement('span'); k.className = 'k'; k.textContent = it.kind; d.appendChild(k); d.appendChild(document.createTextNode(it.text)); b.appendChild(d); }
  }
  function fit() {
    const p = S.panes.get(S.sel); if (!p) return;
    const screen = p.el.querySelector('.xterm-screen'); if (!screen) return;
    p.el.style.transform = 'none';
    const w = screen.offsetWidth, avail = $('termwrap').clientWidth;
    if (w > 0) { const k = Math.min(avail / w, 1.6); p.el.style.transform = 'scale(' + k + ')'; p.scale = k; }
  }
  function render() {
    for (const p of S.panes.values()) p.el.classList.toggle('sel', p.id === S.sel);
    renderTabs(); fit();
  }
  addEventListener('resize', fit);

  // --- input: the key bar sends named keys (the window encodes them for the pane's keyboard mode); Shift+Enter is ESC CR as in the TUI ---
  const KEYS = [['Esc', ['Esc']], ['Tab', ['Tab']], ['⇧⏎', 'shift-enter'], ['↑', ['Up']], ['↓', ['Down']], ['←', ['Left']], ['→', ['Right']], ['⏎', ['Enter']], ['^C', ['C-c']], ['^D', ['C-d']], ['⌫', ['Backspace']]];
  for (const [label, k] of KEYS) {
    const b = document.createElement('button'); b.textContent = label; b.dataset.key = label;
    b.onclick = () => { if (S.sel == null) return; if (k === 'shift-enter') tx({ t: 'input', pane: S.sel, b64: b2s(new Uint8Array([0x1b, 0x0d])) }); else tx({ t: 'keys', pane: S.sel, keys: k }); };
    $('keys').appendChild(b);
  }
  $('compose').onsubmit = (e) => { e.preventDefault(); const v = $('msg').value; if (!v || S.sel == null) return; if (tx({ t: 'send', pane: S.sel, text: v })) $('msg').value = ''; };
  $('logout').onclick = () => { tx({ t: 'logout' }); localStorage.removeItem('ma-remote'); S.closed = true; status('signed out', false); };

  // --- sleep / background: reconnect with the session secret when the tab wakes ---
  document.addEventListener('visibilitychange', () => { if (!document.hidden && (!S.ws || S.ws.readyState > 1)) { S.retry = 0; connect(); } });
  addEventListener('online', () => { if (!S.ws || S.ws.readyState > 1) connect(); });

  if (!token && !S.session) { status('open the QR code from the window', false); } else connect();
})();
