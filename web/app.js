// Web app for switching display setups. Plain JS, no build step.
// The server sends the whole state over /api/events; every region of the
// page is rebuilt from that state, but only when the data it shows changed.
'use strict';
(() => {

// ---------------------------------------------------------------- helpers

const $ = (sel, root = document) => root.querySelector(sel);
const SVGNS = 'http://www.w3.org/2000/svg';

// Tiny element builder: h('button', {class: 'btn', onclick: fn}, 'Text').
function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v === undefined || v === null || v === false) continue;
      if (k === 'class') el.className = v;
      else if (k === 'style') el.style.cssText = v;
      else if (k === 'html') el.innerHTML = v; // only used for the server's QR svg
      else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
      else if (k === 'value' || k === 'checked' || k === 'selected' || k === 'disabled' || k === 'hidden') el[k] = v;
      else el.setAttribute(k, v === true ? '' : v);
    }
  }
  appendKids(el, kids);
  return el;
}
function appendKids(el, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k === null || k === undefined || k === false || k === '') continue;
    el.append(k instanceof Node ? k : String(k));
  }
}
function svg(tag, attrs, ...kids) {
  const el = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs || {})) el.setAttribute(k, v);
  kids.forEach(k => el.append(k));
  return el;
}

const clone = v => JSON.parse(JSON.stringify(v));
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
const enc = encodeURIComponent;
const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

// "119.88", "120", "59.94": refresh in mHz to Hz, at most two decimals.
function hz(mhz) {
  if (mhz === null || mhz === undefined) return '';
  return (mhz / 1000).toFixed(2).replace(/\.?0+$/, '');
}
const sizeLabel = (w, h) => `${w} × ${h}`;
const modeLabel = m => m ? `${sizeLabel(m.width, m.height)} at ${hz(m.refresh_mhz)} Hz` : '';

// Unix seconds (or ms) to "14:05", or "28 Nov 14:05" when not today.
function toDate(t) { return new Date(t > 1e12 ? t : t * 1000); }
function fmtTime(t) {
  const d = toDate(t);
  const hm = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
  if (d.toDateString() === new Date().toDateString()) return hm;
  return `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${hm}`;
}
function fmtDay(t) { return toDate(t).toLocaleDateString([], { day: 'numeric', month: 'short', year: 'numeric' }); }

function safeColor(c, fallback = '#888888') {
  return typeof c === 'string' && /^#[0-9a-f]{3,8}$/i.test(c) ? c : fallback;
}

// Pixel icon from a 12x12 grid of '.' and '#', one rect run per row segment.
function pxIcon(name, color, size = 24) {
  const grid = (S.state && S.state.icons && S.state.icons[name]) || FALLBACK_ICON;
  const n = grid.length || 12;
  let d = '';
  grid.forEach((row, y) => {
    let x = 0;
    while (x < row.length) {
      if (row[x] === '#') {
        let w = 1;
        while (row[x + w] === '#') w++;
        d += `M${x} ${y}h${w}v1h${-w}z`;
        x += w;
      } else x++;
    }
  });
  return svg('svg', {
    class: 'px', width: size, height: size, viewBox: `0 0 ${n} ${n}`,
    'shape-rendering': 'crispEdges', 'aria-hidden': 'true',
  }, svg('path', { d, fill: safeColor(color) }));
}
const FALLBACK_ICON = [
  '............', '.##########.', '.#........#.', '.#........#.', '.#........#.', '.#........#.',
  '.#........#.', '.##########.', '.....##.....', '...######...', '............', '............',
];
function iconTile(p, size = 24) {
  return h('span', { class: 'px-tile' }, pxIcon(p.icon, p.color, size));
}
const tickSvg = () => svg('svg', { class: 'tick', width: 18, height: 18, viewBox: '0 0 18 18', 'aria-hidden': 'true' },
  svg('path', { d: 'M4 9.5l3.2 3.2L14 5.6', fill: 'none', stroke: 'currentColor', 'stroke-width': 2.2, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }));
const starSvg = on => svg('svg', { width: 18, height: 18, viewBox: '0 0 18 18', 'aria-hidden': 'true' },
  svg('path', { d: 'M9 1.8l2.2 4.6 5 .6-3.7 3.4 1 5-4.5-2.5-4.5 2.5 1-5L1.8 7l5-.6z', fill: on ? 'currentColor' : 'none', stroke: 'currentColor', 'stroke-width': 1.4, 'stroke-linejoin': 'round' }));
const gripSvg = () => svg('svg', { width: 14, height: 20, viewBox: '0 0 14 20', 'aria-hidden': 'true' },
  ...[4, 10, 16].flatMap(y => [svg('circle', { cx: 4, cy: y, r: 1.6, fill: 'currentColor' }), svg('circle', { cx: 10, cy: y, r: 1.6, fill: 'currentColor' })]));
const dotsSvg = () => svg('svg', { width: 18, height: 18, viewBox: '0 0 18 18', 'aria-hidden': 'true' },
  ...[4, 9, 14].map(x => svg('circle', { cx: x, cy: 9, r: 1.7, fill: 'currentColor' })));

function isTypingTarget(t) {
  if (!t || !t.tagName) return false;
  if (t.isContentEditable || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT') return true;
  return t.tagName === 'INPUT' && !['checkbox', 'radio', 'button', 'submit', 'file'].includes(t.type);
}

// A guess at a friendly device name: "iPhone · Safari", "Windows · Edge".
function guessDeviceName() {
  const ua = navigator.userAgent;
  let os = 'Device';
  if (/iPhone/.test(ua)) os = 'iPhone';
  else if (/iPad/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) os = 'iPad';
  else if (/Android/.test(ua)) os = /Mobile/.test(ua) ? 'Android phone' : 'Android tablet';
  else if (/CrOS/.test(ua)) os = 'Chromebook';
  else if (/Windows/.test(ua)) os = 'Windows';
  else if (/Macintosh|Mac OS X/.test(ua)) os = 'Mac';
  else if (/Linux/.test(ua)) os = 'Linux';
  let br = 'Browser';
  if (/Edg(A|iOS)?\//.test(ua)) br = 'Edge';
  else if (/OPR\//.test(ua)) br = 'Opera';
  else if (/SamsungBrowser/.test(ua)) br = 'Samsung Internet';
  else if (/Firefox|FxiOS/.test(ua)) br = 'Firefox';
  else if (/Chrome|CriOS/.test(ua)) br = 'Chrome';
  else if (/Safari/.test(ua)) br = 'Safari';
  return `${os} · ${br}`;
}

function randomId(prefix) {
  const b = new Uint8Array(6);
  crypto.getRandomValues(b);
  return prefix + Array.from(b, x => x.toString(16).padStart(2, '0')).join('');
}

// ---------------------------------------------------------------- app state

const S = {
  state: null,          // last state from the server
  conn: true,           // event stream is up
  layout: 'phone',
  busy: new Set(),      // keys of requests in flight, for spinners
  sel: null,            // selected display key (desktop)
  edit: null,           // {id, draft, orig} while the profile editor is open
  deadline: 0,          // performance.now() when the pending change runs out
  lastKey: null,        // which state.last we already showed
  setupDraft: null,
  rules: null,          // rules being edited, null when not editing
  pairing: null,        // {code, url, qr_svg, expiresAt}
  dragging: false,
  deferred: false,      // a region skipped its update because the user was typing
  arrW: 0,
  loadingNote: '',
};

// ---------------------------------------------------------------- tokens

const memStore = {};
function storeGet(kind, key) {
  try { return window[kind].getItem(key) || memStore[kind + key] || null; } catch { return memStore[kind + key] || null; }
}
function storeSet(kind, key, val) {
  if (val === null) delete memStore[kind + key]; else memStore[kind + key] = val;
  try { if (val === null) window[kind].removeItem(key); else window[kind].setItem(key, val); } catch { /* private mode */ }
}

const auth = { token: null, kind: null, pairCode: null, mock: false, newProfile: false };

function parseHash() {
  const out = {}, flags = [];
  const decodeURIComponent = v => { try { return window.decodeURIComponent(v); } catch { return v; } };
  location.hash.replace(/^#/, '').split('&').filter(Boolean).forEach(part => {
    const i = part.indexOf('=');
    if (i < 0) flags.push(decodeURIComponent(part));
    else out[decodeURIComponent(part.slice(0, i))] = decodeURIComponent(part.slice(i + 1));
  });
  return { out, flags };
}

function loadTokens() {
  const { out, flags } = parseHash();
  auth.mock = flags.includes('mock');
  // The tray's "Save current as..." opens the window with #new.
  auth.newProfile = flags.includes('new');
  if (out.a) storeSet('sessionStorage', 'adminToken', out.a);
  if (out.t) storeSet('localStorage', 'deviceToken', out.t);
  if (out.pair) auth.pairCode = out.pair.toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, 6);
  const admin = storeGet('sessionStorage', 'adminToken');
  const device = storeGet('localStorage', 'deviceToken');
  if (admin) { auth.token = admin; auth.kind = 'admin'; } else if (device) { auth.token = device; auth.kind = 'device'; }
  cleanUrl();
}

// Drop secrets from the address bar. Device tokens stay as #t= so that
// "Add to Home Screen" on iOS keeps working (it doesn't share storage).
function isIOS() {
  return /iPhone|iPad|iPod/.test(navigator.userAgent) ||
    (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
}

function cleanUrl() {
  const parts = [];
  if (auth.mock) parts.push('mock');
  // Only iOS needs the token in the address (its home-screen apps don't
  // share storage with Safari); elsewhere keep it out of history.
  if (auth.kind === 'device' && isIOS()) parts.push('t=' + enc(auth.token));
  const hash = parts.length ? '#' + parts.join('&') : '';
  history.replaceState(null, '', location.pathname + location.search + hash);
  const link = $('link[rel="manifest"]');
  if (link) link.setAttribute('href', auth.kind === 'device' ? `/m/${enc(auth.token)}.webmanifest` : '/manifest.webmanifest');
}

function setDeviceToken(tok) {
  storeSet('localStorage', 'deviceToken', tok);
  auth.token = tok;
  auth.kind = 'device';
  cleanUrl();
}

function forgetDevice() {
  storeSet('localStorage', 'deviceToken', null);
  auth.token = null;
  auth.kind = null;
  cleanUrl();
}

// ---------------------------------------------------------------- API

class ApiError extends Error {
  constructor(msg, status) { super(msg); this.status = status; }
}

function authHeaders(extra) {
  const hd = Object.assign({}, extra);
  if (auth.token) hd.Authorization = 'Bearer ' + auth.token;
  return hd;
}

async function api(method, path, body) {
  const opts = { method, headers: authHeaders({ Accept: 'application/json' }), cache: 'no-store' };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  let res;
  try {
    res = await fetch(path, opts);
  } catch {
    throw new ApiError("Can't reach the PC. Check that it's on and that this device is on the same network.", 0);
  }
  let data = null;
  try { data = await res.json(); } catch { /* not JSON */ }
  if (res.status === 401 && path !== '/api/pair') {
    onUnauthorized();
    throw new ApiError('Not paired.', 401);
  }
  if (!res.ok || (data && data.ok === false)) {
    throw new ApiError((data && data.error) || `The PC answered with an error (${res.status}).`, res.status);
  }
  return data || {};
}

// Runs a request with a busy marker and shows errors as toasts.
// Returns the response, or null when it failed.
async function act(busyKey, fn, okText) {
  if (busyKey) {
    if (S.busy.has(busyKey)) return null;
    S.busy.add(busyKey);
    render();
  }
  try {
    const r = await fn();
    if (okText) toast(typeof okText === 'function' ? okText(r) : (r && r.message) || okText, 'ok');
    return r || {};
  } catch (e) {
    if (e.status !== 401) toast(e.message, 'error');
    return null;
  } finally {
    if (busyKey) { S.busy.delete(busyKey); render(); }
  }
}

// ---------------------------------------------------------------- toasts and dialogs

function toast(msg, kind = 'info', ms) {
  if (!msg) return;
  const box = $('#toasts');
  const el = h('div', { class: 'toast ' + kind, role: kind === 'error' ? 'alert' : 'status' },
    h('span', { class: 'tmsg' }, msg),
    h('button', { type: 'button', 'aria-label': 'Dismiss', onclick: () => el.remove() }, '×'));
  box.append(el);
  while (box.children.length > 3) box.firstChild.remove();
  setTimeout(() => el.remove(), ms || (kind === 'error' ? 8000 : 4000));
}

// Opens a modal <dialog>. build(close) returns its content; the promise
// resolves with whatever close() gets (null for Esc or a backdrop click).
function modal(build, cls = '') {
  return new Promise(resolve => {
    const dlg = h('dialog', { class: 'modal ' + cls });
    let done = false;
    const close = v => {
      if (done) return;
      done = true;
      dlg.close();
      dlg.remove();
      resolve(v === undefined ? null : v);
    };
    dlg.addEventListener('cancel', e => { e.preventDefault(); close(null); });
    dlg.addEventListener('click', e => { if (e.target === dlg) close(null); });
    const inner = h('div', { class: 'modal-in' });
    appendKids(inner, [build(close)]);
    dlg.append(inner);
    document.body.append(dlg);
    dlg.showModal();
    const first = inner.querySelector('[autofocus]');
    if (first) first.focus();
  });
}

function confirmBox(title, text, okLabel = 'OK', danger = false) {
  return modal(close => [
    h('h2', null, title),
    text ? h('p', { class: 'muted' }, text) : null,
    h('div', { class: 'modal-actions' },
      h('button', { class: 'btn', type: 'button', autofocus: danger, onclick: () => close(false) }, 'Cancel'),
      h('button', { class: 'btn ' + (danger ? 'danger solid' : 'primary'), type: 'button', autofocus: !danger, onclick: () => close(true) }, okLabel)),
  ]).then(Boolean);
}

function promptBox(title, label, value, okLabel = 'Save', maxLength = 60) {
  return modal(close => {
    const input = h('input', { class: 'input', value: value || '', maxlength: maxLength, autofocus: true, autocomplete: 'off' });
    const submit = e => { e.preventDefault(); const v = input.value.trim(); if (v) close(v); else input.focus(); };
    return h('form', { class: 'stack', onsubmit: submit },
      h('h2', null, title),
      h('div', { class: 'field' }, h('label', null, label), input),
      h('div', { class: 'modal-actions' },
        h('button', { class: 'btn', type: 'button', onclick: () => close(null) }, 'Cancel'),
        h('button', { class: 'btn primary', type: 'submit' }, okLabel)));
  });
}

// ---------------------------------------------------------------- live updates

const stream = { ctrl: null, tries: 0, timer: 0, lastData: 0 };
const BACKOFF = [1000, 2000, 5000, 10000];

// /api/events through fetch(), because EventSource can't send the token header.
async function connectEvents() {
  clearTimeout(stream.timer);
  if (stream.ctrl) stream.ctrl.abort();
  const ctrl = new AbortController();
  stream.ctrl = ctrl;
  try {
    const res = await fetch('/api/events', {
      headers: authHeaders({ Accept: 'text/event-stream' }), cache: 'no-store', signal: ctrl.signal,
    });
    if (res.status === 401) { onUnauthorized(); return; }
    if (!res.ok || !res.body) throw new Error('stream failed: ' + res.status);
    stream.lastData = Date.now();
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      stream.lastData = Date.now();
      buf += dec.decode(value, { stream: true });
      buf = buf.replace(/\r\n/g, '\n');
      let i;
      while ((i = buf.indexOf('\n\n')) >= 0) {
        const block = buf.slice(0, i);
        buf = buf.slice(i + 2);
        handleEventBlock(block);
      }
    }
    throw new Error('stream ended');
  } catch (e) {
    if (stream.ctrl !== ctrl) return; // replaced or stopped on purpose
    setConn(false);
    const wait = BACKOFF[Math.min(stream.tries++, BACKOFF.length - 1)];
    stream.timer = setTimeout(connectEvents, wait);
  }
}

function handleEventBlock(block) {
  let event = 'message';
  const data = [];
  for (const line of block.split('\n')) {
    if (!line || line[0] === ':') continue; // ": ping" keeps the line open
    const i = line.indexOf(':');
    const field = i < 0 ? line : line.slice(0, i);
    let val = i < 0 ? '' : line.slice(i + 1);
    if (val[0] === ' ') val = val.slice(1);
    if (field === 'event') event = val;
    else if (field === 'data') data.push(val);
  }
  if (event !== 'state' || !data.length) return;
  try {
    const st = JSON.parse(data.join('\n'));
    stream.tries = 0;
    setConn(true);
    setState(st);
  } catch (e) {
    console.warn('Bad state event', e);
  }
}

function stopEvents() {
  clearTimeout(stream.timer);
  const c = stream.ctrl;
  stream.ctrl = null;
  if (c) c.abort();
}

function setConn(up) {
  if (S.conn === up) return;
  S.conn = up;
  if (S.state) render(); else showLoading();
}

// A stream that has gone quiet (phone slept, Wi-Fi changed) gets restarted.
setInterval(() => {
  if (stream.ctrl && stream.lastData && Date.now() - stream.lastData > 45000) {
    stream.lastData = Date.now();
    stream.tries = 0;
    connectEvents();
  }
}, 5000);
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible' && auth.token && stream.ctrl && Date.now() - stream.lastData > 15000) {
    stream.tries = 0;
    connectEvents();
  }
});

// ---------------------------------------------------------------- state

function setState(st) {
  const prev = S.state;
  S.state = st;
  if (st.pending) {
    S.deadline = performance.now() + st.pending.remaining_ms;
    startTicker();
  }
  // Show the outcome of a change once the countdown is gone.
  const lastKey = st.last ? JSON.stringify([st.last.at, st.last.message]) : null;
  if (!prev) S.lastKey = lastKey;
  else if (!st.pending && lastKey !== S.lastKey) {
    S.lastKey = lastKey;
    if (st.last) {
      const notes = (st.last.notes || []).filter(Boolean);
      toast([st.last.message, ...notes].filter(Boolean).join('\n'), st.last.ok ? 'ok' : 'error');
    }
  }
  // A new device showed up while the pairing code was on screen: done.
  if (S.pairing && prev && prev.devices && st.devices && st.devices.length > prev.devices.length) {
    const added = st.devices.find(d => !prev.devices.some(p => p.id === d.id));
    S.pairing = null;
    if (added) toast(`Paired: ${added.name}`, 'ok');
  }
  if (S.edit && !st.profiles.some(p => p.id === S.edit.id)) {
    toast('This profile was deleted somewhere else.', 'error');
    closeEditor(true);
  }
  if (st.app && st.app.name) document.title = st.app.name;
  render();
}

// Countdown for the pending change, computed locally from remaining_ms.
let tickTimer = 0;
function startTicker() {
  if (tickTimer) return;
  tickTimer = setInterval(tick, 100);
  tick();
}
function tick() {
  const p = S.state && S.state.pending;
  if (!p) { clearInterval(tickTimer); tickTimer = 0; return; }
  const left = Math.max(0, S.deadline - performance.now());
  const n = $('#count');
  if (n) n.textContent = String(Math.ceil(left / 1000));
  const bar = $('#count-bar');
  if (bar) bar.style.transform = `scaleX(${p.timeout_ms ? clamp(left / p.timeout_ms, 0, 1) : 0})`;
}

// ---------------------------------------------------------------- derived data

const profileById = id => S.state.profiles.find(p => p.id === id);
const displayByKey = key => S.state.displays.find(d => d.key === key);
const favourites = () => S.state.profiles.filter(p => p.favourite).slice(0, favLimit());
const favLimit = () => (S.state.limits && S.state.limits.favourites) || 4;
const isActive = id => (S.state.active || []).includes(id);
const ROLE_NAMES = { main: 'Main monitor', second: 'Second monitor', tv: 'TV' };

function panicName() {
  const st = S.state;
  const id = st.settings && st.settings.panic_profile;
  const p = id ? profileById(id) : st.profiles.find(x => /^desk$/i.test(x.name));
  return p ? p.name : null;
}

function idEq(a, b) {
  if (!a || !b) return false;
  return a.make === b.make && a.product === b.product && a.serial === b.serial && a.name === b.name;
}

// Which connected display a profile entry means. Uses `key` when the server
// sends one, otherwise make/product/serial/name, with the port as tie-breaker.
function matchDisplay(pd, used) {
  const free = S.state.displays.filter(d => d.connected && !(used && used.has(d.key)));
  if (pd.key) return free.find(d => d.key === pd.key) || null;
  const same = free.filter(d => idEq(d.id, pd.id));
  if (same.length > 1) return same.find(d => d.id.port === pd.id.port) || same[0];
  return same[0] || null;
}

// Unique sizes from a mode list, biggest first.
function sizesOf(modes) {
  const seen = new Map();
  for (const m of modes || []) {
    const k = `${m.width}x${m.height}`;
    if (!seen.has(k)) seen.set(k, { width: m.width, height: m.height });
  }
  return [...seen.values()].sort((a, b) => (b.width * b.height - a.width * a.height) || (b.width - a.width));
}
function ratesOf(modes, w, hh) {
  return [...new Set((modes || []).filter(m => m.width === w && m.height === hh).map(m => m.refresh_mhz))].sort((a, b) => b - a);
}
// Size after rotation, for the arrangement view.
function footprint(d) {
  const m = d.mode || { width: 1920, height: 1080 };
  return d.rotation === 90 || d.rotation === 270 ? { w: m.height, h: m.width } : { w: m.width, h: m.height };
}

// ---------------------------------------------------------------- actions

const applyProfile = id => act('apply:' + id, () => api('POST', '/api/apply', { profile: id }));
const keepChange = () => S.state.pending && act('keep', () => api('POST', '/api/confirm', { id: S.state.pending.id }));
const revertChange = () => S.state.pending && act('revert', () => api('POST', '/api/revert', { id: S.state.pending.id }));
const panic = () => act('panic', () => api('POST', '/api/panic'));
const undo = () => act('undo', () => api('POST', '/api/undo'));

async function adjust(d, fields) {
  if (S.busy.has('adj:' + d.key)) {
    toast('Still applying the last change to this display.', 'info', 2500);
    invalidate('#r-disp');
    render();
    return;
  }
  const r = await act('adj:' + d.key, () => api('POST', '/api/adjust', Object.assign({ display: d.key }, fields)));
  if (!r) { invalidate('#r-disp'); invalidate('#r-arr'); render(); } // put the controls back
}

// Starting points for a new profile: [name, icon, colour, screens]. The
// screens are roles; a preset whose screens aren't here starts from the
// screens that are on now.
const PRESETS = [
  ['Desk', 'desk', '#ff6f91', ['main', 'second']],
  ['Gaming', 'controller', '#b48cff', ['main']],
  ['Work', 'keyboard', '#7cc4ff', ['main', 'second']],
  ['Streaming', 'camera', '#e58fe0', ['main', 'second']],
  ['Music', 'headphones', '#5fd4b4', ['main']],
  ['Reading', 'book', '#9be07a', ['second']],
  ['TV', 'tv', '#7cc4ff', ['tv']],
  ['Living room', 'sofa', '#ff9e6d', ['tv']],
  ['Bedroom', 'bed', '#8f9dff', ['tv']],
  ['Movie night', 'popcorn', '#ffd36e', ['tv']],
  ['Desk and TV', 'desktv', '#5fd4b4', ['main', 'second', 'tv']],
  ['Night', 'moon', '#8f9dff', ['main']],
];

const LAYOUTS = [['now', 'Like now'], ['right', 'Side by side, main left'], ['left', 'Side by side, main right'], ['above', 'Stacked, main at the bottom'], ['below', 'Stacked, main on top']];

async function newProfile() {
  const displays = S.state.displays.filter(d => d.connected);
  const onNow = displays.filter(d => d.enabled).map(d => d.key);
  const mainNow = (displays.find(d => d.enabled && d.primary) || displays[0] || {}).key;
  const w = { name: '', typed: false, preset: -1, icon: 'monitor', color: '', on: [...onNow], main: mainNow, layout: 'now' };
  const uniqueName = n => {
    const taken = new Set(S.state.profiles.map(p => p.name.toLowerCase()));
    let out = n;
    for (let i = 2; taken.has(out.toLowerCase()); i++) out = `${n} ${i}`;
    return out;
  };
  const pick = i => {
    w.preset = i;
    if (i < 0) {
      Object.assign(w, { icon: 'monitor', color: '', on: [...onNow], main: mainNow, layout: 'now' });
      if (!w.typed) w.name = '';
      return;
    }
    const [name, icon, color, roles] = PRESETS[i];
    const have = displays.filter(d => roles.includes(d.role));
    w.icon = icon;
    w.color = color;
    w.on = have.length ? have.map(d => d.key) : [...onNow];
    const first = roles.map(r => have.find(d => d.role === r)).find(Boolean);
    w.main = first ? first.key : mainNow;
    w.layout = 'now';
    if (!w.typed) w.name = uniqueName(name);
  };

  const create = async close => {
    const name = w.name.trim();
    if (!name) { toast('Give the profile a name.', 'error'); return; }
    if (!w.on.length && displays.length) { toast('Pick at least one screen that stays on.', 'error'); return; }
    if (!displays.length) { toast('No displays found.', 'error'); return; }
    close();
    const r = await act('new', () => api('POST', '/api/profiles', {
      name, from_current: true, plan: { on: w.on, main: w.main, layout: w.layout, icon: w.icon, color: w.color },
    }));
    if (r && r.id) {
      // The new profile arrives over the event stream; open it once it's there.
      const tryOpen = n => profileById(r.id) ? openEditor(r.id) : n > 0 && setTimeout(() => tryOpen(n - 1), 150);
      tryOpen(20);
    } else if (r) toast(r.message || `Added "${name}".`, 'ok');
  };

  modal(close => {
    const body = h('div', { class: 'new-prof' });
    const draw = () => {
      const focus = document.activeElement && body.contains(document.activeElement) ? document.activeElement.dataset.f : null;
      const tile = (i, icon, color, label) => h('button', {
        class: 'preset', type: 'button', 'aria-pressed': w.preset === i ? 'true' : 'false', 'data-f': 'np-p' + i,
        onclick: () => { pick(i); draw(); },
      }, pxIcon(icon, color || '#ff6f91', 24), h('span', null, label));
      const several = w.on.length > 1;
      body.replaceChildren(
        h('div', { class: 'presets', role: 'group', 'aria-label': 'Start from' },
          tile(-1, 'monitor', '', 'Current setup'), PRESETS.map(([n, ic, c], i) => tile(i, ic, c, n))),
        field('Name', h('input', {
          class: 'input', id: 'np-name', 'data-f': 'np-name', value: w.name, maxlength: 40, autocomplete: 'off', placeholder: 'What to call it',
          oninput: ev => { w.name = ev.target.value; w.typed = w.name !== ''; },
          onkeydown: ev => { if (ev.key === 'Enter') { ev.preventDefault(); create(close); } },
        }), 'np-name'),
        h('div', { class: 'field' }, h('span', { class: 'label' }, 'Screens that are on'),
          displays.map(d => switchRow(d.label, [d.role && ROLE_NAMES[d.role], d.enabled ? 'on now' : 'off now'].filter(Boolean).join(' · '), w.on.includes(d.key), ev => {
            w.on = displays.filter(x => x.key === d.key ? ev.target.checked : w.on.includes(x.key)).map(x => x.key);
            if (!w.on.includes(w.main)) w.main = w.on[0];
            draw();
          }, { f: 'np-d-' + d.key }))),
        several ? h('div', { class: 'fields' },
          field('Main screen', h('select', { class: 'select', id: 'np-main', 'data-f': 'np-main', onchange: ev => { w.main = ev.target.value; } },
            displays.filter(d => w.on.includes(d.key)).map(d => h('option', { value: d.key, selected: d.key === w.main }, d.label))), 'np-main'),
          field('Layout', h('select', { class: 'select', id: 'np-layout', 'data-f': 'np-layout', onchange: ev => { w.layout = ev.target.value; } },
            LAYOUTS.map(([v, l]) => h('option', { value: v, selected: v === w.layout }, l))), 'np-layout')) : '');
      if (focus) { const el = [...body.querySelectorAll('[data-f]')].find(x => x.dataset.f === focus); if (el) el.focus(); }
    };
    draw();
    return [
      h('h2', null, 'New profile'),
      h('p', { class: 'note' }, 'Pick a starting point. This doesn\'t switch anything yet; resolution, rotation, sound and the rest can be set in the next step.'),
      body,
      h('div', { class: 'modal-actions' },
        h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Cancel'),
        h('button', { class: 'btn primary', type: 'button', onclick: () => create(close) }, 'Create')),
    ];
  });
}

async function deleteProfile(p) {
  const ok = await confirmBox(`Delete "${p.name}"?`, 'This removes the profile. It does not change your displays.', 'Delete', true);
  if (!ok) return;
  const r = await act('del:' + p.id, () => api('DELETE', `/api/profiles/${enc(p.id)}`), `Deleted "${p.name}".`);
  if (r && S.edit && S.edit.id === p.id) closeEditor(true);
}

async function previewProfile(p) {
  const r = await act('prev:' + p.id, () => api('POST', '/api/preview', { profile: p.id }));
  if (!r) return;
  const lines = r.lines && r.lines.length ? r.lines.join('\n') : 'Nothing would change.';
  modal(close => [
    h('h2', null, `What "${p.name}" would do`),
    h('pre', { class: 'preview' }, lines),
    h('div', { class: 'modal-actions' },
      h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Close'),
      h('button', { class: 'btn primary', type: 'button', autofocus: true, onclick: () => { close(); applyProfile(p.id); } }, 'Switch now')),
  ]);
}

async function toggleFavourite(p) {
  if (!p.favourite && favourites().length >= favLimit()) {
    toast(`You can have ${favLimit()} favourites. Unstar one first.`, 'error');
    return;
  }
  const next = clone(p);
  next.favourite = !p.favourite;
  await act('fav:' + p.id, () => api('PUT', `/api/profiles/${enc(p.id)}`, next));
}

function profileMenu(p) {
  const item = (label, fn, cls = '') => h('button', { class: 'btn ' + cls, type: 'button', onclick: fn }, label);
  modal(close => [
    h('div', { class: 'row' }, iconTile(p), h('h2', null, p.name)),
    h('div', { class: 'sheet-list' },
      item('Edit', () => { close(); openEditor(p.id); }),
      item('Preview what it changes', () => { close(); previewProfile(p); }),
      item(p.favourite ? 'Remove from favourites' : 'Add to favourites', () => { close(); toggleFavourite(p); }),
      item('Duplicate', () => { close(); act('dup:' + p.id, () => api('POST', `/api/profiles/${enc(p.id)}/duplicate`), `Copied "${p.name}".`); }),
      item('Update from current setup', async () => {
        close();
        const ok = await confirmBox(`Update "${p.name}"?`, 'Its display settings will be replaced with what your displays are set to right now.', 'Update');
        if (ok) act('upd:' + p.id, () => api('POST', `/api/profiles/${enc(p.id)}/update-from-current`), `Updated "${p.name}".`);
      }),
      item('Delete', () => { close(); deleteProfile(p); }, 'danger')),
    h('div', { class: 'modal-actions' }, h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Close')),
  ]);
}

async function sendOrder(ids) {
  S.state.profiles.sort((a, b) => ids.indexOf(a.id) - ids.indexOf(b.id));
  render();
  const r = await act('order', () => api('POST', '/api/profiles/order', { ids }));
  if (!r) { invalidate('#r-profiles'); refetchState(); }
}

function moveProfile(id, delta) {
  const ids = S.state.profiles.map(p => p.id);
  const i = ids.indexOf(id), j = i + delta;
  if (i < 0 || j < 0 || j >= ids.length) return;
  ids.splice(j, 0, ids.splice(i, 1)[0]);
  sendOrder(ids);
}

// ---------------------------------------------------------------- regions

// Rebuilds a region only when `deps` changed. While the user is typing or has
// a select open inside it, the update waits until focus leaves.
function region(el, deps, build, force) {
  if (!el) return;
  const key = JSON.stringify(deps);
  if (!force && el._key === key) return;
  const active = document.activeElement;
  const inside = active && el.contains(active) && active !== el;
  if (!force && inside && isEditingNow(active)) { S.deferred = true; return; }
  el._key = key;
  const focusKey = inside && active.dataset ? active.dataset.f : null;
  const scrolls = [...el.querySelectorAll('[data-scroll]')].map(s => [s.dataset.scroll, s.scrollTop]);
  const nodes = [build()].flat(Infinity).filter(Boolean);
  el.replaceChildren(...nodes);
  el.hidden = !nodes.length;
  for (const [k, top] of scrolls) {
    const s = el.querySelector(`[data-scroll="${k}"]`);
    if (s) s.scrollTop = top;
  }
  const want = focusKey || (document.activeElement === document.body ? el._lostFocus : null);
  el._lostFocus = null;
  if (want) {
    const f = [...el.querySelectorAll('[data-f]')].find(x => x.dataset.f === want);
    if (f && !f.disabled) f.focus({ preventScroll: true });
    else el._lostFocus = want; // try again on the next rebuild
  }
}
function invalidate(sel) { const el = $(sel); if (el) el._key = null; }

// A focused <select> only blocks updates while its list is probably open:
// from a press on it until it changes, loses focus, or 15 seconds pass.
const selectOpen = { el: null, at: 0 };
document.addEventListener('pointerdown', e => {
  const t = e.target;
  if (t && t.tagName === 'SELECT') { selectOpen.el = t; selectOpen.at = Date.now(); }
}, true);
document.addEventListener('change', () => { selectOpen.el = null; }, true);
document.addEventListener('focusout', e => { if (e.target === selectOpen.el) selectOpen.el = null; }, true);
function isEditingNow(t) {
  if (t.tagName === 'SELECT') return selectOpen.el === t && Date.now() - selectOpen.at < 15000;
  return isTypingTarget(t);
}

document.addEventListener('focusout', () => {
  if (S.deferred) setTimeout(() => { if (!S.deferred) return; S.deferred = false; render(); }, 0);
});

const busyList = () => [...S.busy].sort();

function ensureShell() {
  if ($('#shell')) return;
  $('#app').replaceChildren(h('div', { id: 'shell' },
    // The logo stays outside the region so re-renders don't fetch it again.
    h('header', { class: 'topbar' },
      h('img', { class: 'logo', src: '/icon-192.png', alt: '', width: 28, height: 28, onerror: e => { e.target.hidden = true; } }),
      h('div', { id: 'r-top', class: 'topbar-in' })),
    h('div', { id: 'r-banner', class: 'banner-wrap' }),
    h('main', { id: 'main', class: 'grid' },
      h('section', { id: 'r-setup', 'aria-label': 'Check your displays' }),
      h('section', { id: 'r-arr', 'aria-label': 'Arrangement' }),
      h('div', { class: 'cols' }, h('div', { class: 'col col-left' },
        h('section', { id: 'r-current', 'aria-label': 'Current setup' }),
        h('section', { id: 'r-favs', 'aria-label': 'Favourites' }),
        h('section', { id: 'r-profiles', 'aria-label': 'Profiles' }),
        h('section', { id: 'r-hist', 'aria-label': 'Recent changes' })),
      h('div', { class: 'col col-right' },
        h('section', { id: 'r-disp', 'aria-label': 'Displays' }),
        h('section', { id: 'r-editor' }))),
      h('section', { id: 'r-settings', 'aria-label': 'Settings' }),
      h('footer', { id: 'r-footer', class: 'footer' }))));
  const arr = $('#r-arr');
  if ('ResizeObserver' in window) {
    new ResizeObserver(() => {
      const w = Math.round(arr.clientWidth);
      if (w && w !== S.arrW) { S.arrW = w; renderArrangement(); }
    }).observe(arr);
  }
}

function render() {
  if (!S.state) return;
  ensureShell();
  const st = S.state;
  $('#shell').classList.toggle('has-banner', !!st.pending);
  $('#main').classList.toggle('editing', !!S.edit);
  // The phone editor is a full screen sheet: keep focus out of the page behind it.
  const sheet = !!S.edit && S.layout === 'phone';
  document.body.classList.toggle('locked', sheet);
  ['.topbar', '#r-setup', '.col-left', '#r-disp', '#r-settings', '#r-footer'].forEach(sel => { const el = $(sel); if (el) el.inert = sheet; });
  // Follow the primary display until the user picks one themselves.
  if (!S.selByUser || !S.sel || !displayByKey(S.sel)) {
    const d = st.displays.find(x => x.connected && x.enabled && x.primary) || st.displays.find(x => x.connected) || st.displays[0];
    S.sel = d ? d.key : null;
  }
  renderTop();
  renderBanner();
  renderSetup();
  renderCurrent();
  renderFavs();
  renderProfiles();
  renderArrangement();
  renderDisplays();
  renderEditor();
  renderHistory();
  renderSettings();
  renderFooter();
}

// ---- top bar

function renderTop() {
  const st = S.state;
  region($('#r-top'), [st.app, S.conn, panicName(), S.layout, S.busy.has('panic')], () => [
    h('div', { class: 'brand' }, h('strong', null, st.app.name),
      st.app.demo ? h('span', { class: 'chip', title: 'Fake displays, nothing really changes' }, 'Demo') : null),
    S.conn ? null : h('span', { class: 'pill warn', role: 'status' }, 'Reconnecting...'),
    h('span', { class: 'spacer' }),
    h('button', { class: 'btn ghost small' + (S.busy.has('panic') ? ' busy' : ''), type: 'button', onclick: panic,
      title: 'Switch straight to the emergency profile, without the countdown' }, panicName() ? `Back to ${panicName()}` : 'Emergency switch'),
    S.layout === 'desktop' ? h('button', { class: 'btn ghost small icon', type: 'button', 'aria-label': 'Keyboard shortcuts', title: 'Keyboard shortcuts (?)', onclick: showHelp }, '?') : null,
  ]);
}

// ---- safe-apply banner

function renderBanner() {
  const p = S.state.pending;
  region($('#r-banner'), [p && p.id, p && p.what, busyList()], () => {
    if (!p) return null;
    return h('div', { class: 'banner', role: 'region', 'aria-label': 'Keep this setup?' },
      h('p', { class: 'sr', role: 'alert' }, `Keep this setup? ${p.what}. It goes back by itself in ${Math.ceil(p.remaining_ms / 1000)} seconds. Enter keeps it, Escape goes back.`),
      h('div', { class: 'banner-in' },
        h('div', { class: 'count', id: 'count', 'aria-hidden': 'true' }, String(Math.ceil(p.remaining_ms / 1000))),
        h('div', { class: 'btxt' },
          h('strong', { id: 'keep-title' }, 'Keep this setup?'),
          h('span', { class: 'what', id: 'keep-what' }, p.what),
          h('span', { class: 'note' }, 'It goes back by itself when the time runs out.')),
        h('div', { class: 'bact' },
          h('button', { class: 'btn primary big' + (S.busy.has('keep') ? ' busy' : ''), type: 'button', onclick: keepChange }, 'Keep'),
          h('button', { class: 'btn big' + (S.busy.has('revert') ? ' busy' : ''), type: 'button', onclick: revertChange }, 'Go back now'))),
      h('div', { class: 'bar' }, h('i', { id: 'count-bar' })));
  });
  document.documentElement.style.setProperty('--banner-h', ($('#r-banner').offsetHeight || 0) + 'px');
  tick();
}

// ---- first-run setup

function renderSetup() {
  const setup = S.state.setup;
  const sk = setup ? JSON.stringify(setup.roles) : null;
  if (!setup) S.setupDraft = null;
  else if (!S.setupDraft || S.setupDraft.key !== sk) {
    const roles = {};
    setup.roles.forEach(r => { roles[r.role] = r.display_key || null; });
    S.setupDraft = { key: sk, roles };
  }
  const connected = S.state.displays.filter(d => d.connected);
  region($('#r-setup'), [setup, S.setupDraft && S.setupDraft.roles, connected.map(d => [d.key, d.label, d.tech]), busyList()], () => {
    if (!setup) return null;
    return h('div', { class: 'card setup-card' },
      h('h2', null, 'Check your displays'),
      h('p', { class: 'muted' }, 'The PC\'s best guess at which display is which. Fix anything that\'s wrong; new profiles and rules use these roles.'),
      h('div', { class: 'setup-roles' }, setup.roles.map(r => h('div', { class: 'setup-role' },
        h('label', { for: 'role-' + r.role }, h('strong', null, r.title || ROLE_NAMES[r.role] || r.role)),
        h('select', {
          class: 'select', id: 'role-' + r.role, 'data-f': 'role-' + r.role,
          onchange: e => { S.setupDraft.roles[r.role] = e.target.value || null; },
        },
          connected.map(d => h('option', { value: d.key, selected: S.setupDraft.roles[r.role] === d.key }, d.label + (d.tech ? ` (${d.tech})` : ''))),
          h('option', { value: '', selected: !S.setupDraft.roles[r.role] }, 'None / not connected')),
        r.reason ? h('p', { class: 'why' }, r.reason) : null))),
      h('div', { class: 'row wrap' },
        h('button', {
          class: 'btn primary' + (S.busy.has('setup') ? ' busy' : ''), type: 'button',
          onclick: () => act('setup', () => api('POST', '/api/setup', { roles: Object.assign({ main: null, second: null, tv: null }, S.setupDraft.roles) })),
        }, 'Looks right'),
        h('button', {
          class: 'btn' + (S.busy.has('rescan') ? ' busy' : ''), type: 'button',
          onclick: () => act('rescan', () => api('POST', '/api/setup/rescan'), 'Checked the displays again.'),
        }, 'Look again')),
      h('p', { class: 'note', style: 'margin-top:10px' }, 'The TV only shows up when it\'s switched on and plugged in. Turn it on, then press Look again.'));
  });
}

// ---- current setup

function renderCurrent() {
  const st = S.state;
  const active = st.profiles.filter(p => isActive(p.id));
  const on = st.displays.filter(d => d.connected && d.enabled);
  region($('#r-current'), [active.map(p => [p.name, p.icon, p.color]), on.map(d => [d.label, d.mode, d.primary]), st.icons], () => {
    const p = active[0];
    return h('div', { class: 'card current' },
      p ? iconTile(p, 36) : h('span', { class: 'px-tile' }, pxIcon('', 'var(--text-3)', 36)),
      h('div', { style: 'min-width:0' },
        h('div', { class: 'now' }, 'Now'),
        h('div', { class: 'name' }, active.length ? active.map(x => x.name).join(', ') : 'Custom setup'),
        h('ul', null, on.length
          ? on.map(d => h('li', null, `${d.label}${d.mode ? ' · ' + sizeLabel(d.mode.width, d.mode.height) + ' · ' + hz(d.mode.refresh_mhz) + ' Hz' : ''}${d.primary && on.length > 1 ? ' · primary' : ''}`))
          : h('li', null, 'No displays are on.'))));
  });
}

// ---- favourites

function renderFavs() {
  const favs = favourites();
  const desk = S.layout === 'desktop';
  region($('#r-favs'), [favs.map(p => [p.id, p.name, p.icon, p.color, isActive(p.id)]), busyList(), desk, S.state.icons], () => {
    if (!favs.length) return null;
    return h('div', { class: 'favs' }, favs.map((p, i) => {
      const busy = S.busy.has('apply:' + p.id);
      return h('button', {
        class: 'fav' + (isActive(p.id) ? ' on' : '') + (busy ? ' busy' : ''), type: 'button', 'data-f': 'fav-' + p.id,
        'aria-current': isActive(p.id) ? 'true' : null, 'aria-busy': busy ? 'true' : null,
        onclick: () => applyProfile(p.id),
      },
        pxIcon(p.icon, p.color, 36),
        h('span', { class: 'fname' }, p.name),
        h('span', { class: 'corner' },
          busy ? h('span', { class: 'spin' }) : null,
          isActive(p.id) ? tickSvg() : null,
          desk ? h('span', { class: 'kbd', 'aria-hidden': 'true' }, String(i + 1)) : null));
    }));
  });
}

// ---- profile list

function profileSub(p) {
  return profileScreens(p) + (p.hotkey ? ` · ${p.hotkey}` : '');
}

function profileScreens(p) {
  const st = S.state;
  const names = (p.displays || []).filter(d => d.enabled !== false).map(d => d.label);
  if (p.partial) return names.length ? `Only changes ${names.join(', ')}` : 'Only changes some settings';
  const on = (p.displays || []).filter(d => d.enabled === true).map(d => d.label);
  let s = on.length ? on.join(' + ') : 'All displays off';
  if (p.audio && st.audio && st.audio.available) s += ' · ' + (p.audio.id === 'auto' ? 'its own sound' : p.audio.name);
  if (p.audio_in && st.audio && st.audio.available) s += ' · ' + p.audio_in.name;
  return s;
}

function renderProfiles() {
  const st = S.state;
  if (S.dragging) return;
  region($('#r-profiles'), [st.profiles, st.active, busyList(), st.icons], () => [
    h('div', { class: 'sec-head' },
      h('h2', null, 'Profiles'),
      h('button', { class: 'btn small' + (S.busy.has('new') ? ' busy' : ''), type: 'button', onclick: newProfile }, 'New profile')),
    h('div', { class: 'card', style: 'padding:6px' },
      st.profiles.length ? h('ul', { class: 'plist', id: 'plist' }, st.profiles.map(p => profileRow(p)))
        : h('p', { class: 'muted', style: 'padding:12px' }, 'No profiles yet. Set your displays up the way you like, then press New profile to save that setup.')),
  ]);
}

function profileRow(p) {
  const busy = S.busy.has('apply:' + p.id);
  const missing = p.missing || [];
  return h('li', { class: 'prow', 'data-id': p.id },
    h('button', {
      class: 'handle', type: 'button', 'data-f': 'h-' + p.id, 'aria-label': `Move ${p.name}. Drag, or use the arrow keys`,
      onpointerdown: e => startRowDrag(e, p.id),
      onkeydown: e => {
        if (e.key === 'ArrowUp' || e.key === 'ArrowDown') { e.preventDefault(); moveProfile(p.id, e.key === 'ArrowUp' ? -1 : 1); }
      },
    }, gripSvg()),
    h('button', { class: 'pmain', type: 'button', 'data-f': 'p-' + p.id, onclick: () => applyProfile(p.id), 'aria-busy': busy ? 'true' : null },
      iconTile(p),
      h('span', { class: 'ptxt' },
        h('span', { class: 'pname' }, p.name, isActive(p.id) ? tickSvg() : null, isActive(p.id) ? h('span', { class: 'sr' }, '(current)') : null),
        h('span', { class: 'psub' }, profileSub(p)),
        missing.length ? h('span', { class: 'pwarn' }, `Not connected: ${missing.join(', ')}`) : null),
      busy ? h('span', { class: 'busy-dot' }, h('span', { class: 'spin' })) : null),
    h('button', {
      class: 'btn ghost icon star' + (p.favourite ? ' on' : ''), type: 'button', 'data-f': 's-' + p.id,
      'aria-label': p.favourite ? `Remove ${p.name} from favourites` : `Add ${p.name} to favourites`, 'aria-pressed': p.favourite ? 'true' : 'false',
      onclick: () => toggleFavourite(p),
    }, starSvg(p.favourite)),
    h('button', { class: 'btn ghost icon', type: 'button', 'aria-label': `More for ${p.name}`, onclick: () => profileMenu(p) }, dotsSvg()));
}

// Drag a row by its handle; rows swap as the pointer passes their middle.
function startRowDrag(e, id) {
  if (e.button !== 0 && e.pointerType === 'mouse') return;
  const handle = e.currentTarget;
  const row = handle.closest('.prow');
  const list = row.parentElement;
  const before = [...list.children].map(r => r.dataset.id).join();
  handle.setPointerCapture(e.pointerId);
  S.dragging = true;
  row.classList.add('dragging');
  e.preventDefault();
  // The neighbours move, never the dragged row itself: moving it in the DOM
  // would drop the pointer capture.
  const move = ev => {
    const y = ev.clientY;
    for (let prev = row.previousElementSibling; prev; prev = row.previousElementSibling) {
      const r = prev.getBoundingClientRect();
      if (y >= r.top + r.height / 2) break;
      list.insertBefore(prev, row.nextElementSibling);
    }
    for (let next = row.nextElementSibling; next; next = row.nextElementSibling) {
      const r = next.getBoundingClientRect();
      if (y <= r.top + r.height / 2) break;
      list.insertBefore(next, row);
    }
  };
  let finished = false;
  const up = () => {
    if (finished) return;
    finished = true;
    handle.removeEventListener('pointermove', move);
    handle.removeEventListener('pointerup', up);
    handle.removeEventListener('pointercancel', up);
    handle.removeEventListener('lostpointercapture', up);
    row.classList.remove('dragging');
    S.dragging = false;
    const ids = [...list.children].map(r => r.dataset.id);
    if (ids.join() !== before) sendOrder(ids); else render();
  };
  handle.addEventListener('pointermove', move);
  handle.addEventListener('pointerup', up);
  handle.addEventListener('pointercancel', up);
  handle.addEventListener('lostpointercapture', up);
}

// ---- display adjustments

const ROTATIONS = [[0, 'Landscape'], [90, 'Portrait (90°)'], [180, 'Landscape, flipped (180°)'], [270, 'Portrait, flipped (270°)']];

function displaySummary(d) {
  if (!d.connected) return 'Not connected';
  if (!d.enabled) return 'Off';
  const bits = [];
  if (d.mode) bits.push(sizeLabel(d.mode.width, d.mode.height), hz(d.mode.refresh_mhz) + ' Hz');
  if (d.tech) bits.push(d.tech);
  return bits.join(' · ');
}

function switchRow(label, note, checked, onchange, opts = {}) {
  return h('label', { class: 'switch-row' },
    h('span', { class: 'txt' }, h('span', null, label), note ? h('p', { class: 'note' }, note) : null),
    switchEl({ checked: !!checked, disabled: opts.disabled, 'data-f': opts.f, onchange }));
}

// Toggle switch: a real checkbox (role=switch) plus a knob drawn next to it.
function switchEl(props) {
  return h('span', { class: 'switch' }, h('input', Object.assign({ type: 'checkbox', role: 'switch' }, props)), h('i', { class: 'knob', 'aria-hidden': 'true' }));
}

function field(label, control, id) {
  return h('div', { class: 'field' }, h('label', { for: id }, label), control);
}

function displayCard(d) {
  const busy = S.busy.has('adj:' + d.key);
  const off = !d.connected || !d.enabled;
  const role = d.role && ROLE_NAMES[d.role];
  const head = h('div', { class: 'dhead' },
    h('div', { class: 'dt' },
      h('h3', null, d.label,
        d.primary && d.enabled ? h('span', { class: 'chip accent' }, 'Primary') : null,
        busy ? h('span', { class: 'chip' }, 'Applying...') : null),
      h('p', { class: 'note' }, [role, displaySummary(d)].filter(Boolean).join(' · '))),
    d.connected ? switchEl({
      checked: d.enabled, 'aria-disabled': busy ? 'true' : null, 'data-f': 'on-' + d.key,
      'aria-label': `${d.label} on`, onchange: e => adjust(d, { enabled: e.target.checked }),
    }) : null);
  if (off) {
    return h('article', { class: 'card dcard off' + (d.connected ? '' : ' gone') }, head,
      d.connected ? null : h('p', { class: 'note', style: 'margin-top:8px' }, 'Plug it in or switch it on to change it here.'));
  }
  const cur = d.mode;
  const pref = d.preferred;
  const sizes = sizesOf(d.modes);
  if (cur && !sizes.some(s => s.width === cur.width && s.height === cur.height)) sizes.unshift({ width: cur.width, height: cur.height });
  const rates = cur ? ratesOf(d.modes, cur.width, cur.height) : [];
  if (cur && !rates.includes(cur.refresh_mhz)) rates.unshift(cur.refresh_mhz);
  const id = s => `${s}-${d.key}`;
  const fields = [];
  if (sizes.length) {
    fields.push(field('Resolution', h('select', {
      class: 'select', id: id('res'), 'data-f': id('res'), 'aria-disabled': busy ? 'true' : null,
      onchange: e => {
        const [w, hh] = e.target.value.split('x').map(Number);
        const avail = ratesOf(d.modes, w, hh);
        const keep = cur && avail.includes(cur.refresh_mhz) ? cur.refresh_mhz : (avail[0] || (cur && cur.refresh_mhz));
        adjust(d, { width: w, height: hh, refresh_mhz: keep });
      },
    }, sizes.map(s => h('option', { value: `${s.width}x${s.height}`, selected: cur && s.width === cur.width && s.height === cur.height },
      sizeLabel(s.width, s.height) + (pref && pref.width === s.width && pref.height === s.height ? ' (native)' : '')))), id('res')));
  }
  if (rates.length) {
    fields.push(field('Refresh rate', h('select', {
      class: 'select', id: id('hz'), 'data-f': id('hz'), 'aria-disabled': busy ? 'true' : null,
      onchange: e => adjust(d, { width: cur.width, height: cur.height, refresh_mhz: Number(e.target.value) }),
    }, rates.map(r => h('option', { value: r, selected: cur && r === cur.refresh_mhz }, hz(r) + ' Hz'))), id('hz')));
  }
  if (d.scales && d.scales.length) {
    const scales = d.scales.includes(d.scale) || d.scale === null ? d.scales : [...d.scales, d.scale].sort((a, b) => a - b);
    fields.push(field('Scaling', h('select', {
      class: 'select', id: id('scale'), 'data-f': id('scale'), 'aria-disabled': busy ? 'true' : null,
      onchange: e => adjust(d, { scale: Number(e.target.value) }),
    }, d.scale === null ? h('option', { value: '', selected: true, disabled: true }, 'Unknown') : null,
    scales.map(s => h('option', { value: s, selected: s === d.scale }, s + '%'))), id('scale')));
  }
  fields.push(field('Rotation', h('select', {
    class: 'select', id: id('rot'), 'data-f': id('rot'), 'aria-disabled': busy ? 'true' : null,
    onchange: e => adjust(d, { rotation: Number(e.target.value) }),
  }, ROTATIONS.map(([v, l]) => h('option', { value: v, selected: v === d.rotation }, l))), id('rot')));

  return h('article', { class: 'card dcard' }, head,
    sizes.length ? null : h('p', { class: 'note', style: 'margin-bottom:12px' }, 'This display didn\'t report its modes.'),
    h('div', { class: 'fields' }, fields),
    d.hdr !== null && d.hdr !== undefined ? h('div', { style: 'margin-top:8px' },
      switchRow('HDR', null, d.hdr, e => adjust(d, { hdr: e.target.checked }), { f: id('hdr') })) : null,
    h('div', { class: 'dfoot' },
      d.primary ? h('span', { class: 'note' }, 'This is the primary display (taskbar and new windows open here).')
        : h('button', { class: 'btn small', type: 'button', 'aria-disabled': busy ? 'true' : null, 'data-f': id('prim'), onclick: () => adjust(d, { primary: true }) }, 'Make primary'),
      h('button', { class: 'btn small', type: 'button', 'aria-disabled': busy ? 'true' : null, 'data-f': id('turn'), title: 'Turn the picture a quarter turn', onclick: () => adjust(d, { rotation: ((d.rotation || 0) + 90) % 360 }) }, 'Turn 90°')));
}

function renderDisplays() {
  const st = S.state;
  const desk = S.layout === 'desktop';
  const shown = desk ? st.displays.filter(d => d.key === S.sel) : st.displays;
  region($('#r-disp'), [shown, busyList(), desk, st.displays.length], () => {
    if (!st.displays.length) return h('p', { class: 'card muted' }, 'No displays found.');
    return [
      h('div', { class: 'sec-head' }, h('h2', null, desk ? 'Selected display' : 'Displays')),
      h('div', { class: 'dcards' }, shown.map(displayCard)),
    ];
  });
}

// ---- arrangement (desktop)

function arrangementGeometry() {
  const on = S.state.displays.filter(d => d.connected && d.enabled && d.mode);
  const items = on.map(d => Object.assign({ key: d.key, x: d.x, y: d.y }, footprint(d)));
  if (!items.length) return { items, scale: 1, minX: 0, minY: 0, pad: 24, height: 120, offX: 0 };
  const minX = Math.min(...items.map(i => i.x)), minY = Math.min(...items.map(i => i.y));
  const maxX = Math.max(...items.map(i => i.x + i.w)), maxY = Math.max(...items.map(i => i.y + i.h));
  const pad = 28;
  const width = Math.max(300, (S.arrW || 900) - 34);
  const maxH = clamp(Math.round(window.innerHeight * 0.3), 170, 300);
  const scale = Math.min((width - 2 * pad) / (maxX - minX), (maxH - 2 * pad) / (maxY - minY));
  const height = Math.round((maxY - minY) * scale + 2 * pad);
  const offX = Math.round((width - (maxX - minX) * scale) / 2);
  return { items, scale, minX, minY, pad, height, offX };
}

function renderArrangement() {
  if (!S.state || S.dragging) return;
  if (S.layout !== 'desktop') { region($('#r-arr'), ['none'], () => null); return; }
  const st = S.state;
  const geo = arrangementGeometry();
  const rest = st.displays.filter(d => !(d.connected && d.enabled && d.mode));
  region($('#r-arr'), [geo, rest.map(d => [d.key, d.label, d.connected]), S.sel,
    st.displays.map(d => [d.label, d.mode, d.primary, d.rotation])], () => {
    const toPx = it => ({
      left: Math.round(geo.offX + (it.x - geo.minX) * geo.scale) + 2,
      top: Math.round(geo.pad + (it.y - geo.minY) * geo.scale) + 2,
      width: Math.max(24, Math.round(it.w * geo.scale) - 4),
      height: Math.max(24, Math.round(it.h * geo.scale) - 4),
    });
    const stage = h('div', { class: 'arr-stage', style: `height:${geo.height}px` });
    geo.items.forEach(it => {
      const d = displayByKey(it.key);
      const p = toPx(it);
      const el = h('div', {
        class: 'mon' + (d.key === S.sel ? ' sel' : ''), role: 'button', tabindex: 0, 'data-f': 'mon-' + d.key,
        'aria-label': `${d.label}, ${modeLabel(d.mode)}${d.primary ? ', primary' : ''}`,
        'aria-pressed': d.key === S.sel ? 'true' : 'false',
        style: `left:${p.left}px;top:${p.top}px;width:${p.width}px;height:${p.height}px`,
        onpointerdown: e => startMonDrag(e, it, geo, toPx),
        onkeydown: e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); selectDisplay(d.key); } },
      },
        h('span', { class: 'mname' }, d.label),
        p.height > 56 ? h('span', { class: 'mspec' }, sizeLabel(d.mode.width, d.mode.height)) : null,
        p.height > 72 ? h('span', { class: 'mspec' }, hz(d.mode.refresh_mhz) + ' Hz' + (d.rotation ? ` · ${d.rotation}°` : '')) : null,
        d.primary && p.height > 92 ? h('span', { class: 'chip accent' }, 'Primary') : null);
      stage.append(el);
    });
    return h('div', { class: 'card arr-card' },
      h('div', { class: 'row' }, h('h2', { style: 'flex:1' }, 'Arrangement'),
        h('span', { class: 'note' }, geo.items.length > 1 ? 'Click a display to change it. Drag to move it.' : 'Click a display to change it.')),
      geo.items.length ? stage : h('p', { class: 'muted', style: 'margin:12px 0' }, 'No displays are on.'),
      rest.length ? h('div', { class: 'off-strip' },
        h('span', { class: 'note' }, 'Off:'),
        rest.map(d => h('button', {
          class: 'off-chip' + (d.key === S.sel ? ' sel' : ''), type: 'button', 'data-f': 'mon-' + d.key,
          onclick: () => selectDisplay(d.key),
        }, d.label, h('span', { class: 'faint small' }, d.connected ? 'off' : 'not connected')))) : null);
  });
}

function selectDisplay(key) {
  S.sel = key;
  S.selByUser = true;
  render();
}

// Moves a display rectangle; snaps it against the others; sends /api/arrange on drop.
function startMonDrag(e, it, geo, toPx) {
  if (e.button !== 0 && e.pointerType === 'mouse') return;
  const el = e.currentTarget;
  const sx = e.clientX, sy = e.clientY;
  const others = geo.items.filter(o => o.key !== it.key);
  let moved = false;
  let pos = { x: it.x, y: it.y };
  el.setPointerCapture(e.pointerId);
  const move = ev => {
    if (!others.length) return;
    if (!moved && Math.hypot(ev.clientX - sx, ev.clientY - sy) < 6) return;
    if (!moved) { moved = true; S.dragging = true; el.classList.add('dragging'); }
    const raw = { x: it.x + (ev.clientX - sx) / geo.scale, y: it.y + (ev.clientY - sy) / geo.scale, w: it.w, h: it.h };
    pos = snapRect(raw, others, 18 / geo.scale);
    const p = toPx(Object.assign({}, it, pos));
    el.style.left = p.left + 'px';
    el.style.top = p.top + 'px';
  };
  let finished = false;
  const up = () => {
    if (finished) return;
    finished = true;
    el.removeEventListener('pointermove', move);
    el.removeEventListener('pointerup', up);
    el.removeEventListener('pointercancel', up);
    el.removeEventListener('lostpointercapture', up);
    S.dragging = false;
    if (!moved) { selectDisplay(it.key); return; }
    el.classList.remove('dragging');
    if (pos.x === it.x && pos.y === it.y) { invalidate('#r-arr'); render(); return; }
    arrange(it.key, pos, geo.items);
  };
  el.addEventListener('pointermove', move);
  el.addEventListener('pointerup', up);
  el.addEventListener('pointercancel', up);
  el.addEventListener('lostpointercapture', up);
}

const overlaps = (a, b) => a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;

// Finds the spot nearest to `r` where it touches another display edge to edge
// without overlapping anything, and lines edges up when they're close.
function snapRect(r, others, thr) {
  let best = null, bestD = Infinity;
  for (const o of others) {
    const ySpan = [o.y - r.h + 1, o.y + o.h - 1], xSpan = [o.x - r.w + 1, o.x + o.w - 1];
    const cands = [
      { x: o.x + o.w, y: clamp(r.y, ...ySpan), side: 'h' },
      { x: o.x - r.w, y: clamp(r.y, ...ySpan), side: 'h' },
      { x: clamp(r.x, ...xSpan), y: o.y + o.h, side: 'v' },
      { x: clamp(r.x, ...xSpan), y: o.y - r.h, side: 'v' },
    ];
    for (const c of cands) {
      if (c.side === 'h') {
        for (const edge of [o.y, o.y + o.h - r.h, o.y + (o.h - r.h) / 2]) if (Math.abs(c.y - edge) < thr) { c.y = edge; break; }
      } else {
        for (const edge of [o.x, o.x + o.w - r.w, o.x + (o.w - r.w) / 2]) if (Math.abs(c.x - edge) < thr) { c.x = edge; break; }
      }
      const rect = { x: Math.round(c.x), y: Math.round(c.y), w: r.w, h: r.h };
      if (others.some(x => overlaps(rect, x))) continue;
      const dist = Math.hypot(rect.x - r.x, rect.y - r.y);
      if (dist < bestD) { bestD = dist; best = { x: rect.x, y: rect.y }; }
    }
  }
  return best || { x: Math.round(r.x), y: Math.round(r.y) };
}

async function arrange(key, pos, items) {
  const st = S.state;
  const placed = items.map(i => ({ display: i.key, x: i.key === key ? pos.x : i.x, y: i.key === key ? pos.y : i.y }));
  // Keep the primary display at 0,0 like Windows does.
  const prim = st.displays.find(d => d.primary && placed.some(p => p.display === d.key));
  if (prim) {
    const p0 = placed.find(p => p.display === prim.key);
    const dx = p0.x, dy = p0.y;
    placed.forEach(p => { p.x -= dx; p.y -= dy; });
  }
  placed.forEach(p => { const d = displayByKey(p.display); if (d) { d.x = p.x; d.y = p.y; } });
  render();
  const r = await act('arrange', () => api('POST', '/api/arrange', { positions: placed }));
  if (!r) refetchState();
}

async function refetchState() {
  try { setState(await api('GET', '/api/state')); } catch { /* the stream will catch up */ }
}

// ---------------------------------------------------------------- profile editor

function openEditor(id) {
  const p = profileById(id);
  if (!p) return;
  S.edit = { id, draft: clone(p), orig: JSON.stringify(p) };
  if (!S.edit.draft.displays) S.edit.draft.displays = [];
  invalidate('#r-editor');
  render();
  const ed = $('#r-editor');
  if (S.layout !== 'phone' && ed) {
    const top = ed.getBoundingClientRect().top;
    if (top < 0 || top > window.innerHeight - 120) ed.scrollIntoView({ block: 'start' });
  }
  const h2 = ed && ed.querySelector('h2');
  if (h2) h2.focus({ preventScroll: true });
}

async function closeEditor(force) {
  if (!S.edit) return;
  if (!force && JSON.stringify(S.edit.draft) !== S.edit.orig) {
    const ok = await confirmBox('Discard your changes?', `Your changes to "${S.edit.draft.name || 'this profile'}" haven't been saved.`, 'Discard', true);
    if (!ok) return;
  }
  const id = S.edit.id;
  S.edit = null;
  render();
  const row = [...document.querySelectorAll('[data-f]')].find(x => x.dataset.f === 'p-' + id);
  if (row) row.focus({ preventScroll: S.layout !== 'phone' });
}

// Change the draft. Selects and switches re-render the editor straight away
// (options depend on each other); text boxes don't, so typing isn't disturbed.
function setDraft(fn, rerender = true) {
  fn(S.edit.draft);
  if (rerender) renderEditor(true);
}

async function saveEditor(andSwitch) {
  const { id, draft } = S.edit;
  draft.name = (draft.name || '').trim();
  if (!draft.name) { toast('Give the profile a name.', 'error'); return; }
  const r = await act('save', () => api('PUT', `/api/profiles/${enc(id)}`, draft));
  if (!r) return;
  S.edit = null;
  render();
  if (andSwitch) applyProfile(id); else toast(r.message || `Saved "${draft.name}".`, 'ok');
}

function renderEditor(force) {
  const st = S.state;
  const e = S.edit;
  // The draft itself isn't a dependency: edits re-render on purpose (force),
  // so an update from the server doesn't rebuild the form under the cursor.
  region($('#r-editor'), e ? [e.id, st.displays, st.icons, st.colors, st.audio, st.you, st.settings && st.settings.hotkeys_supported,
    st.profiles.map(p => [p.id, p.favourite]), busyList(), S.layout] : null, () => e ? editorView(e) : null, force);
}

// Options for a select that may say "leave as is" (null).
function nullableSelect(f, value, options, allowNull, onchange, extra = {}) {
  const strVal = value === null || value === undefined ? '' : String(value);
  const opts = options.map(([v, l]) => h('option', { value: String(v), selected: String(v) === strVal }, l));
  if (strVal && !options.some(([v]) => String(v) === strVal)) opts.unshift(h('option', { value: strVal, selected: true }, extra.unknown ? extra.unknown(value) : strVal));
  if (allowNull || strVal === '') opts.unshift(h('option', { value: '', selected: strVal === '' }, 'Leave as is'));
  return h('select', { class: 'select', id: f, 'data-f': f, onchange: ev => onchange(ev.target.value === '' ? null : ev.target.value) }, opts);
}

function numberInput(f, value, onval, opts = {}) {
  // A text box rather than type=number: iOS number pads have no minus key,
  // and some locales type a comma for decimals.
  return h('input', {
    class: 'input', id: f, 'data-f': f, type: 'text', inputmode: opts.signed ? 'text' : 'decimal', autocomplete: 'off',
    value: value === null || value === undefined ? '' : String(value), placeholder: opts.placeholder || 'Leave as is',
    'aria-label': opts.label || null,
    oninput: ev => {
      const raw = ev.target.value.trim().replace(',', '.');
      const n = raw === '' ? null : Number(raw);
      const bad = n !== null && !Number.isFinite(n);
      ev.target.setAttribute('aria-invalid', bad ? 'true' : 'false');
      if (!bad) setDraft(dr => onval(dr, opts.decimal || n === null ? n : Math.round(n)), false);
    },
  });
}

function editorView(e) {
  const st = S.state;
  const dr = e.draft;
  const admin = !!(st.you && st.you.admin);
  const idx = st.profiles.findIndex(p => p.id === e.id);
  const otherFavs = st.profiles.filter(p => p.favourite && p.id !== e.id).length;
  const favFull = !dr.favourite && otherFavs >= favLimit();
  const colors = st.colors || [];

  const icons = Object.keys(st.icons || {});
  const general = h('div', { class: 'ed-group' },
    field('Name', h('input', {
      class: 'input', id: 'ed-name', 'data-f': 'ed-name', value: dr.name || '', maxlength: 60, autocomplete: 'off',
      oninput: ev => setDraft(d => { d.name = ev.target.value; }, false),
    }), 'ed-name'),
    h('div', { class: 'field' }, h('span', { class: 'label' }, 'Icon'),
      h('div', { class: 'icon-grid', role: 'group', 'aria-label': 'Icon' }, icons.map(name => h('button', {
        class: 'icon-pick', type: 'button', 'aria-pressed': dr.icon === name ? 'true' : 'false', 'aria-label': name, title: name, 'data-f': 'icon-' + name,
        onclick: () => setDraft(d => { d.icon = name; }),
      }, pxIcon(name, dr.color, 24))))),
    h('div', { class: 'field' }, h('span', { class: 'label' }, 'Colour'),
      h('div', { class: 'swatches' },
        colors.map(c => h('button', {
          class: 'swatch', type: 'button', style: `background:${safeColor(c)}`, 'aria-label': c, 'data-f': 'col-' + c,
          'aria-pressed': (dr.color || '').toLowerCase() === c.toLowerCase() ? 'true' : 'false',
          onclick: () => setDraft(d => { d.color = c; }),
        })),
        h('input', {
          class: 'color-in', type: 'color', 'aria-label': 'Pick any colour', title: 'Pick any colour', 'data-f': 'col-any',
          value: /^#[0-9a-f]{6}$/i.test(dr.color || '') ? dr.color : '#ff6f91',
          oninput: ev => setDraft(d => { d.color = ev.target.value; }, false),
          onchange: ev => setDraft(d => { d.color = ev.target.value; }),
        }))));

  const behaviour = h('div', { class: 'ed-group' },
    switchRow('Favourite', favFull ? `You already have ${favLimit()} favourites. Unstar one first.` : 'Shown as a big button at the top.',
      dr.favourite, ev => setDraft(d => { d.favourite = ev.target.checked; }), { disabled: favFull, f: 'ed-fav' }),
    switchRow('Ask to keep', 'Shows the "Keep this setup?" countdown after switching. When this is off, the switch applies without the countdown, so only turn it off for setups you know work.',
      dr.ask_to_keep, ev => setDraft(d => { d.ask_to_keep = ev.target.checked; }), { f: 'ed-ask' }),
    switchRow('Only change these displays', 'Leaves every display and setting you don\'t pick here alone. Handy for things like "set the monitor to 144 Hz".',
      dr.partial, ev => setDraft(d => { d.partial = ev.target.checked; }), { f: 'ed-partial' }),
    st.audio && st.audio.available ? field('Sound output', audioSelect(dr, 'audio', st.audio.devices, 'ed-audio'), 'ed-audio') : null,
    st.audio && ((st.audio.inputs || []).length || dr.audio_in) ? field('Sound input (microphone)', audioSelect(dr, 'audio_in', st.audio.inputs || [], 'ed-audio-in'), 'ed-audio-in') : null,
    runField(dr, admin),
    hotkeyField(dr, admin, st));

  const order = idx >= 0 ? h('div', { class: 'row wrap' },
    h('span', { class: 'note', style: 'flex:1' }, `Position ${idx + 1} of ${st.profiles.length} in the list`),
    h('button', { class: 'btn small', type: 'button', 'data-f': 'ed-up', disabled: idx === 0, onclick: () => moveProfile(e.id, -1) }, 'Move up'),
    h('button', { class: 'btn small', type: 'button', 'data-f': 'ed-down', disabled: idx === st.profiles.length - 1, onclick: () => moveProfile(e.id, 1) }, 'Move down')) : null;

  const saving = S.busy.has('save');
  return h('div', { class: 'editor card', role: S.layout === 'phone' ? 'dialog' : 'region', 'aria-modal': S.layout === 'phone' ? 'true' : null, 'aria-label': 'Edit profile' },
    h('div', { class: 'ed-head' },
      h('h2', { tabindex: -1 }, dr.name ? `Edit "${dr.name}"` : 'Edit profile'),
      h('button', { class: 'btn ghost small', type: 'button', onclick: () => closeEditor() }, 'Close')),
    h('div', { class: 'ed-body', 'data-scroll': 'ed' },
      general, behaviour,
      h('div', { class: 'ed-group' }, h('h3', null, 'Displays'), editorDisplays(dr)),
      order),
    h('div', { class: 'ed-foot' },
      h('button', { class: 'btn primary' + (saving ? ' busy' : ''), type: 'button', onclick: () => saveEditor(true) }, 'Save and switch'),
      h('button', { class: 'btn', type: 'button', disabled: saving, onclick: () => saveEditor(false) }, 'Save'),
      h('span', { class: 'spacer' }),
      h('button', { class: 'btn ghost', type: 'button', onclick: () => closeEditor() }, 'Cancel')));
}

// `key` is the profile field: 'audio' (output) or 'audio_in'.
function audioSelect(dr, key, devices, f) {
  const cur = dr[key] ? dr[key].id : '';
  const opts = [h('option', { value: '', selected: !cur }, "Don't change")];
  devices.forEach(a => opts.push(h('option', { value: a.id, selected: a.id === cur }, a.name)));
  if (cur && cur !== 'auto' && !devices.some(a => a.id === cur)) opts.push(h('option', { value: cur, selected: true }, `${dr[key].name || cur} (not found now)`));
  // A TV's sound device isn't in the list while the TV is off.
  if (key === 'audio' && (S.state.audio.can_follow || cur === 'auto')) opts.push(h('option', { value: 'auto', selected: cur === 'auto' }, "The main display's own speakers (works while the TV is off too)"));
  return h('select', {
    class: 'select', id: f, 'data-f': f,
    onchange: ev => setDraft(d => {
      const v = ev.target.value;
      const dev = devices.find(a => a.id === v);
      d[key] = !v ? null : v === 'auto' ? { id: 'auto', name: '' } : dev ? { id: dev.id, name: dev.name } : d[key];
    }),
  }, opts);
}

function runField(dr, admin) {
  const run = dr.run;
  if (!admin) {
    if (!run || !run.command) return null;
    return h('div', { class: 'field' }, h('span', { class: 'label' }, 'Run after switching'),
      h('div', { class: 'readonly-box' },
        h('div', { class: 'mono' }, [run.command, argsText(run.args)].filter(Boolean).join(' ')),
        h('p', { class: 'note' }, (run.enabled ? 'On. ' : 'Off. ') + 'This runs on the PC, so it can only be changed in the settings window on the PC.')));
  }
  const ensure = d => { if (!d.run) d.run = { command: '', args: '', enabled: true }; return d.run; };
  return h('div', { class: 'field' }, h('span', { class: 'label' }, 'Run after switching'),
    h('div', { class: 'stack', style: 'gap:8px' },
      h('input', {
        class: 'input mono', 'data-f': 'ed-cmd', placeholder: 'Program, for example steam', value: run ? run.command : '', autocomplete: 'off', spellcheck: 'false',
        'aria-label': 'Program to run',
        oninput: ev => setDraft(d => { ensure(d).command = ev.target.value; if (!ev.target.value && !argsText(d.run.args)) d.run = null; }, false),
      }),
      h('input', {
        class: 'input mono', 'data-f': 'ed-args', placeholder: 'Arguments (optional)', value: run ? argsText(run.args) : '', autocomplete: 'off', spellcheck: 'false',
        'aria-label': 'Arguments',
        oninput: ev => setDraft(d => { ensure(d).args = Array.isArray(d.run.args) ? splitArgs(ev.target.value) : ev.target.value; }, false),
      }),
      run ? switchRow('Run it', null, run.enabled, ev => setDraft(d => { d.run.enabled = ev.target.checked; }), { f: 'ed-run-on' }) : null));
}
// `run.args` may come as a string or a list; show it as one line either way.
function argsText(a) {
  if (Array.isArray(a)) return a.map(x => /\s/.test(x) ? `"${x}"` : x).join(' ');
  return a || '';
}
function splitArgs(s) {
  const out = [];
  s.replace(/"([^"]*)"|(\S+)/g, (m, q, w) => { out.push(q !== undefined ? q : w); return m; });
  return out;
}

function hotkeyField(dr, admin, st) {
  if (!admin) {
    return dr.hotkey ? h('div', { class: 'field' }, h('span', { class: 'label' }, 'Hotkey'), h('div', { class: 'readonly-box mono' }, dr.hotkey)) : null;
  }
  const supported = !st.settings || st.settings.hotkeys_supported !== false;
  return h('div', { class: 'field' }, h('span', { class: 'label' }, 'Hotkey (optional, none by default)'),
    hotkeyBox('ed-hotkey', dr.hotkey, v => setDraft(d => { d.hotkey = v; })),
    supported ? null : h('p', { class: 'note' }, 'Global hotkeys don\'t work on this desktop, so this is saved but does nothing here.'));
}

// A box that records a key combo like "Ctrl+Alt+1" when focused.
const KEY_NAMES = {
  Space: 'Space', Enter: 'Enter', Backquote: '`', Minus: '-', Equal: '=', BracketLeft: '[', BracketRight: ']', Backslash: '\\',
  Semicolon: ';', Quote: "'", Comma: ',', Period: '.', Slash: '/', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right',
  Home: 'Home', End: 'End', PageUp: 'PageUp', PageDown: 'PageDown', Insert: 'Insert', Delete: 'Delete', Backspace: 'Backspace',
  Pause: 'Pause', PrintScreen: 'PrintScreen', NumpadAdd: 'NumAdd', NumpadSubtract: 'NumSubtract', NumpadMultiply: 'NumMultiply',
  NumpadDivide: 'NumDivide', NumpadDecimal: 'NumDecimal', NumpadEnter: 'NumEnter',
};
function keyName(code) {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit\d$/.test(code)) return code.slice(5);
  if (/^F\d{1,2}$/.test(code)) return code;
  if (/^Numpad\d$/.test(code)) return 'Num' + code.slice(6);
  return KEY_NAMES[code] || null;
}
function hotkeyBox(f, value, onSet) {
  const onkey = e => {
    if (e.key === 'Tab' && !e.ctrlKey && !e.altKey && !e.metaKey) return;
    e.preventDefault();
    e.stopPropagation();
    const mods = e.ctrlKey || e.altKey || e.shiftKey || e.metaKey;
    if (e.key === 'Escape' && !mods) { e.currentTarget.blur(); return; }
    if ((e.key === 'Backspace' || e.key === 'Delete') && !mods) { onSet(null); return; }
    if (['Control', 'Alt', 'Shift', 'Meta', 'OS', 'AltGraph'].includes(e.key)) return;
    const key = keyName(e.code);
    if (!key) return;
    if (!(e.ctrlKey || e.altKey || e.metaKey) && !/^F\d+$/.test(key)) {
      toast('Use at least one of Ctrl, Alt or Win with that key.', 'error', 3000);
      return;
    }
    const combo = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win', key].filter(Boolean).join('+');
    if (e.ctrlKey && e.altKey && !e.metaKey && !/^(F\d+|Num.*|Up|Down|Left|Right|Home|End|PageUp|PageDown|Insert|Delete|Backspace|Pause|PrintScreen|Space|Enter)$/.test(key)) {
      toast('Heads up: on some keyboard layouts Ctrl+Alt is the same as AltGr, so this combo can stop you typing a character. Ctrl+Shift or Win combos are safer.', 'info', 7000);
    }
    onSet(combo);
    if (document.activeElement && document.activeElement.dataset.capture) document.activeElement.blur();
  };
  return h('div', { class: 'hotkey' },
    h('button', { class: 'hk-input', type: 'button', 'data-capture': '1', 'data-f': f, 'aria-label': `Hotkey: ${value || 'none'}. Press keys to change`, onkeydown: onkey },
      h('span', { class: 'hk-val' }, value || 'None. Click, then press keys')),
    value ? h('button', { class: 'btn ghost small', type: 'button', onclick: () => onSet(null) }, 'Clear') : null);
}

// Per-display blocks in the editor.
function editorDisplays(dr) {
  const st = S.state;
  const used = new Set();
  const blocks = dr.displays.map((pd, i) => {
    const d = matchDisplay(pd, used);
    if (d) used.add(d.key);
    return edDisplayBlock(dr, pd, i, d);
  });
  st.displays.filter(d => d.connected && !used.has(d.key)).forEach(d => blocks.push(edAddBlock(dr, d)));
  if (!blocks.length) blocks.push(h('p', { class: 'note' }, 'No displays.'));
  return blocks;
}

function entryFromDisplay(d, partial) {
  const m = d.mode || {};
  if (partial) {
    return { id: clone(d.id), label: d.label, enabled: null, primary: null, x: null, y: null, width: null, height: null, refresh_mhz: null, rotation: null, hdr: null, scale: null };
  }
  return {
    id: clone(d.id), label: d.label, enabled: d.enabled, primary: d.primary, x: d.x, y: d.y,
    width: m.width || null, height: m.height || null, refresh_mhz: m.refresh_mhz || null,
    rotation: d.rotation, hdr: d.hdr, scale: d.scale,
  };
}

function edAddBlock(dr, d) {
  return h('div', { class: 'ed-disp out' },
    h('div', { class: 'edh' },
      h('strong', null, d.label),
      h('span', { class: 'chip' }, 'Not in this profile')),
    dr.partial
      ? switchRow('Include', 'Off: this profile leaves it alone.', false, () => setDraft(x => { x.displays.push(entryFromDisplay(d, true)); }), { f: 'inc-' + d.key })
      : h('div', { class: 'row wrap' },
        h('p', { class: 'note', style: 'flex:1' }, 'Add it to set how it should be when switching to this profile.'),
        h('button', { class: 'btn small', type: 'button', 'data-f': 'add-' + d.key, onclick: () => setDraft(x => { x.displays.push(entryFromDisplay(d, false)); }) }, 'Add')));
}

function edDisplayBlock(dr, pd, i, d) {
  const f = k => `d${i}-${k}`;
  const nullable = dr.partial;
  const upd = (fn, re = true) => setDraft(x => fn(x.displays[i]), re);
  const remove = () => setDraft(x => { x.displays.splice(i, 1); });
  const label = pd.label || (d && d.label) || (pd.id && pd.id.name) || 'Display';

  const head = h('div', { class: 'edh' },
    h('strong', null, label),
    d ? h('span', { class: 'chip' }, d.enabled ? 'On now' : 'Off now') : h('span', { class: 'chip warn' }, 'Not connected'),
    dr.partial ? null : h('button', { class: 'btn ghost small danger', type: 'button', onclick: remove }, 'Remove'));

  const bool = (v, yes, no) => nullableSelect(f(v), pd[v] === null || pd[v] === undefined ? null : pd[v] ? '1' : '0',
    [['1', yes], ['0', no]], nullable, val => upd(e => { e[v] = val === null ? null : val === '1'; }));

  const fields = [field('Turn', bool('enabled', 'On', 'Off'), f('enabled'))];
  if (pd.enabled !== false) {
    fields.push(field('Primary', bool('primary', 'Primary display', 'Not primary'), f('primary')));
    // Resolution and refresh: pickers when we know the modes, numbers otherwise.
    const modes = d ? d.modes : [];
    if (modes && modes.length) {
      const sizes = sizesOf(modes).map(s => [`${s.width}x${s.height}`, sizeLabel(s.width, s.height) + (d.preferred && d.preferred.width === s.width && d.preferred.height === s.height ? ' (native)' : '')]);
      const sizeVal = pd.width && pd.height ? `${pd.width}x${pd.height}` : null;
      fields.push(field('Resolution', nullableSelect(f('size'), sizeVal, sizes, nullable || !sizeVal, val => upd(e => {
        if (val === null) { e.width = null; e.height = null; return; }
        const [w, hh] = val.split('x').map(Number);
        e.width = w; e.height = hh;
        const rates = ratesOf(modes, w, hh);
        if (e.refresh_mhz !== null && !rates.includes(e.refresh_mhz)) e.refresh_mhz = rates[0] || null;
      }), { unknown: v => `${String(v).replace('x', ' × ')} (not offered now)` }), f('size')));
      const base = pd.width && pd.height ? pd : (d.mode || {});
      const rates = ratesOf(modes, base.width, base.height).map(r => [r, hz(r) + ' Hz']);
      fields.push(field('Refresh rate', nullableSelect(f('hz'), pd.refresh_mhz, rates, nullable || pd.refresh_mhz === null,
        val => upd(e => { e.refresh_mhz = val === null ? null : Number(val); }), { unknown: v => `${hz(Number(v))} Hz (not offered now)` }), f('hz')));
    } else {
      fields.push(h('div', { class: 'field' }, h('span', { class: 'label' }, 'Resolution'), h('div', { class: 'pair2' },
        numberInput(f('w'), pd.width, (x, n) => { x.displays[i].width = n; }, { placeholder: 'Width', label: `${label} width` }),
        numberInput(f('h'), pd.height, (x, n) => { x.displays[i].height = n; }, { placeholder: 'Height', label: `${label} height` }))));
      fields.push(field('Refresh rate (Hz)', numberInput(f('hzn'), pd.refresh_mhz === null || pd.refresh_mhz === undefined ? null : hz(pd.refresh_mhz),
        (x, n) => { x.displays[i].refresh_mhz = n === null ? null : Math.round(n * 1000); }, { decimal: true }), f('hzn')));
    }
    fields.push(field('Rotation', nullableSelect(f('rot'), pd.rotation, ROTATIONS, nullable || pd.rotation === null,
      val => upd(e => { e.rotation = val === null ? null : Number(val); })), f('rot')));
    const hdrKnown = d ? d.hdr !== null && d.hdr !== undefined : pd.hdr !== null && pd.hdr !== undefined;
    if (hdrKnown) fields.push(field('HDR', bool('hdr', 'On', 'Off'), f('hdr')));
    if (d && d.scales && d.scales.length) {
      fields.push(field('Scaling', nullableSelect(f('scale'), pd.scale, d.scales.map(s => [s, s + '%']), nullable || pd.scale === null,
        val => upd(e => { e.scale = val === null ? null : Number(val); }), { unknown: v => v + '%' }), f('scale')));
    } else if (!d && pd.scale !== null && pd.scale !== undefined) {
      fields.push(field('Scaling (%)', numberInput(f('scalen'), pd.scale, (x, n) => { x.displays[i].scale = n; }), f('scalen')));
    }
    fields.push(h('div', { class: 'field' }, h('span', { class: 'label' }, 'Position (x, y)'), h('div', { class: 'pair2' },
      numberInput(f('x'), pd.x, (x, n) => { x.displays[i].x = n; }, { placeholder: nullable ? 'Leave' : 'x', signed: true, label: `${label} position x` }),
      numberInput(f('y'), pd.y, (x, n) => { x.displays[i].y = n; }, { placeholder: nullable ? 'Leave' : 'y', signed: true, label: `${label} position y` }))));
  }

  return h('div', { class: 'ed-disp' + (d ? '' : ' out') }, head,
    dr.partial ? switchRow('Include', null, true, remove, { f: f('inc') }) : null,
    d ? null : h('p', { class: 'note' }, 'Not connected right now. Its settings are kept and used when it\'s back.'),
    h('div', { class: 'fields' }, fields));
}

// ---- history

const RESULT_TEXT = { kept: ['Kept', 'ok'], reverted: ['Went back', 'warn'], failed: ['Failed', 'bad'], undone: ['Undone', ''], applied: ['Applied', 'accent'] };

function renderHistory() {
  const hist = (S.state.history || []).slice(0, 10);
  region($('#r-hist'), [hist, busyList(), new Date().toDateString()], () => {
    if (!hist.length) return null;
    const canUndo = hist.some(x => x.can_undo);
    return [
      h('div', { class: 'sec-head' }, h('h2', null, 'Recent changes'),
        canUndo ? h('button', { class: 'btn small' + (S.busy.has('undo') ? ' busy' : ''), type: 'button', onclick: undo }, 'Back to previous setup') : null),
      h('div', { class: 'card', style: 'padding:6px 16px' }, h('ul', { class: 'hist' }, hist.map(x => {
        const [txt, cls] = RESULT_TEXT[x.result] || [x.result, ''];
        return h('li', null, h('span', { class: 'htime' }, fmtTime(x.at)), h('span', { class: 'hwhat' }, x.what), h('span', { class: 'chip ' + cls }, txt));
      }))),
    ];
  });
}

// ---------------------------------------------------------------- settings (PC only)

const putSettings = (patch, msg) => act('settings:' + Object.keys(patch).join(), () => api('PUT', '/api/settings', patch), msg);

function renderSettings() {
  const st = S.state;
  const admin = !!(st.you && st.you.admin && st.settings);
  region($('#r-settings'), admin ? [st.settings, st.devices, st.lan, st.profiles.map(p => [p.id, p.name]),
    st.displays.map(d => [d.key, d.label, d.id]), S.rules, S.pairing && S.pairing.code, busyList(), st.app] : null, () => {
    if (!admin) return null;
    return [
      h('div', { class: 'sec-head' }, h('h2', null, 'Settings')),
      h('div', { class: 'settings' },
        h('div', { class: 'stack' }, switchingSettings(st), startupSettings(st), fileSettings(st)),
        h('div', { class: 'stack' }, devicesSettings(st), rulesSettings(st))),
    ];
  });
}

function setRow(label, note, ctl) {
  return h('div', { class: 'set-row' }, h('div', { class: 'lbl' }, h('div', null, label), note ? h('p', { class: 'note' }, note) : null), h('div', { class: 'ctl' }, ctl));
}

function profileOptions(selected, extra) {
  return [extra, ...S.state.profiles.map(p => h('option', { value: p.id, selected: p.id === selected }, p.name))];
}

function switchingSettings(st) {
  const s = st.settings;
  const out = h('output', { for: 'set-revert' }, s.revert_seconds + ' s');
  return h('div', { class: 'card set-group' },
    h('h2', null, 'Switching'),
    setRow('Time to answer', 'How long "Keep this setup?" waits before going back by itself.',
      h('div', { class: 'range-wrap' },
        h('input', {
          type: 'range', id: 'set-revert', 'data-f': 'set-revert', min: 5, max: 60, step: 1, value: s.revert_seconds, 'aria-label': 'Seconds to answer',
          oninput: e => { out.textContent = e.target.value + ' s'; },
          onchange: e => putSettings({ revert_seconds: Number(e.target.value) }),
        }), out)),
    setRow('Keep hotkey', 'Answers "Keep" without reaching for the mouse.', hotkeyBox('set-hk-keep', s.confirm_hotkey, v => putSettings({ confirm_hotkey: v }))),
    setRow('Emergency hotkey', 'Switches straight to the emergency profile, no questions asked. For when the screen is black.',
      hotkeyBox('set-hk-panic', s.panic_hotkey, v => putSettings({ panic_hotkey: v }))),
    setRow('Emergency profile', null, h('select', {
      class: 'select', 'data-f': 'set-panic', 'aria-label': 'Emergency profile',
      onchange: e => putSettings({ panic_profile: e.target.value }),
    }, profileOptions(s.panic_profile, h('option', { value: '', selected: !s.panic_profile }, 'Desk if there is one, else all displays on')))),
    s.hotkeys_supported === false ? h('p', { class: 'note err' }, 'Global hotkeys don\'t work on this desktop, so the hotkeys here are saved but do nothing.') : null);
}

function startupSettings(st) {
  const s = st.settings;
  const mode = (s.startup && s.startup.mode) || 'nothing';
  const onWindows = /Windows/.test(navigator.userAgent) || /windows/i.test(st.app.backend || '');
  const setStartup = (m, p) => putSettings({ startup: { mode: m, profile: m === 'profile' ? (p || (st.profiles[0] && st.profiles[0].id) || '') : '' } });
  return h('div', { class: 'card set-group' },
    h('h2', null, 'Startup'),
    h('label', { class: 'set-row', style: 'cursor:pointer' },
      h('div', { class: 'lbl' }, onWindows ? 'Start with Windows' : 'Start when you log in'),
      h('div', { class: 'ctl' }, switchEl({
        checked: !!s.autostart, 'data-f': 'set-auto',
        onchange: e => act('autostart', () => api('POST', '/api/autostart', { on: e.target.checked })),
      }))),
    setRow('When it starts', null, h('select', {
      class: 'select', 'data-f': 'set-start', 'aria-label': 'When it starts',
      onchange: e => setStartup(e.target.value, s.startup && s.startup.profile),
    }, [['nothing', 'Leave the displays as they are'], ['last', 'Switch to the last used profile'], ['profile', 'Switch to a profile...']]
      .map(([v, l]) => h('option', { value: v, selected: v === mode }, l)))),
    mode === 'profile' ? setRow('Profile at startup', null, h('select', {
      class: 'select', 'data-f': 'set-start-p', 'aria-label': 'Profile at startup',
      onchange: e => setStartup('profile', e.target.value),
    }, profileOptions(s.startup.profile))) : null);
}

// ---- automation rules

function ruleDisplayOptions(rules) {
  const opts = S.state.displays.map(d => ({ id: d.id, label: d.label }));
  rules.forEach(r => { if (r.display && !opts.some(o => idEq(o.id, r.display))) opts.push({ id: r.display, label: (r.display_label || 'Display') + ' (not connected)' }); });
  return opts;
}

function rulesSettings(st) {
  const editing = !!S.rules;
  const rules = editing ? S.rules : (st.settings.rules || []);
  const opts = ruleDisplayOptions(rules);
  const edit = fn => { if (!S.rules) S.rules = clone(st.settings.rules || []); fn(S.rules); renderSettingsNow(); };
  const rows = rules.map((r, i) => {
    const di = opts.findIndex(o => idEq(o.id, r.display));
    const part = (word, ctl) => h('label', { class: 'rpart' }, h('span', { class: 'w' }, word), ctl);
    return h('div', { class: 'rule' },
      part('When', h('select', {
        class: 'select', 'data-f': `rule${i}-d`,
        onchange: e => edit(rs => { const o = opts[Number(e.target.value)]; rs[i].display = clone(o.id); rs[i].display_label = o.label.replace(/ \(not connected\)$/, ''); }),
      }, opts.map((o, j) => h('option', { value: j, selected: j === di }, o.label)))),
      part('is', h('select', {
        class: 'select', 'data-f': `rule${i}-e`,
        onchange: e => edit(rs => { rs[i].event = e.target.value; }),
      }, [['connected', 'plugged in or turned on'], ['disconnected', 'unplugged or turned off']].map(([v, l]) => h('option', { value: v, selected: r.event === v }, l)))),
      part('switch to', h('select', {
        class: 'select', 'data-f': `rule${i}-p`,
        onchange: e => edit(rs => { rs[i].profile = e.target.value; }),
      }, profileOptions(r.profile, profileById(r.profile) ? null : h('option', { value: '', selected: true, disabled: true }, 'Pick a profile')))),
      h('button', { class: 'btn ghost small danger', type: 'button', 'aria-label': 'Remove rule', onclick: () => edit(rs => { rs.splice(i, 1); }) }, 'Remove'));
  });
  const add = () => edit(rs => {
    const d = st.displays.find(x => x.role === 'tv') || st.displays[0];
    rs.push({ id: randomId('rule-'), display: d ? clone(d.id) : null, display_label: d ? d.label : '', event: 'connected', profile: st.profiles[0] ? st.profiles[0].id : null });
  });
  const save = async () => {
    if (S.rules.some(r => !r.display || !r.profile)) { toast('Every rule needs a display and a profile.', 'error'); return; }
    const r = await putSettings({ rules: S.rules }, 'Rules saved.');
    if (r) { S.rules = null; renderSettingsNow(); }
  };
  return h('div', { class: 'card set-group' },
    h('h2', null, 'Automatic switching'),
    h('p', { class: 'note' }, 'Switch profiles by themselves when a display is plugged in, unplugged, or a TV turns on or off. Nothing switches automatically until you add a rule. Rules still ask "Keep this setup?" when the profile does.'),
    rows.length ? h('div', null, rows) : h('p', { class: 'muted', style: 'padding:8px 0' }, 'No rules yet.'),
    h('div', { class: 'row wrap', style: 'margin-top:10px' },
      h('button', { class: 'btn small', type: 'button', onclick: add }, 'Add a rule'),
      editing ? h('span', { class: 'spacer' }) : null,
      editing ? h('button', { class: 'btn small ghost', type: 'button', onclick: () => { S.rules = null; renderSettingsNow(); } }, 'Cancel') : null,
      editing ? h('button', { class: 'btn small primary' + (S.busy.has('settings:rules') ? ' busy' : ''), type: 'button', onclick: save }, 'Save rules') : null));
}

function renderSettingsNow() { invalidate('#r-settings'); render(); }

// ---- devices and pairing

async function startPairing() {
  const r = await act('pairing', () => api('POST', '/api/pairing'));
  if (!r) return;
  S.pairing = { code: r.code, url: r.url, qr_svg: r.qr_svg, expiresAt: Date.now() + (r.expires_in || 300) * 1000 };
  renderSettingsNow();
}

function pairingBox() {
  const p = S.pairing;
  if (!p) return null;
  const left = Math.max(0, Math.round((p.expiresAt - Date.now()) / 1000));
  return h('div', { class: 'pairbox' },
    p.qr_svg ? h('div', { class: 'qr', html: p.qr_svg, role: 'img', 'aria-label': 'QR code to pair a device' }) : null,
    h('div', { class: 'stack', style: 'flex:1;min-width:200px;gap:8px' },
      h('p', null, 'Scan the code with the phone\'s camera, or open this address on it and type the code:'),
      h('div', { class: 'url' }, p.url),
      h('div', { class: 'code', 'aria-label': 'Pairing code ' + p.code.split('').join(' ') }, p.code),
      h('p', { class: 'note', id: 'pair-left' }, pairLeftText(left)),
      h('div', { class: 'row wrap' },
        h('button', { class: 'btn small', type: 'button', onclick: () => copyText(p.url) }, 'Copy address'),
        h('button', { class: 'btn small ghost', type: 'button', onclick: () => { S.pairing = null; renderSettingsNow(); } }, 'Done'))));
}
function pairLeftText(left) {
  if (left <= 0) return 'This code has run out. Press "Pair a device" for a new one.';
  return `Works for ${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')} more. The phone has to be on the same network.`;
}
setInterval(() => {
  const el = $('#pair-left');
  if (el && S.pairing) el.textContent = pairLeftText(Math.round((S.pairing.expiresAt - Date.now()) / 1000));
}, 1000);

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast('Copied.', 'ok');
  } catch {
    // Plain HTTP pages can't use the clipboard API; fall back to a selection.
    const ta = h('textarea', { style: 'position:fixed;opacity:0' }, text);
    document.body.append(ta);
    ta.select();
    let ok = false;
    try { ok = document.execCommand('copy'); } catch { /* ignore */ }
    ta.remove();
    toast(ok ? 'Copied.' : 'Couldn\'t copy. Select the address and copy it yourself.', ok ? 'ok' : 'error');
  }
}

function networkSettings(s) {
  const savePort = async el => {
    const n = Number(el.value.trim());
    if (n === s.port) return;
    if (!Number.isInteger(n) || n < 1024 || n > 65535) {
      toast('The port has to be a number from 1024 to 65535.', 'error');
      el.value = s.port;
      return;
    }
    const ok = !(S.state.devices || []).length || await confirmBox('Change the port?',
      'Paired devices use the old address, so each one has to scan a new code. If they can\'t connect afterwards, allow the app in your firewall for the new port.', 'Change');
    if (!ok || !await putSettings({ port: n }, `The port is ${n} now.`)) el.value = s.port;
  };
  return [
    setRow('Port', s.new_port_each_start ? 'Not used while "New port at every start" is on.' : 'Stays the same until you change it here, so the address keeps working.', h('input', {
      class: 'input', style: 'width:96px', id: 'set-port', 'data-f': 'set-port', type: 'text', inputmode: 'numeric', autocomplete: 'off', 'aria-label': 'Port',
      value: String(s.port), disabled: !!s.new_port_each_start,
      onchange: e => savePort(e.target),
      onkeydown: e => { if (e.key === 'Enter') e.target.blur(); },
    })),
    switchRow('New port at every start', 'Harder to find for others on the network, but every device has to scan a new code each time the app starts. Takes effect at the next start.',
      s.new_port_each_start, async e => {
        const el = e.target;
        const on = el.checked;
        if (on && !await confirmBox('Use a new port at every start?', 'Your paired devices and home-screen shortcuts stop working each time the app starts, until you scan a new code.', 'Turn on')) { el.checked = false; return; }
        if (!await putSettings({ new_port_each_start: on })) el.checked = !on;
      }, { f: 'set-newport' }),
  ];
}

function devicesSettings(st) {
  const lan = st.lan || {};
  const devs = st.devices || [];
  return h('div', { class: 'card set-group' },
    h('h2', null, 'Phones and other devices'),
    h('p', { class: 'note' }, 'Paired devices can switch profiles and change displays from their browser. Only this window can change settings.'),
    lan.listening
      ? h('p', { class: 'small' }, 'Reachable on your network at ', h('span', { class: 'mono' }, lan.url || lan.ip || ''))
      : h('p', { class: 'note err' }, 'Other devices can\'t reach it right now' + (lan.error ? ': ' + lan.error : '.')),
    lan.listening && st.name_url ? h('p', { class: 'small' }, 'Also at ', h('span', { class: 'mono' }, st.name_url), ', which stays the same when the PC gets a new IP address. A paired phone offers to move to it if it can reach it.') : null,
    networkSettings(st.settings),
    pairingBox(),
    h('div', { class: 'row', style: 'margin:10px 0' },
      h('button', { class: 'btn primary small' + (S.busy.has('pairing') ? ' busy' : ''), type: 'button', onclick: startPairing, disabled: !lan.listening }, 'Pair a device')),
    devs.length ? h('ul', { class: 'devs' }, devs.map(d => h('li', null,
      h('div', { class: 'dn' }, h('div', null, d.name, d.id === (st.you && st.you.device_id) ? h('span', { class: 'chip', style: 'margin-left:6px' }, 'This device') : null),
        h('p', { class: 'note' }, `Paired ${fmtDay(d.created)}` + (d.last_seen ? ` · last used ${fmtTime(d.last_seen)}` : ''))),
      h('button', {
        class: 'btn small', type: 'button', onclick: async () => {
          const name = await promptBox('Rename device', 'Name', d.name);
          if (name && name !== d.name) act('dev:' + d.id, () => api('PUT', `/api/devices/${enc(d.id)}`, { name }));
        },
      }, 'Rename'),
      h('button', {
        class: 'btn small danger', type: 'button', onclick: async () => {
          if (await confirmBox(`Remove "${d.name}"?`, 'It won\'t be able to switch displays any more. To use it again, pair it again.', 'Remove', true)) {
            act('dev:' + d.id, () => api('DELETE', `/api/devices/${enc(d.id)}`), `Removed "${d.name}".`);
          }
        },
      }, 'Remove'))))
      : h('p', { class: 'muted small' }, 'No devices paired yet.'));
}

// ---- import and export

function fileSettings(st) {
  const picker = h('input', { type: 'file', accept: '.json,application/json', hidden: true, onchange: e => { const f = e.target.files[0]; e.target.value = ''; if (f) importFile(f); } });
  return h('div', { class: 'card set-group' },
    h('h2', null, 'Profiles file'),
    h('p', { class: 'note' }, 'Save your profiles to a file, or load profiles from another PC. Loading adds to the profiles you have.'),
    h('div', { class: 'row wrap' },
      h('button', { class: 'btn small' + (S.busy.has('export') ? ' busy' : ''), type: 'button', onclick: exportProfiles }, 'Export'),
      h('button', { class: 'btn small' + (S.busy.has('import') ? ' busy' : ''), type: 'button', onclick: () => picker.click() }, 'Import...'),
      picker));
}

async function exportProfiles() {
  const r = await act('export', () => api('GET', '/api/export'));
  if (!r) return;
  const slug = (S.state.app.name || 'profiles').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
  const blob = new Blob([JSON.stringify(r, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const a = h('a', { href: url, download: `${slug}-profiles.json`, hidden: true });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}

async function importFile(f) {
  let file;
  try { file = JSON.parse(await f.text()); } catch {
    toast(`"${f.name}" isn't a profiles file (it isn't valid JSON).`, 'error');
    return;
  }
  const check = await act('import', () => api('POST', '/api/import/check', { file }));
  if (!check) return;
  const names = (check.profiles || []).map(p => p.name);
  if (!names.length) { toast('There are no profiles in that file.', 'error'); return; }
  const map = await modal(close => {
    const choice = {};
    const rows = (check.unknown || []).map(u => {
      choice[u.ref] = u.suggest || null;
      return field(`Which of this PC's displays is ${u.label}?`, h('select', {
        class: 'select', id: 'map-' + u.ref, onchange: e => { choice[u.ref] = e.target.value || null; },
      }, (check.displays || []).map(d => h('option', { value: d.key, selected: d.key === u.suggest }, d.label)),
      h('option', { value: '', selected: !u.suggest }, 'Skip this display')), 'map-' + u.ref);
    });
    return [
      h('h2', null, `Import ${plural(names.length, 'profile', 'profiles')}`),
      h('p', { class: 'muted' }, names.join(', ')),
      rows.length ? h('p', { class: 'note' }, 'Some displays in the file aren\'t on this PC. Pick the matching display, or skip it and the profiles will leave it out.') : null,
      rows,
      h('div', { class: 'modal-actions' },
        h('button', { class: 'btn', type: 'button', onclick: () => close(null) }, 'Cancel'),
        h('button', { class: 'btn primary', type: 'button', autofocus: true, onclick: () => close(choice) }, 'Import')),
    ];
  });
  if (!map) return;
  const r = await act('import', () => api('POST', '/api/import', { file, map }));
  if (r) {
    const n = Array.isArray(r.added) ? r.added.length : r.added;
    toast(r.message || (typeof n === 'number' ? `Added ${plural(n, 'profile', 'profiles')}.` : 'Imported.'), 'ok');
  }
}

// ---------------------------------------------------------------- footer

function renderFooter() {
  const st = S.state;
  const admin = !!(st.you && st.you.admin);
  region($('#r-footer'), [st.you, st.app, busyList()], () => [
    admin ? h('span', { class: 'me' }, 'Settings window on this PC') : h('span', { class: 'me' }, 'This device: ', h('strong', null, st.you.device_name || 'Unnamed')),
    admin ? null : h('button', {
      class: 'linkish', type: 'button', onclick: async () => {
        const name = await promptBox('Rename this device', 'Name', st.you.device_name || guessDeviceName());
        if (name) act('me', () => api('PUT', '/api/devices/me', { name }), 'Renamed.');
      },
    }, 'Rename'),
    admin ? null : h('button', {
      class: 'linkish', type: 'button', onclick: async () => {
        if (!await confirmBox('Forget this device?', 'This browser stops being paired. To use it again you\'ll need a new code from the PC.', 'Forget', true)) return;
        // Tell the PC first so the token stops working there too.
        try { await api('DELETE', '/api/devices/me'); } catch { /* forget it here anyway */ }
        stopEvents();
        forgetDevice();
        S.state = null;
        showPair();
      },
    }, 'Forget this device'),
    h('span', { class: 'spacer' }),
    h('span', null, `${st.app.name} ${st.app.version || ''}`.trim()),
  ]);
}

// ---------------------------------------------------------------- other screens

function showLoading(note) {
  if (note !== undefined) S.loadingNote = note;
  if (S.state) return;
  $('#app').replaceChildren(h('div', { class: 'center-note' }, h('div', { class: 'stack', style: 'align-items:center' },
    h('p', null, S.conn ? 'Connecting to the PC...' : 'Can\'t reach the PC.'),
    S.loadingNote || !S.conn ? h('p', { class: 'note' }, S.loadingNote || 'Check that it\'s on and that this device is on the same network. Trying again...') : null)));
}

function showPair(message, code) {
  S.state = null;
  const nameIn = h('input', { class: 'input', id: 'pair-name', value: guessDeviceName(), maxlength: 60, autocomplete: 'off' });
  const codeIn = h('input', {
    class: 'input code-in', id: 'pair-code', value: code || '', autocomplete: 'one-time-code', autocapitalize: 'characters',
    spellcheck: 'false', inputmode: 'text', 'aria-describedby': 'pair-help',
    oninput: e => {
      const v = e.target.value.toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, 6);
      if (v !== e.target.value) e.target.value = v;
      btn.disabled = v.length !== 6;
    },
  });
  const err = h('p', { class: 'note err', role: 'alert' }, message || '');
  const btn = h('button', { class: 'btn primary big block', type: 'submit', disabled: (code || '').length !== 6 }, 'Pair');
  const submit = async e => {
    e.preventDefault();
    btn.classList.add('busy');
    btn.disabled = true;
    const ok = await pair(codeIn.value, nameIn.value.trim() || guessDeviceName(), err);
    if (!ok) { btn.classList.remove('busy'); btn.disabled = codeIn.value.length !== 6; codeIn.focus(); }
  };
  $('#app').replaceChildren(h('form', { class: 'pair', onsubmit: submit },
    h('img', { class: 'logo', src: '/icon-192.png', alt: '', onerror: ev => { ev.target.hidden = true; } }),
    h('h1', null, 'Pair this device'),
    h('p', { class: 'muted', id: 'pair-help' }, 'This browser isn\'t paired with the PC yet. On the PC, open the settings window, press "Pair a device", and type the code it shows.'),
    field('Code', codeIn, 'pair-code'),
    field('Name for this device', nameIn, 'pair-name'),
    err,
    btn));
  if (!code) codeIn.focus();
}

function showExpired() {
  S.state = null;
  $('#app').replaceChildren(h('div', { class: 'pair' },
    h('h1', null, 'This window has expired'),
    h('p', { class: 'muted' }, 'Close it and open the settings again from the tray icon on the PC.')));
}

async function pair(code, name, errEl) {
  try {
    const r = await api('POST', '/api/pair', { code, name });
    if (!r.token) throw new ApiError('The PC didn\'t send a token back. Try again.', 0);
    setDeviceToken(r.token);
    start();
    return true;
  } catch (e) {
    errEl.textContent = e.status === 401 || e.status === 404 ? 'That code didn\'t work. Check it on the PC; codes only last a few minutes.' : e.message;
    return false;
  }
}

function onUnauthorized() {
  stopEvents();
  if (auth.kind === 'admin') { storeSet('sessionStorage', 'adminToken', null); showExpired(); return; }
  const had = !!auth.token;
  forgetDevice();
  showPair(had ? 'This device isn\'t paired any more. Get a new code from the PC.' : '');
}

function showHelp() {
  if ($('dialog[open]')) return;
  modal(close => [
    h('h2', null, 'Keyboard shortcuts'),
    h('div', { class: 'keys' },
      h('span', null, h('kbd', null, '1'), ' to ', h('kbd', null, '4')), h('span', null, 'Switch to favourite 1 to 4'),
      h('kbd', null, 'Enter'), h('span', null, 'Keep the new setup (while it asks)'),
      h('kbd', null, 'Esc'), h('span', null, 'Go back now (while it asks)'),
      h('kbd', null, '?'), h('span', null, 'This list')),
    h('p', { class: 'note' }, 'Shortcuts only work while this window has focus and you aren\'t typing in a box.'),
    h('div', { class: 'modal-actions' }, h('button', { class: 'btn', type: 'button', autofocus: true, onclick: () => close() }, 'Close')),
  ]);
}

// ---------------------------------------------------------------- keyboard

document.addEventListener('keydown', e => {
  if (!S.state || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
  const t = e.target;
  if (isTypingTarget(t) || (t.closest && t.closest('[data-capture]'))) return;
  if ($('dialog[open]')) return;
  const st = S.state;
  if (e.key === 'Enter' && st.pending) {
    // Enter means Keep, even when a profile button still has focus from the
    // click that started this change. Only the banner's own buttons win.
    if (t.closest && t.closest('#r-banner')) return;
    e.preventDefault();
    keepChange();
  } else if (e.key === 'Escape') {
    if (st.pending) { e.preventDefault(); revertChange(); } else if (S.edit) closeEditor();
  } else if (/^[1-9]$/.test(e.key)) {
    const p = favourites()[Number(e.key) - 1];
    if (p) { e.preventDefault(); applyProfile(p.id); }
  } else if (e.key === '?') {
    e.preventDefault();
    showHelp();
  }
});

// ---------------------------------------------------------------- layout and start

const mqPhone = matchMedia('(max-width: 699.98px)');
const mqDesk = matchMedia('(min-width: 1100px)');
function updateLayout() {
  const l = mqPhone.matches ? 'phone' : mqDesk.matches ? 'desktop' : 'tablet';
  if (l === S.layout) return;
  S.layout = l;
  document.documentElement.dataset.layout = l;
  render();
}
[mqPhone, mqDesk].forEach(m => m.addEventListener('change', updateLayout));

async function start() {
  S.state = null;
  S.conn = true;
  showLoading('');
  try {
    setState(await api('GET', '/api/state'));
    if (auth.newProfile) {
      auth.newProfile = false;
      newProfile();
    }
  } catch (e) {
    if (e.status === 401) return;
    S.conn = false;
    showLoading('');
  }
  stream.tries = 0;
  connectEvents();
  offerNameUrl();
}

// A device that came in through the IP address: see if the PC also answers to
// its name from here, and offer to move. The pairing moves along in the link.
async function offerNameUrl() {
  const url = S.state && S.state.name_url;
  if (!url || auth.kind !== 'device' || !/^[\d.]+$/.test(location.hostname) || location.hostname === '127.0.0.1') return;
  if (storeGet('localStorage', 'nameUrlNo') === url) return;
  try {
    const ctl = new AbortController();
    setTimeout(() => ctl.abort(), 5000);
    // Only whether something answers; the page can't read the reply.
    await fetch(url + 'icon-192.png', { mode: 'no-cors', cache: 'no-store', signal: ctl.signal });
  } catch { return; }
  if ($('dialog[open]')) return;
  const app = matchMedia('(display-mode: standalone)').matches || navigator.standalone;
  const link = url + '#t=' + enc(auth.token);
  modal(close => [
    h('h2', null, 'Use the address that stays the same?'),
    h('p', null, 'This page is open at ', h('span', { class: 'mono' }, location.host), '. If the PC gets a new IP address, that stops working. This one keeps working:'),
    h('p', { class: 'mono' }, url),
    h('p', { class: 'note' }, app
      ? 'You don\'t have to pair again. It opens in the browser; add it to your home screen from there and remove the old icon.'
      : 'You don\'t have to pair again. If you have a home screen icon, make a new one there and remove the old one.'),
    h('div', { class: 'modal-actions' },
      h('button', { class: 'btn', type: 'button', onclick: () => { storeSet('localStorage', 'nameUrlNo', url); close(); } }, 'No, stay here'),
      h('a', { class: 'btn primary', href: link, target: app ? '_blank' : null, rel: 'noreferrer', onclick: () => setTimeout(() => close(), 0) }, 'Use it')),
  ]);
}

function boot() {
  loadTokens();
  updateLayout();
  if (auth.pairCode) {
    const code = auth.pairCode;
    const err = h('p');
    pair(code, guessDeviceName(), err).then(ok => { if (!ok) showPair(err.textContent, code); });
    showLoading('Pairing...');
  } else if (!auth.token) {
    showPair();
  } else {
    start();
  }
}

boot();
})();
