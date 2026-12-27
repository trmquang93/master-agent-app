// The browser page of the hub: the phone app's screens, navigation and wording (mobile/src/ui), for one Mac, the one that served the page.
// The protocol is wire.js; markdown is md.js. Everything on the page is built with createElement and text nodes: nothing from the Mac is HTML.
(() => {
  'use strict';
  const W = globalThis.maWire;
  const STORE = 'ma-hub';
  const RETRY_MS = 8000, FORGOTTEN_MS = 7 * 86400000, POLL_MS = 2000;
  const MAX_PICS = 4, MAX_PIC_BYTES = 5 * 1024 * 1024, MAX_PICS_TOTAL = 8 * 1024 * 1024, MAX_EDGE = 2048; // remote/images.rs
  const WIDE = 900;

  // ---- what is kept -------------------------------------------------------------------------------------------------------------
  const load = () => { try { return JSON.parse(localStorage.getItem(STORE)) || {}; } catch (e) { return {}; } };
  let K = load(); // {device, key, mac:{id,name}, mode, version, masters:[], seen, theme}
  let saveTimer = 0;
  const save = () => {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { try { localStorage.setItem(STORE, JSON.stringify({ ...K, masters: [...S.masters.values()] })); } catch (e) { /* full or private: kept while the page is open */ } }, 200);
  };

  const S = {
    masters: new Map((K.masters || []).map((m) => [m.id, m])), // the last the Mac said, each with the time it arrived (`received`)
    net: K.device ? 'connecting' : 'unpaired', // connecting | online | offline | refused | forgotten | unpaired
    revoked: false, rtt: null, upgrade: null, retryAt: 0,
    pairing: null, // {state: 'going'|'done'|'code'|'notours'|'unreachable', code}
    chats: new Map(), drafts: new Map(), photos: [], commands: new Map(),
    open: new Set(), stale: new Set(), filter: 'all', toast: null, confirm: null, sheet: false, viewer: null, link: '',
    auto: null, // wide screen: the question opened without being picked stays until another is picked, so a card never changes under a click
    answering: null, sending: false, stopped: 0, follow: new Map(), scroll: new Map(),
  };

  // ---- the connection ------------------------------------------------------------------------------------------------------------
  let conn = null, retry = 0, rid = 0;
  const pending = new Map();

  const deviceName = () => {
    const u = navigator.userAgent;
    const os = /iPad/.test(u) ? 'iPad' : /iPhone/.test(u) ? 'iPhone' : /Android/.test(u) ? 'Android' : /Mac OS X/.test(u) ? 'Mac' : /Windows/.test(u) ? 'Windows' : /Linux/.test(u) ? 'Linux' : '';
    const br = /Edg\//.test(u) ? 'Edge' : /Firefox\//.test(u) ? 'Firefox' : /Chrome\//.test(u) ? 'Chrome' : /Safari\//.test(u) ? 'Safari' : 'Browser';
    return os ? br + ' on ' + os : br;
  };

  function hangUp() {
    clearTimeout(retry);
    if (conn) { conn.close(); conn = null; dropped(); }
  }
  function start() {
    hangUp();
    const pairing = S.pairing && S.pairing.state === 'going';
    if (!pairing && !K.device) { S.net = 'unpaired'; return render(); }
    if (S.net !== 'refused') S.net = S.net === 'online' ? 'online' : 'connecting';
    const mine = W.connect({
      url: 'wss://' + location.host + '/hub', // the page is only ever served over HTTPS: no plain socket to fall back to
      name: deviceName(),
      paired: pairing ? null : { device: K.device, key: K.key },
      code: pairing ? S.pairing.code : null,
      on: {
        welcome(msg, fresh) {
          if (conn !== mine) return;
          if (fresh) {
            K = { ...fresh, theme: K.theme };
            S.masters.clear(); S.chats.clear(); S.commands.clear(); S.revoked = false;
            S.pairing = { state: 'done' };
          }
          Object.assign(K, { mac: msg.mac, mode: msg.mode, version: msg.version, seen: Date.now() });
          S.upgrade = msg.upgrade; S.net = 'online';
          for (const m of S.masters.values()) m.old = true;
          save(); render();
        },
        event: (m) => { if (conn === mine) onEvent(m); },
        rtt: (ms) => { if (conn === mine) { S.rtt = ms; K.seen = Date.now(); save(); render(); } },
        down(why, reason) {
          if (conn !== mine) return;
          conn = null;
          dropped();
          if (why === 'revoked') {
            K = { theme: K.theme }; S.masters.clear(); S.chats.clear(); S.net = 'unpaired'; S.revoked = true; save(); return render();
          }
          if (S.pairing && S.pairing.state === 'going') {
            S.pairing = { state: why === 'refused' && reason === 'code' ? 'code' : 'unreachable' };
            if (K.device) start(); // the pairing this browser had goes on
            return render();
          }
          // a plain "denied" never deletes the key: another computer at this address could say it
          S.net = K.seen && Date.now() - K.seen > FORGOTTEN_MS ? 'forgotten' : why === 'refused' ? 'refused' : 'offline';
          S.rtt = null; S.retryAt = Date.now() + RETRY_MS;
          retry = setTimeout(start, RETRY_MS);
          render();
        },
      },
    });
    conn = mine;
    render();
  }

  // the connection went: what was on its way did not arrive
  function dropped() {
    let lost = false;
    for (const p of pending.values()) { if (p.writes) lost = true; p.done({ ok: false, code: 'offline' }); }
    pending.clear();
    if (lost) toast('The connection dropped. Nothing was sent.');
    S.sending = false; S.answering = null;
  }

  function request(op, writes) {
    return new Promise((done) => {
      const id = ++rid;
      if (!conn || !conn.send({ ...op, rid: id })) {
        if (writes) toast('Your Mac is not answering. Nothing was sent.');
        return done({ ok: false, code: 'offline' });
      }
      pending.set(id, { done, writes });
    });
  }

  function onEvent(m) {
    if (m.ev === 'reply') {
      const p = pending.get(m.rid);
      if (p) { pending.delete(m.rid); p.done(m); }
      return;
    }
    if (m.ev === 'master') { S.masters.set(m.master.id, { ...m.master, received: Date.now() }); save(); }
    else if (m.ev === 'gone') { S.masters.delete(m.master); save(); }
    else if (m.ev === 'ready') { for (const [id, w] of S.masters) if (w.old) S.masters.delete(id); save(); fetchChat(); }
    else if (m.ev === 'mode') { K.mode = m.mode; save(); }
    else return;
    render();
  }

  // ---- the model, as the app reads it -----------------------------------------------------------------------------------------------
  const macName = () => (K.mac && K.mac.name) || 'your Mac';
  const alive = (p) => p.proc !== 'dead' && p.proc !== 'gone';
  const busy = (p) => alive(p) && !p.ask && (p.ui === 'busy' || p.ui === 'starting');
  const paneState = (p) => (!alive(p) ? 'dead' : p.ask ? 'ask' : busy(p) ? 'busy' : 'idle');
  const age = (ms) => { const s = Math.floor(ms / 1000); return s < 10 ? 'now' : s < 60 ? s + 's' : s < 3600 ? Math.floor(s / 60) + 'm' : s < 86400 ? Math.floor(s / 3600) + 'h' : Math.floor(s / 86400) + 'd'; };
  const paneAge = (w, p) => (p.since_ms ?? p.ended_ms ?? 0) + Math.max(0, Date.now() - w.received);
  const paneOf = (w, n) => w && w.panes.find((p) => p.pane === n);
  // a pane that is not Claude's says what it is and how much it may do without asking
  const paneName = (w, p) => (p.pane === w.master_pane ? 'Master' : p.name) + (p.agent ? ' · ' + p.agent + (p.mode ? ' ' + p.mode : '') : '');
  const workers = (w) => w.panes.filter((p) => p.pane !== w.master_pane);
  const masters = () => [...S.masters.values()].sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  const asks = () => masters().flatMap((w) => w.panes.filter((p) => p.ask).map((p) => ({ w, p }))).sort((a, b) => paneAge(a.w, a.p) - paneAge(b.w, b.p));
  const summary = (w) => {
    const live = workers(w).filter(alive), n = live.length, b = live.filter(busy).length, a = live.filter((p) => p.ask).length, idle = n - b - a;
    const count = n + ' worker' + (n === 1 ? '' : 's');
    if (n > 1 && idle === n) return count + ' · all idle';
    return [count, b ? b + ' working' : '', idle ? idle + ' idle' : ''].filter(Boolean).join(' · ');
  };
  const question = (ask) => {
    const b = ask.body || [];
    if (ask.kind === 'permission' && b[1]) return b[0] === 'Bash command' ? b[1] : ['Edit file', 'Write file', 'Create file'].includes(b[0]) ? 'Edit ' + b[1] + '?' : b[0] + ': ' + b[1];
    return ask.title || b[0] || '';
  };
  // the folder as a person says it: the home folder is ~
  const homely = (path) => String(path || '').replace(/^\/(Users|home)\/[^/]+(?=\/|$)/, '~');
  const online = () => S.net === 'online';
  const canAct = () => online() && K.mode === 'control' && !S.upgrade;
  const netText = () => {
    if (S.net === 'online') return S.rtt == null ? 'online' : 'online · ' + S.rtt + ' ms';
    if (S.net === 'connecting') return 'connecting';
    if (S.net === 'forgotten' || S.net === 'unpaired') return 'pair again';
    return 'offline · seen ' + (K.seen && Date.now() - K.seen >= 10000 ? age(Date.now() - K.seen) + ' ago' : 'just now');
  };

  // ---- where the page is ---------------------------------------------------------------------------------------------------------
  const route = () => {
    const [a, b, c] = location.hash.replace(/^#\/?/, '').split('/').map((s) => { try { return decodeURIComponent(s); } catch (e) { return s; } });
    if (a === 'm' && b) return { at: 'master', win: b };
    if (a === 'c' && b && c) return { at: 'chat', win: b, pane: Number(c) };
    if (a === 'i' && b && c) return { at: 'item', win: b, item: c };
    return { at: a === 'items' || a === 'settings' || a === 'mac' ? a : 'home' };
  };
  const link = (...parts) => '#/' + parts.map(encodeURIComponent).join('/');
  const depth = () => (history.state && history.state.d) || 0;
  function go(hash, replace) {
    if (location.hash === hash) return;
    if (replace) history.replaceState({ d: depth() }, '', hash);
    else history.pushState({ d: depth() + 1 }, '', hash);
    moved();
  }
  function back(parent) { if (depth() > 0) history.back(); else go(parent || '#/', true); }
  // one chat on the way back: another one takes its place
  const openChat = (win, pane) => go(link('c', win, pane), route().at === 'chat');
  let chatShown = '';
  const chatKey = (win, pane) => win + '/' + pane;
  function moved() {
    S.sheet = false; S.confirm = null; S.viewer = null;
    render();
  }

  // the chat on screen: the one picked, and on a wide screen else the question that waits longest in the window shown
  function shownWindow() {
    const r = route();
    if (r.at === 'master' || r.at === 'chat') return r.win;
    if (S.auto && S.masters.has(S.auto.win)) return S.auto.win;
    const first = asks().pop();
    return first ? first.w.id : masters()[0] && masters()[0].id;
  }
  function shownChat() {
    const r = route();
    if (r.at === 'chat') return { win: r.win, pane: r.pane };
    if (innerWidth < WIDE) return null;
    const win = shownWindow();
    if (S.auto && S.auto.win === win && paneOf(S.masters.get(win), S.auto.pane)) return S.auto;
    const waiting = asks().filter((x) => x.w.id === win).pop();
    return waiting ? (S.auto = { win, pane: waiting.p.pane }) : null;
  }

  // ---- the chat ---------------------------------------------------------------------------------------------------------------------
  const chatOf = (key) => { let c = S.chats.get(key); if (!c) S.chats.set(key, (c = { items: [], offset: null, start: null, more: false, loaded: false, rows: null, error: '', busy: false })); return c; };
  async function fetchChat(older) {
    const at = shownChat();
    if (!at || !online()) return;
    const w = S.masters.get(at.win), p = paneOf(w, at.pane);
    if (!p) return;
    const key = chatKey(at.win, at.pane), c = chatOf(key);
    if (c.busy) return;
    c.busy = true;
    const base = { master: at.win, pane: at.pane };
    let r;
    if (!p.chat || c.none) {
      r = await request({ op: 'screen', ...base, lines: 100 });
      if (r.ok) { c.rows = r.rows || []; c.loaded = true; }
      c.none = false; // a transcript may come
    } else {
      const q = older ? { before: c.start } : c.offset != null ? { after: c.offset } : {};
      r = await request({ op: 'feed', ...base, ...q });
      if (r.ok) merge(c, r, older);
    }
    if (!r.ok && r.code !== 'offline') c.error = r.error || 'The Mac refused.';
    c.busy = false;
    render();
  }
  function merge(c, r, older) {
    c.error = '';
    if (r.none) { c.none = true; c.loaded = true; c.items = []; c.offset = null; return; }
    const items = r.items || [], id = (e) => e.o + ':' + e.i;
    if (r.reset) { c.items = items; c.more = r.more; c.start = r.start; }
    else if (older || r.older) { const have = new Set(c.items.map(id)); c.items = items.filter((e) => !have.has(id(e))).concat(c.items); c.more = r.more; c.start = r.start; }
    else { const have = new Set(c.items.map(id)); c.items = c.items.concat(items.filter((e) => !have.has(id(e)))); }
    if (r.offset != null && !r.older) c.offset = r.offset;
    c.rows = null; c.loaded = true;
  }

  const refusal = (code, error) => ({
    view_only: 'This browser can only view. Change it on the Mac.', version: "This Mac's master-agent is too old to take that.", dialog: 'A question is open there. Answer it first.',
    busy: 'It is busy. Try again when the turn ends.', draft: 'Text is typed on the Mac and could not be set aside.', dead: 'That pane has ended.', no_pane: 'That window is gone.',
    gone: 'That window is gone.', not_submitted: 'Typed on the Mac, but the turn did not start.', image: 'That picture could not be sent.', empty: 'Nothing to send.',
  })[code] || error || 'The Mac refused.';

  // discard: the Mac's token for typed text it cannot keep, sent back once the person has agreed to lose it
  async function send(win, pane, discard) {
    const key = chatKey(win, pane), w = S.masters.get(win), p = paneOf(w, pane), text = (S.drafts.get(key) || '').trim();
    if (!p || S.sending || (!text && !S.photos.length) || blocked(p)) return;
    S.sending = true; render();
    const r = await request({ op: 'send', master: win, pane, text, images: S.photos.map((x) => x.data), queue: busy(p), ...(discard ? { discard } : {}) }, true);
    S.sending = false;
    if (r.ok) {
      S.drafts.delete(key); S.photos = []; S.follow.set('chat:' + key, true);
      const at = shownChat();
      if (r.result && r.result.note) toast(r.result.note);
      else if (!at || chatKey(at.win, at.pane) !== key) toast('Sent.');
      fetchChat();
    } else if (r.code === 'draft' && r.discard) {
      S.confirm = { title: 'Delete the text on the Mac?', text: r.error + ' Sending deletes what is typed there. It cannot be brought back.', yes: 'Delete it and send', go: () => send(win, pane, r.discard) };
    } else if (r.code !== 'offline') toast(refusal(r.code, r.error));
    render();
  }

  async function answer(win, p, choice) {
    if (S.answering === p.ask.id) return;
    S.answering = p.ask.id; S.stale.delete(chatKey(win, p.pane)); render();
    const r = await request({ op: 'answer', master: win, pane: p.pane, ask: p.ask.id, choice }, true);
    if (r.ok) fetchChat();
    else {
      S.answering = null;
      if (r.code === 'dialog') S.stale.add(chatKey(win, p.pane));
      else if (r.code !== 'offline') toast(refusal(r.code, r.error));
    }
    render();
  }

  async function keys(win, p, key) {
    const r = await request({ op: 'keys', master: win, pane: p.pane, keys: [key], ...(p.ask ? { ask: p.ask.id } : {}) }, true);
    if (!r.ok && r.code !== 'offline') { if (r.code === 'dialog') S.stale.add(chatKey(win, p.pane)); else toast(refusal(r.code, r.error)); }
    else fetchChat();
    render();
  }

  function stop(win, p) {
    if (Date.now() - S.stopped < 15000) return;
    S.stopped = Date.now();
    keys(win, { ...p, ask: null }, 'Esc');
    render();
  }

  // ---- the "/" list --------------------------------------------------------------------------------------------------------------
  const slashQuery = (draft) => (/^\/[^\s]*$/.test(draft || '') ? draft.slice(1) : null);
  async function loadCommands(win, pane) {
    const key = chatKey(win, pane);
    if (S.commands.has(key)) return;
    S.commands.set(key, null);
    const r = await request({ op: 'commands', master: win, pane });
    if (r.ok) S.commands.set(key, r.items || []); else S.commands.delete(key);
    render();
  }
  // mobile/src/fuzzy.rs: the letters in order; a word's start and letters in a row count, gaps cost
  function score(name, q) {
    const n = name.toLowerCase(), s = q.toLowerCase();
    let at = 0, last = -2, sum = 0;
    for (const c of s) {
      const i = n.indexOf(c, at);
      if (i < 0) return null;
      if (i === 0) sum += 8; else if ('-_:.'.includes(n[i - 1])) sum += 8;
      if (last < 0) sum -= i; else if (i === last + 1) sum += 10; else sum -= 2 * (i - last - 1);
      last = i; at = i + 1;
    }
    return sum;
  }
  const rank = (items, q) => (!q ? items : items.map((c) => ({ c, s: score(c.n.slice(1), q) })).filter((x) => x.s !== null)
    .sort((a, b) => b.s - a.s || a.c.n.length - b.c.n.length || a.c.n.localeCompare(b.c.n)).map((x) => x.c));

  // ---- pictures: picked, pasted or dropped; shrunk and encoded again here (a re-encode drops EXIF: place, camera) -------------------
  async function addPics(files) {
    const list = [...files].filter((f) => f.type.startsWith('image/') || /\.(png|jpe?g|gif|webp|heic|heif)$/i.test(f.name || ''));
    for (const f of list) {
      if (S.photos.length >= MAX_PICS) { toast('At most ' + MAX_PICS + ' pictures in one message.'); break; }
      try {
        const bmp = await createImageBitmap(f);
        const k = Math.min(1, MAX_EDGE / Math.max(bmp.width, bmp.height));
        const cv = document.createElement('canvas');
        cv.width = Math.max(1, Math.round(bmp.width * k)); cv.height = Math.max(1, Math.round(bmp.height * k));
        const g = cv.getContext('2d'); g.fillStyle = '#fff'; g.fillRect(0, 0, cv.width, cv.height); g.drawImage(bmp, 0, 0, cv.width, cv.height);
        bmp.close();
        let data = '';
        for (const q of [0.85, 0.7, 0.5]) { data = cv.toDataURL('image/jpeg', q).split(',')[1] || ''; if (data.length * 0.75 <= MAX_PIC_BYTES) break; }
        if (!data || data.length * 0.75 > MAX_PIC_BYTES) throw new Error('too big');
        if (S.photos.reduce((n, x) => n + x.data.length, data.length) * 0.75 > MAX_PICS_TOTAL) { toast('The pictures are too big together; remove one first.'); break; }
        S.photos.push({ data });
      } catch (e) { toast('That picture could not be read.'); }
    }
    render();
  }

  // ---- pairing -----------------------------------------------------------------------------------------------------------------
  function pair(text) {
    const l = W.parseLink(text);
    if (!l || l.newer) { S.pairing = { state: l ? 'newer' : 'notours' }; return render(); }
    S.pairing = { state: 'going', code: l.code };
    start();
  }
  // a pairing link opened: the secret leaves the address bar (and the history) at once
  function takeLink() {
    if (!/^#v=/.test(location.hash)) return false;
    const text = location.href;
    history.replaceState({ d: 0 }, '', '#/');
    pair(text);
    return true;
  }
  function forget() {
    request({ op: 'logout' });
    hangUp();
    K = { theme: K.theme }; S.masters.clear(); S.chats.clear(); S.net = 'unpaired'; S.confirm = null;
    save(); go('#/', true); render();
  }

  // ---- drawing ------------------------------------------------------------------------------------------------------------------
  function h(tag, props, ...kids) {
    const [name, ...cls] = tag.split('.');
    const e = document.createElement(name || 'div');
    if (cls.length) e.className = cls.join(' ');
    for (const [k, v] of Object.entries(props || {})) {
      if (v == null || v === false) continue;
      if (k === 'click') e._act = v;
      else if (k === 'input') e._in = v;
      else if (k === 'key') e.dataset.key = v;
      else if (k === 'value') e.value = v;
      else if (k === 'cls') e.className += ' ' + v;
      else e.setAttribute(k, v === true ? '' : v);
    }
    for (const c of kids.flat(3)) if (c != null && c !== false && c !== '') e.append(c.nodeType ? c : String(c));
    return e;
  }

  // the page changes where it differs, so scrolling, focus and the caret stay
  function morph(a, b) {
    const keyed = new Map([...a.children].filter((n) => n.dataset.key).map((n) => [n.dataset.key, n]));
    let cur = a.firstChild;
    for (const nb of [...b.childNodes]) {
      const k = nb.dataset && nb.dataset.key;
      let na = k ? keyed.get(k) : cur && !(cur.dataset && cur.dataset.key) && cur.nodeName === nb.nodeName ? cur : null;
      if (na && na.nodeName !== nb.nodeName) na = null;
      if (!na) { a.insertBefore(nb, cur); continue; }
      if (k) keyed.delete(k);
      if (na !== cur) a.insertBefore(na, cur); else cur = cur.nextSibling;
      update(na, nb);
    }
    while (cur) { const next = cur.nextSibling; cur.remove(); cur = next; }
  }
  function update(a, b) {
    if (a.nodeType !== 1) { if (a.data !== b.data) a.data = b.data; return; }
    for (const at of [...a.attributes]) if (!b.hasAttribute(at.name)) a.removeAttribute(at.name);
    for (const at of b.attributes) if (a.getAttribute(at.name) !== at.value) a.setAttribute(at.name, at.value);
    a._act = b._act; a._in = b._in;
    // a path is cut to fit (fitPath): left alone while it is the same one, so that a selection of it survives a redraw
    if (a.dataset && a.dataset.path !== undefined && a.dataset.path === b.dataset.path) return;
    if (a.nodeName === 'TEXTAREA' || a.nodeName === 'INPUT') { if (a.value !== b.value) a.value = b.value; return; }
    morph(a, b);
  }

  // ---- icons: the app's (mobile/src/ui/kit.rs) ------------------------------------------------------------------------------------
  const ICONS = {
    right: ['M9 5l7 7-7 7'], left: ['M15 4l-8 8 8 8'], down: ['M5 9l7 7 7-7'], plus: ['M12 5v14M5 12h14'], x: ['M6 6l12 12M18 6L6 18'],
    check: ['M5 12.5l5 5L19 7'], up: ['M12 20V4.5M5.5 11L12 4.5l6.5 6.5'],
    layers: ['M12 3.5l9 5-9 5-9-5z', 'M3 12.5l9 5 9-5', 'M3 16.5l9 5 9-5'],
    items: ['M4 6.5l1.5 1.5L8 5.5M11 6.5h9M4 12l1.5 1.5L8 11M11 12h9M4 17.5L5.5 19 8 16.5M11 17.5h9'],
    gear: ['M3 7h9.5M17.5 7H21M3 12h3M11 12h10M3 17h11M19 17h2', 'M15 4.8a2.2 2.2 0 100 4.4 2.2 2.2 0 000-4.4zM8.5 9.8a2.2 2.2 0 100 4.4 2.2 2.2 0 000-4.4zM16.5 14.8a2.2 2.2 0 100 4.4 2.2 2.2 0 000-4.4z'],
    mac: ['M6.8 5h10.4c1 0 1.8.8 1.8 1.8V15H5V6.8C5 5.8 5.8 5 6.8 5z', 'M2.5 18.5h19'],
    lock: ['M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 017 0v3'],
    warn: ['M12 4l9 16H3zM12 10v4.5M12 17.5v.01'], bell: ['M6 16V11a6 6 0 0112 0v5l1.5 2h-15zM10 20.5h4'], edit: ['M4 20l1-4.5L16 4.5l3.5 3.5L8.5 19z'],
    term: ['M3.5 5h17v14h-17zM7 9.5l3 2.5-3 2.5M12.5 15h4.5'], clock: ['M12 3.5a8.5 8.5 0 100 17 8.5 8.5 0 000-17zM12 7.5V12l3 2'],
  };
  function icon(name, cls) {
    const ns = 'http://www.w3.org/2000/svg';
    const s = document.createElementNS(ns, 'svg');
    s.setAttribute('viewBox', '0 0 24 24'); s.setAttribute('class', 'ic' + (cls ? ' ' + cls : ''));
    for (const d of ICONS[name]) { const p = document.createElementNS(ns, 'path'); p.setAttribute('d', d); s.append(p); }
    return s;
  }
  const dot = (state) => h('i.dot.' + state);
  const avatar = (name, state) => h('span.avatar', null, (Array.from(name || '?')[0] || '?').toUpperCase(), state ? dot(state) : null);
  const btn = (cls, click, ...kids) => h('button.' + cls, { type: 'button', click }, ...kids);
  const laneTitle = (text, n, cls) => h('h2.lane' + (cls ? '.' + cls : ''), null, text, ' ', h('span', null, n));
  const nav = (title, sub, parent, right, subCls) => h('header.nav', null,
    parent != null ? btn('back', () => back(parent), icon('left')) : null,
    h('div.titles', null, h('b', null, title), sub ? h('small', subCls ? { cls: subCls } : null, sub) : null), right || null);

  // ---- home, items, settings -------------------------------------------------------------------------------------------------------
  const pageHead = (title, sub, right) => h('header.page', null, h('div.titles', null, h('h1', null, title), h('p', null, sub)), right || null);
  const wideHead = () => (innerWidth < WIDE ? null : h('div.tools', null, btn('square', () => go('#/items'), icon('items')), btn('square', () => go('#/settings'), icon('gear'))));
  const doneHead = () => (innerWidth < WIDE ? null : btn('textlink', () => go('#/'), 'Done'));

  // under the master cards: who waits for you, the longest first
  function askList() {
    const list = asks().reverse();
    if (!list.length) return null;
    // two masters of one name are told apart by their folders
    const twin = (w) => w.path && masters().filter((o) => o.name === w.name).length > 1;
    return [laneTitle('NEEDS YOU', list.length, 'alert'), h('div.group.asks', null, list.map(({ w, p }) =>
      h('button.row.askrow', { key: 'ask:' + w.id + '/' + p.pane, type: 'button', click: () => openChat(w.id, p.pane) }, dot('ask'),
        h('span.main', null, h('b', null, question(p.ask)), h('small', null, h('strong', null, paneName(w, p)), ' · ' + w.name + ' · ' + macName()),
          twin(w) ? h('small.path', { 'data-path': homely(w.path) }, homely(w.path)) : null),
        h('span.meta', null, h('small', null, age(paneAge(w, p))), icon('right')))))];
  }

  function macHead() {
    return h('button.machead', { type: 'button', click: () => go('#/mac') }, icon('mac'), h('b', null, macName()), h('span.net.' + S.net, null, h('i'), netText()));
  }
  function masterRows(selected) {
    const list = masters();
    if (!list.length) {
      const why = S.net === 'refused' ? 'Refused, still trying. Removed on the Mac? Tap to pair.' : S.net === 'online' ? 'No master-agent window is open on this Mac.'
        : S.net === 'forgotten' ? 'This Mac forgot this browser. Tap to pair again.' : S.net === 'connecting' ? 'Connecting…' : 'Mac not answering, trying again.';
      return h('button.group.note', { type: 'button', click: () => { if (S.net === 'refused' || S.net === 'forgotten') { S.pairing = { state: 'paste' }; render(); } else go('#/mac'); } }, why);
    }
    return h('div.group', null, list.map((w) => {
      const panes = w.panes.filter(alive), n = w.panes.filter((p) => p.ask).length;
      const state = !online() ? 'off' : n ? 'ask' : panes.some(busy) ? 'busy' : 'idle';
      const ages = panes.map((p) => paneAge(w, p));
      return h('button.row.master' + (selected === w.id ? '.sel' : '') + (online() ? '' : '.stale'), { key: 'w:' + w.id, type: 'button', click: () => go(link('m', w.id)) },
        avatar(w.name, state),
        h('span.main', null, h('b', null, w.name), w.path ? h('small.path', { 'data-path': homely(w.path) }, homely(w.path)) : null, h('small', null, online() ? summary(w) : 'Last known: ' + summary(w))),
        h('span.meta', null, h('small', null, ages.length ? age(Math.min(...ages)) : ''), n ? h('em.count', null, n) : null));
    }));
  }
  function homeView(selected) {
    const list = masters(), working = list.reduce((n, w) => n + workers(w).filter(busy).length, 0);
    return [pageHead('Masters', list.length + ' master' + (list.length === 1 ? '' : 's') + ' on 1 Mac · ' + working + ' worker' + (working === 1 ? '' : 's') + ' working', wideHead()),
      h('div.scroll', { key: 'scroll:home', 'data-scroll': 'home' }, macHead(), masterRows(selected), askList())];
  }

  const KINDS = [['all', 'All'], ['ask', 'Asks you'], ['wait', 'Waiting'], ['later', 'Later']];
  const kindName = (k) => (k === 'ask' ? 'Asks you' : k === 'wait' ? 'Waiting' : k === 'later' ? 'Later' : k);
  function itemsView() {
    const list = masters(), all = list.flatMap((w) => (w.items || []).map((i) => ({ w, i })));
    const withItems = list.filter((w) => (w.items || []).length);
    const groups = withItems.map((w) => [w, w.items.filter((i) => S.filter === 'all' || i.kind === S.filter)]).filter(([, l]) => l.length);
    return [pageHead('Open items', all.length + ' across ' + withItems.length + ' master' + (withItems.length === 1 ? '' : 's'), doneHead()),
      h('div.scroll', { key: 'scroll:items', 'data-scroll': 'items' },
        h('div.chips', null, KINDS.map(([k, name]) => btn('chip' + (S.filter === k ? '.on' : ''), () => { S.filter = k; render(); }, name + ' ' + (k === 'all' ? all.length : all.filter((x) => x.i.kind === k).length)))),
        groups.length ? groups.map(([w, l]) => [h('h2.group-name', null, h('b', null, w.name), ' ' + macName()), h('div.group', null, l.map((i) =>
          h('button.row.item', { key: 'i:' + w.id + '/' + i.id, type: 'button', click: () => go(link('i', w.id, i.id)) },
            h('b', null, i.text),
            h('span.facts', null, h('small', i.kind === 'ask' ? { cls: 'alert' } : null, i.kind === 'ask' ? 'asks you' : i.kind === 'wait' ? 'waiting' : i.kind),
              i.due ? h('small', i.due === 'today' ? { cls: 'busy' } : null, i.due) : null))))]) : h('p.empty', null, 'Nothing open here.'))];
  }

  function itemView(r) {
    const w = S.masters.get(r.win), i = w && (w.items || []).find((x) => x.id === r.item);
    if (!i) return [nav(r.item, 'Open item', '#/items'), h('p.empty', null, 'This item is done or no longer listed.')];
    const fact = (k, v) => (v ? h('div.fact', null, h('span', null, k), h('b', null, String(v))) : null);
    return [nav('Open item', w.name + ' · ' + macName(), '#/items'),
      h('div.scroll', { key: 'scroll:item' }, h('div.group.text', null, i.text),
        h('div.group', null, fact('Item', i.id), fact('Kind', kindName(i.kind)), fact('Due', i.due), fact('Since', i.since), fact('Worker', i.worker), fact('Master', w.name), fact('Mac', macName()))),
      h('div.dock', null, btn('primary', () => {
        const key = chatKey(w.id, w.master_pane);
        S.drafts.set(key, ((S.drafts.get(key) || '') + ' ' + i.id + ' ').trimStart());
        openChat(w.id, w.master_pane);
        const box = document.querySelector('.composer textarea'); if (box) box.focus();
      }, 'Send to master'))];
  }

  const THEMES = [['', 'Like the system'], ['dark', 'Dark'], ['light', 'Light']];
  function settingsView() {
    const theme = THEMES.findIndex((t) => t[0] === (K.theme || ''));
    const net = online() ? (K.mode === 'control' ? 'Control' : 'View only') + ' · ' + S.masters.size + ' master' + (S.masters.size === 1 ? '' : 's') : '· ' + netText();
    return [pageHead('Settings', 'This browser', doneHead()),
      h('div.scroll', { key: 'scroll:settings', 'data-scroll': 'settings' },
        h('h2.lane', null, 'MAC'),
        h('div.group', null, h('button.row', { type: 'button', click: () => go('#/mac') }, h('span.tile', null, icon('mac'), dot(online() ? 'idle' : 'off')), h('span.main', null, h('b', null, macName()), h('small', null, net)), icon('right'))),
        h('h2.lane', null, 'APP'),
        h('div.group', null, h('button.row.setting', { type: 'button', click: () => { K.theme = THEMES[(theme + 1) % THEMES.length][0]; save(); render(); } }, h('b', null, 'Appearance'), h('small', null, THEMES[Math.max(0, theme)][1]))),
        h('p.foot', null, K.version ? 'Version ' + K.version : ''),
        h('p.foot', null, 'An independent companion for master-agent. Not made by or affiliated with Anthropic.'))];
  }

  function macView() {
    const row = (k, v) => h('div.fact', null, h('span', null, k), h('b', null, v));
    return [nav(macName(), netText(), '#/settings'),
      h('div.scroll', { key: 'scroll:mac' },
        h('div.group', null, row('This browser', K.mode === 'control' ? 'Control' : 'View only'), row('master-agent', K.version || '—'), row('Masters', String(S.masters.size))),
        K.mode === 'control' ? btn('wide', () => { S.confirm = { title: 'Drop to view only?', text: 'This browser will only read. Only the Mac can give control back.', yes: 'View only', go: async () => { const r = await request({ op: 'view_only' }, true); if (r.ok) { K.mode = 'view'; save(); } render(); } }; render(); }, 'Drop to view only') : null,
        btn('wide.danger', () => { S.confirm = { title: 'Forget ' + macName() + '?', text: 'This browser stops being paired with it. To come back, open a new link from the Mac.', yes: 'Forget this Mac', go: forget }; render(); }, 'Forget this Mac'),
        h('p.hint', null, 'Lost this computer or phone? Revoke it on the Mac: Ctrl-] then m, d.'))];
  }

  // ---- the master screen ----------------------------------------------------------------------------------------------------------
  function connPill() {
    const [text, cls] = online() ? ['Live', 'idle'] : S.net === 'connecting' ? ['Connecting', 'busy'] : S.net === 'forgotten' || S.net === 'unpaired' ? ['Not paired', 'bad'] : ['Offline', 'off'];
    return h('span.pill', null, dot(cls), h('b', null, text), online() && S.rtt != null ? h('small', null, S.rtt + ' ms') : null);
  }
  function offlineCard() {
    if (online()) return null;
    const forgot = S.net === 'forgotten', refused = S.net === 'refused';
    const title = macName() + (forgot ? ' forgot this browser' : refused ? ' did not accept this browser' : ' is not answering');
    const seen = K.seen && Date.now() - K.seen >= 10000 ? age(Date.now() - K.seen) + ' ago' : 'just now';
    const text = forgot ? 'It was revoked or not used for a week. Pair again to go on.'
      : refused ? 'Removed there? Pair again. Another computer at its address says the same, so the pairing is kept and tried again.'
        : 'Showing what it said ' + seen + '. It may be asleep, or this computer is on another network.';
    const left = Math.max(0, Math.ceil((S.retryAt - Date.now()) / 1000));
    return h('div.group.offline', null, h('b', null, title), h('p', null, text),
      forgot ? null : h('small', null, S.net === 'connecting' || !left ? 'Trying now' : 'Trying again in ' + left + ' s'),
      btn('wide', () => { if (forgot || refused) { S.pairing = { state: 'paste' }; render(); } else start(); }, forgot || refused ? 'Pair again' : 'Try now'));
  }

  function workerCard(w, p, selected) {
    const state = paneState(p), master = p.pane === w.master_pane;
    const open = master ? 0 : (w.items || []).filter((i) => i.worker === p.name).length;
    const line = p.ask ? question(p.ask) : state === 'dead' ? 'Ended' : p.line || '';
    return h('button.card' + (p.ask ? '.needs' : '') + (master ? '.ismaster' : '') + (selected === p.pane ? '.sel' : ''), { key: 'p:' + p.pane, type: 'button', click: () => openChat(w.id, p.pane) },
      avatar(paneName(w, p), online() ? state : 'off'),
      h('span.main', null, h('b', null, paneName(w, p)), h('small', null, line), open ? h('em.items', null, open + ' open item' + (open === 1 ? '' : 's')) : null),
      h('span.meta', null, h('small', null, age(paneAge(w, p))), icon('right')));
  }
  function masterPanel(win, phone, selected) {
    const w = S.masters.get(win);
    if (!w) return [nav('Gone', 'This window is closed', phone ? '#/' : null), h('p.empty', null, 'The master-agent window you were reading is closed on the Mac.')];
    const master = paneOf(w, w.master_pane), rest = workers(w), live = rest.filter(alive);
    const lane = (title, list, cls) => (list.length ? [laneTitle(title, list.length, cls), list.map((p) => workerCard(w, p, selected))] : null);
    const ended = rest.filter((p) => !alive(p)), done = w.done || [];
    return [nav(w.name, macName() + ' · ' + homely(w.path), phone ? '#/' : null, connPill()),
      h('div.scroll', { key: 'scroll:m:' + w.id, 'data-scroll': 'm:' + w.id },
        offlineCard(),
        master ? workerCard(w, master, selected) : null,
        lane('NEEDS YOU', live.filter((p) => p.ask), 'alert'), lane('WORKING', live.filter(busy)), lane('IDLE', live.filter((p) => !p.ask && !busy(p))),
        !rest.length && !done.length ? h('p.empty', null, 'No workers yet. Ask the master to start one.') : null,
        ended.length || done.length ? [laneTitle('DONE', ended.length + done.length), ended.map((p) => workerCard(w, p, selected)),
          done.map((d, n) => h('div.card.done', { key: 'done:' + n + ':' + d.name }, avatar(d.name, 'idle'), h('span.main', null, h('b', null, d.name), h('small', null, d.summary)),
            h('span.meta', null, h('small', null, age(Math.max(0, Date.now() - w.received) + Math.max(0, (w.at || 0) - (d.ended_ms || 0)))))))] : null),
      phone && master ? h('div.dock', null, composer(w, master, 'Message the master of ' + w.name)) : null];
  }

  // ---- the composer ------------------------------------------------------------------------------------------------------------------
  function blocked(p) {
    if (!online()) return 'Sending is off until the Mac is back';
    if (S.upgrade) return 'Reload the page to send';
    if (K.mode !== 'control') return 'View only: set on the Mac';
    if (!alive(p)) return 'This pane has ended';
    if (p.ask) return 'Answer the question first';
    return '';
  }
  function composer(w, p, placeholder) {
    const key = chatKey(w.id, p.pane), draft = S.drafts.get(key) || '', why = blocked(p), q = why ? null : slashQuery(draft);
    let above = null;
    if (q !== null) {
      const all = S.commands.get(key), found = all ? rank(all, q).slice(0, 5) : [];
      above = h('div.slash', null, found.length ? found.map((c) => h('button', { key: 'cmd:' + c.n, type: 'button', click: () => { S.drafts.set(key, c.n + ' '); render(); const b = document.querySelector('.composer textarea'); if (b) b.focus(); } },
        h('b', null, c.n), h('small', null, c.d || ''))) : h('p', null, all ? 'No command matches' : 'Asking the Mac…'));
    } else if (busy(p) && online() && K.mode === 'control') {
      const stopping = Date.now() - S.stopped < 15000;
      above = h('div.stoprow', null, h('button.stop', { type: 'button', click: () => stop(w.id, p), disabled: stopping }, h('i'), stopping ? 'Stopping…' : 'Stop'));
    }
    if (why) return [above, h('div.composer.blocked', null, why)];
    return [above,
      S.photos.length ? h('div.photos', null, S.photos.map((x, n) => h('span.chip', null, 'Photo ' + (n + 1), btn('x', () => { S.photos.splice(n, 1); render(); }, icon('x'))))) : null,
      h('div.composer', { key: 'composer:' + key },
        btn('round', () => { S.sheet = true; render(); }, icon('plus')),
        h('textarea', { rows: 1, placeholder, value: draft, 'aria-label': placeholder, autocapitalize: 'sentences', input: (e) => {
          const v = e.target.value;
          if (v) S.drafts.set(key, v); else S.drafts.delete(key);
          if (slashQuery(v) !== null) loadCommands(w.id, p.pane);
          render();
        }, 'data-send': key }),
        btn('round.send' + (draft.trim() || S.photos.length ? '.on' : ''), () => send(w.id, p.pane), icon('up')))];
  }

  // ---- the answer card -------------------------------------------------------------------------------------------------------------
  function answerCard(w, p) {
    const ask = p.ask, key = chatKey(w.id, p.pane), sending = S.answering === ask.id, can = canAct() && !sending;
    const perm = ask.kind === 'permission', body = (ask.body || []).slice(perm ? 1 : 0);
    while (body.length && body[0] === ask.title) body.shift();
    const head = perm ? (ask.body || [])[0] : ask.kind === 'trust' ? 'Trust this folder?' : ask.kind === 'held' ? 'A message waits' : 'Question';
    const asked = paneAge(w, p);
    const reason = !online() ? 'Offline: answer when the Mac is back.' : S.upgrade ? 'Reload the page to answer.' : sending ? 'Sending to the Mac…' : K.mode !== 'control' ? 'View only: answer on the Mac.' : '';
    const BLIND = {
      cut: "Not all of this fits on the Mac's screen, so it cannot be approved here. Answer on the Mac.",
      redacted: 'Something that looks like a secret is hidden, so this cannot be approved here. Answer on the Mac.',
      unseen: 'This holds characters nobody can see, so it cannot be approved here. Answer on the Mac.',
    };
    let choices;
    if (ask.blind) choices = [h('p.blind', null, BLIND[ask.blind] || BLIND.unseen), can ? btn('wide', () => keys(w.id, p, 'Esc'), 'Cancel the question (Esc)') : null];
    else if (!(ask.options || []).length) choices = [h('div.keys', null, [['↑', 'Up'], ['↓', 'Down'], ['Enter', 'Enter'], ['Esc', 'Esc']].map(([t, k]) => h('button', { type: 'button', disabled: !can, click: () => keys(w.id, p, k) }, t)))];
    else choices = ask.options.map((o, n) => h('button.choice' + (n === 0 && can ? '.first' : ''), { key: 'o:' + ask.id + ':' + n, type: 'button', disabled: !can, click: () => answer(w.id, p, n) }, h('span', null, o.n), h('b', null, o.text)));
    const waiting = asks(), at = waiting.findIndex((x) => x.w.id === w.id && x.p.pane === p.pane), next = waiting[(at + 1) % waiting.length];
    return h('div.answerdock', null,
      h('div.answer', { key: 'answer:' + ask.id },
        h('div.head', null, dot('ask'), h('b', null, head), h('small', null, 'asked ' + (asked < 10000 ? 'just now' : age(asked) + ' ago'))),
        S.stale.has(key) ? h('p.changed', null, 'The question changed while you tapped. Nothing was sent: read it again.') : null,
        body.length ? h('div.inset' + (perm ? '.mono' : ''), null, body.join('\n')) : null,
        h('h3', null, ask.title), reason ? h('p.reason', null, reason) : null, choices),
      waiting.length > 1 ? h('div.more', null, h('span', null, (at + 1) + ' of ' + waiting.length + ' waiting'),
        btn('next', () => openChat(next.w.id, next.p.pane), 'Next: ' + (next.p.pane === next.w.master_pane ? next.w.name + ' master' : next.p.name), icon('right'))) : null);
  }

  // ---- the chat's blocks ----------------------------------------------------------------------------------------------------------
  const picOk = (x) => x && typeof x.d === 'string' && x.d.length && x.d.length <= 2000000 && /^[A-Za-z0-9+/=]+$/.test(x.d);
  const picSrc = (x) => 'data:' + (x.t && /^image\/(jpeg|png)$/.test(x.t) ? x.t : 'image/jpeg') + ';base64,' + x.d;
  const picsOf = (e) => (e.pics || (e.pic ? [e.pic] : []));
  const view = (x) => { S.viewer = { src: picSrc(x), zoom: false }; render(); };
  // The pictures of a turn (or of one message of the person's) in one row that scrolls sideways, each once. One the feed left for later
  // (its size and id, no bytes) is a blank of that size: the Mac is asked for it when it scrolls into view.
  function pictures(list, mine) {
    const shots = [], seen = new Map();
    let missing = false;
    for (const e of list) {
      if (!picsOf(e).length) missing = true;
      for (const x of picsOf(e)) {
        const k = x.id || x.d, at = seen.get(k);
        if (at === undefined) { seen.set(k, shots.length); shots.push({ x, e }); } else if (!picOk(shots[at].x) && picOk(x)) shots[at] = { x, e };
      }
    }
    const one = ({ x, e }) => {
      const key = 'p:' + (x.id || e.o + ':' + e.i);
      if (picOk(x)) return h('button.pic', { key, type: 'button', click: () => view(x) }, h('img', { src: picSrc(x), width: x.w || null, height: x.h || null, alt: 'Picture' }));
      if (!x.id || x.gone) return h('p.nopic', { key }, x.gone ? 'Picture not available' : 'Picture not sent to this browser');
      return h('canvas.later', { key: key + ':later', width: x.w || 4, height: x.h || 3, 'data-o': e.o, 'data-i': e.i, 'data-pic': x.id, 'aria-label': 'Picture loading' });
    };
    const all = shots.map(one).concat(missing ? [h('p.nopic', { key: 'missing' }, 'Picture not sent to this browser')] : []);
    return h('div.pics' + (mine ? '.mine' : '') + (all.length > 1 ? '.many' : ''), { key: (mine ? 'own:' : 'pics:') + list[0].o + ':' + list[0].i }, all);
  }

  // asks the Mac for one picture of the open chat, by the entry that lists it and its id; `show`: open it when it is here
  async function fetchPic(o, i, id, show) {
    const at = shownChat();
    if (!at || !online()) return;
    const key = chatKey(at.win, at.pane), c = chatOf(key);
    c.asking = c.asking || new Set();
    if (c.asking.has(id)) return;
    c.asking.add(id);
    const r = await request({ op: 'pic', master: at.win, pane: at.pane, o, i, pic: id });
    c.asking.delete(id);
    if (r.code === 'offline') return;
    let got = null;
    for (const e of c.items) for (const x of picsOf(e)) if (x.id === id) {
      if (r.ok && r.pic) { Object.assign(x, { d: r.pic.d, w: r.pic.w, h: r.pic.h }); got = x; } else if (!x.d) x.gone = true;
    }
    if (show) { const now = shownChat(); if (got && now && chatKey(now.win, now.pane) === key) return view(got); if (!got) toast('That picture is not there any more.'); }
    render();
  }
  const seer = 'IntersectionObserver' in globalThis ? new IntersectionObserver((list) => {
    for (const x of list) if (x.isIntersecting) { seer.unobserve(x.target); const d = x.target.dataset; fetchPic(Number(d.o), Number(d.i), d.pic); }
  }) : null;

  const VERBS = { read: ['Read', 'Reading', 'read', 'file'], edit: ['Edited', 'Editing', 'edit', 'file'], search: ['Searched', 'Searching', 'search', 'time'], list: ['Listed', 'Listing', 'list', 'folder'],
    run: ['Ran', 'Running', 'run', 'command'], fetch: ['Fetched', 'Fetching', 'fetch', 'page'], web: ['Searched the web', 'Searching the web', 'search the web', 'time'],
    agent: ['Ran agent', 'Running agent', 'run agent', 'time'], ask: ['Asked you', 'Asking you', 'ask you', 'time'] };
  const verb = (cat) => VERBS[cat] || ['Used tool', 'Using tool', 'use tool', 'time'];
  function toolTitle(run) {
    const results = run.map((x) => x.res), running = results.some((r) => !r), failed = !running && results.every((r) => r.err);
    const groups = [];
    for (const x of run) { let g = groups.find((g) => g.cat === (x.e.cat || '')); if (!g) groups.push((g = { cat: x.e.cat || '', list: [] })); g.list.push(x.e); }
    const phrases = groups.map(({ cat, list }) => {
      const [done, doing, base, noun] = verb(cat), word = running ? doing : failed ? 'Tried to ' + base : done;
      if (list.length === 1) return (word + ' ' + (list[0].target || list[0].name || '')).trim();
      return word + ' ' + list.length + ' ' + noun + 's';
    });
    const rest = phrases.slice(1).map((s) => s[0].toLowerCase() + s.slice(1));
    return [phrases[0], rest.length === 1 ? 'and ' + rest[0] : rest.length ? ', ' + rest.join(', ') : ''];
  }
  function tools(run, key) {
    const open = S.open.has(key), running = run.some((x) => !x.res), bad = !running && run.some((x) => x.res.err);
    const [first, rest] = toolTitle(run);
    return h('div.toolrun', { key }, h('button.line', { type: 'button', click: () => { if (open) S.open.delete(key); else S.open.add(key); render(); }, 'aria-expanded': String(open) },
      icon(open ? 'down' : 'right'), h('span', null, h('b', null, first), rest ? ' ' + rest : ''), running ? dot('busy') : bad ? dot('bad') : icon('check', 'ok')),
      open ? run.map((x) => h('div.call', null, h('b', null, (x.e.name || '') + ' ' + (x.e.target || (typeof x.e.input === 'string' ? x.e.input : ''))),
        x.res && x.res.text ? h('pre', null, String(x.res.text).split('\n').slice(0, 8).join('\n')) : null)) : null);
  }
  // ---- the window's events: one card each, read as the app reads them (mobile/src/events.rs) ---------------------------------------------
  const isTag = (l) => { const m = /^([A-Z][A-Z_]+)(?=$|\t| {2})/.exec(l); return m ? m[1] : null; };
  // a line without what is not for the reader: the header, the "do …" lines for claude, the receipt, claude's wrapper ('' : nothing is left)
  function eventLine(line) {
    let l = line.trim();
    if (l.startsWith('Stop hook ') && l.includes('": ')) l = l.slice(l.indexOf('": ') + 3);
    l = l.replace(/<\/system-reminder>$/, '').trimEnd();
    const hidden = /^<\/?(task-notification|summary>|system-reminder|pasted_content)/.test(l) || /^do [A-Z][A-Z_]+: /.test(l)
      || /^\(message ev-.*\)$/.test(l) || l.startsWith('[master-agent events') || isTag(l) === 'CURSOR';
    return hidden ? '' : l;
  }
  // at most n fields, split at a tab (typed into the pane it is spaces); the last keeps what is left
  function fields(rest, n) {
    const out = [];
    let m;
    while (out.length + 1 < n && (m = /\t| {2}/.exec(rest))) { out.push(rest.slice(0, m.index).trim()); rest = rest.slice(m.index).replace(/^[ \t]+/, ''); }
    out.push(rest.trim());
    return out;
  }
  function eventCard(tag, rest) {
    const count = { STOPPED: 4, USER_MSG: 4, RESULT: 3, NEEDS_USER: 3, MEMORY: 3, SESSION: 1, RESTARTED: 1 }[tag] || 2;
    const f = fields(rest, count), first = f[0] || '', last = f.length > 1 ? f[f.length - 1] : '', text = f[count - 1] || '';
    const lines = (s) => s.split('\\n').join('\n'), both = lines([first, last].filter(Boolean).join('\n'));
    const who = (verb) => (first + ' ' + verb).trim(), card = (tone, icon, title, body) => ({ tone, icon, title, body, plain: tag === 'NEEDS_USER' });
    switch (tag) {
      case 'RESULT': {
        const [tone, ic, verb] = f.length > 2 && f[1] === 'true' ? ['bad', 'x', 'failed'] : text.startsWith('[interrupted]') ? ['bad', 'warn', 'interrupted'] : ['done', 'check', 'finished'];
        // the PRs a result starts with, one a line
        let s = text, prs = '', at;
        while (/^(PR #|MR !)/.test(s) && (at = s.indexOf(' | ')) >= 0) { prs += s.slice(0, at) + '\n'; s = s.slice(at + 3); }
        return card(tone, ic, who(verb), lines(prs + s));
      }
      case 'STOPPED': return text.startsWith('[pane ended') ? card('bad', 'x', who('ended'), lines(text)) : card('done', 'check', who('stopped'), lines(text));
      case 'QUESTION': return card('ask', 'bell', who('asks'), lines(last.startsWith(first + ': ') ? last.slice(first.length + 2) : last));
      case 'NEEDS_USER': return card('ask', 'warn', who('needs you'), lines(f.length > 2 ? f[1] + ': ' + last : last));
      case 'PANE_GONE': return card('bad', 'x', who('is gone'), last);
      case 'WORKER_STOPPED': return card('info', 'check', who('closed'), '');
      case 'USER_MSG': return card('info', 'edit', ('You wrote to ' + first).trim(), lines(text));
      case 'MEMORY': return card('info', 'items', 'Shared notes changed', lines(last || first));
      case 'SESSION': return card('info', 'term', 'New session', first);
      case 'RESTARTED': return card('info', 'clock', 'Window restarted', lines(first));
      case 'MERGED': return card('done', 'check', 'PR merged', both);
      case 'CI_RED': return card('bad', 'x', 'Check failed', both);
      case 'CONFLICT': return card('bad', 'warn', 'Merge conflict', both);
      case 'ROUTE': return card('ask', 'bell', 'Review result', both);
      case 'DIRTY': return card('ask', 'warn', 'Uncommitted files', both);
      case 'DUE': return card('ask', 'clock', ('Due: ' + first).trim(), lines(last));
      default: { const words = tag.replace(/_/g, ' ').toLowerCase(); return card('info', 'items', words[0].toUpperCase() + words.slice(1), both); }
    }
  }
  function eventCards(text) {
    const out = [];
    let unread = false;
    for (const raw of text.split('\n')) {
      const line = eventLine(raw);
      if (!line) continue;
      const tag = isTag(line);
      if (tag) { out.push(eventCard(tag, line.slice(tag.length).replace(/^[ \t]+/, ''))); unread = false; }
      // a line that cannot be read is still shown
      else if (unread) out[out.length - 1].body += '\n' + line;
      else { out.push({ tone: 'info', icon: 'items', title: 'Window message', body: line, plain: false }); unread = true; }
    }
    return out;
  }
  // closed: the title and two lines; open: the whole text, and only the title closes it (its links are tapped themselves)
  function events(text, key) {
    return h('div.events', { key }, eventCards(text).map((c, n) => {
      const id = key + ':' + n, open = S.open.has(id);
      const short = c.body.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/\*\*|`/g, '').replace(/\s+/g, ' ').trim();
      return h('div.event.' + c.tone, { key: id }, h('button.top', { type: 'button', click: () => { if (open) S.open.delete(id); else S.open.add(id); render(); }, 'aria-expanded': String(open) },
        icon(c.icon), h('span', null, h('b', null, c.title), !open && short ? h('small', null, short) : null), icon(open ? 'down' : 'right')),
        open ? (c.plain ? h('div.text.plain', null, c.body) : h('div.text', null, globalThis.mdRender(c.body))) : null);
    }));
  }
  function diffCard(d, key) {
    const rows = d.rows || [], open = S.open.has(key), shown = open ? rows : rows.slice(0, 14);
    return h('div.diff', { key }, h('div.head', null, h('b', null, String(d.path || '').split('/').slice(-2).join('/')), h('span.add', null, '+' + (d.add || 0)), h('span.del', null, '−' + (d.del || 0))),
      h('div.rows', null, shown.map(([op, no, text]) => h('div.' + (op === '+' ? 'a' : op === '-' ? 'd' : 'c'), null, h('i', null, no == null ? '' : no), h('s', null, op === '+' || op === '-' ? op : ' '), h('code', null, text)))),
      rows.length > 14 ? btn('more', () => { if (open) S.open.delete(key); else S.open.add(key); render(); }, open ? 'Show less' : 'Show all ' + rows.length + ' lines') : null);
  }
  function plan(todos, key) {
    const done = todos.filter((t) => t.status === 'completed').length;
    return h('div.plan', { key }, h('div.head', null, h('b', null, 'Plan'), h('span', null, done + ' of ' + todos.length)),
      todos.map((t) => h('div.' + t.status, null, t.status === 'completed' ? icon('check', 'ok') : h('i'), h('span', null, t.text))));
  }
  // a link of an answer that no browser can follow is only its label, unless it names a picture that came with the answer: then it opens it
  const follow = (e) => (target) => {
    const x = picsOf(e).find((p) => p.p === target && (picOk(p) || (p.id && !p.gone)));
    return x ? () => (picOk(x) ? view(x) : fetchPic(e.o, e.i, x.id, true)) : null;
  };

  function blocks(c) {
    const results = new Map(c.items.filter((e) => e.k === 'result').map((e) => [e.id, e]));
    const plans = c.items.filter((e) => e.k === 'tool' && e.cat === 'todo' && Array.isArray(e.todos));
    const lastPlan = plans[plans.length - 1];
    const out = [];
    let run = [];
    const flush = () => {
      if (!run.length) return;
      out.push(tools(run, 'run:' + run[0].e.o + ':' + run[0].e.i));
      run = [];
    };
    // the entries whose pictures wait for their row: of the turn, and of the message the person just sent
    const turn = [], own = [];
    const row = (list, mine) => { if (list.length) out.push(pictures(list.splice(0), mine)); };
    const shows = (e) => picsOf(e).length > 0 || ((e.k === 'note' || e.k === 'result') && e.text === '[image]');
    // a turn runs from one prompt to the next; a record of a prompt may hold its pictures before its words
    const prompts = new Set(c.items.filter((e) => e.k === 'user').map((e) => e.o));
    let prompt = null;
    for (const e of c.items) {
      const key = e.k + ':' + e.o + ':' + e.i;
      if (prompts.has(e.o) && prompt !== e.o) { prompt = e.o; flush(); row(own, true); row(turn, false); }
      // a picture the person sent: with their words, on their side
      const mine = e.k === 'note' && shows(e) && (own.length > 0 || prompts.has(e.o) || String(out[out.length - 1]?.className || '').startsWith('user'));
      if (!mine && own.length && own[0].o !== e.o) row(own, true);
      if (e.k === 'tool') {
        const res = results.get(e.id);
        // what a tool saw goes to the turn's row
        if (res && shows(res)) turn.push(res);
        if (e.cat === 'todo') { if (e === lastPlan) { flush(); out.push(plan(e.todos, key)); } continue; }
        const d = (res && res.diff) || e.diff;
        if (e.cat === 'edit' && d && !(res && res.err)) { flush(); out.push(diffCard(d, key)); continue; }
        run.push({ e, res });
        continue;
      }
      if (e.k === 'result') continue;
      flush();
      if (e.k === 'user' && e.from === 'the window' && String(e.text).includes('[master-agent events')) {
        out.push(events(String(e.text), key));
      } else if (e.k === 'user') {
        const from = typeof e.from === 'string' && e.from && e.from !== 'you' ? e.from : '';
        out.push(h('div.user', { key }, from ? h('small', null, 'from ' + from) : null, h('p', null, String(e.text).split('\n').slice(0, 40).join('\n'))));
      } else if (e.k === 'assistant') {
        out.push(h('div.say', { key }, globalThis.mdRender(e.text, follow(e))));
        if (picsOf(e).length) turn.push(e);
      } else if (e.k === 'note') {
        // "[image]" stands for a picture: shown, or said to be withheld
        if (mine) own.push(e);
        else if (shows(e)) turn.push(e);
        else out.push(h('div.sysnote' + (e.err ? '.bad' : ''), { key }, e.text));
      }
    }
    flush();
    row(own, true);
    row(turn, false);
    return out;
  }

  function chatPanel(at, phone) {
    const w = S.masters.get(at.win), p = paneOf(w, at.pane);
    if (!p) return [nav('Gone', 'This pane is closed', phone ? link('m', at.win) : null)];
    const key = chatKey(at.win, at.pane), c = chatOf(key);
    const [state, cls] = !online() ? ['Offline', 'busy'] : p.ask ? ['Needs you', 'alert'] : !alive(p) ? ['Ended', 'faint'] : busy(p) ? ['Working', 'busy'] : ['Idle', 'idle'];
    let body;
    if (c.rows) body = h('pre.pane-text', null, c.rows.join('\n'));
    else if (c.items.length) body = [c.more ? btn('older', () => fetchChat(true), 'Load earlier messages') : null, blocks(c)];
    else body = h('p.empty', null, c.error || (!online() ? 'Its messages are not on this browser. They load when the Mac answers.' : c.loaded ? 'No messages yet.' : 'Loading…'));
    return [nav(paneName(w, p), state + ' · ' + w.name + ' · ' + macName(), phone ? link('m', w.id) : null, null, cls),
      h('div.scroll.history', { key: 'chat:' + key, 'data-scroll': 'chat:' + key, 'data-stick': true }, body),
      h('div.dock', { key: 'dock:' + key }, p.ask ? answerCard(w, p) : composer(w, p, 'Message'))];
  }

  // ---- not paired, pairing ------------------------------------------------------------------------------------------------------------
  const pairTyped = () => { const v = S.link; S.link = ''; pair(v); };
  function pasteView() {
    const box = h('input', { key: 'link', type: 'text', placeholder: 'http://…/#v=1&k=…', 'aria-label': 'Pairing link', autocomplete: 'off', spellcheck: 'false', input: (e) => (S.link = e.target.value), value: S.link });
    return h('div.welcome', { key: 'welcome' },
      h('span.hero', null, icon('layers')), h('h1', null, 'All your masters, here'),
      h('p', null, S.revoked ? 'This Mac forgot this browser. Pair it again to go on.' : 'Pair this browser once. Every master-agent window on the Mac shows up by itself, and the ones that need you come first.'),
      h('p', null, 'On the Mac press Ctrl-] then m, s, w, and open the link it shows. Or paste it here.'),
      box, btn('primary', pairTyped, 'Pair'),
      K.device ? btn('textlink', () => { S.pairing = null; render(); }, 'Cancel') : null,
      h('p.lock', null, icon('lock'), 'Your browser talks straight to your Mac. No account.'));
  }
  const FAIL = {
    code: ['This code no longer works', 'A code works once and for 2 minutes. This one was used or ran out. Nothing was paired.'],
    notours: ['Not a pairing link', 'That is not a link from master-agent. Nothing was paired.'],
    newer: ['This page is out of date', 'Reload it, then open the link again. Nothing was paired.'],
    unreachable: ['Your Mac did not answer', 'Check that this computer and the Mac are on the same network, and that the Mac is awake. Nothing was paired.'],
  };
  function pairingView() {
    const st = S.pairing.state;
    if (st === 'paste') return pasteView();
    if (st === 'going') return h('div.welcome', { key: 'going' }, btn('close', () => { S.pairing = null; start(); render(); }, icon('x')),
      h('span.spin'), h('h1', null, 'Pairing…'), h('p', null, 'Reaching your Mac. The computer and the Mac need to be on the same network.'));
    if (st === 'done') return h('div.welcome', { key: 'done' }, h('span.hero.ok', null, icon('check')), h('h1', null, macName() + ' is paired'), h('p', null, 'New masters on this Mac show up by themselves.'),
      h('div.group', null, masters().map((w) => h('div.row', null, avatar(w.name), h('span.main', null, h('b', null, w.name), h('small', null, summary(w)))))),
      h('div.group.can', null, h('b', null, K.mode === 'control' ? 'This browser can control' : 'This browser can only view'), h('small', null, 'Set on the Mac when it showed the code')),
      btn('primary', () => { S.pairing = null; render(); }, 'Open'));
    return h('div.welcome', { key: 'fail' }, h('h1', null, FAIL[st][0]), h('p', null, FAIL[st][1]),
      h('div.group.can', null, h('b', null, 'Get a new one on the Mac'), h('small', null, 'Press Ctrl-] then m, s, w')),
      btn('primary', () => { S.pairing = { state: 'paste' }; render(); }, 'Try another link'),
      K.device ? btn('textlink', () => { S.pairing = null; render(); }, 'Cancel') : null);
  }

  // ---- the whole page ------------------------------------------------------------------------------------------------------------------
  function tabs(at) {
    const n = asks().length;
    const tab = (name, label, ic, hash, badge) => h('button' + (at === name ? '.on' : ''), { type: 'button', click: () => go(hash, true) }, h('span', null, icon(ic), badge ? h('em', null, badge) : null), label);
    return h('nav.tabs', { key: 'tabs' }, tab('home', 'Masters', 'layers', '#/', n), tab('items', 'Open items', 'items', '#/items'), tab('settings', 'Settings', 'gear', '#/settings'));
  }
  function page() {
    if (S.pairing) return [pairingView()];
    if (!K.device) return [pasteView()];
    const r = route();
    if (innerWidth >= WIDE) {
      const win = shownWindow(), chat = shownChat();
      const left = r.at === 'items' ? itemsView() : r.at === 'item' ? itemView(r) : r.at === 'settings' ? settingsView() : r.at === 'mac' ? macView() : homeView(win);
      return [h('div.cols', { key: 'cols' },
        h('section.col.left', { key: 'left:' + r.at }, left),
        h('section.col.mid', { key: 'mid:' + win }, win ? masterPanel(win, false, chat && chat.pane) : null),
        h('section.col.right', { key: 'right' }, chat ? chatPanel(chat, false) : h('p.pick', null, 'Pick a pane to read it.')))];
    }
    const screen = (key, content, withTabs) => [h('main.screen', { key }, content), withTabs ? tabs(r.at) : null];
    if (r.at === 'items') return screen('items', itemsView(), true);
    if (r.at === 'settings') return screen('settings', settingsView(), true);
    if (r.at === 'master') return screen('m:' + r.win, masterPanel(r.win, true));
    if (r.at === 'chat') return screen('c:' + r.win + '/' + r.pane, chatPanel(r, true));
    if (r.at === 'item') return screen('i:' + r.win + '/' + r.item, itemView(r));
    if (r.at === 'mac') return screen('mac', macView());
    return screen('home', homeView(), true);
  }

  function overlays() {
    const out = [];
    if (S.sheet) {
      const r = shownChat() || { win: route().win };
      const w = S.masters.get(r.win), p = paneOf(w, r.pane ?? (w && w.master_pane));
      const row = (title, sub, click) => h('button.row', { type: 'button', click }, h('span.main', null, h('b', null, title), h('small', null, sub)));
      out.push(h('div.backdrop', { key: 'sheet', click: (e) => { if (e.target.classList.contains('backdrop')) { S.sheet = false; render(); } } }, h('div.sheet', null, h('h3', null, 'Add'),
        row('Attach photos', 'From this device, up to 4', () => { S.sheet = false; render(); picker.click(); }),
        row('Commands and skills', 'Search what this pane can run', () => { S.sheet = false; if (p) { S.drafts.set(chatKey(w.id, p.pane), '/'); loadCommands(w.id, p.pane); } render(); const b = document.querySelector('.composer textarea'); if (b) b.focus(); }))));
    }
    if (S.confirm) {
      const c = S.confirm;
      out.push(h('div.backdrop', { key: 'confirm', click: (e) => { if (e.target.classList.contains('backdrop')) { S.confirm = null; render(); } } }, h('div.sheet', null, h('h3', null, c.title), h('p', null, c.text),
        btn('wide.danger', () => { S.confirm = null; render(); c.go(); }, c.yes), btn('wide', () => { S.confirm = null; render(); }, 'Cancel'))));
    }
    if (S.viewer) out.push(h('div.viewer' + (S.viewer.zoom ? '.zoom' : ''), { key: 'viewer' }, h('img', { src: S.viewer.src, alt: 'Picture', click: () => { S.viewer.zoom = !S.viewer.zoom; render(); } }), btn('close', () => { S.viewer = null; render(); }, icon('x'))));
    if (S.toast) out.push(h('div.toast', { key: 'toast', role: 'status' }, S.toast.text));
    return out;
  }

  let toastTimer = 0;
  function toast(text) {
    S.toast = { text };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { S.toast = null; render(); }, 3500);
    render();
  }

  const root = document.getElementById('app');
  const picker = document.getElementById('picker');
  let queued = false;
  function render() { if (!queued) { queued = true; queueMicrotask(draw); } }
  function draw() {
    queued = false;
    if (K.theme) document.documentElement.dataset.theme = K.theme; else delete document.documentElement.dataset.theme;
    // where the reader is in a list, before it changes: at the end of a chat it stays at the end; above it, the lines on screen stay put
    const before = new Map([...root.querySelectorAll('[data-scroll]')].map((e) => [e.dataset.scroll, { top: e.scrollTop, height: e.scrollHeight, first: e.querySelector('[data-key]:not(.older)')?.dataset.key }]));
    const next = document.createElement('div');
    next.append(...[...page(), ...overlays()].filter(Boolean));
    morph(root, next);
    for (const e of root.querySelectorAll('[data-scroll]')) {
      const id = e.dataset.scroll, was = before.get(id);
      if (e.hasAttribute('data-stick')) {
        if (S.follow.get(id) !== false) e.scrollTop = e.scrollHeight;
        else if (!was) e.scrollTop = S.scroll.get(id) || 0;
        else if (was.first !== e.querySelector('[data-key]:not(.older)')?.dataset.key) e.scrollTop = was.top + e.scrollHeight - was.height;
      } else if (!was) e.scrollTop = S.scroll.get(id) || 0;
    }
    for (const e of root.querySelectorAll('[data-path]')) fitPath(e);
    if (seer) for (const e of root.querySelectorAll('canvas[data-pic]')) seer.observe(e);
    // the message box grows with its words, up to five lines (CSS caps it)
    for (const e of root.querySelectorAll('.composer textarea')) { e.style.height = 'auto'; e.style.height = e.scrollHeight + 'px'; }
    const at = shownChat(), key = at ? chatKey(at.win, at.pane) : '';
    if (key !== chatShown) { chatShown = key; S.photos = []; if (key) fetchChat(); }
    const n = asks().length;
    document.title = (n ? '(' + n + ') ' : '') + 'Master Agent';
  }

  // one line, the last folder visible: whole folders are cut from the front, then letters of the last one
  function fitPath(e) {
    const fit = e.dataset.path + '|' + e.clientWidth;
    if (e._fit === fit) return;
    e._fit = fit;
    let parts = e.dataset.path.split('/');
    const over = () => e.scrollWidth > e.clientWidth;
    e.textContent = e.dataset.path;
    while (over() && parts.length > 1) { parts.shift(); e.textContent = '…/' + parts.join('/'); }
    let last = parts[parts.length - 1];
    while (over() && last.length > 1) { last = last.slice(1); e.textContent = '…' + last; }
  }

  document.addEventListener('click', (e) => {
    for (let n = e.target; n && n !== document; n = n.parentNode) if (n._act) {
      e.preventDefault();
      // the click that ends a drag over a button's words is not a tap on it
      const picked = getSelection();
      if (!picked || picked.isCollapsed || !n.contains(picked.anchorNode)) n._act(e);
      return;
    }
  });
  document.addEventListener('input', (e) => { if (e.target._in) e.target._in(e); });
  document.addEventListener('scroll', (e) => {
    const t = e.target;
    if (!t.dataset || !t.dataset.scroll) return;
    S.scroll.set(t.dataset.scroll, t.scrollTop);
    if (t.hasAttribute('data-stick')) S.follow.set(t.dataset.scroll, t.scrollHeight - t.scrollTop - t.clientHeight < 40);
  }, true);
  // Return sends on a computer (Shift-Return: a new line); on a touch screen Return is a new line, as in the app
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && (S.viewer || S.sheet || S.confirm)) { S.viewer = S.sheet = S.confirm = null; return render(); }
    const key = e.target.getAttribute && e.target.getAttribute('data-send');
    if (key && e.key === 'Enter' && !e.shiftKey && !e.isComposing && matchMedia('(pointer: fine)').matches) {
      e.preventDefault();
      const i = key.lastIndexOf('/');
      send(key.slice(0, i), Number(key.slice(i + 1)));
    }
    if (e.key === 'Enter' && e.target.dataset && e.target.dataset.key === 'link') pairTyped();
  });
  const composing = () => document.activeElement && document.activeElement.closest('.composer');
  document.addEventListener('paste', (e) => { const f = [...(e.clipboardData?.files || [])]; if (f.length && composing()) { e.preventDefault(); addPics(f); } });
  document.addEventListener('dragover', (e) => { if (e.dataTransfer?.types.includes('Files')) e.preventDefault(); });
  document.addEventListener('drop', (e) => { if (e.dataTransfer?.files?.length) { e.preventDefault(); if (document.querySelector('.composer textarea')) addPics(e.dataTransfer.files); } });
  picker.addEventListener('change', () => { addPics(picker.files).then(() => (picker.value = '')); });

  addEventListener('popstate', moved);
  addEventListener('hashchange', () => { if (!takeLink()) moved(); });
  addEventListener('resize', render);
  document.addEventListener('visibilitychange', () => { if (!document.hidden && !online() && (K.device || S.pairing)) start(); else render(); });
  // iOS Safari does not shrink the page when the keyboard opens: the page sizes itself to what is visible
  const vv = window.visualViewport;
  // It also scrolls the page under the keyboard: the app follows what is visible, and a chat that was at its end stays there (draw)
  if (vv) {
    const fit = () => { const s = document.documentElement.style; s.setProperty('--vh', vv.height + 'px'); s.setProperty('--vt', vv.offsetTop + 'px'); if (vv.offsetTop) scrollTo(0, 0); render(); };
    vv.addEventListener('resize', fit); vv.addEventListener('scroll', fit); fit();
  }

  setInterval(() => { if (online() && !document.hidden) fetchChat(); }, POLL_MS);
  setInterval(() => { if (!document.hidden) render(); }, 1000);

  if (!takeLink()) start();
  render();
})();
