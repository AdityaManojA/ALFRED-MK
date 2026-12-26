// What Alfred runs inside a web page. page_js.rs wraps this text in a function and adds one call.
// It must work in Chromium's isolated world (page variables are not visible) and in Safari's page
// world. `window.__alfred` keeps the numbered controls and the running action between two calls;
// a new document has none, which is how check() knows that the page changed.
const W = window, D = document, A = W.__alfred || (W.__alfred = { els: [] });
const PART = 3500, SCREEN = 5000, BELOW = 1500, MAX_CONTROLS = 200;
const Q = 'a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio],[role=option],[role=checkbox],[role=radio],[role=switch],[role=combobox],[role=searchbox],[role=textbox],[role=slider],[role=spinbutton],[role=treeitem],[contenteditable]:not([contenteditable=false]),[onclick]';
const SKIP = /^(script|style|noscript|template|head|title|desc|meta|link|datalist)$/;
const DIALOG = 'dialog[open],[role=dialog],[role=alertdialog],[aria-modal=true]';
const now = () => performance.now();
const norm = s => (s || '').replace(/\s+/g, ' ').trim();
const low = s => norm(s).toLowerCase();
const cut = (s, n) => { s = norm(s); return s.length > n ? s.slice(0, n - 1) + '…' : s };
// Half an emoji, cut by a slice, is not valid JSON.
const send = v => JSON.stringify(v, (k, x) => typeof x === 'string' ? x.replace(/\p{Cs}/gu, '') : x);

// ---- the tree as it is drawn: open shadow roots and frames of the same site belong to it ----
const isFrame = e => e.localName === 'iframe' || e.localName === 'frame';
const inner = f => { try { return f.contentDocument } catch (_) { return null } };
const viewOf = e => e.ownerDocument.defaultView || W;
const up = e => {
  if (e.assignedSlot) return e.assignedSlot;
  if (e.parentElement) return e.parentElement;
  const r = e.getRootNode();
  if (r.host) return r.host;
  try { return viewOf(e).frameElement } catch (_) { return null }
};
const inside = (a, b) => { for (; b; b = up(b)) if (b === a) return true; return false };
const near = (e, q) => { for (; e; e = up(e)) if (e.matches(q)) return e; return null };
const roots = () => {
  const out = [], go = r => {
    out.push(r);
    for (const e of r.querySelectorAll('*')) {
      if (e.shadowRoot) go(e.shadowRoot);
      else if (isFrame(e)) { const d = inner(e); if (d && e.getBoundingClientRect().width > 1) go(d) }
    }
  };
  go(D);
  return out;
};
const active = () => {
  let e = D.activeElement;
  for (let i = 0; e && i < 20; i++) {
    const d = isFrame(e) && inner(e), n = e.shadowRoot ? e.shadowRoot.activeElement : d ? d.activeElement : null;
    if (!n) break;
    e = n;
  }
  return e && e.localName !== 'body' && e.localName !== 'html' ? e : e && e.isContentEditable ? e : null;
};
/// Where the frame of `e` begins in the top window.
const shift = e => {
  let x = 0, y = 0;
  for (let w = viewOf(e); w && w !== W;) {
    let f = null;
    try { f = w.frameElement } catch (_) { }
    if (!f) break;
    const r = f.getBoundingClientRect();
    x += r.left + f.clientLeft; y += r.top + f.clientTop; w = viewOf(f);
  }
  return [x, y];
};
const drawn = (e, opacity) => {
  if (e.checkVisibility) return e.checkVisibility({ visibilityProperty: true, checkVisibilityCSS: true, opacityProperty: opacity, checkOpacity: opacity });
  const s = getComputedStyle(e);
  return s.visibility !== 'hidden' && s.display !== 'none' && !(opacity && s.opacity === '0');
};
const tickable = e => e.localName === 'input' && /^(checkbox|radio)$/.test(e.type);
const vis = e => {
  const r = e.getBoundingClientRect();
  // a transparent checkbox lies on top of the drawn one: people click it
  return r.width > 1 && r.height > 1 && drawn(e, !tickable(e));
};
/// The deepest element at a point of the top window.
const at = (x, y) => {
  let r = D, e = null, ox = 0, oy = 0;
  for (let i = 0; i < 20; i++) {
    const n = r.elementFromPoint(x - ox, y - oy);
    if (!n || n === e) return e;
    e = n;
    const d = isFrame(n) && inner(n);
    if (n.shadowRoot) r = n.shadowRoot;
    else if (d) { const b = n.getBoundingClientRect(); ox += b.left + n.clientLeft; oy += b.top + n.clientTop; r = d }
    else return e;
  }
  return e;
};
/// A point of `e` where a click would reach it, or what lies over it. Neither: it is off the screen.
const aim = e => {
  const [sx, sy] = shift(e), labels = e.labels ? [...e.labels] : [];
  let by = null;
  for (const r of [...e.getClientRects()].filter(r => r.width > 1 && r.height > 1).slice(0, 3)) {
    for (const [fx, fy] of [[.5, .5], [.2, .5], [.8, .5], [.5, .2], [.5, .8]]) {
      const x = r.left + sx + r.width * fx, y = r.top + sy + r.height * fy;
      if (x < 0 || y < 0 || x >= W.innerWidth || y >= W.innerHeight) continue;
      const h = at(x, y);
      if (!h) continue;
      if (inside(e, h) || labels.some(l => inside(l, h))) return { x, y, h };
      if (inside(h, e)) {
        // nothing over it, but the pointer does not reach it: cut off by a scroll box, or it lets clicks through
        if (getComputedStyle(e).pointerEvents === 'none') return { x, y, h: e };
        continue;
      }
      by = by || h;
    }
  }
  return { by };
};

// ---- what an element is called and how it stands ----
const text = e => norm(e.innerText === undefined ? e.textContent : e.innerText) || (e.shadowRoot ? norm(scan(e).lines.map(l => l.t).join(' ')) : '');
const secret = e => e.type === 'password' || /password|one-time|^cc-|\scc-/.test(e.autocomplete || '');
const isField = e => e.localName === 'textarea' || e.localName === 'select' || e.isContentEditable
  || e.localName === 'input' && !/^(checkbox|radio|button|submit|reset|image|file|hidden)$/.test(e.type);
const control = e => e.localName === 'label' && e.control || e;
const byId = (e, ids) => (ids || '').split(/\s+/).map(i => i && e.getRootNode().querySelector('#' + CSS.escape(i))).filter(Boolean).map(text).join(' ');
/// The words next to a control that has no label of its own.
const beside = e => {
  const side = (n, d) => {
    for (n = n[d]; n; n = n[d]) {
      if (n.nodeType === 1 && (n.matches(Q) || n.querySelector(Q))) return '';
      if (n.nodeType === 1 && SKIP.test(n.localName)) continue;
      const t = norm(n.nodeType === 3 ? n.data : n.nodeType === 1 ? n.innerText : '');
      if (t) return t;
    }
    return '';
  };
  const order = tickable(e) ? ['nextSibling', 'previousSibling'] : ['previousSibling', 'nextSibling'];
  for (let p = e, i = 0; p && i < 3; p = p.parentElement, i++) for (const d of order) { const t = side(p, d); if (t) return t }
  return '';
};
const kind = e => {
  const t = e.localName, r = e.getAttribute('role');
  if (t === 'label') return kind(e.control);
  if (t === 'input') return 'input[' + e.type + ']';
  return r || (t === 'a' ? 'link' : t === 'select' || t === 'textarea' ? t : e.isContentEditable ? 'editor' : t);
};
const name = e => {
  const attr = k => e.getAttribute(k), push = e.localName === 'input' && /^(button|submit|reset)$/.test(e.type);
  const labels = () => e.labels ? [...e.labels].map(l => text(l).replace(text(e) || '\0', '')).join(' ') : '';
  const pic = () => { const i = e.querySelector('img[alt]:not([alt=""]),svg title,[aria-label]'); return i ? i.alt || i.getAttribute('aria-label') || i.textContent : '' };
  return cut(attr('aria-label') || byId(e, attr('aria-labelledby')) || norm(labels()) || (push ? e.value || e.type : '')
    || (isField(e) ? '' : text(e)) || attr('placeholder') || attr('aria-placeholder') || attr('data-placeholder')
    || attr('title') || attr('alt') || pic() || beside(e) || attr('name') || e.id || '', 120);
};
/// `= "value"` of a field; what is secret is only filled or empty.
const value = e => {
  if (e.localName === 'select') {
    const all = [...e.options].map(o => cut(o.text, 40)), on = [...e.selectedOptions].map(o => cut(o.text, 60)).join(', ');
    return ' = "' + on + '" of ' + all.length + ' options: ' + all.slice(0, 15).map(o => '"' + o + '"').join(', ') + (all.length > 15 ? ', …' : '');
  }
  if (!isField(e)) return '';
  const v = e.isContentEditable ? text(e) : e.value;
  return !v ? ' (empty)' : secret(e) ? ' (filled)' : ' = "' + cut(v, 100) + '"';
};
const state = x => {
  const e = control(x), out = [], aria = k => e.getAttribute('aria-' + k);
  const on = tickable(e) ? (e.indeterminate ? 'mixed' : String(e.checked)) : aria('checked');
  if (on) out.push(on === 'true' ? 'checked' : on === 'mixed' ? 'partly checked' : 'not checked');
  if (aria('selected') === 'true') out.push('selected');
  if (aria('pressed')) out.push(aria('pressed') === 'true' ? 'pressed' : 'not pressed');
  if (aria('current') && aria('current') !== 'false') out.push('current');
  const open = e.localName === 'summary' && e.parentElement ? String(!!e.parentElement.open) : aria('expanded');
  if (open) out.push(open === 'true' ? 'open' : 'closed');
  if (off(e)) out.push('disabled');
  if (e.readOnly) out.push('read only');
  if (active() === e) out.push('has the cursor');
  return out.join(', ');
};
const off = e => e.matches(':disabled') || e.getAttribute('aria-disabled') === 'true';
const link = e => e.href ? String(e.href.baseVal === undefined ? e.href : e.href.baseVal) : isFrame(e) ? e.src : '';
/// Two links to one page do the same thing; a # link is a button.
const target = e => { const l = link(e); return /#|^javascript:/i.test(l) ? '' : l };
const sig = e => kind(e) + '|' + name(e) + '|' + link(e);

// ---- one walk over the page: its lines of text and its controls ----
/// lines: {t: text, m: text with control marks, e, see: on the screen, dim: transparent, below, h: heading level}
/// list: {e, see} for every control that is drawn
const scan = top => {
  const lines = [], list = [];
  let cur = null, budget = 60000;
  const brk = () => { cur = null };
  const put = (t, m, e, st, r) => {
    if (!cur) lines.push(cur = { t: '', m: '', e, see: false, dim: st.dim, below: false, h: st.h });
    cur.t += t; cur.m += m;
    if (!r) return;
    const c = st.clip, wide = Math.min(r.right, c.right) - Math.max(r.left, c.left), high = Math.min(r.bottom, c.bottom) - Math.max(r.top, c.top);
    if (wide > 1 && high > 1) { if (!st.dim) cur.see = true } else if (r.top >= c.bottom - 2) cur.below = true;
  };
  const box = (r, o) => ({ left: r.left + o[0], top: r.top + o[1], right: r.right + o[0], bottom: r.bottom + o[1] });
  const meet = (a, b) => ({ left: Math.max(a.left, b.left), top: Math.max(a.top, b.top), right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom) });
  const words = (n, st) => {
    const e = n.parentElement || n.getRootNode().host;
    if (!e || st.gone || !n.data) return;
    if (!n.data.trim()) { if (cur) { cur.t += ' '; cur.m += ' ' } return }
    const g = n.ownerDocument.createRange(); g.selectNodeContents(n);
    const r = box(g.getBoundingClientRect(), st.o);
    n.data.split(st.pre ? '\n' : '\0').forEach((t, i) => { if (i) brk(); t = t.replace(/\s+/g, ' '); if (t.trim()) put(t, t, e, st, r) });
  };
  const go = (n, st) => {
    if (n.nodeType === 3) return words(n, st);
    if (n.nodeType !== 1 || SKIP.test(n.localName) || budget-- < 0) return;
    const e = n, s = getComputedStyle(e), t = e.localName;
    if (s.display === 'none') return;
    if (t === 'br' || t === 'hr') return brk();
    const cell = s.display === 'table-cell', block = !cell && !/^(inline|contents|ruby)/.test(s.display);
    if (block) brk(); else if (cell && cur) { cur.t += ' | '; cur.m += ' | ' } else if (s.display !== 'inline' && cur) { cur.t += ' '; cur.m += ' ' }
    const b = box(e.getBoundingClientRect(), st.o), big = b.right - b.left > 1 && b.bottom - b.top > 1;
    const me = { ...st, gone: s.visibility !== 'visible', dim: st.dim || s.opacity === '0', pre: /^(pre|break)/.test(s.whiteSpace) };
    const lv = /^h[1-6]$/.test(t) ? +t[1] : e.getAttribute('role') === 'heading' ? 2 : 0;
    if (lv) me.h = lv;
    // a control: by its kind; by its hand pointer; the label of a hidden checkbox; a picture
    const hand = s.cursor === 'pointer' && !st.hand, field = t === 'label' && e.control;
    let is = e.matches(Q);
    if (field) is = !vis(field); else if (!is && !st.is) is = hand || t === 'img' && b.right - b.left > 47 && b.bottom - b.top > 47 || isFrame(e) && big && !inner(e);
    if (is && big && !me.gone && (!me.dim || tickable(e))) {
      const c = me.clip, see = Math.min(b.right, c.right) - Math.max(b.left, c.left) > 1 && Math.min(b.bottom, c.bottom) - Math.max(b.top, c.top) > 1;
      put('', '\x01' + list.length + '\x02', e, me, see ? b : null);
      list.push({ e, see });
      if (t !== 'body') me.is = true;
    }
    me.hand = s.cursor === 'pointer' || !!field;
    if (t === 'select' || t === 'textarea') return;
    if (s.overflowX !== 'visible' || s.overflowY !== 'visible') if (t !== 'body' && t !== 'html') me.clip = meet(st.clip, b);
    if (isFrame(e)) {
      const d = big && inner(e), body = d && d.body;
      if (body) { const f = e.getBoundingClientRect(); me.clip = meet(st.clip, b); me.o = [st.o[0] + f.left + e.clientLeft, st.o[1] + f.top + e.clientTop]; me.hand = me.is = false; brk(); go(body, me) }
    } else if (e.shadowRoot) e.shadowRoot.childNodes.forEach(k => go(k, me));
    else if (t === 'slot') { const a = e.assignedNodes({ flatten: true }); (a.length ? a : [...e.childNodes]).forEach(k => go(k, me)) }
    else if (t === 'details' && !e.open) { const q = e.querySelector(':scope>summary'); if (q) go(q, me) }
    else if (s.contentVisibility !== 'hidden') e.childNodes.forEach(k => go(k, me));
    if (block) brk();
  };
  const from = top || D.body || D.documentElement;
  if (from) {
    const st = { clip: { left: 0, top: 0, right: W.innerWidth, bottom: W.innerHeight }, o: [0, 0], h: 0 };
    if (top) top.shadowRoot.childNodes.forEach(k => go(k, st)); else go(from, st);
  }
  lines.forEach(l => { l.t = norm(l.t); l.m = norm(l.m) });
  return { lines, list };
};
const whole = lines => lines.filter(l => l.t).map(l => l.t).join('\n');
const part = n => whole(scan().lines).slice((n - 1) * PART, n * PART);

/// The layer in front of the page (a dialog, a pop-up), when it covers some of the page's text.
const front = lines => {
  const dialogs = roots().flatMap(r => [...r.querySelectorAll(DIALOG)]).filter(e => vis(e) && !e.querySelector(DIALOG));
  for (const e of dialogs.reverse()) if (aim(e).h) return e;
  let layer = null;
  for (let n = at(W.innerWidth / 2, W.innerHeight / 2); n && n !== D.body; n = up(n)) {
    const s = getComputedStyle(n);
    if (s.position === 'fixed' || s.position === 'absolute' && +s.zIndex > 0) layer = n;
  }
  if (!layer) return null;
  // the frame of a web app is fixed too, but it has no text behind it
  const behind = lines.filter(l => l.see && l.t && !inside(layer, l.e)).slice(0, 60);
  return behind.some(l => { const h = aim(l.e).by; return h && inside(layer, h) }) ? layer : null;
};
const called = e => cut(e.getAttribute('aria-label') || byId(e, e.getAttribute('aria-labelledby')) || text(e) || e.id || e.localName, 100);
/// The outermost thing around `h` that does not hold `e`.
const cover = (h, e) => { let c = h; for (let p = up(h); p && !inside(p, e); p = up(p)) c = p; return c };
/// The words around controls that share a name: the largest box that holds only this one of them.
const around = (e, same) => {
  let p = e;
  for (let q = up(p); q && !same.some(o => o !== e && inside(q, o)); q = up(p)) p = q;
  const t = text(p).replace(name(e), ' ');
  return cut(norm(t) || beside(e), 90);
};
const heading = (e, lines) => { let h = ''; for (const l of lines) { if (l.h && l.t) h = l.t; if (inside(e, l.e) || inside(l.e, e)) return h } return '' };
/// Adds `hint` to every item whose name does not tell it apart.
const hints = (items, lines) => {
  const groups = new Map();
  items.forEach(i => { i.n = i.n === undefined ? name(control(i.e)) : i.n; const k = kind(i.e) + i.n; groups.set(k, [...(groups.get(k) || []), i]) });
  for (const g of groups.values()) {
    if (tickable(control(g[0].e))) g.forEach(i => { const f = near(i.e, 'fieldset,[role=radiogroup],[role=group]'), l = f && f.querySelector('legend'); i.hint = f ? cut(l ? text(l) : f.getAttribute('aria-label') || byId(f, f.getAttribute('aria-labelledby')), 60) : '' });
    if (g.length < 2 || g.every(i => target(i.e) && target(i.e) === target(g[0].e))) continue;
    const es = g.map(i => i.e);
    g.forEach(i => { i.hint = i.hint || around(i.e, es) });
    if (new Set(g.map(i => i.hint)).size < g.length) g.forEach(i => { const h = heading(i.e, lines); if (h) i.hint += ' (under "' + cut(h, 60) + '")' });
  }
};

// ---- what the model sees ----
const scroller = () => {
  for (let n = at(W.innerWidth / 2, W.innerHeight / 2); n; n = up(n)) {
    if (n === D.body || n === D.documentElement) break;
    if (n.scrollHeight > n.clientHeight + 4 && n.clientHeight > 80 && /auto|scroll|overlay/.test(getComputedStyle(n).overflowY)) return n;
  }
  return D.scrollingElement || D.documentElement;
};
const snapshot = () => {
  const { lines, list } = scan(), f = front(lines), pane = scroller();
  list.forEach(i => { if (!i.see) return; const a = aim(i.e); if (a.by) i.over = true; else if (!a.h) i.see = false });
  const free = i => i.see && !i.over;
  const all = [...list.filter(i => free(i) && (!f || inside(f, i.e))), ...list.filter(i => free(i) && f && !inside(f, i.e)), ...list.filter(i => !free(i))];
  const shown = all.slice(0, MAX_CONTROLS);
  hints(shown, lines);
  A.els = shown.map(i => ({ e: i.e, sig: sig(i.e) }));
  const num = new Map(shown.map((i, n) => [list.indexOf(i), n]));
  const mark = l => (l.h && l.t ? '#'.repeat(l.h) + ' ' : '') + l.m.replace(/\x01(\d+)\x02/g, (_, i) => num.has(+i) ? '[' + num.get(+i) + (text(list[i].e) ? '] ' : ' ' + kind(list[i].e) + ' "' + cut(name(control(list[i].e)), 40) + '"] ') : '');
  const line = (i, n) => {
    const e = control(i.e), st = state(i.e) + (i.over ? (state(i.e) ? ', ' : '') + 'covered by something in front of it' : '');
    return '[' + n + '] ' + (isFrame(e) ? 'frame of another site, cannot be read' : kind(i.e)) + ' "' + i.n + '"' + value(e) + (st ? ' (' + st + ')' : '')
      + (i.hint ? ' near "' + i.hint + '"' : '') + (link(e) ? ' -> ' + link(e).slice(0, 90) : '');
  };
  const seen = shown.filter(free).length, full = whole(lines), join = (ls, n) => { const t = ls.map(mark).filter(x => x.trim()).join('\n'); return t.length > n ? t.slice(0, n) + '…' : t };
  const high = pane.clientHeight || W.innerHeight, on = active(), cursor = on && (on.matches(Q) || isField(on)) ? on : null;
  return {
    url: location.href, title: D.title, text: full.slice(0, PART), parts: Math.ceil(full.length / PART),
    screen: join(lines.filter(l => l.see), SCREEN), below: join(lines.filter(l => !l.see && l.below && !l.dim), BELOW),
    at: Math.min(Math.round(pane.scrollTop / high * 10) / 10 + 1, Math.max(1, pane.scrollHeight / high)).toFixed(1).replace('.0', '') + ' of ' + Math.max(1, pane.scrollHeight / high).toFixed(1).replace('.0', ''),
    front: f ? called(f) : '', cursor: cursor ? kind(cursor) + ' "' + name(cursor) + '"' : '',
    controls: shown.map(line), seen, rest: all.length - shown.length,
  };
};

// ---- which element is meant ----
/// '[12]' is control 12 of the last snapshot; anything else is visible text or a CSS selector.
const resolve = (t, field) => {
  const ref = /^\[(\d+)\]$/.exec(t);
  if (ref) {
    const g = A.els[+ref[1]];
    if (!g) return { err: 'none' };
    if (g.e.isConnected) return sig(g.e) === g.sig ? { e: g.e } : { err: 'moved', say: g.sig.split('|')[1] };
    const same = scan().list.filter(i => sig(i.e) === g.sig); // drawn again by the page: the same one, if it is the only one
    return same.length === 1 ? { e: same[0].e } : { err: 'moved', say: g.sig.split('|')[1] };
  }
  const { lines, list } = scan(), l = low(t), css = q => { try { for (const r of roots()) { const e = [...r.querySelectorAll(q)].find(vis) || r.querySelector(q); if (e) return e } } catch (_) { } return null };
  const items = list.filter(i => !field || isField(control(i.e)) || secret(control(i.e))).map(i => ({ ...i, n: name(control(i.e)) }));
  const words = l.split(' '), attr = i => { const e = control(i.e); return [e.id, e.name, e.placeholder, e.title, e.value && !isField(e) ? e.value : ''].some(v => typeof v === 'string' && v && low(v) === l) };
  const pick = test => {
    let g = items.filter(test);
    const seen = g.filter(i => i.see && aim(i.e).h);
    if (seen.length) g = seen;
    if (g.length < 2) return g[0];
    hints(g, lines);
    const key = i => target(i.e) || i.n + '|' + i.hint;
    return new Set(g.map(key)).size < 2 ? g[0] : { many: g };
  };
  const plain = /^[\w -]+$/.test(t), exact = pick(i => low(i.n) === l) || pick(attr);
  let hit = exact || !plain && css(t) || !/^\d*$/.test(l) && pick(i => low(i.n).includes(l)); // "2" is not "Chapter 12"
  if (!hit && words.length > 1) { hints(items, lines); hit = pick(i => { const w = low(i.n + ' ' + (i.hint || '')); return words.some(x => low(i.n).includes(x)) && words.every(x => w.includes(x)) }) }
  if (!hit && !field) { const s = lines.find(x => x.see && low(x.t) === l); hit = s && s.e }
  hit = hit || plain && css(t);
  if (!hit) return { err: 'none' };
  if (hit.many) return { err: 'many', say: hit.many.slice(0, 6).map(i => '"' + i.n + '" near "' + (i.hint || '') + '"').join('; ') };
  return { e: hit.e || hit };
};

// ---- actions ----
const facts = () => {
  const { lines } = scan(), f = front(lines);
  return { url: location.href, title: D.title, lines: lines.filter(l => l.t && !l.dim).map(l => l.t), front: f, says: f ? called(f) : '', cursor: active() };
};
/// Remembers how the page is now; check() compares. `wait`: how long to look for a first change, in ms.
const begin = (id, wait, e) => {
  if (!A.watch) {
    A.watch = new MutationObserver(ms => { if (ms.some(m => m.attributeName !== 'data-alfred-hover')) { A.moved = true; A.last = now() } });
    W.addEventListener('beforeunload', () => { A.leaving = true });
  }
  A.watch.disconnect();
  for (const r of roots()) A.watch.observe(r, { subtree: true, childList: true, characterData: true, attributes: true });
  A.moved = A.leaving = false; A.last = now();
  A.act = { id, wait, t0: now(), e, was: facts(), state: e ? state(e) + value(control(e)) : '', done: false };
};
/// Runs `f` after this call has returned: a message box that it opens must not block the answer.
const later = (say, f) => { const a = A.act; setTimeout(() => { try { f() } catch (x) { a.fault = String(x) } a.done = true; a.t0 = now() }, 0); return { go: 1, say } };
const fire = (n, T, type, more) => n.dispatchEvent(new T(type, { bubbles: !/(enter|leave)$/.test(type), cancelable: !/(enter|leave)$/.test(type), composed: true, ...more }));
const mouse = (n, p, type, down, detail) => {
  const [sx, sy] = shift(n), o = { view: viewOf(n), clientX: p.x - sx, clientY: p.y - sy, screenX: W.screenX + p.x, screenY: W.screenY + W.outerHeight - W.innerHeight + p.y, button: 0, buttons: down ? 1 : 0, detail: detail || 0 };
  return type.startsWith('pointer') ? fire(n, PointerEvent, type, { ...o, pointerId: 1, isPrimary: true, pointerType: 'mouse' }) : fire(n, MouseEvent, type, o);
};
/// Scripts cannot move the real pointer, so :hover rules are copied for an attribute that hover() sets.
const hoverStyles = () => {
  for (const r of roots()) {
    const css = [], take = (rules, wrap) => { for (const x of rules) { if (x.selectorText !== undefined) { if (x.cssText.includes(':hover')) css.push(wrap(x.cssText.replace(/(?<!\\):hover/g, '[data-alfred-hover]'))) } else if (x.cssRules) take(x.cssRules, c => wrap(x.media ? '@media ' + x.media.mediaText + '{' + c + '}' : c)) } };
    for (const s of [...(r.styleSheets || []), ...(r.adoptedStyleSheets || [])]) if (s !== r.__alfredHover) try { take(s.cssRules, c => c) } catch (_) { } // another site's sheet cannot be read
    if (!css.length || !r.adoptedStyleSheets) continue;
    const V = (r.defaultView || viewOf(r.host || D.body)).CSSStyleSheet, sheet = new V();
    sheet.replaceSync(css.join('\n'));
    r.adoptedStyleSheets = [...[...r.adoptedStyleSheets].filter(s => s !== r.__alfredHover), sheet];
    r.__alfredHover = sheet; A.hovers = true;
  }
};
/// The pointer comes to `p`, and leaves what it was over.
const pointAt = p => {
  const path = [], old = (A.over || []).filter(e => e.isConnected);
  for (let n = p.h; n; n = up(n)) path.push(n);
  const gone = old.filter(e => !path.includes(e)), came = path.filter(e => !old.includes(e));
  if (gone.length) { for (const t of ['pointerout', 'mouseout']) mouse(gone[0], p, t); gone.forEach(e => { mouse(e, p, 'pointerleave'); mouse(e, p, 'mouseleave') }) }
  for (const t of ['pointerover', 'mouseover']) mouse(p.h, p, t);
  came.reverse().forEach(e => { mouse(e, p, 'pointerenter'); mouse(e, p, 'mouseenter') });
  for (const t of ['pointermove', 'mousemove']) mouse(p.h, p, t);
  gone.forEach(e => e.removeAttribute('data-alfred-hover'));
  if (A.hovers) path.forEach(e => e.setAttribute('data-alfred-hover', ''));
  A.over = path;
};
const press = (e, p) => {
  pointAt(p);
  const alive = () => p.h.isConnected ? p.h : aim(e).h || e;
  mouse(p.h, p, 'pointerdown', true);
  if (mouse(alive(), p, 'mousedown', true, 1)) {
    const f = near(alive(), 'a[href],button,input,select,textarea,[tabindex],[contenteditable]:not([contenteditable=false])');
    if (f) f.focus({ preventScroll: true }); else if (active()) active().blur();
  }
  mouse(alive(), p, 'pointerup'); mouse(alive(), p, 'mouseup', false, 1);
  // A script may not open tabs (the browser blocks it without a word), so the link opens in this one.
  const to = near(alive(), 'a[href],area[href]') || e.form, t = to && to.target, other = t && !/^_(self|top|parent)$/i.test(t) && !W.frames[t];
  if (other) to.target = '_self';
  mouse(alive(), p, 'click', false, 1);
  if (other) to.target = t;
};
/// Brings `e` onto the screen and finds the point to click, or says what is in the way.
const reach = e => {
  let p = aim(e);
  if (!p.h) { e.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' }); p = aim(e) }
  return p.h ? { p } : p.by ? { err: 'covered', say: called(cover(p.by, e)) } : { err: 'hidden' };
};
/// Where `t` is on the user's screen, to point at it; starts nothing. `sure`: the page fills its window
/// at its real size, so that the place is right.
// shortcut: a zoomed page or one beside a side panel is never `sure`; divide by the zoom when a browser tells it
const locate = t => {
  const g = resolve(t); if (g.err) return g;
  const e = g.e, r = reach(e); if (r.err) return { ...r, what: name(control(e)) };
  const b = e.getBoundingClientRect(), [dx, dy] = shift(e), bar = W.outerHeight - W.innerHeight, v = W.visualViewport;
  const x = Math.max(0, b.left + dx), y = Math.max(0, b.top + dy), w = Math.min(W.innerWidth, b.right + dx) - x, h = Math.min(W.innerHeight, b.bottom + dy) - y;
  return { name: name(control(e)), kind: kind(e), x: W.screenX + x, y: W.screenY + bar + y, w, h, sure: Math.abs(W.outerWidth - W.innerWidth) <= 2 && bar >= 0 && bar <= 180 && (!v || v.scale === 1) };
};
const quoted = e => "'" + cut(name(control(e)) || kind(e), 60) + "'";
const click = (t, id) => {
  const g = resolve(t); if (g.err) return g;
  const e = g.e, c = control(e);
  if (c.localName === 'select') return { err: 'select', say: name(c) };
  if (isFrame(e)) return { err: 'frame' };
  if (c.type === 'file') return { err: 'file' };
  if (off(c)) return { err: 'disabled', say: name(c) };
  const r = reach(e); if (r.err) return { ...r, what: name(c) };
  begin(id, 900, e);
  return later('Clicked ' + quoted(e), () => press(e, r.p));
};
const hover = (t, id) => {
  const g = resolve(t); if (g.err) return g;
  const r = reach(g.e); if (r.err) return { ...r, what: name(g.e) };
  begin(id, 500, g.e);
  return later('The pointer is on ' + quoted(g.e), () => { hoverStyles(); pointAt(r.p) });
};

const key = (n, type, k) => fire(n, KeyboardEvent, type, { key: k, code: k === 'Enter' ? 'Enter' : k === ' ' ? 'Space' : /[a-z]/i.test(k) ? 'Key' + k.toUpperCase() : /\d/.test(k) ? 'Digit' + k : '', keyCode: k === 'Enter' ? 13 : k.toUpperCase().charCodeAt(0), which: k === 'Enter' ? 13 : k.toUpperCase().charCodeAt(0), view: viewOf(n) });
const setValue = (e, v) => {
  const d = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e), 'value'); // the page's own setter hides the change from React
  if (d && d.set) d.set.call(e, v); else e.value = v;
  fire(e, InputEvent, 'input', { data: v, inputType: 'insertReplacementText', cancelable: false });
};
const insert = (e, v, add) => {
  const doc = e.ownerDocument, rich = e.isContentEditable, was = rich ? '' : e.value;
  if (/^(date|time|month|week|datetime-local|range|color)$/.test(e.type)) return setValue(e, v);
  if (rich) { const g = doc.createRange(); g.selectNodeContents(e); if (add) g.collapse(false); const s = viewOf(e).getSelection(); s.removeAllRanges(); s.addRange(g) }
  else if (add) { try { e.setSelectionRange(e.value.length, e.value.length) } catch (_) { } } else e.select();
  if (!add && (rich ? text(e) : e.value)) doc.execCommand('delete');
  const slow = v.length <= 200; // a long text goes in at once
  for (const c of slow ? v : [v]) {
    if (c === '\n') { if (rich) doc.execCommand('insertLineBreak'); else if (e.localName === 'textarea') doc.execCommand('insertText', false, c); continue }
    const n = active() || e; // boxes for a code move on by themselves
    if (slow && !(key(n, 'keydown', c) && key(n, 'keypress', c))) continue; // the page takes the key itself
    doc.execCommand('insertText', false, c);
    if (slow) key(n, 'keyup', c);
  }
  if (!rich && e.isConnected && v && e.value === (add ? was : '')) setValue(e, add ? was + v : v);
  if (rich && v && !text(e)) { e.textContent = v; fire(e, InputEvent, 'input', { data: v, inputType: 'insertText' }) }
};
const suggests = e => e.type === 'search' || e.list || /combobox|searchbox/.test(e.getAttribute('role') || '') || e.hasAttribute('aria-autocomplete') || /autocomplete|typeahead|suggest/i.test(e.className + ' ' + e.id) || !!near(e, '[role=combobox],[role=search]');
const type = (t, v, submit, add, id) => {
  let e = active();
  if (t) { const g = resolve(t, true); if (g.err) return g; e = control(g.e) }
  else if (!e || !(isField(e) || secret(e))) {
    const fs = scan().list.map(i => i.e).filter(isField);
    e = fs.find(x => x.type === 'search' || x.getAttribute('role') === 'searchbox') || fs.find(x => x.localName !== 'select');
    if (!e) return { err: 'none' };
  }
  if (!isField(e) && !tickable(e)) e = e.querySelector('input:not([type=hidden]),textarea,[contenteditable]:not([contenteditable=false])') || e;
  if (e.type === 'password' || /password/.test(e.autocomplete || '')) return { err: 'password' };
  if (e.type === 'file') return { err: 'file' };
  if (!isField(e)) return { err: 'nofield', say: name(e) };
  if (off(e) || e.readOnly) return { err: 'disabled', say: name(e) };
  if (e.localName === 'select') return choose(e, v, id);
  const r = reach(e); if (r.err) return { ...r, what: name(e) };
  begin(id, submit || suggests(e) ? 900 : 250, e);
  A.act.field = e;
  return later('Typed \'' + cut(v, 40) + '\' in ' + quoted(e), () => {
    press(e, r.p);
    const has = active(), into = has && has !== e && isField(has) && !inside(e, has) ? has : e; // a click can open the real search box
    if (secret(into) && into !== e) return;
    A.act.field = into;
    if (active() !== into) into.focus({ preventScroll: true });
    insert(into, v, add);
    if (submit || !suggests(into)) fire(into, Event, 'change', { cancelable: false });
    if (!submit) return;
    const n = active() || into, f = into.form, free = key(n, 'keydown', 'Enter') && key(n, 'keypress', 'Enter');
    if (n.isConnected) key(n, 'keyup', 'Enter');
    if (!free) return; // the page did it
    if (!f) { A.act.enter = true; return }
    const other = f.target && !/^_(self|top|parent)$/i.test(f.target) && !W.frames[f.target], t = f.target;
    if (other) f.target = '_self';
    const b = [...f.elements].find(x => /^(submit|image)$/.test(x.type));
    if (b && !b.disabled) b.click(); else if (!b) f.requestSubmit ? f.requestSubmit() : f.submit();
    if (other) f.target = t;
  });
};
const choose = (e, v, id) => {
  const os = [...e.options], l = low(v), o = os.find(o => low(o.text) === l) || os.find(o => o.value.toLowerCase() === l) || (os.filter(o => l && low(o.text).includes(l)).length === 1 ? os.find(o => low(o.text).includes(l)) : null);
  if (!o) return { err: 'nooption', say: os.slice(0, 40).map(o => cut(o.text, 40)).join(', ') };
  if (o.disabled) return { err: 'disabled', say: o.text };
  begin(id, 250, e); A.act.field = e;
  return later("Chose '" + cut(o.text, 60) + "' in " + quoted(e), () => {
    e.scrollIntoView({ block: 'nearest', behavior: 'instant' }); e.focus({ preventScroll: true });
    if (e.multiple) o.selected = true; else e.selectedIndex = o.index;
    fire(e, Event, 'input', { cancelable: false }); fire(e, Event, 'change', { cancelable: false });
  });
};
const scroll = (dir, id) => {
  let n = scroller();
  const d = low(dir), back = d === 'up' || d === 'top', end = d === 'top' || d === 'bottom';
  const room = x => back ? x.scrollTop > 1 : x.scrollTop + x.clientHeight < x.scrollHeight - 2;
  if (!room(n) && room(D.scrollingElement || D.documentElement)) n = D.scrollingElement || D.documentElement;
  if (!room(n)) return { err: 'end', say: back ? 'top' : 'end' };
  begin(id, 250);
  A.act.quiet = true;
  const by = end ? n.scrollHeight : n.clientHeight * 0.85;
  n.scrollBy({ top: back ? -by : by, behavior: 'instant' });
  A.act.done = true;
  return { go: 1, say: 'Scrolled ' + (end ? 'to the ' + d : back ? 'up' : 'down') };
};
const find = (t, id) => {
  const l = low(t), words = l.split(' '), { lines } = scan();
  if (!l) return { err: 'none' };
  const menu = x => near(x.e, 'nav,aside,footer,header,[role=navigation],[id*=toc i]') ? 1 : 0;
  const rank = x => (x.h ? 0 : 4) + (low(x.t) === l ? 0 : 2) + menu(x) * 8 + (near(x.e, 'a[href]') ? 1 : 0);
  let g = lines.filter(x => !x.dim && low(x.t).includes(l));
  if (!g.length) g = lines.filter(x => !x.dim && words.every(w => low(x.t).includes(w)));
  g = g.filter(x => vis(x.e)).map((x, i) => [rank(x), i, x]).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(x => x[2]);
  if (!g.length) return { err: 'notext' };
  const n = A.find && A.find.l === l ? (A.find.n + 1) % g.length : 0, x = g[n];
  A.find = { l, n };
  begin(id, 250);
  A.act.quiet = true;
  x.e.scrollIntoView({ block: 'start', behavior: 'instant' });
  scroller().scrollBy({ top: -W.innerHeight * 0.2, behavior: 'instant' }); // clear of a header that stays on top
  A.act.done = true;
  return { go: 1, say: 'Went to ' + (x.h ? 'the heading ' : '') + '"' + cut(x.t, 120) + '" (place ' + (n + 1) + ' of ' + g.length + ' with these words)' };
};
const wait = (t, gone, secs, id) => {
  begin(id, secs * 1000);
  A.act.until = { t: low(t), gone }; A.act.done = true;
  return { go: 1, say: '' };
};
/// Before something outside the page acts on it: a key, an address. `moves`: it should open another page.
const mark = (id, ms, moves) => { begin(id, ms); A.act.done = true; A.act.moves = moves; return { go: 1, say: '' } };

// ---- did it work? ----
/// 'wait' until the page has settled after action `id`, then what the action changed.
const check = id => {
  let a = A.act;
  if (!a || a.id !== id) { // another document (or one that came back with the Back button)
    begin(id, 0);
    a = A.act; a.fresh = true; a.done = true; a.was = null;
  }
  const t = now(), age = t - a.t0, quiet = t - A.last > 300;
  if (D.readyState === 'loading' || D.readyState === 'interactive' && age < 4000) return 'wait';
  if (a.fresh) {
    const empty = !D.body || !(D.body.innerText || '').trim() && !D.querySelector('frame,iframe');
    if (!quiet && age < 2500 || empty && age < 4000 || age < 150) return 'wait';
    return send({ say: 'A new page opened: "' + cut(D.title, 100) + '" ' + location.href, fresh: true });
  }
  if (!a.done || A.leaving && age < (a.moves ? 20000 : 10000)) return 'wait';
  if (a.until) {
    if (a.until.t) {
      const there = scan().lines.some(l => !l.dim && low(l.t).includes(a.until.t));
      if (there === !a.until.gone) return send({ say: a.until.gone ? 'It is gone from the page' : 'It is on the page now' });
      return age < a.wait ? 'wait' : send({ say: a.until.gone ? 'It is still on the page' : 'It did not appear', failed: true });
    }
    if (age < a.wait && !(A.moved && quiet)) return 'wait';
  } else {
    // what was typed is no answer of the page: suggestions come later
    const moved = A.moved || location.href !== a.was.url || !a.field && a.e && a.e.isConnected && state(a.e) + value(control(a.e)) !== a.state;
    if (moved ? !quiet && age < 3000 : age < a.wait) return 'wait';
  }
  return send(difference(a, facts()));
};
const difference = (a, is) => {
  const was = a.was, out = [], minus = (x, y) => { const n = new Map(); y.forEach(l => n.set(l, (n.get(l) || 0) + 1)); return x.filter(l => { const k = n.get(l) || 0; if (k) n.set(l, k - 1); return !k }) };
  if (is.url !== was.url) out.push('The address is now ' + is.url);
  if (is.title !== was.title) out.push('The title is now "' + cut(is.title, 80) + '"');
  if (is.front && is.front !== was.front && is.says !== was.says) out.push('This opened in front of the page: "' + is.says + '"');
  if (was.front && !is.front) out.push('What was in front of the page is closed');
  const f = a.field && a.field.isConnected ? a.field : null;
  if (f) out.push('The field now has' + (value(f).replace(/ of \d+ options.*/, '') || ' nothing'));
  else if (a.e && a.e.isConnected) { const s = state(a.e) + value(control(a.e)), bare = x => x.replace(/(, )?has the cursor/, ''); if (bare(s) !== bare(a.state)) out.push('It is now: ' + (bare(s) || 'plain')) }
  const more = minus(is.lines, was.lines), less = minus(was.lines, is.lines);
  if (more.length && !a.quiet) out.push('New on the page: "' + cut(more.join(' / '), 300) + '"');
  if (less.length && !a.quiet) out.push('No longer there: "' + cut(less.join(' / '), 120) + '"');
  if (is.cursor && is.cursor !== was.cursor && is.cursor !== a.e && is.cursor !== f && isField(is.cursor)) out.push('The cursor is now in "' + name(is.cursor) + '"');
  if (a.fault) out.push('The page made an error: ' + cut(a.fault, 100));
  const same = !out.length || f && out.length === 1;
  if (!out.length && !a.quiet) out.push(A.leaving ? 'No new page opened; it may be a download' : 'Nothing on the page changed');
  return { say: out.join('. '), same, enter: !!(a.enter && same) };
};
