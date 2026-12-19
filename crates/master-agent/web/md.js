// master-agent remote: a small markdown renderer for claude's words in the chat. It builds DOM nodes with createElement and createTextNode only:
// no innerHTML, no HTML from the transcript is ever parsed, so there is nothing to sanitize. A link is made only for an http or https address.
// Supported: headings, paragraphs (a line break is a line break), bold, italic, strike, inline code, fenced code, bullet / numbered / task lists
// (nested), blockquotes, rules, links, autolinks, and GitHub tables (header row, alignment row, rows). Anything else is shown as the text it is.
// A half-finished text (the feed cuts long answers) renders as far as it goes: an open fence or a table without rows is fine.
(() => {
  'use strict';
  const MAX_DEPTH = 8;
  const SAFE_PROTO = /^https?:$/;
  const mk = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const txt = (s) => document.createTextNode(s);

  // ---- links: only http(s), always noopener ----
  function safeUrl(raw) {
    let u; try { u = new URL(String(raw).trim()); } catch (e) { return null; }
    return SAFE_PROTO.test(u.protocol) && u.hostname ? u.href : null;
  }
  function link(href, kids) {
    const a = mk('a'); a.href = href; a.rel = 'noopener noreferrer nofollow'; a.target = '_blank';
    for (const k of kids) a.appendChild(k);
    return a;
  }

  // ---- inline ----
  const PUNCT = /[!-\/:-@\[-`{-~]/;
  const isWord = (c) => !!c && /[\p{L}\p{N}]/u.test(c);
  // the index of the ] that closes the [ at i (brackets inside may nest), or -1
  function closeBracket(s, i) {
    let d = 0;
    for (let k = i; k < s.length; k++) {
      const c = s[k];
      if (c === '\\') k++;
      else if (c === '[') d++;
      else if (c === ']' && --d === 0) return k;
    }
    return -1;
  }
  // "(url "title")" starting at i: { url, end } or null; the url may hold balanced parentheses or be wrapped in <>
  function parenTarget(s, i) {
    if (s[i] !== '(') return null;
    let k = i + 1, d = 0, start = k;
    while (k < s.length && s[k] === ' ') k++;
    start = k;
    if (s[k] === '<') { const e = s.indexOf('>', k); if (e < 0) return null; const url = s.slice(k + 1, e); k = e + 1; while (s[k] === ' ') k++; return s[k] === ')' ? { url, end: k + 1 } : null; }
    for (; k < s.length; k++) {
      const c = s[k];
      if (c === '\\') { k++; continue; }
      if (c === '(') d++;
      else if (c === ')') { if (d === 0) break; d--; }
      else if (c === ' ' || c === '\n') break;
    }
    const url = s.slice(start, k);
    // an optional "title"
    let e = k; while (s[e] === ' ') e++;
    if (s[e] === '"' || s[e] === "'") { const q = s[e], t = s.indexOf(q, e + 1); if (t < 0) return null; e = t + 1; while (s[e] === ' ') e++; }
    return s[e] === ')' ? { url, end: e + 1 } : null;
  }
  function inline(parent, s, depth = 0) {
    let buf = '';
    const flush = () => { if (buf) { parent.appendChild(txt(buf)); buf = ''; } };
    let i = 0;
    while (i < s.length) {
      const c = s[i];
      if (c === '\\' && i + 1 < s.length && PUNCT.test(s[i + 1])) { buf += s[i + 1]; i += 2; continue; }
      if (c === '\n') { flush(); parent.appendChild(mk('br')); i++; continue; }
      if (c === '`') {
        let n = 1; while (s[i + n] === '`') n++;
        const close = s.indexOf('`'.repeat(n), i + n);
        let e = close; while (e >= 0 && s[e + n] === '`') e = s.indexOf('`'.repeat(n), e + n + 1);
        if (close >= 0 && e >= 0) { flush(); let t = s.slice(i + n, e).replace(/\n/g, ' '); if (/^ .* $/.test(t) && t.trim()) t = t.slice(1, -1); parent.appendChild(mk('code', null, t)); i = e + n; continue; }
        buf += '`'.repeat(n); i += n; continue;
      }
      if (depth < MAX_DEPTH && (c === '*' || c === '_' || c === '~')) {
        const two = s[i + 1] === c, n = two ? 2 : 1;
        if (c === '~' && !two) { buf += c; i++; continue; }
        const delim = c.repeat(n), after = s[i + n], before = s[i - 1];
        const canOpen = after && !/\s/.test(after) && (c !== '_' || !isWord(before));
        if (canOpen) {
          // the closer: the same delimiter, not after a space, and for _ not inside a word
          let k = i + n, found = -1;
          while ((k = s.indexOf(delim, k)) >= 0) {
            const prev = s[k - 1], next = s[k + n];
            if (s[k - 1] === '\\') { k++; continue; }
            if (k > i + n && !/\s/.test(prev) && (c !== '_' || !isWord(next)) && !(n === 1 && next === c) && !(n === 1 && prev === c)) { found = k; break; }
            k++;
          }
          if (found > 0) {
            flush();
            const el = mk(c === '~' ? 'del' : n === 2 ? 'strong' : 'em');
            inline(el, s.slice(i + n, found), depth + 1); parent.appendChild(el); i = found + n; continue;
          }
        }
        buf += delim; i += n; continue;
      }
      if (c === '[' || (c === '!' && s[i + 1] === '[')) {
        const img = c === '!', open = img ? i + 1 : i, close = closeBracket(s, open);
        const t = close > 0 ? parenTarget(s, close + 1) : null;
        if (t) {
          flush();
          const label = s.slice(open + 1, close), href = safeUrl(t.url);
          const holder = mk('span');
          // an image is never loaded: its alt text, as a link when the address is http(s)
          inline(holder, img ? (label || 'image') : label, depth + 1);
          const kids = [...holder.childNodes];
          if (href) parent.appendChild(link(href, img ? [txt('[image: '), ...kids, txt(']')] : kids));
          else { for (const k of kids) parent.appendChild(k); parent.appendChild(txt(' (' + t.url + ')')); }
          i = t.end; continue;
        }
      }
      if (c === '<') {
        const m = /^<(https?:\/\/[^\s<>]+)>/i.exec(s.slice(i));
        if (m) { const href = safeUrl(m[1]); if (href) { flush(); parent.appendChild(link(href, [txt(m[1])])); i += m[0].length; continue; } }
      }
      if ((c === 'h' || c === 'H') && !isWord(s[i - 1])) {
        const m = /^https?:\/\/[^\s<>]+/i.exec(s.slice(i, i + 2000));
        if (m) {
          let u = m[0]; while (/[.,;:!?'"\])}*_]$/.test(u) && !(u.endsWith(')') && u.split('(').length === u.split(')').length)) u = u.slice(0, -1);
          const href = safeUrl(u);
          if (href && u.length > 8) { flush(); parent.appendChild(link(href, [txt(u)])); i += u.length; continue; }
        }
      }
      buf += c; i++;
    }
    flush();
  }

  // ---- blocks ----
  const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)[^`]*$/;
  const HEAD = /^ {0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
  const RULE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
  const QUOTE = /^ {0,3}>\s?/;
  const ITEM = /^( *)([-*+]|\d{1,9}[.)])( +|$)(.*)$/;
  const DELIM = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;
  const indent = (l) => /^ */.exec(l)[0].length;

  // the cells of one table row; \| is a pipe inside a cell
  function cells(line) {
    let s = line.trim(); if (s.startsWith('|')) s = s.slice(1);
    const out = []; let cur = '';
    for (let i = 0; i < s.length; i++) {
      if (s[i] === '\\' && s[i + 1] === '|') { cur += '|'; i++; } else if (s[i] === '|') { out.push(cur.trim()); cur = ''; } else cur += s[i];
    }
    if (cur.trim() || !/\|\s*$/.test(line)) out.push(cur.trim());
    return out;
  }
  const isTableStart = (lines, i) => i + 1 < lines.length && lines[i].includes('|') && DELIM.test(lines[i + 1]) && lines[i + 1].includes('-') && cells(lines[i + 1]).length === cells(lines[i]).length && cells(lines[i]).length >= 1 && (lines[i + 1].includes('|') || cells(lines[i]).length > 1);
  const startsBlock = (lines, i) => FENCE.test(lines[i]) || HEAD.test(lines[i]) || RULE.test(lines[i]) || QUOTE.test(lines[i]) || (ITEM.test(lines[i]) && (!/^\d/.test(ITEM.exec(lines[i])[2]) || /^1[.)]/.test(ITEM.exec(lines[i])[2]))) || isTableStart(lines, i);

  function table(lines, i, parent, depth) {
    const head = cells(lines[i]), al = cells(lines[i + 1]).map((c) => (c.startsWith(':') && c.endsWith(':') ? 'c' : c.endsWith(':') ? 'r' : 'l'));
    const wrap = mk('div', 'tbl'), t = mk('table'), thead = mk('thead'), hr = mk('tr');
    const put = (tr, tag, vals) => head.forEach((_, k) => { const c = mk(tag, 'al-' + al[k]), box = mk('div', 'c'); inline(box, vals[k] || '', depth + 1); c.appendChild(box); tr.appendChild(c); });
    put(hr, 'th', head); thead.appendChild(hr); t.appendChild(thead);
    const body = mk('tbody'); i += 2;
    while (i < lines.length && lines[i].trim() && lines[i].includes('|') && !FENCE.test(lines[i]) && !QUOTE.test(lines[i])) { const tr = mk('tr'); put(tr, 'td', cells(lines[i])); body.appendChild(tr); i++; }
    if (body.childNodes.length) t.appendChild(body);
    wrap.appendChild(t); parent.appendChild(wrap);
    return i;
  }

  function list(lines, i, parent, depth) {
    const first = ITEM.exec(lines[i]), ordered = /^\d/.test(first[2]), base = first[1].length;
    const root = mk(ordered ? 'ol' : 'ul'); if (ordered) { const n = parseInt(first[2], 10); if (n !== 1) root.start = n; }
    while (i < lines.length) {
      const m = ITEM.exec(lines[i]);
      if (!m || m[1].length > base + 1 || m[1].length < base - 1 || /^\d/.test(m[2]) !== ordered || RULE.test(lines[i])) break;
      const content = m[1].length + m[2].length + Math.min(m[3].length || 1, 4), body = [m[4]];
      i++;
      while (i < lines.length) {
        const l = lines[i];
        if (!l.trim()) { let j = i; while (j < lines.length && !lines[j].trim()) j++; if (j < lines.length && indent(lines[j]) >= content) { body.push(''); i++; continue; } break; }
        if (indent(l) >= content) { body.push(l.slice(content)); i++; continue; }
        if (body[body.length - 1] !== '' && !startsBlock(lines, i) && !ITEM.test(l)) { body.push(l.trim()); i++; continue; } // lazy continuation
        break;
      }
      const li = mk('li');
      let src = body.join('\n'); const task = /^\[([ xX])\]\s+/.exec(src);
      if (task) { src = src.slice(task[0].length); li.className = 'task'; li.appendChild(mk('span', 'box', task[1] === ' ' ? '☐ ' : '☑ ')); }
      blocks(src, li, depth + 1, true);
      root.appendChild(li);
      while (i < lines.length && !lines[i].trim() && i + 1 < lines.length && ITEM.test(lines[i + 1]) && indent(lines[i + 1]) >= base - 1 && indent(lines[i + 1]) <= base + 1) i++; // a blank line between items
    }
    parent.appendChild(root);
    return i;
  }

  // tight: a list item's lone paragraph is its text, without a paragraph's margin
  function blocks(src, parent, depth, tight) {
    const lines = src.replace(/\r\n?/g, '\n').split('\n');
    let i = 0;
    const start = parent.childNodes.length;
    while (i < lines.length) {
      const l = lines[i];
      if (!l.trim()) { i++; continue; }
      let m;
      if ((m = FENCE.exec(l))) {
        const mark = m[1], body = [];
        i++;
        while (i < lines.length && !(lines[i].trim().startsWith(mark[0].repeat(mark.length)) && /^[`~]+\s*$/.test(lines[i].trim()))) { body.push(lines[i].replace(new RegExp('^ {0,' + indent(l) + '}'), '')); i++; }
        i++; // the closing fence (or the end of a text that was cut)
        const pre = mk('pre', 'code'), code = mk('code', null, body.join('\n')); if (m[2]) pre.dataset.lang = m[2].slice(0, 20);
        pre.appendChild(code); parent.appendChild(pre); continue;
      }
      if ((m = HEAD.exec(l))) { const h = mk('h' + Math.min(6, m[1].length + 1), 'h'); inline(h, m[2], depth + 1); parent.appendChild(h); i++; continue; }
      if (RULE.test(l)) { parent.appendChild(mk('hr')); i++; continue; }
      if (QUOTE.test(l)) {
        const q = [];
        while (i < lines.length && (QUOTE.test(lines[i]) || (lines[i].trim() && q.length && !startsBlock(lines, i)))) { q.push(lines[i].replace(QUOTE, '')); i++; }
        const bq = mk('blockquote'); if (depth < MAX_DEPTH) blocks(q.join('\n'), bq, depth + 1); else bq.textContent = q.join('\n');
        parent.appendChild(bq); continue;
      }
      if (isTableStart(lines, i)) { i = table(lines, i, parent, depth); continue; }
      if (ITEM.test(l) && depth < MAX_DEPTH) { i = list(lines, i, parent, depth); continue; }
      // a paragraph: up to a blank line or the start of another block
      const p = [l]; i++;
      while (i < lines.length && lines[i].trim() && !startsBlock(lines, i)) { p.push(lines[i]); i++; }
      const el = mk('p'); inline(el, p.map((x) => x.replace(/^\s+/, '')).join('\n'), depth + 1); parent.appendChild(el);
    }
    // a list item that is one paragraph reads as its text
    if (tight && parent.childNodes.length - start >= 1) { const f = parent.childNodes[start]; if (f.nodeName === 'P') { while (f.firstChild) parent.insertBefore(f.firstChild, f); f.remove(); } }
  }

  window.mdRender = (src) => { const root = mk('div', 'md'); try { blocks(String(src == null ? '' : src), root, 0); } catch (e) { root.textContent = String(src); } return root; };
})();
