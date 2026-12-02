// Fake server for working on the web app without the real program.
// index.html only loads this when the URL has #mock, for example
//   http://127.0.0.1:8765/index.html#mock&a=demo        (PC settings window)
//   http://127.0.0.1:8765/index.html#mock&t=dev-phone   (a paired phone)
//   http://127.0.0.1:8765/index.html#mock&firstrun&a=demo  (shows the setup card)
// Pairing code that always works here: ABC123. Token "bad" gets a 401.
// From the console: mockDrop() closes the event streams, mockOffline(true)
// makes every request fail, to try the reconnect pill.
'use strict';
(() => {
const realFetch = window.fetch.bind(window);
const now = () => Math.floor(Date.now() / 1000);
const clone = v => JSON.parse(JSON.stringify(v));
const sleep = ms => new Promise(r => setTimeout(r, ms));
let offline = false;

// ---------------------------------------------------------------- demo data

const ID = {
  main: { make: 'MSI', product: 15537, serial: 'DEMO-1', name: 'ROG PG27AQDP', port: 'DP-1' },
  second: { make: 'MSI', product: 15521, serial: 'DEMO-2', name: 'LG ULTRAGEAR', port: 'HDMI-A-1' },
  tv: { make: 'SAM', product: 29815, serial: '', name: 'QN90D', port: 'HDMI-A-2' },
  projector: { make: 'BNQ', product: 32615, serial: 'ET3J0012', name: 'BenQ W2700', port: 'HDMI-A-3' },
};
const M = (width, height, hz) => ({ width, height, refresh_mhz: Math.round(hz * 1000) });
const mainModes = [500, 480, 360, 240, 144, 120, 100, 60].map(r => M(2560, 1440, r))
  .concat([240, 144, 120, 60].map(r => M(1920, 1080, r)), [M(1280, 720, 60)]);
const secondModes = [120, 100, 60].map(r => M(2560, 1440, r)).concat([120, 60].map(r => M(1920, 1080, r)));
const tvModes = [M(3840, 2160, 119.88), M(3840, 2160, 60), M(3840, 2160, 59.94), M(1920, 1080, 119.88), M(1920, 1080, 60)];

const db = {
  app: { name: 'Roomhop', version: '0.1.0', backend: 'windows', demo: true },
  displays: [
    { key: 'd1', label: 'ROG PG27AQDP', role: 'main', id: ID.main, connected: true, enabled: true, primary: true, x: 0, y: 0,
      mode: M(2560, 1440, 500), rotation: 0, hdr: false, scale: 100, scales: [100, 125, 150, 175, 200, 225], modes: mainModes, preferred: M(2560, 1440, 500), tech: 'DisplayPort' },
    { key: 'd2', label: 'LG ULTRAGEAR', role: 'second', id: ID.second, connected: true, enabled: true, primary: false, x: 0, y: -1440,
      mode: M(2560, 1440, 120), rotation: 180, hdr: null, scale: 100, scales: [100, 125, 150, 175], modes: secondModes, preferred: M(2560, 1440, 120), tech: 'HDMI' },
    { key: 'd3', label: 'Living room TV', role: 'tv', id: ID.tv, connected: true, enabled: false, primary: false, x: 2560, y: 0,
      mode: M(3840, 2160, 119.88), rotation: 0, hdr: false, scale: 300, scales: [100, 150, 200, 250, 300, 350], modes: tvModes, preferred: M(3840, 2160, 60), tech: 'HDMI' },
  ],
  profiles: [],
  pending: null,
  last: null,
  history: [],
  audio: {
    available: true,
    devices: [{ id: 'spk', name: 'Speakers (Realtek)' }, { id: 'arctis', name: 'Headset (Arctis)' }, { id: 'samtv', name: 'Samsung TV (NVIDIA High Definition Audio)' }],
    default: 'spk', can_follow: true,
    inputs: [{ id: 'mic', name: 'Desk microphone' }], default_input: 'mic',
  },
  setup: null,
  colors: ['#ff6f91', '#ff9f6e', '#ffd36e', '#8fd694', '#6ed3c8', '#7cc4ff', '#b48cff', '#f2a7d8', '#c8c8d0'],
  settings: {
    revert_seconds: 15, confirm_hotkey: 'Ctrl+Shift+F11', panic_hotkey: 'Ctrl+Shift+F12', panic_profile: 'desk',
    startup: { mode: 'nothing', profile: null }, rules: [], autostart: false, hotkeys_supported: true, port: 47821, new_port_each_start: false,
  },
  devices: [
    { id: 'dev1', name: 'iPhone · Safari', created: now() - 86400 * 12, last_seen: now() - 320, token: 'dev-phone' },
    { id: 'dev2', name: 'iPad · Safari', created: now() - 86400 * 30, last_seen: now() - 86400 * 2, token: 'dev-ipad' },
  ],
  lan: { url: 'http://192.168.1.20:47821', ip: '192.168.1.20', listening: true, error: null },
  pairCode: null,
};

const entry = (id, label, o) => Object.assign({ id, label, enabled: null, primary: null, x: null, y: null, width: null, height: null, refresh_mhz: null, rotation: null, hdr: null, scale: null }, o);
db.profiles = [
  { id: 'desk', name: 'Desk', icon: 'desk', color: '#ff6f91', favourite: true, partial: false, ask_to_keep: true, hotkey: 'Ctrl+Shift+F1',
    audio: { id: 'spk', name: 'Speakers (Realtek)' }, run: null, displays: [
      entry(ID.main, 'ROG PG27AQDP', { enabled: true, primary: true, x: 0, y: 0, width: 2560, height: 1440, refresh_mhz: 500000, rotation: 0, hdr: false, scale: 100 }),
      entry(ID.second, 'LG ULTRAGEAR', { enabled: true, primary: false, x: 0, y: -1440, width: 2560, height: 1440, refresh_mhz: 120000, rotation: 180, scale: 100 }),
      entry(ID.tv, 'Living room TV', { enabled: false }),
    ] },
  { id: 'tv', name: 'TV', icon: 'tv', color: '#7cc4ff', favourite: true, partial: false, ask_to_keep: true, hotkey: 'Ctrl+Shift+F2',
    audio: { id: 'samtv', name: 'Samsung TV (NVIDIA High Definition Audio)' }, run: null, displays: [
      entry(ID.main, 'ROG PG27AQDP', { enabled: false }),
      entry(ID.second, 'LG ULTRAGEAR', { enabled: false }),
      entry(ID.tv, 'Living room TV', { enabled: true, primary: true, x: 0, y: 0, width: 3840, height: 2160, refresh_mhz: 119880, rotation: 0, hdr: false, scale: 300 }),
    ] },
  { id: 'hz144', name: '144 Hz', icon: 'bolt', color: '#ffd36e', favourite: false, partial: true, ask_to_keep: true, hotkey: null,
    audio: null, run: null, displays: [entry(ID.main, 'ROG PG27AQDP', { refresh_mhz: 144000 })] },
  { id: 'movie', name: 'Movie night', icon: 'film', color: '#b48cff', favourite: false, partial: false, ask_to_keep: true, hotkey: null,
    audio: { id: 'samtv', name: 'Samsung TV (NVIDIA High Definition Audio)' },
    run: { command: 'steam', args: 'steam://open/bigpicture', enabled: true }, displays: [
      entry(ID.main, 'ROG PG27AQDP', { enabled: false }),
      entry(ID.second, 'LG ULTRAGEAR', { enabled: false }),
      entry(ID.tv, 'Living room TV', { enabled: true, primary: true, x: 0, y: 0, width: 3840, height: 2160, refresh_mhz: 119880, rotation: 0, hdr: true, scale: 300 }),
      entry(ID.projector, 'BenQ W2700', { enabled: false, width: 3840, height: 2160, refresh_mhz: 60000, x: 3840, y: 0, rotation: 0, scale: 100 }),
    ] },
];

const ICONS = {
  desk: ['............', '.##########.', '.#........#.', '.#........#.', '.#........#.', '.##########.', '.....##.....',
    '...######...', '............', '############', '.#........#.', '.#........#.'],
  tv: ['..#.....#...', '...#...#....', '....#.#.....', '############', '#..........#', '#..........#',
    '#..........#', '#..........#', '#..........#', '############', '..##....##..', '............'],
  bolt: ['.....#####..', '....#####...', '...#####....', '..#####.....', '.#########..', '......###...',
    '.....###....', '....###.....', '...##.......', '..##........', '.#..........', '............'],
  film: ['############', '#.#......#.#', '###......###', '#.#......#.#', '############', '#.#......#.#',
    '###......###', '#.#......#.#', '############', '#.#......#.#', '###......###', '############'],
  moon: ['....##......', '..###.......', '.###........', '.###........', '####........', '#####.......',
    '#####......#', '######....##', '.##########.', '.##########.', '..########..', '....####....'],
  controller: ['............', '............', '............', '.##########.', '###.####.###', '##...##.#.##',
    '###.####.###', '############', '####....####', '.##......##.', '............', '............'],
  heart: ['............', '.###....###.', '#####..#####', '############', '############', '############',
    '.##########.', '..########..', '...######...', '....####....', '.....##.....', '............'],
  star: ['.....##.....', '.....##.....', '....####....', '....####....', '############', '.##########.',
    '..########..', '...######...', '...######...', '..###..###..', '..##....##..', '.##......##.'],
  dice: ['.##########.', '############', '##..####..##', '##..####..##', '############', '#####..#####',
    '#####..#####', '############', '##..####..##', '##..####..##', '############', '.##########.'],
  card: ['..########..', '..#......#..', '..#.#....#..', '..#......#..', '..#..##..#..', '..#.####.#..',
    '..#.####.#..', '..#..##..#..', '..#......#..', '..#....#.#..', '..#......#..', '..########..'],
  bunny: ['..##....##..', '..##....##..', '..##....##..', '..###..###..', '.##########.', '############',
    '###.####.###', '############', '#####..#####', '.##########.', '..########..', '............'],
};

db.history = [
  { id: 'h3', at: now() - 60 * 40, what: 'Desk', result: 'kept', can_undo: true, before: null },
  { id: 'h2', at: now() - 60 * 95, what: 'ROG PG27AQDP: 144 Hz', result: 'reverted', can_undo: false, before: null },
  { id: 'h1', at: now() - 86400 - 3600, what: 'TV', result: 'kept', can_undo: false, before: null },
];
// "Back to previous setup" from the demo history goes to the TV setup.
db.history[0].before = clone(db.displays).map(d => Object.assign(d, d.key === 'd3'
  ? { enabled: true, primary: true, x: 0, y: 0 } : { enabled: false, primary: false }));

if (location.hash.includes('firstrun')) {
  db.setup = { roles: [
    { role: 'main', title: 'Main monitor', display_key: 'd1', name: 'ROG PG27AQDP', reason: 'Primary display and the fastest one (500 Hz).' },
    { role: 'second', title: 'Second monitor', display_key: 'd2', name: 'LG ULTRAGEAR', reason: 'The other monitor that is on.' },
    { role: 'tv', title: 'TV', display_key: 'd3', name: 'Living room TV', reason: 'Samsung, 4K, connected over HDMI.' },
  ] };
}

// ---------------------------------------------------------------- display logic

const idEq = (a, b) => a && b && a.make === b.make && a.product === b.product && a.serial === b.serial && a.name === b.name;
const findDisplay = pd => db.displays.find(d => d.connected && idEq(d.id, pd.id));
const hzText = mhz => (mhz / 1000).toFixed(2).replace(/\.?0+$/, '');
const modeText = m => `${m.width} × ${m.height} at ${hzText(m.refresh_mhz)} Hz`;

function closestRate(d, w, h, want) {
  const list = d.modes.filter(m => m.width === w && m.height === h);
  if (!list.length) return want;
  return list.reduce((a, b) => Math.abs(b.refresh_mhz - want) < Math.abs(a.refresh_mhz - want) ? b : a).refresh_mhz;
}

function fixPrimary() {
  const on = db.displays.filter(d => d.connected && d.enabled);
  db.displays.forEach(d => { if (!d.enabled) d.primary = false; });
  if (on.length && !on.some(d => d.primary)) on[0].primary = true;
  const p = on.find(d => d.primary);
  if (p && (p.x || p.y)) { const dx = p.x, dy = p.y; on.forEach(d => { d.x -= dx; d.y -= dy; }); }
}

function applyEntry(d, e) {
  if (e.enabled !== null) d.enabled = e.enabled;
  if (e.enabled === false) return;
  if (e.primary) db.displays.forEach(o => { o.primary = o === d; });
  if (e.x !== null) d.x = e.x;
  if (e.y !== null) d.y = e.y;
  const w = e.width || d.mode.width, h = e.height || d.mode.height;
  const r = e.refresh_mhz || d.mode.refresh_mhz;
  if (e.width || e.height || e.refresh_mhz) d.mode = { width: w, height: h, refresh_mhz: closestRate(d, w, h, r) };
  if (e.rotation !== null) d.rotation = e.rotation;
  if (e.hdr !== null && d.hdr !== null) d.hdr = e.hdr;
  if (e.scale !== null) d.scale = e.scale;
}

function applyProfileTo(p) {
  const touched = new Set();
  p.displays.forEach(e => { const d = findDisplay(e); if (d) { touched.add(d.key); applyEntry(d, e); } });
  if (!p.partial) db.displays.forEach(d => { if (d.connected && !touched.has(d.key)) d.enabled = false; });
  fixPrimary();
  if (p.audio) db.audio.default = p.audio.id;
}

function matches(p) {
  const touched = new Set();
  for (const e of p.displays) {
    const d = findDisplay(e);
    if (!d) continue;
    touched.add(d.key);
    if (e.enabled !== null && e.enabled !== d.enabled) return false;
    if (!d.enabled) {
      // A display that's off can't have the size or rate this entry asks for.
      if (e.enabled === null && ['width', 'height', 'refresh_mhz', 'rotation', 'scale'].some(k => e[k] !== null)) return false;
      continue;
    }
    if (e.primary !== null && e.primary !== d.primary) return false;
    if (e.width !== null && e.width !== d.mode.width) return false;
    if (e.height !== null && e.height !== d.mode.height) return false;
    if (e.refresh_mhz !== null && e.refresh_mhz !== d.mode.refresh_mhz) return false;
    if (e.rotation !== null && e.rotation !== d.rotation) return false;
    if (e.hdr !== null && d.hdr !== null && e.hdr !== d.hdr) return false;
  }
  if (!p.partial && db.displays.some(d => d.connected && d.enabled && !touched.has(d.key))) return false;
  return true;
}

const snapshot = () => clone(db.displays);
let pendingTimer = 0;
let seq = 1;

// Every change goes through here: with ask=true it waits for Keep / Go back.
function change(what, mutate, ask, notes) {
  const before = db.pending ? db.pending.before : snapshot();
  mutate();
  clearTimeout(pendingTimer);
  if (ask) {
    const ms = db.settings.revert_seconds * 1000;
    db.pending = { id: 'c' + seq++, what, deadline: Date.now() + ms, timeout_ms: ms, before, notes };
    pendingTimer = setTimeout(() => finishPending('timeout'), ms);
  } else {
    db.pending = null;
    addHistory(what, 'applied', before);
    db.last = { ok: true, message: `Switched: ${what}.`, notes: notes || [], at: now() + Math.random() };
  }
  broadcast();
}

function finishPending(how) {
  const p = db.pending;
  if (!p) return;
  clearTimeout(pendingTimer);
  db.pending = null;
  if (how === 'keep') {
    addHistory(p.what, 'kept', p.before);
    db.last = { ok: true, message: `Kept: ${p.what}.`, notes: p.notes || [], at: now() + Math.random() };
  } else {
    db.displays = p.before;
    addHistory(p.what, 'reverted', null);
    db.last = { ok: true, message: how === 'timeout' ? 'No answer, so it went back to the previous setup.' : 'Went back to the previous setup.', notes: [], at: now() + Math.random() };
  }
  broadcast();
}

function addHistory(what, result, before) {
  db.history.forEach(h => { if (before) h.can_undo = false; });
  db.history.unshift({ id: 'h' + seq++, at: now(), what, result, can_undo: !!before, before });
  db.history = db.history.slice(0, 10);
}

function currentEntries(partial) {
  return db.displays.filter(d => d.connected).map(d => entry(clone(d.id), d.label, {
    enabled: d.enabled, primary: d.primary, x: d.x, y: d.y, width: d.mode.width, height: d.mode.height,
    refresh_mhz: d.mode.refresh_mhz, rotation: d.rotation, hdr: d.hdr, scale: d.scale,
  }));
}

function previewLines(p) {
  const lines = [];
  p.displays.forEach(e => {
    const d = findDisplay(e);
    if (!d) { lines.push(`${e.label}: not connected, skipped`); return; }
    if (e.enabled === false) { lines.push(`${d.label}: ${d.enabled ? 'turn off' : 'stays off'}`); return; }
    const bits = [];
    if (e.enabled && !d.enabled) bits.push('turn on');
    if (e.width || e.refresh_mhz) bits.push(modeText({ width: e.width || d.mode.width, height: e.height || d.mode.height, refresh_mhz: e.refresh_mhz || d.mode.refresh_mhz }));
    if (e.primary) bits.push('primary');
    if (e.rotation) bits.push(`rotated ${e.rotation}°`);
    if (e.hdr !== null && d.hdr !== null) bits.push(e.hdr ? 'HDR on' : 'HDR off');
    if (e.x !== null && e.y !== null) bits.push(`at ${e.x}, ${e.y}`);
    lines.push(`${d.label}: ${bits.join(', ') || 'no change'}`);
  });
  if (!p.partial) {
    db.displays.filter(d => d.connected && d.enabled && !p.displays.some(e => idEq(e.id, d.id))).forEach(d => lines.push(`${d.label}: turn off (not in this profile)`));
  }
  if (p.audio) lines.push(`Sound: ${p.audio.name}`);
  if (p.run && p.run.enabled && p.run.command) lines.push(`Then run: ${p.run.command} ${p.run.args || ''}`.trim());
  if (p.ask_to_keep) lines.push(`Then ask to keep it (${db.settings.revert_seconds} s)`);
  return lines;
}

// ---------------------------------------------------------------- state and events

function viewFor(who) {
  const st = {
    app: db.app,
    you: who.admin ? { admin: true, device_id: null, device_name: 'This PC' } : { admin: false, device_id: who.device.id, device_name: who.device.name },
    displays: db.displays,
    profiles: db.profiles.map(p => Object.assign({}, p, { missing: p.displays.filter(e => !findDisplay(e)).map(e => e.label) })),
    active: db.profiles.filter(matches).map(p => p.id),
    pending: db.pending ? { id: db.pending.id, what: db.pending.what, remaining_ms: Math.max(0, db.pending.deadline - Date.now()), timeout_ms: db.pending.timeout_ms } : null,
    last: db.last,
    history: db.history.map(h => ({ id: h.id, at: Math.floor(h.at), what: h.what, result: h.result, can_undo: h.can_undo })),
    audio: db.audio,
    setup: db.setup,
    icons: ICONS,
    colors: db.colors,
    limits: { favourites: 4 },
  };
  if (who.admin) {
    st.settings = db.settings;
    st.devices = db.devices.map(d => ({ id: d.id, name: d.name, created: d.created, last_seen: d.last_seen }));
    st.lan = db.lan;
  }
  return clone(st);
}

const clients = new Set();
const enc = new TextEncoder();

function broadcast() {
  for (const c of clients) {
    if (!whoIs(c.token)) { c.close(); continue; }
    c.send(`event: state\ndata: ${JSON.stringify(viewFor(whoIs(c.token)))}\n\n`);
  }
}
setInterval(() => clients.forEach(c => c.send(': ping\n\n')), 15000);

function eventStream(token, signal) {
  let ctrl;
  const client = {
    token,
    send(text) { try { ctrl.enqueue(enc.encode(text)); } catch { clients.delete(client); } },
    close() { clients.delete(client); try { ctrl.close(); } catch { /* closed */ } },
  };
  const body = new ReadableStream({
    start(c) {
      ctrl = c;
      clients.add(client);
      // Split the first event across two chunks to exercise the parser.
      const text = `event: state\ndata: ${JSON.stringify(viewFor(whoIs(token)))}\n\n`;
      client.send(text.slice(0, 40));
      setTimeout(() => client.send(text.slice(40)), 30);
    },
    cancel() { clients.delete(client); },
  });
  if (signal) signal.addEventListener('abort', () => { clients.delete(client); try { ctrl.error(new DOMException('Aborted', 'AbortError')); } catch { /* done */ } });
  return new Response(body, { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
}

window.mockDrop = () => [...clients].forEach(c => c.close());
window.mockOffline = on => { offline = !!on; if (offline) window.mockDrop(); };

// ---------------------------------------------------------------- auth

function whoIs(token) {
  if (token === 'demo') return { admin: true };
  const dev = db.devices.find(d => d.token === token);
  if (dev) return { admin: false, device: dev };
  if (token && token.startsWith('dev-')) {
    const d = { id: 'dev' + seq++, name: 'Test phone', created: now(), last_seen: now(), token };
    db.devices.push(d);
    return { admin: false, device: d };
  }
  return null;
}

// ---------------------------------------------------------------- routes

class Fail extends Error { constructor(status, msg) { super(msg); this.status = status; } }
const need = (cond, status, msg) => { if (!cond) throw new Fail(status, msg); };
const prof = id => { const p = db.profiles.find(x => x.id === id); need(p, 404, 'That profile doesn\'t exist any more.'); return p; };
const disp = key => { const d = db.displays.find(x => x.key === key); need(d, 404, 'That display isn\'t connected any more.'); return d; };
const newId = name => (name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'profile') + '-' + (seq++);

function qrSvg(text) {
  // Not a real QR code: a stand-in pattern with the three corner squares.
  const n = 25;
  let seed = [...text].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7);
  const rnd = () => { seed = (seed * 1103515245 + 12345) >>> 0; return seed / 4294967296; };
  let d = '';
  const finder = (x, y) => { d += `M${x} ${y}h7v7h-7zM${x + 1} ${y + 1}v5h5v-5zM${x + 2} ${y + 2}h3v3h-3z`; };
  for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) {
    const inFinder = (x < 8 && y < 8) || (x > n - 9 && y < 8) || (x < 8 && y > n - 9);
    if (!inFinder && rnd() < 0.48) d += `M${x} ${y}h1v1h-1z`;
  }
  finder(0, 0); finder(n - 7, 0); finder(0, n - 7);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${n} ${n}" shape-rendering="crispEdges"><path fill="#000" fill-rule="evenodd" d="${d}"/></svg>`;
}

const routes = [
  ['GET', /^\/api\/state$/, (w) => viewFor(w)],
  ['POST', /^\/api\/apply$/, (w, b) => {
    const p = prof(b.profile);
    const notes = p.run && p.run.enabled && p.run.command ? [`Started ${p.run.command} ${p.run.args || ''}`.trim()] : [];
    change(p.name, () => applyProfileTo(p), p.ask_to_keep, notes);
    return { ok: true };
  }],
  ['POST', /^\/api\/preview$/, (w, b) => ({ ok: true, lines: previewLines(prof(b.profile)) })],
  ['POST', /^\/api\/adjust$/, (w, b) => {
    const d = disp(b.display);
    const bits = [];
    if (b.width !== undefined || b.refresh_mhz !== undefined) {
      const m = { width: b.width || d.mode.width, height: b.height || d.mode.height, refresh_mhz: b.refresh_mhz || d.mode.refresh_mhz };
      need(d.modes.some(x => x.width === m.width && x.height === m.height && x.refresh_mhz === m.refresh_mhz), 400, `${d.label} can't do ${modeText(m)}.`);
      bits.push(b.width !== undefined && (m.width !== d.mode.width || m.height !== d.mode.height) ? modeText(m) : hzText(m.refresh_mhz) + ' Hz');
    }
    if (b.enabled === false) need(db.displays.filter(x => x.connected && x.enabled).length > 1, 400, 'That\'s the only display that is on. Turn another one on first.');
    if (b.enabled !== undefined) bits.push(b.enabled ? 'on' : 'off');
    if (b.primary) bits.push('primary');
    if (b.hdr !== undefined) bits.push(b.hdr ? 'HDR on' : 'HDR off');
    if (b.scale !== undefined) bits.push(`scaling ${b.scale}%`);
    if (b.rotation !== undefined) bits.push(`rotated ${b.rotation}°`);
    change(`${d.label}: ${bits.join(', ')}`, () => {
      if (b.enabled === true && !d.enabled) {
        const right = Math.max(...db.displays.filter(x => x.enabled).map(x => x.x + (x.rotation % 180 ? x.mode.height : x.mode.width)));
        d.x = right; d.y = 0;
      }
      applyEntry(d, entry(d.id, d.label, {
        enabled: b.enabled === undefined ? null : b.enabled, primary: b.primary ? true : null,
        width: b.width || null, height: b.height || null, refresh_mhz: b.refresh_mhz || null,
        rotation: b.rotation === undefined ? null : b.rotation, hdr: b.hdr === undefined ? null : b.hdr, scale: b.scale === undefined ? null : b.scale,
      }));
      fixPrimary();
    }, true);
    return { ok: true };
  }],
  ['POST', /^\/api\/arrange$/, (w, b) => {
    change('New arrangement', () => {
      b.positions.forEach(p => { const d = disp(p.display); d.x = p.x; d.y = p.y; });
      fixPrimary();
    }, true);
    return { ok: true };
  }],
  ['POST', /^\/api\/confirm$/, (w, b) => {
    need(db.pending, 409, 'There is nothing waiting for an answer.');
    need(db.pending.id === b.id, 409, 'That question has already been answered.');
    finishPending('keep');
    return { ok: true };
  }],
  ['POST', /^\/api\/revert$/, (w, b) => {
    need(db.pending, 409, 'There is nothing to go back from.');
    need(!b.id || b.id === db.pending.id, 409, 'That change has already finished.');
    finishPending('revert');
    return { ok: true };
  }],
  ['POST', /^\/api\/undo$/, () => {
    const h = db.history.find(x => x.can_undo && x.before);
    need(h, 409, 'There is no earlier setup to go back to.');
    db.displays = clone(h.before);
    fixPrimary();
    h.can_undo = false;
    h.result = 'undone';
    db.last = { ok: true, message: `Went back to the setup before "${h.what}".`, notes: [], at: now() + Math.random() };
    broadcast();
    return { ok: true };
  }],
  ['POST', /^\/api\/panic$/, () => {
    const p = db.profiles.find(x => x.id === db.settings.panic_profile) || db.profiles[0];
    need(p, 409, 'There is no profile to go back to.');
    if (db.pending) { clearTimeout(pendingTimer); db.pending = null; }
    change(`${p.name} (emergency)`, () => applyProfileTo(p), false);
    return { ok: true };
  }],
  ['POST', /^\/api\/profiles$/, (w, b) => {
    need(b.name && b.name.trim(), 400, 'The profile needs a name.');
    const id = newId(b.name);
    db.profiles.push({ id, name: b.name.trim(), icon: 'star', color: db.colors[db.profiles.length % db.colors.length], favourite: false, partial: false,
      ask_to_keep: true, hotkey: null, audio: null, run: null, displays: currentEntries() });
    broadcast();
    return { ok: true, id, message: `Added "${b.name.trim()}".` };
  }],
  ['PUT', /^\/api\/profiles\/([^/]+)$/, (w, b, id) => {
    const p = prof(id);
    need(b.name && b.name.trim(), 400, 'The profile needs a name.');
    need(!b.favourite || p.favourite || db.profiles.filter(x => x.favourite).length < 4, 400, 'You can have up to 4 favourites.');
    if (!w.admin) { b.run = p.run; b.hotkey = p.hotkey; }
    const next = clone(b);
    delete next.missing;
    next.id = id;
    Object.keys(p).forEach(k => delete p[k]);
    Object.assign(p, next);
    broadcast();
    return { ok: true, message: `Saved "${p.name}".` };
  }],
  ['DELETE', /^\/api\/profiles\/([^/]+)$/, (w, b, id) => {
    prof(id);
    db.profiles = db.profiles.filter(p => p.id !== id);
    if (db.settings.panic_profile === id) db.settings.panic_profile = db.profiles[0] ? db.profiles[0].id : null;
    broadcast();
    return { ok: true };
  }],
  ['POST', /^\/api\/profiles\/([^/]+)\/duplicate$/, (w, b, id) => {
    const p = prof(id);
    const copy = Object.assign(clone(p), { id: newId(p.name), name: p.name + ' copy', favourite: false, hotkey: null });
    db.profiles.splice(db.profiles.indexOf(p) + 1, 0, copy);
    broadcast();
    return { ok: true, id: copy.id };
  }],
  ['POST', /^\/api\/profiles\/([^/]+)\/update-from-current$/, (w, b, id) => {
    const p = prof(id);
    if (p.partial) {
      p.displays.forEach(e => {
        const d = findDisplay(e);
        if (!d) return;
        const cur = currentEntries().find(c => idEq(c.id, e.id));
        Object.keys(e).forEach(k => { if (k !== 'id' && k !== 'label' && e[k] !== null) e[k] = cur[k]; });
      });
    } else {
      const keep = p.displays.filter(e => !findDisplay(e));
      p.displays = currentEntries().concat(keep);
    }
    broadcast();
    return { ok: true };
  }],
  ['POST', /^\/api\/profiles\/order$/, (w, b) => {
    need(Array.isArray(b.ids) && b.ids.length === db.profiles.length, 400, 'The list of profiles is out of date. Reload the page.');
    db.profiles.sort((a, c) => b.ids.indexOf(a.id) - b.ids.indexOf(c.id));
    broadcast();
    return { ok: true };
  }],
  ['GET', /^\/api\/export$/, () => ({ app: db.app.name, format: 1, exported: now(), profiles: db.profiles })],
  ['POST', /^\/api\/import\/check$/, (w, b) => {
    const f = b.file || {};
    need(Array.isArray(f.profiles), 400, 'That file has no profiles in it.');
    const unknown = [];
    f.profiles.forEach(p => (p.displays || []).forEach(e => {
      if (db.displays.some(d => idEq(d.id, e.id)) || unknown.some(u => idEq(u.id, e.id))) return;
      const guess = db.displays.find(d => d.label === e.label || d.id.make === (e.id || {}).make);
      unknown.push({ ref: 'r' + unknown.length, label: e.label, id: e.id, suggest: guess ? guess.key : null });
    }));
    return { ok: true, profiles: f.profiles.map(p => ({ name: p.name })), unknown, displays: db.displays.filter(d => d.connected).map(d => ({ key: d.key, label: d.label })) };
  }],
  ['POST', /^\/api\/import$/, (w, b) => {
    const f = b.file || {};
    need(Array.isArray(f.profiles), 400, 'That file has no profiles in it.');
    const check = routes.find(r => r[1].test('/api/import/check'))[2](w, b);
    f.profiles.forEach(p => {
      const copy = clone(p);
      copy.id = newId(p.name || 'imported');
      copy.favourite = false;
      copy.displays = (copy.displays || []).flatMap(e => {
        const u = check.unknown.find(x => idEq(x.id, e.id));
        if (!u) return [e];
        const key = (b.map || {})[u.ref];
        if (!key) return [];
        const d = disp(key);
        return [Object.assign(e, { id: clone(d.id), label: d.label })];
      });
      delete copy.missing;
      db.profiles.push(copy);
    });
    broadcast();
    return { ok: true, added: f.profiles.length };
  }],
  ['POST', /^\/api\/setup$/, (w, b) => {
    Object.entries(b.roles || {}).forEach(([role, key]) => {
      db.displays.forEach(d => { if (d.role === role) d.role = null; });
      if (key) disp(key).role = role;
    });
    db.setup = null;
    broadcast();
    return { ok: true };
  }],
  ['POST', /^\/api\/setup\/rescan$/, () => { broadcast(); return { ok: true, message: `Found ${db.displays.filter(d => d.connected).length} displays.` }; }],
  ['PUT', /^\/api\/devices\/me$/, (w, b) => {
    need(!w.admin, 400, 'The PC window isn\'t a paired device.');
    need(b.name && b.name.trim(), 400, 'The name can\'t be empty.');
    w.device.name = b.name.trim();
    broadcast();
    return { ok: true };
  }],
  ['DELETE', /^\/api\/devices\/me$/, (w) => {
    need(!w.admin, 400, "The PC window isn't a paired device.");
    db.devices = db.devices.filter(x => x !== w.device);
    broadcast();
    return { ok: true };
  }],
  ['PUT', /^\/api\/settings$/, (w, b) => {
    if (b.revert_seconds !== undefined) need(b.revert_seconds >= 5 && b.revert_seconds <= 60, 400, 'Pick between 5 and 60 seconds.');
    Object.assign(db.settings, b);
    broadcast();
    return { ok: true };
  }, true],
  ['POST', /^\/api\/autostart$/, (w, b) => { db.settings.autostart = !!b.on; broadcast(); return { ok: true }; }, true],
  ['POST', /^\/api\/pairing$/, () => {
    const abc = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
    const b = new Uint8Array(6);
    crypto.getRandomValues(b);
    db.pairCode = Array.from(b, x => abc[x % abc.length]).join('');
    const url = `${db.lan.url}/#pair=${db.pairCode}`;
    return { ok: true, code: db.pairCode, url, qr_svg: qrSvg(url), expires_in: 300 };
  }, true],
  ['PUT', /^\/api\/devices\/([^/]+)$/, (w, b, id) => {
    const d = db.devices.find(x => x.id === id);
    need(d, 404, 'That device isn\'t paired any more.');
    need(b.name && b.name.trim(), 400, 'The name can\'t be empty.');
    d.name = b.name.trim();
    broadcast();
    return { ok: true };
  }, true],
  ['DELETE', /^\/api\/devices\/([^/]+)$/, (w, b, id) => {
    need(db.devices.some(x => x.id === id), 404, 'That device isn\'t paired any more.');
    db.devices = db.devices.filter(x => x.id !== id);
    broadcast();
    return { ok: true };
  }, true],
];

async function handle(path, method, token, body, signal) {
  if (offline) throw new TypeError('Failed to fetch');
  if (path === '/api/events' && method === 'GET') {
    await sleep(80);
    const w = whoIs(token);
    if (!w) return json(401, { ok: false, error: 'Not paired.' });
    return eventStream(token, signal);
  }
  await sleep(150 + Math.random() * 300);
  if (path === '/api/pair' && method === 'POST') {
    const code = String(body.code || '').toUpperCase();
    if (code !== 'ABC123' && code !== db.pairCode) return json(400, { ok: false, error: 'That code doesn\'t match. Check it on the PC; codes only last a few minutes.' });
    const token = 'dev-' + Math.random().toString(36).slice(2, 10);
    db.devices.push({ id: 'dev' + seq++, name: body.name || 'New device', created: now(), last_seen: now(), token });
    db.pairCode = null;
    broadcast();
    return json(200, { ok: true, token });
  }
  const w = whoIs(token);
  if (!w) return json(401, { ok: false, error: 'Not paired.' });
  if (w.device) w.device.last_seen = now();
  for (const [m, re, fn, adminOnly] of routes) {
    const hit = method === m && path.match(re);
    if (!hit) continue;
    if (adminOnly && !w.admin) return json(403, { ok: false, error: 'Only the settings window on the PC can change this.' });
    try {
      return json(200, fn(w, body || {}, ...hit.slice(1).map(decodeURIComponent)));
    } catch (e) {
      if (e instanceof Fail) return json(e.status, { ok: false, error: e.message });
      console.error(e);
      return json(500, { ok: false, error: 'Something went wrong in the mock: ' + e.message });
    }
  }
  return json(404, { ok: false, error: `No such thing: ${method} ${path}` });
}

function json(status, data) {
  return new Response(JSON.stringify(data), { status, headers: { 'Content-Type': 'application/json' } });
}

window.fetch = async (input, init = {}) => {
  const url = new URL(typeof input === 'string' ? input : input.url, location.href);
  if (url.origin !== location.origin || !url.pathname.startsWith('/api/')) return realFetch(input, init);
  const method = (init.method || 'GET').toUpperCase();
  const auth = new Headers(init.headers || {}).get('Authorization') || '';
  const token = auth.replace(/^Bearer\s+/i, '');
  let body = null;
  if (init.body) { try { body = JSON.parse(init.body); } catch { return json(400, { ok: false, error: 'Bad JSON.' }); } }
  return handle(url.pathname, method, token, body, init.signal);
};

console.info('Mock server is on. Pairing code: ABC123. Tokens: demo (PC), dev-phone (phone), bad (401).');
})();
