'use strict';
/* Apogee, the manager's UI. Talks to the Rust side (src-tauri/src/main.rs) through Tauri's invoke/events/channels. */

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EYE = '<svg viewBox="0 0 20 20" width="17" height="17" aria-hidden="true"><path d="M1.8 10S5 4.5 10 4.5 18.2 10 18.2 10 15 15.5 10 15.5 1.8 10 1.8 10z" fill="none" stroke="currentColor" stroke-width="1.5"/><circle cx="10" cy="10" r="2.6" fill="none" stroke="currentColor" stroke-width="1.5"/></svg>';
const EYE_OFF = '<svg viewBox="0 0 20 20" width="17" height="17" aria-hidden="true"><path d="M1.8 10S5 4.5 10 4.5 18.2 10 18.2 10 15 15.5 10 15.5 1.8 10 1.8 10z" fill="none" stroke="currentColor" stroke-width="1.5"/><circle cx="10" cy="10" r="2.6" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M3 17L17 3" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>';

/* App settings: kept in settings.json in the manager's folder (see get_settings / save_settings). */
const DEFAULT_SETTINGS = {
  theme: 'system', // system | light | dark
  startPage: 'dashboard', // dashboard | last: what the app opens on
  lastDevice: null,
  showNearby: true, // the dashboard lists devices on the network that aren't added
  termFontSize: 13,
  termScrollback: 5000,
  termCursorBlink: true,
  historyMinutes: 5, // how far back the overview's small charts go
  tempUnit: 'c', // c | f
  confirmServerActions: true, // ask before stop, restart and kill
  crashAlerts: true,
  notifyAlerts: true, // Windows notifications for devices' alerts
  alertSeen: {}, // fingerprint -> the newest alert id already shown
  updateRepo: '', // GitHub "owner/name" for updates; empty: the one the agent (or this app) was built from
  customTheme: null, // a theme id (themes.js), or null for the app's own look
  editorFontSize: 13,
  editorWordWrap: false,
  editorMinimap: true,
  uiScale: 100, // percent, 50 to 150: the whole window's size
  sidebarWidth: 264, // px, dragged at the sidebar's edge
  chartDetails: false, // the device overview's chart is expanded
  sideStats: {}, // fingerprint -> instance -> the figures under its name in the sidebar (see SIDE_STATS)
};
const SIDEBAR_MIN = 200, SIDEBAR_MAX = 480;

const S = {
  settings: { ...DEFAULT_SETTINGS },
  themes: [], // custom themes saved on this PC
  themeBase: null, // light or dark when the custom theme says so
  clip: null, // copied or cut files: { fp, cut, paths }
  page: null, // 'settings' while the app settings are open
  devices: { known: [], nearby: [] },
  selected: null,
  conn: {}, // fingerprint -> connected-device state
  pw: {}, // fingerprint -> password, in memory for this session only (to reconnect after setup restarts the agent)
  restarting: {}, // fingerprint -> true while the agent restarts after setup
};

/* ---------------- small helpers ---------------- */
const fmtBytes = (b) => {
  if (b == null) return '–';
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
};
const fmtRate = (b) => `${fmtBytes(b)}/s`;
const fmtPct = (p) => (p == null ? '–' : `${p.toFixed(p < 10 ? 1 : 0)}%`);
const fmtDur = (s) => {
  if (s == null) return '–';
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  if (d) return `${d}d ${h}h`;
  if (h) return `${h}h ${m}m`;
  if (m) return `${m}m`;
  return `${Math.floor(s)}s`;
};
const ago = (unix) => fmtDur(Math.max(0, Date.now() / 1000 - unix));
const stateLabel = { not_configured: 'Not set up', stopped: 'Stopped', starting: 'Starting…', running: 'Running', stopping: 'Stopping…', crashed: 'Crashed' };
const onEnter = (el, fn) => { if (el) el.addEventListener('keydown', (e) => { if (e.key === 'Enter') fn(); }); };

/** A password input with a show/hide button. */
const pwField = (cls, attrs = '') => `<div class="pw-wrap"><input type="password" class="${cls}" ${attrs}><button type="button" class="reveal" tabindex="-1" title="Show password" aria-label="Show password">${EYE}</button></div>`;
document.addEventListener('click', (e) => {
  const b = e.target.closest('.reveal');
  if (!b) return;
  const i = b.parentElement.querySelector('input');
  const show = i.type === 'password';
  i.type = show ? 'text' : 'password';
  b.innerHTML = show ? EYE_OFF : EYE;
  b.title = show ? 'Hide password' : 'Show password';
  i.focus();
});

function toast(msg, bad = false) {
  const t = $('#toast');
  t.textContent = msg;
  t.className = 'show' + (bad ? ' bad' : '');
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (t.className = ''), bad ? 5000 : 2600);
}

/** A message with one action, such as Undo; it stays a little longer. */
function toastAction(msg, label, fn) {
  const t = $('#toast');
  t.innerHTML = `<span></span><button class="toast-act"></button>`;
  t.firstChild.textContent = msg;
  const b = t.lastChild;
  b.textContent = label;
  b.onclick = () => { t.className = ''; fn(); };
  t.className = 'show act';
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (t.className = ''), 7000);
}

/** Follows a job of the device: `on` gets each of its messages, the ones that came already too, until it's done. */
function followJob(c, id, on) {
  const early = c.early[id] || [];
  delete c.early[id];
  c.jobs[id] = on;
  // `on` stops following when the job is done
  for (const ev of early) c.jobs[id]?.(ev);
}

async function req(fp, op, quiet = false) {
  try {
    return await invoke('request', { fingerprint: fp, op });
  } catch (e) {
    if (!quiet) toast(String(e), true);
    throw e;
  }
}

/* ---------------- theme ---------------- */
function allTerms(c) {
  return [...Object.values(c.consoles || {}), ...c.shells].filter((t) => t && t.term);
}
const darkQuery = matchMedia('(prefers-color-scheme: dark)');
const resolveTheme = (pref) => (pref === 'light' || pref === 'dark' ? pref : darkQuery.matches ? 'dark' : 'light');
/** Applies a theme preference (system, light or dark) to the window and the open terminals. */
function applyTheme(pref) {
  const t = S.themeBase || resolveTheme(pref);
  document.documentElement.dataset.theme = t;
  // remembered here too, so the next start paints the right colours before the settings have loaded
  try { localStorage.setItem('theme', t); } catch (_) {}
  for (const c of Object.values(S.conn)) for (const x of allTerms(c)) x.term.options.theme = termTheme();
  if (typeof defineMonacoThemes === 'function') defineMonacoThemes();
  if (typeof refreshThemeBoxes === 'function') refreshThemeBoxes();
}
darkQuery.addEventListener('change', () => { if (S.settings.theme === 'system') applyTheme('system'); });
function termTheme() {
  const cs = getComputedStyle(document.documentElement);
  const v = (n) => cs.getPropertyValue(n).trim();
  return { background: v('--term-bg'), foreground: v('--term-fg'), cursor: v('--accent'), selectionBackground: v('--accent-soft') };
}
(function initTheme() {
  let t = null;
  try { t = localStorage.getItem('theme'); } catch (_) {}
  document.documentElement.dataset.theme = t || resolveTheme('system');
})();

/* ---------------- app settings ---------------- */
async function loadSettings() {
  try {
    const saved = await invoke('get_settings');
    for (const k of Object.keys(DEFAULT_SETTINGS)) if (saved && k in saved) S.settings[k] = saved[k];
  } catch (_) {}
  applyTheme(S.settings.theme);
  applyUiScale();
  applySidebarWidth();
}
/** The UI scale: the window's own zoom (in the app), so everything stays sharp. */
function applyUiScale() {
  const pct = Math.max(50, Math.min(150, Number(S.settings.uiScale) || 100));
  invoke('set_ui_scale', { scale: pct / 100 }).catch(() => { document.documentElement.style.zoom = String(pct / 100); });
}
function applySidebarWidth() {
  const w = Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, Number(S.settings.sidebarWidth) || 264));
  document.documentElement.style.setProperty('--side-w', `${w}px`);
}
/** Dragging the sidebar's right edge resizes it; a double-click puts it back. */
function initSidebarResize() {
  const h = document.createElement('div');
  h.className = 'side-resize';
  h.title = 'Drag to resize · double-click to reset';
  h.setAttribute('role', 'separator');
  h.setAttribute('aria-orientation', 'vertical');
  $('#sidebar').appendChild(h);
  h.onpointerdown = (e) => {
    e.preventDefault();
    h.setPointerCapture(e.pointerId);
    const x0 = e.clientX, w0 = $('#sidebar').getBoundingClientRect().width;
    document.body.classList.add('resizing');
    h.onpointermove = (m) => {
      S.settings.sidebarWidth = Math.round(Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, w0 + m.clientX - x0)));
      applySidebarWidth();
    };
    h.onpointerup = () => {
      h.onpointermove = null;
      document.body.classList.remove('resizing');
      setSettings({ sidebarWidth: S.settings.sidebarWidth });
      window.dispatchEvent(new Event('resize')); // terminals and the editor fit the new width
    };
  };
  h.ondblclick = () => { setSettings({ sidebarWidth: DEFAULT_SETTINGS.sidebarWidth }); applySidebarWidth(); window.dispatchEvent(new Event('resize')); };
}
let saveTimer = null;
/** Changes settings and saves them (a moment later, so a slider doesn't write on every step). */
function setSettings(patch) {
  Object.assign(S.settings, patch);
  clearTimeout(saveTimer);
  saveTimer = setTimeout(saveSettingsNow, 300);
}
function saveSettingsNow() {
  clearTimeout(saveTimer);
  return invoke('save_settings', { settings: S.settings }).catch((e) => toast(`Couldn't save the settings: ${e}`, true));
}
const historyLen = () => Math.round((S.settings.historyMinutes * 60) / 2); // samples arrive every 2 s
const fmtTemp = (c) => (c == null ? '–' : S.settings.tempUnit === 'f' ? `${(c * 9 / 5 + 32).toFixed(0)}°F` : `${c.toFixed(0)}°C`);
/** Font size, scrollback and cursor for every open terminal. */
function applyTermSettings() {
  for (const c of Object.values(S.conn)) {
    for (const x of allTerms(c)) {
      if (!x.term) continue;
      x.term.options.fontSize = S.settings.termFontSize;
      x.term.options.scrollback = S.settings.termScrollback;
      if (x.kind === 'system') x.term.options.cursorBlink = S.settings.termCursorBlink;
      try { x.fit.fit(); } catch (_) {}
    }
  }
}

/* ---------------- sidebar ---------------- */
async function refreshDevices() {
  try {
    S.devices = await invoke('list_devices');
  } catch (e) {
    return;
  }
  renderSidebar();
  // descriptions can change from another view: keep the open device's header current
  for (const fp of Object.keys(S.conn)) renderHeaderDesc(fp);
  if (!S.selected && !S.page) renderMain();
}

const knownDevice = (fp) => S.devices.known.find((d) => d.fingerprint === fp);
/** The description beside the page title: the instance's on an instance page, the device's otherwise. */
function renderHeaderDesc(fp) {
  const c = S.conn[fp];
  if (!c?.root) return;
  const x = c.inst && instOf(c, c.inst);
  setDescText($('.dev-desc', c.root), x ? x.description : knownDevice(fp)?.description);
}
function setDescText(el, desc) {
  if (!el) return;
  el.textContent = desc || '';
  el.title = desc || '';
  el.hidden = !desc;
}

function deviceStatus(d) {
  const c = S.conn[d.fingerprint];
  if (S.restarting[d.fingerprint]) return { dot: 'starting', sub: 'restarting…' };
  if (c) {
    if (!c.info.setup_done) return { dot: 'starting', sub: 'setup not finished' };
    const list = c.list || [];
    const states = list.map((x) => instState(c, x.id));
    const running = states.filter((x) => x === 'running' || x === 'starting').length;
    const dot = states.includes('crashed') ? 'crashed' : running ? 'running' : 'connected';
    const sub = !list.length ? 'connected · no instances' : `${list.length} instance${list.length === 1 ? '' : 's'}${running ? ` · ${running} running` : ''}`;
    return { dot, sub };
  }
  return d.online ? { dot: 'online', sub: 'online' } : { dot: '', sub: 'not seen on the network' };
}

/* What an instance can show under its name while it runs, as chosen in its settings: [key, label, text, Rust only] */
const SIDE_STATS = [
  ['fps', 'FPS', ({ game }) => game?.fps != null && `${game.fps.toFixed(0)} FPS`, true],
  ['players', 'Players', ({ game }) => game?.players != null && `${game.players}/${game.max_players ?? '–'} players`, true],
  ['uptime', 'Uptime', ({ proc }) => proc && `up ${fmtDur(proc.uptime_secs)}`],
  ['memory', 'Memory', ({ proc }) => proc && fmtBytes(proc.rss)],
  ['cpu', 'CPU', ({ proc, threads }) => proc && `${fmtPct(proc.cpu_percent / threads)} CPU`],
  ['entities', 'Entities', ({ game }) => game?.entities != null && `${game.entities.toLocaleString()} entities`, true],
];
const sideStatsOf = (fp, id) => S.settings.sideStats?.[fp]?.[id] || ['fps'];
/** Sets an instance's sidebar figures (null: forgets them). */
function setSideStats(fp, id, keys) {
  const mine = { ...(S.settings.sideStats?.[fp] || {}) };
  if (keys) mine[id] = keys; else delete mine[id];
  setSettings({ sideStats: { ...S.settings.sideStats, [fp]: mine } });
}
/** Writes the figures into the sidebar as it stands (they change every 2 seconds). */
function paintSideStats(fp) {
  const c = S.conn[fp];
  for (const b of $$('#device-list .inst-item[data-inst]')) {
    if (b.dataset.fp !== fp) continue;
    const id = b.dataset.inst;
    const live = c && instUp(c, id) && c.stats?.instances?.find((k) => k.id === id);
    const now = { game: live?.game, proc: live?.process, threads: c?.stats?.system?.cpu_cores?.length || 1 };
    const on = live ? sideStatsOf(fp, id) : [];
    const box = $('.side-stats', b);
    box.innerHTML = SIDE_STATS.filter(([k]) => on.includes(k)).map(([, , text]) => text(now)).filter(Boolean).map((t) => `<span>${esc(t)}</span>`).join('');
    box.hidden = !box.firstChild;
  }
}

function renderSidebar() {
  const list = $('#device-list');
  if (!S.devices.known.length) {
    list.innerHTML = `<div class="muted small" style="padding:8px">No devices yet.</div>`;
    return;
  }
  list.innerHTML = S.devices.known
    .map((d) => {
      const st = deviceStatus(d);
      const c = S.conn[d.fingerprint];
      const here = S.selected === d.fingerprint && !S.page;
      // a connected device lists its instances under it
      const insts = c?.info.setup_done && c.list ? c.list.map((x) => {
        const state = instState(c, x.id);
        return `<button class="inst-item ${here && c.inst === x.id ? 'active' : ''}" data-fp="${esc(d.fingerprint)}" data-inst="${esc(x.id)}" title="${esc(x.description || x.name)}"><span class="dot ${state === 'stopped' ? '' : state}"></span><span class="meta"><span class="name">${esc(x.name)}</span><span class="side-stats" hidden></span></span></button>`;
      }).join('') + tasksOf(d.fingerprint).map((t) => `<button class="inst-item task ${t.state}" data-task="${t.key}" title="${t.state === 'failed' ? 'Install failed: click for details' : 'Installing: click for progress'}"><span class="dot ${t.state === 'failed' ? 'crashed' : 'starting'}"></span><span class="name">${esc(t.name)}</span><span class="t-pct">${taskPct(t)}</span></button>`).join('') : '';
      return `<button class="dev-item ${here && !c?.inst ? 'active' : ''}" data-fp="${esc(d.fingerprint)}" title="${esc(d.description || '')}">
        <span class="dot ${st.dot}"></span>
        <span class="meta"><div class="name">${esc(d.name)}</div><div class="sub">${esc(st.sub)}</div></span>
      </button>${insts ? `<div class="inst-list">${insts}</div>` : ''}`;
    })
    .join('');
  for (const fp of Object.keys(S.conn)) paintSideStats(fp);
  $$('.dev-item', list).forEach((b) => (b.onclick = () => select(b.dataset.fp, null)));
  $$('.inst-item', list).forEach((b) => (b.onclick = () => (b.dataset.task ? showTask(b.dataset.task) : select(b.dataset.fp, b.dataset.inst))));
}

/* ---------------- activity: what's going on, above the sidebar's buttons ---------------- */
/** Installs (S.tasks) and transfers or jobs (from the transfers panel), each with its progress; click to open. */
S.activity = {};
function activitySet(key, a) { S.activity[key] = a; renderActivitySoon(); }
function activityDone(key) { delete S.activity[key]; renderActivitySoon(); }
let activityFrame = 0;
function renderActivitySoon() {
  if (activityFrame) return;
  activityFrame = requestAnimationFrame(() => { activityFrame = 0; renderActivity(); });
}
function renderActivity() {
  const box = $('#activity');
  if (!box) return;
  const items = [
    ...Object.values(S.tasks || {}).filter((t) => t.state !== 'done').map((t) => ({
      key: t.key, label: `${t.state === 'failed' ? 'Failed' : 'Installing'} ${t.name}`, frac: t.state === 'running' ? t.progress : null,
      pct: taskPct(t), bad: t.state === 'failed', open: () => showTask(t.key), title: `${S.conn[t.fp]?.info.name || ''}: ${t.state === 'failed' ? t.error : t.line || t.phase}`,
    })),
    ...Object.entries(S.activity).map(([key, a]) => ({ key, label: a.label, frac: a.frac, pct: a.frac != null ? `${Math.round(a.frac * 100)}%` : '…', open: a.open, title: a.line || a.label })),
  ];
  box.hidden = !items.length;
  if (!items.length) { box.innerHTML = ''; return; }
  // rebuilt only when the list changes; otherwise only the figures move
  const sig = items.map((i) => `${i.key}:${i.label}:${i.bad ? 1 : 0}`).join('|');
  if (box.dataset.sig !== sig) {
    box.dataset.sig = sig;
    box.innerHTML = `<div class="side-label act-head">Activity <span class="act-n">${items.length}</span></div>${items.map((i) => `<button class="act-item ${i.bad ? 'bad' : ''}" data-key="${esc(i.key)}"><span class="act-row"><span class="act-label"></span><span class="act-pct mono"></span></span><span class="act-bar"><i></i></span></button>`).join('')}`;
    $$('.act-item', box).forEach((b, n) => {
      $('.act-label', b).textContent = items[n].label;
      b.onclick = () => items[n].open?.();
    });
  }
  $$('.act-item', box).forEach((b, n) => {
    const i = items[n];
    b.title = i.title || '';
    $('.act-pct', b).textContent = i.pct;
    const bar = $('.act-bar', b);
    bar.classList.toggle('busy', i.frac == null && !i.bad);
    $('i', bar).style.width = `${(i.frac ?? 0) * 100}%`;
  });
}

/** Removes terminal colour and cursor codes (ESC [ … letter, and a lone ESC). */
const stripAnsi = (t) => t.replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b[@-_]?/g, '').replace(/\r/g, '');

/* ---------------- unsaved changes ---------------- */
/**
 * The open page's unsaved changes, if it has any (instance settings): { fp, id, what, dirty(), save(), discard() }.
 * Anything that leaves that page asks first, through confirmLeave().
 */
function guardActive() {
  // a device's own pages (Settings, Alerts) each keep theirs; instance settings use S.guard
  const sel = S.selected && S.conn[S.selected];
  const g = sel && !sel.inst && S.devGuards?.[`${S.selected}:${sel.tab}`] || S.guard;
  if (!g) return null;
  const c = S.conn[g.fp];
  // only while that page is the one on screen
  if (!c || S.page || S.selected !== g.fp || (c.inst || null) !== (g.id || null) || c.tab !== (g.tab || 'isettings')) return null;
  return g.dirty() ? g : null;
}
/**
 * A settings page's save bar: hidden until something changed, then pinned to the bottom of the page with Cancel
 * and Save (and `extra` buttons, [[key, label]]). `dirty()` says whether there's anything to save; call
 * update() after a change. `save(key)` gets "save" or an extra's key.
 */
function saveBar(view, { dirty, save, cancel, extra = [] }) {
  view.querySelector(':scope > .save-bar')?.remove();
  const bar = document.createElement('div');
  bar.className = 'save-bar';
  bar.setAttribute('role', 'region');
  bar.setAttribute('aria-label', 'Unsaved changes');
  bar.innerHTML = `<span class="sb-note">Unsaved changes</span><span class="spacer"></span><button class="btn" data-sb="cancel">Cancel</button>${extra.map(([k, l]) => `<button class="btn" data-sb="${k}">${esc(l)}</button>`).join('')}<button class="btn primary" data-sb="save">Save</button>`;
  view.append(bar);
  let busy = false;
  const update = () => {
    if (!bar.isConnected) return;
    const show = busy || dirty();
    bar.classList.toggle('show', show);
    view.classList.toggle('has-bar', show);
  };
  /** Saves; resolves true when nothing is left unsaved. */
  const run = async (key = 'save') => {
    busy = true;
    bar.querySelectorAll('button').forEach((x) => (x.disabled = true));
    try { await save(key); } catch (_) {} finally { busy = false; bar.querySelectorAll('button').forEach((x) => (x.disabled = false)); update(); }
    return !dirty();
  };
  bar.querySelectorAll('[data-sb]').forEach((b) => (b.onclick = () => (b.dataset.sb === 'cancel' ? cancel() : run(b.dataset.sb))));
  update();
  return { update, el: bar, save: run };
}
/** Asks to save or discard unsaved changes before leaving the page. Resolves to true to go on. */
async function confirmLeave() {
  const g = guardActive();
  if (!g) return true;
  const k = await choose('Save your changes?', `${g.what} has changes that aren’t saved yet.`, [['x', 'Cancel'], ['discard', 'Discard'], ['save', 'Save', true]]);
  if (k === 'save') return !!(await g.save());
  if (k === 'discard') { g.discard(); return true; }
  return false;
}
/** Switches tab, asking first about unsaved changes. */
async function goTab(fp, tab) {
  const c = S.conn[fp];
  if (!c || c.tab === tab) return;
  if (!(await confirmLeave())) return;
  showTab(fp, tab);
}

/** Opens a device (or, with null, the dashboard); with `inst`, one of its instances (null: the device itself). */
async function select(fp, inst) {
  const cur = fp && S.conn[fp];
  const same = !S.page && S.selected === fp && (inst === undefined || !cur || cur.inst === inst);
  // the page that's already open: nothing is left, so nothing to ask
  if (!same && !(await confirmLeave())) return;
  S.page = null;
  S.selected = fp;
  const c = fp && S.conn[fp];
  if (c && inst !== undefined && c.inst !== inst) {
    c.inst = inst;
    c.tab = inst ? 'ioverview' : 'overview';
  }
  if (fp && S.settings.lastDevice !== fp) setSettings({ lastDevice: fp });
  renderSidebar();
  renderMain();
  $('#app-settings')?.classList.remove('on');
}

async function openAppSettings() {
  if (S.page === 'settings' || !(await confirmLeave())) return;
  S.page = 'settings';
  renderSidebar();
  renderMain();
  $('#app-settings')?.classList.add('on');
}

/* ---------------- main area ---------------- */
const addrOf = (n) => {
  const ip = (n.addrs || []).find((a) => !a.includes(':')) || (n.addrs || [])[0] || n.host;
  return ip.includes(':') ? `[${ip}]:${n.port}` : `${ip}:${n.port}`;
};
const nearbyMode = (n) => (n.mode === 'full' ? 'full system' : n.mode === 'server' ? 'server only' : 'waiting for setup');

function renderMain() {
  const main = $('#main');
  if (S.page === 'settings') {
    main.replaceChildren(settingsPage());
    return;
  }
  const fp = S.selected;
  const known = S.devices.known.find((d) => d.fingerprint === fp);
  if (!fp || !known) {
    S.selected = null;
    main.replaceChildren(homePage());
    return;
  }
  if (S.restarting[fp]) {
    main.replaceChildren(restartingPage(known));
    return;
  }
  const c = S.conn[fp];
  if (!c) {
    main.replaceChildren(connectPage(known));
    return;
  }
  if (!c.info.setup_done) {
    if (!c.wizEl) c.wizEl = wizard(fp);
    main.replaceChildren(c.wizEl);
    return;
  }
  if (!c.root) buildDevice(fp);
  if (c.inst && !instOf(c, c.inst)) { c.inst = null; c.tab = 'overview'; }
  main.replaceChildren(c.root);
  renderScope(fp);
  showTab(fp, c.tab);
}

function homePage() {
  const el = document.createElement('div');
  el.className = 'page';
  const known = S.devices.known;
  const nearby = S.settings.showNearby ? S.devices.nearby : [];
  const live = known.filter((d) => S.conn[d.fingerprint]).length;
  const summary = known.length
    ? `${known.length} paired${live ? ` · ${live} connected` : ''}${nearby.length ? ` · ${nearby.length} more on your network` : ''}`
    : null;
  el.innerHTML = `<div class="center">
    <h1 class="greeting">${known.length ? 'Devices' : 'No devices yet'}</h1>
    <p class="lede">${summary ? esc(summary) : 'Install the agent on a Raspberry Pi or Linux PC with <span class="mono">sudo bash install.sh</span>, then add it here.'}</p>
    ${!known.length ? `<div style="margin:-8px 0 32px"><button class="btn primary" id="home-add">Add a device</button></div>` : ''}
    ${known.length ? `<div class="list">${known.map((d) => { const st = deviceStatus(d); return `<button class="list-item" data-fp="${esc(d.fingerprint)}"><span class="dot ${st.dot}"></span><span class="meta"><div>${esc(d.name)}</div><div class="muted small">${d.description ? `${esc(d.description)} · ` : ''}${esc(st.sub)}</div></span><span class="chev">›</span></button>`; }).join('')}</div>` : ''}
    ${nearby.length ? `<h2 class="section-label">On your network, not added yet</h2><div class="list">${nearby.map((n) => `<button class="list-item" data-addr="${esc(addrOf(n))}"><span class="dot online"></span><span class="meta"><div>${esc(n.name)}</div><div class="muted small mono">${esc(addrOf(n))} · ${nearbyMode(n)}</div></span><span class="btn small">Add</span></button>`).join('')}</div>` : ''}
  </div>`;
  $$('[data-fp]', el).forEach((b) => (b.onclick = () => select(b.dataset.fp)));
  $$('[data-addr]', el).forEach((b) => (b.onclick = () => addDevice(b.dataset.addr)));
  const a = $('#home-add', el);
  if (a) a.onclick = () => addDevice();
  return el;
}

function restartingPage(d) {
  const el = document.createElement('div');
  el.className = 'page';
  el.innerHTML = `<div class="center" style="max-width:480px;text-align:center"><h1 class="greeting" style="font-size:28px">${esc(d.name)}</h1><p class="lede">${S.restarting[d.fingerprint] === 'update' ? 'The agent is installing its update and restarting. Reconnecting…' : 'The agent is restarting with the new settings. Reconnecting…'}</p><div class="progress"><i style="width:100%;opacity:.35"></i></div></div>`;
  return el;
}

function connectPage(d) {
  const el = document.createElement('div');
  el.className = 'page';
  el.innerHTML = `<div class="center" style="max-width:480px">
    <h1 class="greeting" style="font-size:32px">${esc(d.name)}</h1>
    <p class="muted" style="margin:0 0 8px">${d.description ? esc(d.description) : ''} <button class="ghost small" id="edit-desc">${d.description ? 'Edit description' : 'Add a description'}</button></p>
    <p class="lede" style="margin-bottom:24px"><span class="dot ${d.online ? 'online' : ''}" style="display:inline-block;margin-right:8px"></span>${d.online ? 'Online' : 'Not seen on the network right now'}</p>
    <div class="card">
      <label class="field" style="margin-top:0">Password for <b>${esc(d.user || '')}</b></label>
      ${pwField('pw', 'autocomplete="current-password"')}
      <div class="error" id="err"></div>
      <div class="row" style="margin-top:8px"><button class="btn primary" id="go">Connect</button><span class="spacer"></span><button class="ghost small" id="forget">Forget this device</button></div>
    </div>
    <p class="muted small" style="margin-top:16px">Last address: ${esc(d.addr)} · ID ${esc(d.short_fp)}</p>
  </div>`;
  const go = async () => {
    const b = $('#go', el);
    b.disabled = true;
    b.textContent = 'Connecting…';
    $('#err', el).textContent = '';
    const pw = $('.pw', el).value;
    try {
      const info = await invoke('connect', { fingerprint: d.fingerprint, password: pw });
      S.pw[d.fingerprint] = pw;
      S.conn[d.fingerprint] = newConn(info);
      await loadStatus(d.fingerprint);
      manageConnected(d.fingerprint);
      await refreshDevices();
      renderMain();
    } catch (e) {
      $('#err', el).textContent = String(e);
      b.disabled = false;
      b.textContent = 'Connect';
    }
  };
  $('#go', el).onclick = go;
  onEnter($('.pw', el), go);
  $('#forget', el).onclick = () => forgetDevice(d);
  $('#edit-desc', el).onclick = () => editDescription(d.fingerprint, () => { if (S.selected === d.fingerprint && !S.conn[d.fingerprint]) renderMain(); });
  setTimeout(() => $('.pw', el)?.focus(), 30);
  return el;
}

function newConn(info) {
  return { info, list: null, st: {}, inst: null, stats: null, tab: 'overview', root: null, wizEl: null, consoles: {}, shells: [], shellSeq: 0, activeShell: null, hist: { cpu: [], mem: [] }, ihist: {}, jobs: {}, early: {}, uploads: {} };
}

/* ---------------- instances: the servers on a device ---------------- */
const instOf = (c, id) => (c.list || []).find((x) => x.id === id);
const instState = (c, id) => c.st[id]?.state || 'stopped';
const instUp = (c, id) => ['running', 'starting'].includes(instState(c, id));

/** Asks the device for its instances (and their states). */
async function loadStatus(fp) {
  const c = S.conn[fp];
  if (!c || !c.info.setup_done) return;
  try {
    const r = await invoke('request', { fingerprint: fp, op: { op: 'list_instances' } });
    c.list = r.instances;
    c.rootDir = r.root;
    c.arch = r.arch;
    c.agentUser = r.agent_user;
    c.limitsSupport = r.limits;
    c.threads = r.threads;
    // agents up to 1.2.0 said 1024 times too much, and the limits set by it are as much too large
    c.memTotal = r.mem_total;
    if (!has(c, 'file_search')) {
      c.memTotal /= 1024;
      for (const { limits: l } of c.list) if (l?.memory_mb * 2 ** 20 > c.memTotal) l.memory_mb = l.memory_mb >= 256 * 1024 ? Math.round(l.memory_mb / 1024) : 0;
    }
    if (!c.histSettings) historySettings(fp).then(() => { if (S.selected === fp && c.root) { if (c.tab === 'overview') renderOverview(fp); if (c.tab === 'ioverview') renderInstOverview(fp); } });
    for (const x of r.instances) if (x.status) c.st[x.id] = x.status;
  } catch (_) {
    c.list = c.list || [];
  }
}

/* ---------------- a connected, set-up device ---------------- */
function buildDevice(fp) {
  const c = S.conn[fp];
  const i = c.info;
  const root = document.createElement('div');
  root.style.cssText = 'display:flex;flex-direction:column;height:100%;min-height:0';
  const full = i.mode === 'full';
  root.innerHTML = `
    <div class="topbar">
      <div class="scope">
        <h1 class="scope-title"><button class="crumb-dev" title="${esc(i.name)}">${esc(i.name)}</button><span class="crumb-inst" hidden><span class="crumb-sep">/</span><span class="crumb-name"></span></span></h1>
        <span class="dev-desc muted" hidden></span>
        <span class="scope-meta row" style="gap:12px"></span>
      </div>
      <button class="ghost small" data-act="disconnect">Disconnect</button>
    </div>
    <div class="tabs"><div class="tab-row"></div></div>
    <div class="view" data-view="overview"><div class="scroll"><div class="insts"></div><div class="ov"></div></div></div>
    <div class="view" data-view="ioverview"><div class="scroll"><div class="iov"></div><div class="imaint"></div></div></div>
    ${manageViewsHtml()}
    <div class="view" data-view="console">
      <div class="term-wrap"><div class="term-bar"><span class="dot"></span><span class="t-status">Console</span><span class="seg" role="tablist" aria-label="Console"><button role="tab" data-cmode="live" class="on">Live</button><button role="tab" data-cmode="logs">Logs</button></span><span class="spacer"></span><span class="t-note"></span></div><div class="console-stack"></div><div class="logs-view" hidden></div></div>
    </div>
    <div class="view" data-view="terminal">
      ${full ? `<div class="term-wrap"><div class="term-tabs"><span class="tabs-list" style="display:contents"></span><button class="term-add" data-act="add-shell" title="New terminal tab"><svg viewBox="0 0 16 16" width="14" height="14"><path d="M8 3v10M3 8h10" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg></button></div><div class="term-stack"></div></div>`
        : `<div class="scroll"><div class="center" style="padding-top:64px;max-width:520px"><h2 class="greeting" style="font-size:28px">No system terminal</h2><p class="lede">This device is in <b>server-only</b> mode: the manager reaches the server and its folder, nothing else. To change that, run <span class="mono">sudo satellite-agent reset-setup</span> on the device and set it up again.</p></div></div>`}
    </div>
    <div class="view" data-view="files"></div>
    <div class="view" data-view="settings"><div class="scroll"><div class="settings"></div></div></div>
    <div class="view" data-view="isettings"><div class="scroll"><div class="isettings"></div></div></div>`;
  $('.crumb-dev', root).onclick = () => select(fp, null);
  $$('[data-cmode]', root).forEach((b) => (b.onclick = () => setConsoleMode(fp, b.dataset.cmode)));
  $('[data-act=disconnect]', root).onclick = async () => {
    if (!(await confirmLeave())) return;
    const busy = Object.values(S.tasks || {}).filter((t) => t.fp === fp && t.state === 'running');
    if (busy.length) {
      const k = await choose('Disconnect during an install?', `${busy.map((t) => t.name).join(', ')} ${busy.length === 1 ? 'is' : 'are'} still being installed. The device may finish on its own, but this manager stops following it, and the instance isn't added: you'd add it later from its folder.`, [['x', 'Cancel'], ['go', 'Disconnect anyway', true]]);
      if (k !== 'go') return;
    }
    const open = typeof unsavedEditors === 'function' ? unsavedEditors(fp) : [];
    if (open.length) {
      const k = await choose('Disconnect with unsaved files?', `${open.map((e) => e.name).join(', ')} ${open.length === 1 ? 'has' : 'have'} changes that aren’t saved on the device.`, [['x', 'Cancel'], ['go', 'Disconnect anyway', true]]);
      if (k !== 'go') return;
    }
    await invoke('disconnect', { fingerprint: fp });
    dropConn(fp);
  };
  const add = $('[data-act=add-shell]', root);
  if (add) add.onclick = () => openShell(fp);
  c.root = root;
  renderHeaderDesc(fp);
  renderOverview(fp);
  renderSettings(fp);
}

/** The header and tabs for what's open: the device itself, or one of its instances. */
function renderScope(fp) {
  const c = S.conn[fp];
  if (!c?.root) return;
  const i = c.info;
  const x = c.inst && instOf(c, c.inst);
  const full = i.mode === 'full';
  $('.crumb-inst', c.root).hidden = !x;
  $('.crumb-dev', c.root).classList.toggle('link', !!x);
  if (x) $('.crumb-name', c.root).textContent = $('.crumb-name', c.root).title = x.name;
  const meta = $('.scope-meta', c.root);
  meta.innerHTML = x
    ? `<span class="mono small muted" title="Identity: also the name of its folder">${esc(x.id)}</span><span class="pill">${esc(gameLabel(x.game))}</span>${x.game === 'rust' && has(c, 'game_update') ? `<span class="pill" title="The branch on Steam it gets the game from">${esc(x.branch || 'public')}</span>` : ''}${x.isolation === 'sandbox' ? `<span class="pill" title="It reaches its own folder and the internet, nothing else">Sandbox${x.network?.address ? ` · ${esc(x.network.address.split('/')[0])}` : ''}</span>` : ''}<span class="muted small"><span class="dot ${instState(c, x.id)}" style="display:inline-block;margin-right:6px"></span>${stateLabel[instState(c, x.id)]}</span>`
    : `<span class="pill ${full ? 'full' : ''}">${full ? 'Full system' : 'Server only'}</span><span class="muted small">${esc(i.os)} · ${esc(i.arch)}</span>`;
  renderHeaderDesc(fp);
  const unseen = !x && has(c, 'alerts') ? unseenAlerts(fp) : 0;
  const tabs = x
    ? [['ioverview', 'Overview'], ['console', 'Console'], ...manageInstanceTabs(c, x), ['files', 'Files'], ['isettings', 'Settings']]
    : [['overview', 'Overview'], ['terminal', 'System terminal'], ['files', 'Files'], ...(has(c, 'alerts') ? [['alerts', `Alerts${unseen ? ` <span class="tab-n">${unseen > 99 ? '99+' : unseen}</span>` : ''}`]] : []), ['settings', 'Settings']];
  if (!tabs.some(([k]) => k === c.tab)) c.tab = tabs[0][0];
  $('.tab-row', c.root).innerHTML = tabs.map(([k, l]) => `<button class="tab ${k === c.tab ? 'active' : ''}" data-tab="${k}">${l}</button>`).join('');
  $$('.tab', c.root).forEach((t) => (t.onclick = () => goTab(fp, t.dataset.tab)));
}

function dropConn(fp) {
  const c = S.conn[fp];
  if (c) for (const t of allTerms(c)) { try { t.ro?.disconnect(); t.term.dispose(); } catch (_) {} }
  if (c) { try { c.editor?.dispose(); for (const e of c.fm?.editors || []) e.model?.dispose(); } catch (_) {} }
  if (c) clearInterval(c.playersTimer);
  delete S.conn[fp];
  dropTasks(fp);
  dropJobsOf(fp);
  refreshDevices();
  if (S.selected === fp) renderMain();
}

function showTab(fp, tab) {
  const c = S.conn[fp];
  const was = c.tab;
  c.tab = tab;
  $$('.tab', c.root).forEach((t) => t.classList.toggle('active', t.dataset.tab === tab));
  // where the tabs don't all fit, the open one is brought to the middle, with its neighbours in reach
  const row = $('.tab-row', c.root), on = $('.tab.active', row);
  if (on) row.scrollLeft = on.offsetLeft - row.offsetLeft - (row.clientWidth - on.offsetWidth) / 2;
  $$('.view', c.root).forEach((v) => v.classList.toggle('active', v.dataset.view === tab));
  if (tab === 'console') showConsole(fp, c.inst);
  if (tab === 'terminal' && c.info.mode === 'full' && !c.shells.length && !c.shellsTouched) openShell(fp);
  if (tab === 'ioverview') renderInstOverview(fp);
  if (tab === 'isettings' && !(was === 'isettings' && S.guard?.fp === fp && S.guard.id === c.inst && S.guard.dirty())) renderInstSettings(fp);
  if (tab === 'overview') renderOverview(fp);
  manageShowTab(fp, tab);
  // Files: one file view per device; an instance opens it at the instance's folder
  const x = c.inst && instOf(c, c.inst);
  if (tab === 'files') {
    const st = filesState(c);
    const inside = x && st.path && (st.path === x.dir_shown || st.path.startsWith(`${x.dir_shown}/`));
    if (x && !inside) st.path = x.dir_shown;
    if (!c.fmBuilt) { c.fmBuilt = true; buildFiles(fp); } else if (x && !inside) openDir(fp, x.dir_shown);
  }
  if (tab === 'files') requestAnimationFrame(() => { c.editor?.layout(); $('[data-view=files] .fm-rows', c.root)?.focus(); });
  requestAnimationFrame(() => {
    for (const t of allTerms(c)) { try { t.fit.fit(); } catch (_) {} }
    if (tab === 'console') c.consoles[c.inst]?.term?.focus();
    if (tab === 'terminal') c.shells.find((s) => s.key === c.activeShell)?.term?.focus();
  });
}

/* ---------------- terminals ---------------- */
function b64bytes(s) {
  const bin = atob(s);
  const u = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
  return u;
}

/** Makes an xterm in `box` and connects it to a stream of `kind` ("server" or "system"). */
async function attachTerm(fp, box, kind, canType, instance = null) {
  const term = new window.Terminal({ fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--mono'), fontSize: S.settings.termFontSize, lineHeight: 1.2, cursorBlink: kind === 'system' && S.settings.termCursorBlink, scrollback: S.settings.termScrollback, theme: termTheme() });
  const fit = new window.FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(box);
  try { fit.fit(); } catch (_) {}
  const t = { term, fit, kind, id: null, closed: false, box };
  const ch = new T.core.Channel();
  ch.onmessage = (b64) => term.write(b64bytes(b64));
  term.onData((d) => {
    if (t.closed || t.id == null || !canType()) return;
    invoke('terminal_input', { fingerprint: fp, id: t.id, data: d }).catch(() => {});
  });
  term.onResize(({ cols, rows }) => t.id != null && invoke('terminal_resize', { fingerprint: fp, id: t.id, cols, rows }).catch(() => {}));
  t.ro = new ResizeObserver(() => { if (box.offsetParent) { try { fit.fit(); } catch (_) {} } });
  t.ro.observe(box);
  try {
    t.id = await invoke('open_terminal', { fingerprint: fp, kind, cols: term.cols, rows: term.rows, instance, onData: ch });
    // the tab may have finished its layout while the device answered: resizes then had no stream to go to, so
    // send the size it has now (without this the device keeps the first guess until the window is resized)
    if (box.offsetParent) { try { fit.fit(); } catch (_) {} }
    invoke('terminal_resize', { fingerprint: fp, id: t.id, cols: term.cols, rows: term.rows }).catch(() => {});
  } catch (e) {
    term.write(`\r\n\x1b[31m${String(e)}\x1b[0m\r\n`);
    t.closed = true;
  }
  return t;
}

function closeTermStream(fp, t) {
  if (t.id != null && !t.closed) invoke('close_terminal', { fingerprint: fp, id: t.id }).catch(() => {});
  try { t.ro?.disconnect(); t.term.dispose(); } catch (_) {}
}

/** Shows an instance's console, opening it the first time (each instance keeps its own). */
async function showConsole(fp, id) {
  const c = S.conn[fp];
  if (!id) return;
  const stack = $('.console-stack', c.root);
  for (const [k, t] of Object.entries(c.consoles)) t.box?.classList.toggle('on', k === id);
  updateConsoleBar(fp);
  applyConsoleMode(fp);
  if (c.consoleMode?.[id] === 'logs' && $('.logs-view', c.root).dataset.inst !== id) openLogs(fp, id);
  if (c.consoles[id]) return;
  const box = document.createElement('div');
  box.className = 'term on';
  stack.appendChild(box);
  c.consoles[id] = { pending: true, box };
  // the console does nothing while the server is off
  const t = await attachTerm(fp, box, 'server', () => instUp(c, id), id);
  if (!S.conn[fp] || !c.consoles[id]) { closeTermStream(fp, t); box.remove(); return; }
  c.consoles[id] = t;
  updateConsoleBar(fp);
}

/** Closes the console of an instance that's gone. */
function dropConsole(fp, id) {
  const c = S.conn[fp];
  const t = c?.consoles[id];
  if (!t) return;
  delete c.consoles[id];
  if (t.term) closeTermStream(fp, t);
  t.box?.remove();
}

async function openShell(fp) {
  const c = S.conn[fp];
  c.shellsTouched = true;
  const stack = $('.term-stack', c.root);
  const box = document.createElement('div');
  box.className = 'term';
  stack.appendChild(box);
  const key = ++c.shellSeq; // internal id, never reused
  // the label takes the lowest number not in use, so closing every tab starts again at Terminal 1
  let num = 1;
  while (c.shells.some((s) => s.num === num)) num++;
  const entry = { key, num, label: `Terminal ${num}`, box, term: null, pending: true };
  // keep the tabs in number order: a reused "Terminal 2" goes back between 1 and 3
  const at = c.shells.findIndex((s) => s.num > num);
  if (at < 0) c.shells.push(entry); else c.shells.splice(at, 0, entry);
  c.activeShell = key;
  renderShellTabs(fp);
  const t = await attachTerm(fp, box, 'system', () => true);
  Object.assign(entry, t, { pending: false });
  renderShellTabs(fp);
}

function closeShell(fp, key) {
  const c = S.conn[fp];
  const i = c.shells.findIndex((s) => s.key === key);
  if (i < 0) return;
  const s = c.shells[i];
  closeTermStream(fp, s);
  s.box.remove();
  c.shells.splice(i, 1);
  if (c.activeShell === key) c.activeShell = c.shells[Math.max(0, i - 1)]?.key ?? null;
  renderShellTabs(fp);
}

function renderShellTabs(fp) {
  const c = S.conn[fp];
  const list = $('.tabs-list', c.root);
  if (!list) return;
  list.innerHTML = c.shells.map((s) => `<button class="term-tab ${s.key === c.activeShell ? 'on' : ''}" data-key="${s.key}">${esc(s.label)}${s.closed ? ' (ended)' : ''}<span class="x" data-close="${s.key}" title="Close">×</span></button>`).join('');
  for (const s of c.shells) s.box.classList.toggle('on', s.key === c.activeShell);
  const stack = $('.term-stack', c.root);
  let empty = $('.term-empty', stack);
  if (!c.shells.length) {
    if (!empty) {
      stack.insertAdjacentHTML('beforeend', `<div class="term-empty center" style="padding-top:64px;text-align:center"><p class="lede">No terminal open.</p><button class="btn primary">New terminal</button></div>`);
      $('.term-empty button', stack).onclick = () => openShell(fp);
    }
  } else if (empty) empty.remove();
  $$('.term-tab', list).forEach((b) => (b.onclick = (e) => {
    if (e.target.dataset.close) return closeShell(fp, Number(e.target.dataset.close));
    c.activeShell = Number(b.dataset.key);
    renderShellTabs(fp);
    const s = c.shells.find((x) => x.key === c.activeShell);
    requestAnimationFrame(() => { try { s.fit.fit(); s.term.focus(); } catch (_) {} });
  }));
}

function updateConsoleBar(fp) {
  const c = S.conn[fp];
  if (!c?.root || !c.inst) return;
  const id = c.inst;
  const x = instOf(c, id);
  const bar = $('[data-view=console] .term-bar', c.root);
  const st = instState(c, id);
  $('.dot', bar).className = `dot ${st}`;
  $('.t-status', bar).textContent = `${x?.name || 'Server'}: ${stateLabel[st]}`;
  const note = $('.t-note', bar);
  if (instUp(c, id)) note.innerHTML = '';
  else {
    note.innerHTML = `<span class="muted">The server is off, so typing does nothing.</span> <button class="btn primary small" style="margin-left:8px">Start</button>`;
    $('button', note).onclick = () => req(fp, { op: 'server_start', instance: id }).catch(() => {});
  }
}

/* ---------------- overview ---------------- */
function push(arr, v) {
  arr.push(v);
  while (arr.length > historyLen()) arr.shift();
}

/* Where the pointer is, for the charts' crosshair: they're drawn again every 2 seconds, on a new canvas each time. */
const pointer = { x: -1, y: -1, chart: null };
document.addEventListener('pointermove', (e) => {
  pointer.x = e.clientX; pointer.y = e.clientY;
  const on = e.target.closest?.('canvas.chart') || null;
  const was = pointer.chart;
  pointer.chart = on;
  if (was && was !== on) was.redraw?.();
  on?.redraw?.();
});
document.documentElement.addEventListener('pointerleave', () => { pointer.x = pointer.y = -1; const was = pointer.chart; pointer.chart = null; was?.redraw?.(); });

/** When a chart's point was: its time, with the day where the chart is longer than one. */
const fmtPoint = (unix, step) => new Date(unix * 1000).toLocaleString([], step < 60 ? { hour: '2-digit', minute: '2-digit', second: '2-digit' } : step < 600 ? { hour: '2-digit', minute: '2-digit' } : { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });

/**
 * Draws a series on a canvas, newest at the right. Live series fill the chart's time span as they arrive;
 * history series (`span` = their length) fill it entirely. Missing points (null) leave gaps. `lines`: how many parts
 * the grid has. `at(i)`: when point i was; with it, the point under the pointer is read out.
 */
function drawChart(canvas, data, max, fmt, { span = null, lines = 2, at = null } = {}) {
  if (!canvas) return;
  canvas.redraw = () => canvas.isConnected && drawChart(canvas, data, max, fmt, { span, lines, at });
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (!w || !h) return;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const g = canvas.getContext('2d');
  g.scale(dpr, dpr);
  const cs = getComputedStyle(document.documentElement);
  const v = (n) => cs.getPropertyValue(n).trim();
  const pts = data.filter((x) => x != null);
  const m = max ?? Math.max(1, ...pts) * 1.15;
  const labelW = 56, top = 8, bottom = h - 4, right = w - labelW;
  g.font = `12px ${v('--mono')}`;
  g.textBaseline = 'middle';
  for (let k = 0; k <= lines; k++) {
    const y = top + ((bottom - top) * k) / lines;
    g.strokeStyle = v('--border');
    g.lineWidth = 1;
    g.beginPath(); g.moveTo(0, Math.round(y) + 0.5); g.lineTo(right, Math.round(y) + 0.5); g.stroke();
    g.fillStyle = v('--muted');
    g.fillText(fmt(m * (1 - k / lines)), right + 8, y);
  }
  if (!pts.length) return;
  const n = span ?? historyLen();
  const step = right / Math.max(1, n - 1);
  const x0 = right - (data.length - 1) * step; // newest at the right edge
  const yOf = (val) => bottom - (val / m) * (bottom - top);
  // the runs without gaps, each drawn as a line with a faint fill under it
  const runs = [];
  let run = null;
  data.forEach((val, i) => {
    if (val == null) { run = null; return; }
    if (!run) runs.push((run = []));
    run.push([x0 + i * step, yOf(val)]);
  });
  const accent = v('--accent');
  for (const r of runs) {
    g.beginPath();
    r.forEach(([x, y], i) => (i ? g.lineTo(x, y) : g.moveTo(x, y)));
    if (r.length === 1) g.lineTo(r[0][0] + Math.max(1, step / 2), r[0][1]);
    g.strokeStyle = accent;
    g.lineWidth = 1.5;
    g.lineJoin = 'round';
    g.stroke();
    g.lineTo(r[r.length - 1][0], bottom); g.lineTo(r[0][0], bottom); g.closePath();
    g.globalAlpha = 0.08; g.fillStyle = accent; g.fill(); g.globalAlpha = 1;
  }
  const last = data[data.length - 1];
  const dot = (x, y, r) => { g.beginPath(); g.arc(x, y, r, 0, Math.PI * 2); g.fillStyle = accent; g.fill(); };
  if (last != null && span == null) dot(right, yOf(last), 3);
  // the crosshair, on the nearest point that has a value
  if (!at || document.elementFromPoint(pointer.x, pointer.y) !== canvas) return;
  const box = canvas.getBoundingClientRect();
  const px = ((pointer.x - box.left) / box.width) * w;
  let i = -1;
  data.forEach((val, k) => { if (val != null && (i < 0 || Math.abs(x0 + k * step - px) < Math.abs(x0 + i * step - px))) i = k; });
  const x = x0 + i * step;
  if (px > right + 8 || Math.abs(x - px) > Math.max(24, step * 2)) return;
  g.strokeStyle = v('--border-strong');
  g.lineWidth = 1;
  g.beginPath(); g.moveTo(Math.round(x) + 0.5, top); g.lineTo(Math.round(x) + 0.5, bottom); g.stroke();
  g.lineWidth = 2;
  g.strokeStyle = v('--panel');
  dot(x, yOf(data[i]), 5); g.stroke();
  const value = fmt(data[i], true), time = fmtPoint(at(i), at(1) - at(0));
  const font = (weight) => { g.font = `${weight} 12px ${v('--sans')}`; };
  font(600);
  const vw = g.measureText(value).width;
  font(400);
  const bw = vw + 8 + g.measureText(time).width + 20;
  const bx = Math.max(0, Math.min(right - bw, x + 10 + bw > right ? x - 10 - bw : x + 10));
  g.fillStyle = v('--panel-2');
  g.strokeStyle = v('--border-strong');
  g.lineWidth = 1;
  g.beginPath(); g.roundRect(bx + 0.5, top + 0.5, bw, 26, 6); g.fill(); g.stroke();
  g.fillStyle = v('--muted');
  g.fillText(time, bx + 10 + vw + 8, top + 14);
  font(600);
  g.fillStyle = v('--text');
  g.fillText(value, bx + 10, top + 14);
}

/** The options for drawing a chart's series: live, one point every 2 seconds up to now; or from the history `hd`. */
function chartOpts(data, hd, now) {
  if (hd) return { span: data.length, at: (i) => hd.from + i * hd.step };
  return { at: (i) => (now || Date.now() / 1000) - (data.length - 1 - i) * 2 };
}

const meterClass = (frac, high, full) => (frac >= full ? 'full' : frac >= high ? 'high' : '');
const meter = (frac, high = 0.8, full = 0.95) => `<div class="bar ${meterClass(frac, high, full)}"><i style="transform:scaleX(${Math.max(0, Math.min(1, frac || 0))})"></i></div>`;

/** The device's overview: its instances, then its system figures. */
function renderOverview(fp) {
  const c = S.conn[fp];
  if (!c?.root) return;
  const s = c.stats;
  const sys = s?.system;
  const memUsed = sys ? sys.mem_total - sys.mem_available : null;
  const list = c.list || [];
  const tasks = tasksOf(fp);
  const taskCards = tasks.map((t) => `<div class="card inst-card task-card" data-task="${t.key}" tabindex="0" role="button">
      <div class="row" style="flex-wrap:nowrap"><b class="inst-name">${esc(t.name)}</b><span class="spacer"></span><span class="pill">${esc(gameLabel(t.plan.game))}</span></div>
      <div class="server-state small" style="font-size:14px;margin-top:8px"><span class="dot ${t.state === 'failed' ? 'crashed' : 'starting'}"></span>${t.state === 'failed' ? 'Install failed' : 'Installing'}<span class="spacer"></span><span class="t-pct mono small muted">${taskPct(t)}</span></div>
      ${t.state === 'running' ? `<div class="progress" style="margin-top:12px"><i style="width:${(t.progress ?? 0) * 100}%"></i></div>` : ''}
      <div class="t-line muted small" style="margin-top:8px">${esc(t.state === 'failed' ? t.error : t.line || t.phase)}</div>
    </div>`).join('');
  const insts = $('.insts', c.root);
  insts.innerHTML = `<div class="row" style="margin-bottom:12px"><h2 class="section-label" style="margin:0">Instances</h2><span class="spacer"></span><button class="btn small" data-act="new-inst">New instance</button></div>
    ${list.length || tasks.length ? `<div class="grid inst-grid">${list.map((x) => {
      const st = instState(c, x.id);
      const live = s?.instances?.find((k) => k.id === x.id);
      const up = instUp(c, x.id);
      return `<div class="card inst-card" data-inst="${esc(x.id)}" tabindex="0" role="button">
        <div class="row" style="flex-wrap:nowrap"><b class="inst-name">${esc(x.name)}</b><span class="spacer"></span><span class="pill">${esc(gameLabel(x.game))}</span></div>
        <div class="server-state small" style="font-size:14px;margin-top:8px"><span class="dot ${st}"></span>${stateLabel[st]}${up && live?.game ? ` · ${live.game.players ?? 0} of ${live.game.max_players ?? '–'} players` : ''}</div>
        <div class="muted small mono" style="margin-top:4px">${x.ports.length ? x.ports.map((p) => `${p.port}/${p.proto}`).join(' · ') : 'no ports set'}</div>
        <div class="row" style="margin-top:12px">${up ? `<button class="btn small" data-quick="server_stop">Stop</button>` : `<button class="btn small primary" data-quick="server_start">Start</button>`}<span class="spacer"></span><span class="muted small">${up && live?.process ? fmtBytes(live.process.rss) : ''}</span></div>
      </div>`;
    }).join('')}${taskCards}</div>`
    : `<div class="card"><p class="muted" style="margin:0">No instances on this device yet.</p></div>`}`;
  $('[data-act=new-inst]', insts).onclick = () => newInstanceDialog(fp);
  $$('.task-card', insts).forEach((card) => {
    card.onclick = () => showTask(card.dataset.task);
    card.onkeydown = (e) => { if (e.key === 'Enter') showTask(card.dataset.task); };
  });
  $$('.inst-card:not(.task-card)', insts).forEach((card) => {
    const id = card.dataset.inst;
    card.onclick = (e) => { if (!e.target.closest('button')) select(fp, id); };
    card.onkeydown = (e) => { if (e.key === 'Enter') select(fp, id); };
    const q = $('[data-quick]', card);
    q.onclick = () => serverAction(fp, id, q.dataset.quick, q);
  });

  const ov = $('.ov', c.root);
  // live, or from the device's history
  const range = rangesFor(c).some(([k]) => k === c.range) ? c.range : 'live';
  const hd = range === 'live' ? null : historyData(fp, null, range, () => S.selected === fp && c.tab === 'overview' && renderOverview(fp));
  const kinds = [
    { id: 'cpu', label: 'CPU', data: hd ? hd.cpu : c.hist.cpu, max: 100, now: sys ? fmtPct(sys.cpu_percent) : '–', fmt: (x, exact) => (exact ? fmtPct(x) : `${x.toFixed(0)}%`) },
    { id: 'mem', label: 'Memory', data: hd ? hd.mem : c.hist.mem, max: sys?.mem_total, now: fmtBytes(memUsed), fmt: (x) => fmtBytes(x) },
  ];
  const kind = kinds.find((k) => k.id === c.chartKind) || kinds[0];
  const note = range !== 'live' && !hd ? 'Loading…' : hd && !hd.cpu.some((v) => v != null) ? 'Nothing recorded in this span yet' : '';
  const sysCards = sys
    ? `<div class="card"><h3>CPU</h3><div class="big">${fmtPct(sys.cpu_percent)}</div><div class="stat-sub" title="Load average over 1, 5 and 15 minutes: ${sys.load.map((l) => l.toFixed(2)).join(', ')} (how many programs wanted the CPU at once; up to ${sys.cpu_cores.length} is fine here)">${cpuShape(sys)}</div></div>
       <div class="card"><h3>Memory</h3><div class="big">${fmtBytes(memUsed)}<small>of ${fmtBytes(sys.mem_total)}</small></div>${meter(memUsed / sys.mem_total)}</div>
       <div class="card"><h3>Swap</h3><div class="big">${fmtBytes(sys.swap_used)}<small>of ${fmtBytes(sys.swap_total)}</small></div>${sys.swap_total ? meter(sys.swap_used / sys.swap_total) : '<div class="stat-sub">No swap</div>'}</div>
       <div class="card"><h3>Temperature</h3><div class="big">${fmtTemp(sys.temp_c)}</div><div class="stat-sub">Up ${fmtDur(sys.uptime_secs)}</div></div>
       <div class="card"><h3>Network</h3><div class="big">${fmtRate(sys.net_rx_bps)}<small>in</small></div><div class="stat-sub">${fmtRate(sys.net_tx_bps)} out</div></div>
       ${sys.disks.map((d) => `<div class="card"><h3>Disk <span class="mono">${esc(d.mount)}</span></h3><div class="big">${fmtBytes(d.total - d.used)}<small>free of ${fmtBytes(d.total)}</small></div>${meter(d.used / d.total, 0.85, 0.95)}</div>`).join('')}`
    : '';
  const open = !!S.settings.chartDetails;
  ov.innerHTML = sys
    ? `<h2 class="section-label">System</h2>${chartCard(kinds, kind, c, range, note, { open, html: open ? chartDetails(c, kind, range) : '' })}<div class="grid sys-grid" style="margin-top:16px">${sysCards}</div>`
    : `<h2 class="section-label">System</h2><div class="card"><p class="muted" style="margin:0">Waiting for the first figures…</p></div>`;
  $$('[data-chart]', ov).forEach((b) => (b.onclick = () => { c.chartKind = b.dataset.chart; renderOverview(fp); }));
  $$('[data-range]', ov).forEach((b) => (b.onclick = () => { c.range = b.dataset.range; renderOverview(fp); }));
  const more = $('[data-chart-more]', ov);
  if (more) more.onclick = () => { setSettings({ chartDetails: !open }); renderOverview(fp); $('[data-chart-more]', ov)?.focus(); };
  $$('.cd-row[data-inst]', ov).forEach((b) => (b.onclick = () => select(fp, b.dataset.inst)));
  if (sys) drawChart($('[data-chart-canvas]', ov), kind.data || [], kind.max, kind.fmt, { ...chartOpts(kind.data || [], hd, s.time_unix), lines: open ? 4 : 2 });
}

/** What the device's chart shows when it's expanded: the span's figures, each thread, and which instances use it. */
function chartDetails(c, kind, range) {
  const s = c.stats, sys = s.system;
  const vals = (kind.data || []).filter((v) => v != null);
  const cpu = kind.id === 'cpu';
  const show = (v) => (vals.length ? kind.fmt(v, true) : '–');
  const fig = (label, value) => `<div><span class="muted small">${label}</span><b>${value}</b></div>`;
  const span = range === 'live' ? '' : ` (${(RANGES.find(([k]) => k === range) || [])[1]})`;
  const figs = [
    fig(`Average${span}`, show(vals.reduce((a, b) => a + b, 0) / vals.length)),
    fig(`Highest${span}`, show(Math.max(...vals))),
    fig(`Lowest${span}`, show(Math.min(...vals))),
    ...(cpu ? [fig('<span title="How many programs wanted the CPU at once, over 1, 5 and 15 minutes">Load 1 · 5 · 15 min</span>', sys.load.map((l) => l.toFixed(2)).join(' · '))]
      : [fig('Available', fmtBytes(sys.mem_available)), ...(sys.swap_total ? [fig('Swap', `${fmtBytes(sys.swap_used)} of ${fmtBytes(sys.swap_total)}`)] : [])]),
  ];
  // the instances' share of the whole device, and what's left for everything else
  const all = cpu ? 100 : sys.mem_total;
  const used = cpu ? sys.cpu_percent : sys.mem_total - sys.mem_available;
  const users = (s.instances || []).filter((k) => k.process && instOf(c, k.id)).map((k) => ({ id: k.id, name: instOf(c, k.id).name, v: cpu ? k.process.cpu_percent / (sys.cpu_cores.length || 1) : k.process.rss })).sort((a, b) => b.v - a.v);
  const rest = Math.max(0, used - users.reduce((n, k) => n + k.v, 0));
  const row = (k) => `<${k.id ? `button data-inst="${esc(k.id)}"` : 'div'} class="cd-row"><span class="cd-name">${esc(k.name)}</span>${meter(k.v / all, 2, 2)}<span class="mono small">${kind.fmt(k.v, true)}</span></${k.id ? 'button' : 'div'}>`;
  return `<div class="cd">
    <div class="cd-figs">${figs.join('')}</div>
    ${cpu && sys.cpu_cores.length ? `<div><h4>Threads now</h4><div class="cd-cores">${sys.cpu_cores.map((p, i) => `<div class="cd-core"><span class="muted small">${i + 1}</span>${meter(p / 100)}<span class="mono small">${p.toFixed(0)}%</span></div>`).join('')}</div></div>` : ''}
    <div><h4>Used now by</h4>${users.map(row).join('')}${row({ name: users.length ? 'Everything else' : 'The system', v: rest })}</div>
  </div>`;
}

/** "6 cores · 12 threads" (or "4 cores" where each core is one thread); where the device doesn't say how many
 *  cores it has (a Raspberry Pi, or an older agent), the load averages as before. */
function cpuShape(sys) {
  const t = sys.cpu_cores.length;
  const p = sys.cpu_physical || 0;
  if (!p) return `Load ${sys.load.map((l) => l.toFixed(2)).join(' · ')}`;
  return p !== t ? `${p} cores · ${t} threads` : `${t} core${t === 1 ? '' : 's'}`;
}

/** A card with one chart and buttons to switch what it shows. `more`: { open, html }, for one that can be expanded. */
function chartCard(kinds, kind, c = null, range = 'live', note = '', more = null) {
  return `<div class="card chart-card ${more?.open ? 'open' : ''}">
    <div class="chart-head">
      <span class="row" style="gap:4px" role="tablist" aria-label="Chart">${kinds.map((k) => `<button class="ghost small" role="tab" aria-selected="${k.id === kind.id}" data-chart="${k.id}" ${k.id === kind.id ? 'style="color:var(--text);background:var(--hover)"' : ''}>${k.label}</button>`).join('')}</span>
      <span class="big">${kind.now}</span></div>
    ${c ? `<div class="chart-ranges">${rangeButtons(c, range)}${note ? `<span class="muted small">${note}</span>` : ''}${more ? `<span class="spacer"></span><button class="ghost small chart-more" data-chart-more aria-expanded="${more.open}">${more.open ? 'Less' : 'Details'}<svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg></button>` : ''}</div>` : ''}
    <canvas class="chart" data-chart-canvas role="img" aria-label="${esc(kind.label)}: ${esc(kind.now)} now"></canvas>
    <div class="chart-foot"><span>${rangeFoot(range)}</span><span>now</span></div>
    ${more?.html || ''}
  </div>`;
}

const SERVER_ASK = {
  server_stop: ['Stop the server?', 'It saves and shuts down. Players are disconnected.', 'Stop'],
  server_restart: ['Restart the server?', 'It saves, shuts down and starts again. Players are disconnected for a while.', 'Restart'],
  server_kill: ['Kill the server?', 'It stops at once, without saving: progress since the last save is lost.', 'Kill'],
};
/** Start, stop, restart or kill one instance (asking first where the settings say so). */
function serverAction(fp, id, op, btn) {
  const run = async () => {
    if (btn) btn.disabled = true;
    try { await req(fp, { op, instance: id }); } catch (_) {}
    if (btn) btn.disabled = false;
  };
  const q = SERVER_ASK[op];
  const name = instOf(S.conn[fp], id)?.name;
  if (q && S.settings.confirmServerActions) confirmBox(q[0].replace('the server', name ? `“${name}”` : 'the server'), q[1], q[2], run);
  else run();
}

/** One instance's overview: its state and buttons, a chart, its figures right now. */
function renderInstOverview(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  if (!c?.root || !x) return;
  const ov = $('.iov', c.root);
  const st = c.st[id];
  const state = instState(c, id);
  const up = instUp(c, id);
  const live = c.stats?.instances?.find((k) => k.id === id);
  const proc = live?.process;
  const game = live?.game;
  const live_h = (c.ihist[id] = c.ihist[id] || { fps: [], cpu: [], mem: [] });
  // live, or from the device's history
  const range = rangesFor(c).some(([k]) => k === c.irange) ? c.irange : 'live';
  const hd = range === 'live' ? null : historyData(fp, id, range, () => S.selected === fp && c.inst === id && c.tab === 'ioverview' && renderInstOverview(fp));
  const h = hd ? hd.instance : live_h;
  const note = range !== 'live' && !hd ? 'Loading…' : hd && !h.cpu.some((v) => v != null) ? 'Not running in this span' : '';
  const lim = x.limits || {};
  // the process's CPU is counted per thread (like top: 1150% on 12 threads is 11.5 of them busy); shown here as a
  // share of the whole device, like the device's own CPU figure
  const threads = c.stats?.system?.cpu_cores?.length || 1;
  const dev = (v) => (v == null ? null : v / threads);
  const kinds = [
    game || h.fps.some((v) => v != null) ? { id: 'fps', label: 'Server FPS', data: h.fps, now: game?.fps != null ? game.fps.toFixed(0) : '–', fmt: (v) => v.toFixed(0) } : null,
    { id: 'cpu', label: 'CPU', data: h.cpu.map(dev), now: proc ? fmtPct(dev(proc.cpu_percent)) : '–', fmt: (v, exact) => (exact ? fmtPct(v) : `${v.toFixed(0)}%`) },
    { id: 'mem', label: 'Memory', data: h.mem, now: proc ? fmtBytes(proc.rss) : '–', fmt: (v) => fmtBytes(v) },
  ].filter(Boolean);
  const kind = kinds.find((k) => k.id === c.ichartKind) || kinds[0];
  const fact = (k, v) => `<div class="fact"><span>${k}</span><b>${v}</b></div>`;
  ov.innerHTML = `<div class="card">
      ${x.description ? `<p class="muted" style="margin:0 0 12px">${esc(x.description)}</p>` : ''}
      <div class="server-card">
        <div class="server-state"><span class="dot ${state}"></span>${state === 'starting' && st && !st.pid ? 'Checking for updates…' : stateLabel[state]}</div>
        <div class="muted small">${st ? (up || state === 'stopping' ? `for ${ago(st.since_unix)}${st.pid ? ` · pid ${st.pid}` : ''}` : st.last_exit ? `last: ${esc(st.last_exit)}, ${ago(st.since_unix)} ago` : '') : ''}</div>
        <span class="spacer"></span>
        <div class="row">
          ${!up && state !== 'stopping' ? `<button class="btn primary" data-op="server_start">Start</button>` : ''}
          ${up ? `<button class="btn" data-op="server_stop">Stop</button>${st?.pid ? '<button class="btn" data-op="server_restart">Restart</button>' : ''}` : ''}
          ${up || state === 'stopping' ? `<button class="btn danger" data-op="server_kill" title="Stops it at once, without saving">Kill</button>` : ''}
        </div>
      </div>
      <div class="toggles">
        <label class="switch"><input type="checkbox" data-opt="autostart" ${st?.autostart ? 'checked' : ''}> Start when the device starts</label>
        <label class="switch"><input type="checkbox" data-opt="restart_on_crash" ${st?.restart_on_crash ? 'checked' : ''}> Restart after a crash</label>
      </div>
    </div>
    <div class="ov-main">${chartCard(kinds, kind, c, range, note)}
      <div class="card facts"><h3>Right now</h3>${proc || game ? [
        game ? fact('Players', `${game.players ?? '–'} of ${game.max_players ?? '–'}${game.queued ? `, ${game.queued} queued` : ''}`) : '',
        game?.entities != null ? fact('Entities', game.entities.toLocaleString()) : '',
        proc ? fact('Memory', `${fmtBytes(proc.rss)}${lim.memory_mb ? ` of ${fmtBytes(lim.memory_mb * 2 ** 20)}` : ''}${proc.swap ? ` + ${fmtBytes(proc.swap)} swap` : ''}`) : '',
        proc ? `<div class="fact" title="A share of the whole device. Threads busy: ${(proc.cpu_percent / 100).toFixed(1)} of ${threads}${lim.cpu_percent ? `, limited to ${+(lim.cpu_percent / 100).toFixed(2)}` : ''}."><span>CPU</span><b>${fmtPct(dev(proc.cpu_percent))} <span class="muted small" style="font-weight:400">· ${(proc.cpu_percent / 100).toFixed(1)} of ${lim.cpu_percent ? `${+(lim.cpu_percent / 100).toFixed(2)} allowed` : threads} threads</span></b></div>` : '',
        proc ? fact('Threads', proc.threads) : '',
        proc ? fact('Up', fmtDur(proc.uptime_secs)) : '',
        game?.managed_memory_mb != null ? fact('Game memory', `${game.managed_memory_mb} MB`) : '',
      ].join('') : `<p class="muted small" style="margin:0">Figures appear while it runs.</p>`}</div>
    </div>
    <div class="card" style="margin-top:16px"><h3>Ports</h3>
      ${x.ports.length ? `<div class="ports-view">${x.ports.map((p) => `<div><span class="muted">${esc(p.name)}</span><b class="mono">${p.port}</b><span class="muted small">${p.proto.toUpperCase()}</span></div>`).join('')}</div>` : '<p class="muted small" style="margin:0">None set.</p>'}
      <div class="row" style="margin-top:8px"><span class="muted small">Folder <span class="mono">${esc(x.dir_shown)}</span>${limitsText(lim) ? ` · Limits ${esc(limitsText(lim))}` : ''}</span><span class="spacer"></span><button class="ghost small" data-act="to-settings">Change</button></div>
    </div>`;
  $$('[data-chart]', ov).forEach((b) => (b.onclick = () => { c.ichartKind = b.dataset.chart; renderInstOverview(fp); }));
  $$('[data-range]', ov).forEach((b) => (b.onclick = () => { c.irange = b.dataset.range; renderInstOverview(fp); }));
  $$('[data-op]', ov).forEach((b) => (b.onclick = () => serverAction(fp, id, b.dataset.op, b)));
  $$('[data-opt]', ov).forEach((el) => (el.onchange = () => setOpt(fp, id, el.dataset.opt, el.checked)));
  $('[data-act=to-settings]', ov).onclick = () => showTab(fp, 'isettings');
  drawChart($('[data-chart-canvas]', ov), kind.data || [], kind.id === 'cpu' ? 100 : null, kind.fmt, chartOpts(kind.data || [], hd, c.stats?.time_unix));
}

async function setOpt(fp, id, key, val) {
  try {
    const o = await req(fp, { op: 'set_server_options', instance: id, [key]: val });
    const c = S.conn[fp];
    if (c?.st[id]) Object.assign(c.st[id], o);
  } catch (_) {}
}

/* ---------------- settings ---------------- */
function renderSettings(fp) {
  const c = S.conn[fp];
  const i = c.info;
  const el = $('.settings', c.root);
  const known = S.devices.known.find((d) => d.fingerprint === fp) || {};
  const full = i.mode === 'full';
  el.innerHTML = `<div class="grid" style="grid-template-columns:1fr">
    <div class="card">
      <h3>Account</h3>
      <div class="row" style="align-items:flex-end;gap:12px">
        <div style="flex:1;min-width:160px"><label class="field">Current password</label>${pwField('pw-old', 'autocomplete="current-password"')}</div>
        <div style="flex:1;min-width:160px"><label class="field">New password</label>${pwField('pw-new', 'autocomplete="new-password"')}</div>
        <div style="flex:1;min-width:160px"><label class="field">Repeat it</label>${pwField('pw-new2', 'autocomplete="new-password"')}</div>
        <button class="btn" data-act="pw">Change</button>
      </div>
    </div>
    <div class="card">
      <h3>This device</h3>
      <dl class="kv">
        <dt>Name</dt><dd>${esc(i.name)} <span class="muted">(${esc(i.words)}, host ${esc(i.hostname)})</span></dd>
        <dt>Description</dt><dd><div class="row" style="flex-wrap:nowrap;gap:8px"><input type="text" class="desc-input" maxlength="200" placeholder="Optional, e.g. living-room Pi, main server" value="${esc(known.description || '')}"></div><div class="muted small" style="margin-top:4px">Kept on this PC only.</div></dd>
        <dt>Access</dt><dd>${full ? 'Full system: files anywhere, system terminal, power' : 'Server only: the server and its folder'} <span class="muted">· change on the device: sudo satellite-agent reset-setup</span></dd>
        <dt>System</dt><dd>${esc(i.os)} · ${esc(i.arch)}</dd>
        <dt>Agent</dt><dd>${esc(i.version)}</dd>
        <dt>Address</dt><dd>${esc(known.addr || '')}</dd>
        <dt>Device ID</dt><dd class="mono small">${esc(i.fingerprint.match(/.{1,4}/g).join(' '))}</dd>
      </dl>
    </div>
    <div class="card history-card"><h3>History on this device</h3><p class="muted small" style="margin:0">Loading…</p></div>
    ${agentCardsHtml(c)}
    ${full ? `<div class="card"><h3>Power</h3><div class="row"><button class="btn" data-act="reboot">Restart device</button><button class="btn danger" data-act="shutdown">Shut down</button><span class="muted small">Running instances are saved and stopped first.</span></div></div>` : ''}
    <div class="card"><h3>Remove</h3><div class="row"><button class="btn danger" data-act="forget">Forget this device</button><span class="muted small">Adding it again needs a new pairing code.</span></div></div>
  </div>`;
  // the description and history wait for the save bar
  const histCard = $('.history-card', el);
  const descNow = () => $('.desc-input', el).value.trim();
  const descDirty = () => descNow() !== (knownDevice(fp)?.description || '');
  const bar = saveBar(el.closest('.view'), {
    dirty: () => document.body.contains(el) && (descDirty() || !!histCard.hist?.dirty()),
    save: async () => {
      if (histCard.hist?.dirty() && !(await histCard.hist.save())) return false;
      if (descDirty()) {
        try { await invoke('set_description', { fingerprint: fp, description: descNow() }); await refreshDevices(); } catch (e) { toast(String(e), true); return false; }
      }
      toast('Saved');
      renderSettings(fp);
      return true;
    },
    cancel: () => renderSettings(fp),
  });
  renderHistoryCard(fp, histCard, () => bar.update());
  $('.desc-input', el).oninput = () => bar.update();
  (S.devGuards = S.devGuards || {})[`${fp}:settings`] = { fp, id: null, tab: 'settings', what: `${i.name}’s settings`, dirty: () => bar.el.isConnected && document.body.contains(el) && (descDirty() || !!histCard.hist?.dirty()), save: () => bar.save(), discard: () => renderSettings(fp) };
  wireAgentCards(fp, el);
  const on = (a, f) => { const b = $(`[data-act=${a}]`, el); if (b) b.onclick = f; };
  on('pw', async () => {
    const o = $('.pw-old', el).value, n = $('.pw-new', el).value, n2 = $('.pw-new2', el).value;
    if (n !== n2) return toast("The new passwords don't match", true);
    try { await req(fp, { op: 'change_password', old: o, new: n }); S.pw[fp] = n; toast('Password changed'); $$('input[type=password], .pw-wrap input', el).forEach((x) => (x.value = '')); } catch (_) {}
  });
  on('reboot', () => confirmBox('Restart the device?', 'The game server is saved and stopped first. The manager disconnects until the device is back.', 'Restart', () => req(fp, { op: 'power', action: 'reboot' })));
  on('shutdown', () => confirmBox('Shut the device down?', "The game server is saved and stopped first. You'll need to power the device on yourself afterwards.", 'Shut down', () => req(fp, { op: 'power', action: 'shutdown' })));
  on('forget', () => forgetDevice(known));
}

/* ---------------- setup wizard (first connection to a new device) ---------------- */
const STEPS = ['Welcome', 'Access', 'Game server', 'This device', 'Finish'];
/** ARM devices run Rust through the Ferrite package; x86-64 ones run the official server, installed with SteamCMD. */
const isArm = (info) => /^(aarch64|arm)/i.test(info.arch || '');

/** A command to run on the device itself, with a button that copies it (wire it with wireCommands). */
const deviceCommand = (cmd) => `<div class="row" style="flex-wrap:nowrap;margin:8px 0"><input type="text" class="mono" data-cmd readonly value="${esc(cmd)}"><button class="btn" data-copy-cmd>Copy</button></div>`;
function wireCommands(el) {
  $$('[data-copy-cmd]', el).forEach((b) => (b.onclick = async () => {
    const input = b.parentElement.querySelector('[data-cmd]');
    input.select();
    try { await navigator.clipboard.writeText(input.value); b.textContent = 'Copied'; } catch (_) { b.textContent = 'Press Ctrl+C'; }
    setTimeout(() => (b.textContent = 'Copy'), 2000);
  }));
}

function wizard(fp) {
  const c = S.conn[fp];
  const w = (c.wiz = c.wiz || { arm: isArm(c.info), step: 0, mode: null, kind: null, autostart: true, crash: true, name: c.info.words, users: null, pkg: null, installed: null });
  const el = document.createElement('div');
  el.className = 'page';
  // full-system mode waits for the device's own say-so: looked for while the last step is shown
  const watchAllowed = async () => {
    const box = $('.allow-state', el), next = $('[data-next]', el);
    if (!box) return;
    let was = null;
    while (was === null || document.body.contains(box)) {
      let ok = false;
      try { ok = !!(await req(fp, { op: 'info' }, true)).full_allowed; } catch (_) {}
      if (ok !== was && next.textContent === 'Finish setup') {
        next.disabled = !ok;
        box.className = `small allow-state ${ok ? '' : 'muted'}`;
        box.textContent = ok ? 'Allowed on the device. You can finish the setup.' : 'Waiting for the command to be run on the device…';
      }
      was = ok;
      await sleep(2000);
    }
  };
  const render = async () => {
    if (!w.users) {
      try { w.users = await req(fp, { op: 'list_users' }, true); } catch (_) { w.users = []; }
      const first = w.users[0];
      w.runAs = w.runAs || first?.name || '';
      w.shellUser = w.shellUser || first?.name || '';
      w.dest = w.dest || (first ? `${first.home}/rust-server` : '/opt/rust-server');
      w.dir = w.dir || (first ? (isArm(c.info) ? `${first.home}/rust-server/ferrite-arm64` : `${first.home}/rust-server`) : '');
    }
    el.innerHTML = `<div class="wizard">
      <div class="steps">${STEPS.map((_, i) => `<i class="${i <= w.step ? 'done' : ''}"></i>`).join('')}</div>
      <div class="muted small">Step ${w.step + 1} of ${STEPS.length} · ${STEPS[w.step]}</div>
      <div class="wiz-body"></div>
      <div class="error wiz-err"></div>
      <div class="wiz-foot">${w.step > 0 ? '<button class="btn" data-back>Back</button>' : ''}<span class="spacer"></span><button class="btn primary" data-next>${w.step === STEPS.length - 1 ? 'Finish setup' : 'Continue'}</button></div>
    </div>`;
    const body = $('.wiz-body', el);
    const users = (sel) => w.users.map((u) => `<option ${u.name === sel ? 'selected' : ''}>${esc(u.name)}</option>`).join('');
    const i = c.info;
    if (w.step === 0) {
      body.innerHTML = `<h2>Set up <span class="words">${esc(i.words)}</span></h2>
        <p class="lede">Paired. A few choices, and the device is ready: how much this manager can reach, and which game server it runs.</p>
        <dl class="kv"><dt>System</dt><dd>${esc(i.os)} · ${esc(i.arch)}</dd><dt>Host name</dt><dd>${esc(i.hostname)}</dd><dt>Agent</dt><dd>${esc(i.version)}</dd><dt>Device ID</dt><dd class="mono small">${esc(i.fingerprint.slice(0, 16).match(/.{4}/g).join('-').toUpperCase())}</dd></dl>
        ${i.page_size !== 4096 ? `<div class="warn"><b>This kernel uses ${i.page_size / 1024} KB memory pages.</b> The Rust server hangs on it (some Raspberry Pi kernels use it by default), and needs the 4 KB kernel.
          <div class="row" style="margin-top:12px"><button class="btn" data-fixpage>Switch to the 4 KB kernel</button><span class="muted small fixpage-state"></span></div></div>` : ''}`;
      const fb = $('[data-fixpage]', body);
      if (fb) fb.onclick = async () => {
        fb.disabled = true;
        try {
          const r = await req(fp, { op: 'fix_page_size' });
          $('.fixpage-state', body).innerHTML = `${esc(r.msg)} <button class="btn primary small" data-reboot style="margin-left:8px">Restart the device now</button>`;
          $('[data-reboot]', body).onclick = () => confirmBox('Restart the device?', "It takes about a minute. Then connect again and continue the setup: your choices so far aren't saved.", 'Restart', async () => {
            await req(fp, { op: 'power', action: 'reboot' });
          });
        } catch (_) { fb.disabled = false; }
      };
    } else if (w.step === 1) {
      body.innerHTML = `<h2>How much can this manager reach?</h2>
        <p class="lede">You can only change this later on the device itself (<span class="mono">sudo satellite-agent reset-setup</span>), never from a manager, so a stolen login can't widen it.</p>
        <div class="options">
          <button class="option ${w.mode === 'server' ? 'on' : ''}" data-mode="server"><b>Server only</b><span>The game server, its console and its folder. The agent runs as the server's user, without any way to gain more rights.</span></button>
          <button class="option ${w.mode === 'full' ? 'on' : ''}" data-mode="full"><b>Full system</b><span>Also files anywhere, system terminals, and restarting or shutting down the device. The agent runs as root.</span></button>
        </div>
        ${w.mode === 'full' && has(c, 'allow_full') ? '<p class="muted small">The last step asks for a command on the device itself, with its sudo password, once: nobody can get this much access from a manager alone.</p>' : ''}`;
      $$('[data-mode]', body).forEach((b) => (b.onclick = () => { w.mode = b.dataset.mode; if (w.mode === 'server' && w.kind === 'none') w.kind = null; render(); }));
    } else if (w.step === 2) {
      const arm = isArm(i);
      body.innerHTML = `<h2>Which game server?</h2>
        <p class="muted small" style="margin:0">This device is ${arm ? `ARM (${esc(i.arch)}): Rust runs through the Ferrite package` : `x86-64: Rust runs natively, from Steam`}.</p>
        <div class="options">
          ${arm
            ? `<button class="option ${w.kind === 'install' ? 'on' : ''}" data-kind="install"><b>Install Rust (Ferrite) for ARM</b><span>Send the package made by build.sh on your PC (ferrite-arm64.tar.gz: the game, its ARM64 libraries, a map).</span></button>
          <button class="option ${w.kind === 'existing' ? 'on' : ''}" data-kind="existing"><b>Rust already on the device</b><span>A ferrite-arm64 folder that's already there.</span></button>`
            : `<button class="option ${w.kind === 'steam' ? 'on' : ''}" data-kind="steam"><b>Install Rust from Steam</b><span>The device downloads the official Linux server with SteamCMD (about 10 GB) and gets a start.sh and server.env.</span></button>
          <button class="option ${w.kind === 'existing' ? 'on' : ''}" data-kind="existing"><b>Rust already on the device</b><span>A folder with RustDedicated in it.</span></button>`}
          <button class="option ${w.kind === 'other' ? 'on' : ''}" data-kind="other"><b>Another program</b><span>Any server you start with a command.</span></button>
          <button class="option ${w.kind === 'none' ? 'on' : ''}" data-kind="none" ${w.mode === 'server' ? 'disabled title="Server-only mode needs a server"' : ''}><b>None for now</b><span>Just the device: stats and terminals.</span></button>
        </div>
        <div class="kind-form"></div>`;
      $$('[data-kind]', body).forEach((b) => (b.onclick = () => { if (!b.disabled) { w.kind = b.dataset.kind; render(); } }));
      const f = $('.kind-form', body);
      const common = `<div class="toggles" style="margin-top:16px"><label class="switch"><input type="checkbox" class="w-auto" ${w.autostart ? 'checked' : ''}> Start the server when the device starts</label><label class="switch"><input type="checkbox" class="w-crash" ${w.crash ? 'checked' : ''}> Restart it after a crash</label></div>${has(c, 'sandbox') ? '<label class="field">Security</label><div class="w-iso"></div>' : ''}`;
      if (w.kind === 'install') {
        f.innerHTML = `<div class="card">
          ${w.installed ? `<p style="margin:0"><b>Installed</b> in <span class="mono small">${esc(w.installed.dir)}</span>${w.installed.maps?.length ? ` · map ${esc(w.installed.maps.map((m) => `${m.identity} (size ${m.size}, seed ${m.seed})`).join(', '))}` : ' · <span class="muted">no map in the package: add one before starting</span>'}</p>`
            : `<div class="drop" data-drop><b>Drop ferrite-arm64.tar.gz here</b><br>or <button class="btn small" data-pick style="margin-top:8px">Choose the file…</button><div class="pkg-name" style="margin-top:8px">${w.pkg ? `<span class="mono small">${esc(w.pkg.name)}</span> · ${fmtBytes(w.pkg.size)}` : ''}</div></div>
            <div class="form2"><div><label class="field">The server runs as</label><select class="w-user">${users(w.runAs)}</select></div><div><label class="field">Install into</label><input type="text" class="w-dest" value="${esc(w.dest)}"></div></div>
            <p class="muted small">Needs about twice the package's size free while installing. The package is deleted from the device afterwards.</p>
            <div class="install-progress" hidden><div class="progress"><i></i></div><div class="muted small install-line"></div></div>
            <div class="row" style="margin-top:12px"><button class="btn primary" data-install ${w.pkg ? '' : 'disabled'}>Send and install</button></div>`}
          ${common}</div>`;
        const pick = $('[data-pick]', f);
        if (pick) pick.onclick = async () => {
          const p = await invoke('pick_file', { title: 'The Ferrite ARM64 package', extensions: ['gz', 'tgz'] });
          if (p) { w.pkg = await invoke('local_file_info', { path: p }); render(); }
        };
        w.onDrop = async (path) => { try { w.pkg = await invoke('local_file_info', { path }); render(); } catch (e) { toast(String(e), true); } };
        const inst = $('[data-install]', f);
        if (inst) inst.onclick = () => installPackage(fp, w, el, render);
      } else if (w.kind === 'steam') {
        f.innerHTML = `<div class="card">
          ${w.installed ? `<p style="margin:0"><b>Installed</b> in <span class="mono small">${esc(w.installed.dir)}</span>. After setup, its Settings have its ports, and its name, size and seed (in server.env).</p>`
            : `<div class="form2"><div><label class="field" style="margin-top:0">The server runs as</label><select class="w-user">${users(w.runAs)}</select></div><div><label class="field" style="margin-top:0">Install into</label><input type="text" class="w-sdir" value="${esc(w.dir)}"></div></div>
            <p class="muted small">Needs about 15 GB free and a while to download. SteamCMD goes into that user's home (~/steamcmd). The device needs internet access.</p>
            <div class="install-progress" hidden><div class="progress"><i></i></div><div class="muted small install-line"></div></div>
            <div class="row" style="margin-top:12px"><button class="btn primary" data-steam>Download and install</button></div>`}
          ${common}</div>`;
        const b = $('[data-steam]', f);
        if (b) b.onclick = () => installSteam(fp, w, el, render);
      } else if (w.kind === 'existing') {
        f.innerHTML = `<div class="card"><label class="field" style="margin-top:0">${arm ? 'The ferrite-arm64 folder (with start.sh)' : 'The Rust server folder (with RustDedicated)'}</label><input type="text" class="w-dir" value="${esc(w.dir)}">
          <label class="field">The server runs as</label><select class="w-user">${users(w.runAs)}</select>${common}</div>`;
      } else if (w.kind === 'other') {
        f.innerHTML = `<div class="card"><div class="form2"><div><label class="field" style="margin-top:0">Name</label><input type="text" class="w-sname" value="${esc(w.sname || 'Game server')}"></div><div><label class="field" style="margin-top:0">Runs as</label><select class="w-user">${users(w.runAs)}</select></div></div>
          <label class="field">Its folder</label><input type="text" class="w-dir" value="${esc(w.odir || '')}" placeholder="/home/you/myserver">
          <label class="field">Command, from that folder</label><input type="text" class="w-cmd" value="${esc(w.cmd || '')}" placeholder="./run.sh --port 27015">
          <label class="field">A line it prints once it's ready (optional)</label><input type="text" class="w-ready" value="${esc(w.ready || '')}" placeholder="Server started">${common}</div>`;
      }
      const isoBox = $('.w-iso', f);
      w.iso = isoBox ? isolationEditor(isoBox, { fp, value: w.isolation && { isolation: w.isolation }, user: () => w.runAs, network: false, onChange: () => { if (w.iso?.bad() === null) w.isolation = w.iso.get().isolation; } }) : null;
      const us = $('.w-user', f);
      if (us && w.iso) us.onchange = () => { w.runAs = us.value; w.iso.render(); };
    } else if (w.step === 3) {
      body.innerHTML = `<h2>This device</h2>
        <label class="field">Name shown in the manager</label><input type="text" class="w-name" value="${esc(w.name)}">
        ${w.mode === 'full' ? `<label class="field">System terminals log in as</label><select class="w-shell">${users(w.shellUser)}</select><p class="muted small">Not root: that user can still use sudo as usual.</p>` : ''}`;
    } else {
      const srv = describeServer(w);
      body.innerHTML = `<h2>Ready</h2>
        <div class="card"><dl class="kv">
          <dt>Name</dt><dd>${esc(w.name)}</dd>
          <dt>Access</dt><dd>${w.mode === 'full' ? 'Full system' : 'Server only'}</dd>
          <dt>Game server</dt><dd>${esc(srv)}</dd>
          ${w.kind !== 'none' ? `<dt>Runs as</dt><dd>${esc(w.runAs)}</dd>${w.isolation ? `<dt>Security</dt><dd>${w.isolation === 'sandbox' ? 'in a sandbox' : 'a process, without a sandbox'}</dd>` : ''}<dt>Starts with the device</dt><dd>${w.autostart ? 'yes' : 'no'}</dd><dt>After a crash</dt><dd>${w.crash ? 'restarts' : 'stays stopped'}</dd>` : ''}
          ${w.mode === 'full' ? `<dt>Terminals</dt><dd>log in as ${esc(w.shellUser)}</dd>` : ''}
        </dl></div>
        ${w.mode === 'full' && has(c, 'allow_full') ? `<div class="card" style="margin-top:16px"><h3>Allow full-system access on the device</h3>
          <p class="muted small" style="margin:0">Run this on ${esc(w.name)} itself. It asks for that device's sudo password there; Apogee never sees it. It counts once, for 15 minutes.</p>
          ${deviceCommand('sudo -k satellite-agent allow-full')}
          <div class="small allow-state"></div></div>` : ''}
        <p class="muted small">The agent restarts with these settings (a few seconds), and the manager reconnects by itself.</p>`;
      wireCommands(body);
      watchAllowed();
    }
    const keep = () => {
      const g = (s) => $(s, el);
      if (g('.w-user')) w.runAs = g('.w-user').value;
      if (g('.w-dest')) w.dest = g('.w-dest').value.trim();
      if (g('.w-sdir')) w.dir = g('.w-sdir').value.trim();
      if (g('.w-auto')) w.autostart = g('.w-auto').checked;
      if (g('.w-crash')) w.crash = g('.w-crash').checked;
      if (w.kind === 'existing' && g('.w-dir')) w.dir = g('.w-dir').value.trim();
      if (w.kind === 'other' && g('.w-cmd')) { w.odir = g('.w-dir').value.trim(); w.cmd = g('.w-cmd').value.trim(); w.ready = g('.w-ready').value.trim(); w.sname = g('.w-sname').value.trim(); }
      if (g('.w-name')) w.name = g('.w-name').value.trim() || c.info.words;
      if (g('.w-shell')) w.shellUser = g('.w-shell').value;
    };
    const err = (m) => ($('.wiz-err', el).textContent = m);
    const back = $('[data-back]', el);
    if (back) back.onclick = () => { keep(); w.step--; render(); };
    $('[data-next]', el).onclick = async () => {
      keep();
      if (w.step === 1 && !w.mode) return err('Choose one.');
      if (w.step === 2) {
        if (!w.kind) return err('Choose one.');
        if (w.kind === 'install' && !w.installed) return err('Send and install the package first.');
        if (w.kind === 'steam' && !w.installed) return err('Download and install the server first.');
        if (w.kind === 'existing') {
          try {
            const l = await req(fp, { op: 'list_dir', path: w.dir }, true);
            const has = (n) => l.entries.some((e) => e.name === n);
            // a native server without a start.sh gets one when setup finishes
            if (!has('start.sh') && !has('RustDedicated')) return err(isArm(c.info) ? `There's no start.sh in ${w.dir}.` : `There's no RustDedicated (or start.sh) in ${w.dir}.`);
          } catch (e) { return err(String(e)); }
        }
        if (w.kind === 'other' && (!w.odir || !w.cmd)) return err('The folder and the command are needed.');
        if (w.kind !== 'none' && w.iso?.bad()) return err(w.iso.bad());
        if (w.kind !== 'none' && !w.runAs) return err('Choose the user the server runs as (an account on the device, not root).');
      }
      if (w.step < STEPS.length - 1) { w.step++; return render(); }
      finishSetup(fp, w, el);
    };
  };
  render();
  return el;
}

function describeServer(w) {
  if (w.kind === 'none') return 'none';
  if (w.kind === 'other') return `${w.sname || 'Game server'}: ${w.cmd} in ${w.odir}`;
  return `${w.kind === 'steam' || (w.kind === 'existing' && !w.arm) ? 'Rust' : 'Rust (Ferrite)'} in ${w.installed?.dir || w.dir}`;
}

function serverFromWizard(w) {
  if (w.kind === 'none') return null;
  const base = { run_as: w.runAs, autostart: w.autostart, restart_on_crash: w.crash, isolation: w.isolation || 'process' };
  if (w.kind === 'other') {
    const command = (w.cmd.match(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g) || []).map((x) => x.replace(/^["']|["']$/g, ''));
    return { ...base, name: w.sname || 'Game server', dir: w.odir, command, ready_line: w.ready || null, rcon_port: null, game: 'custom', ports: [] };
  }
  const native = w.kind === 'steam' || (w.kind === 'existing' && !w.arm);
  // ports: read from its server.env by the device (or the usual ones)
  return { ...base, name: native ? 'Rust' : 'Rust (Ferrite)', dir: w.installed?.dir || w.dir, command: ['./start.sh'], ready_line: 'Server startup complete', rcon_port: 28016, game: native ? 'rust' : 'rust-ferrite', ports: [] };
}

/** x86-64: the device downloads the official Rust server with SteamCMD. */
async function installSteam(fp, w, el, render) {
  const c = S.conn[fp];
  const prog = $('.install-progress', el);
  const bar = $('.progress > i', el);
  const line = $('.install-line', el);
  const btn = $('[data-steam]', el);
  w.runAs = $('.w-user', el).value;
  w.dir = $('.w-sdir', el).value.trim();
  if (!w.dir) return ($('.wiz-err', el).textContent = 'Choose a folder to install into.');
  btn.disabled = true;
  prog.hidden = false;
  $('.wiz-err', el).textContent = '';
  line.textContent = 'Starting…';
  try {
    const { job } = await req(fp, { op: 'install_rust_server', dir: w.dir, user: w.runAs });
    const result = await new Promise((resolve, reject) => {
      followJob(c, job, (e) => {
        if (e.progress != null) bar.style.width = `${e.progress * 100}%`;
        if (e.line) line.textContent = e.line;
        if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
      });
    });
    w.installed = result;
    w.dir = result.dir;
    toast('Rust server installed');
    render();
  } catch (e) {
    line.textContent = '';
    $('.wiz-err', el).textContent = String(e);
    btn.disabled = false;
  }
}

async function installPackage(fp, w, el, render) {
  const c = S.conn[fp];
  const prog = $('.install-progress', el);
  const bar = $('.progress > i', el);
  const line = $('.install-line', el);
  const btn = $('[data-install]', el);
  w.runAs = $('.w-user', el).value;
  w.dest = $('.w-dest', el).value.trim();
  btn.disabled = true;
  prog.hidden = false;
  const remote = `${w.dest.replace(/\/+$/, '')}/${w.pkg.name}`;
  try {
    await req(fp, { op: 'make_dir', path: w.dest });
    const up = `u${Date.now()}`;
    c.uploads[up] = ({ sent, total }) => { bar.style.width = `${(sent / total) * 100}%`; line.textContent = `Sending: ${fmtBytes(sent)} of ${fmtBytes(total)}`; };
    await invoke('upload_file', { fingerprint: fp, local: w.pkg.path, remote, upload: up });
    delete c.uploads[up];
    line.textContent = 'Checked. Unpacking on the device…';
    bar.style.width = '0%';
    const { job } = await req(fp, { op: 'install_package', archive: remote, dest_parent: w.dest, user: w.runAs, delete_archive: true });
    const result = await new Promise((resolve, reject) => {
      followJob(c, job, (e) => {
        if (e.progress != null) bar.style.width = `${e.progress * 100}%`;
        if (e.line) line.textContent = e.line;
        if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
      });
    });
    if (!result.has_start_sh) throw `The package unpacked into ${result.dir}, but there's no start.sh in it: is it the ferrite-arm64 package from build.sh?`;
    w.installed = result;
    w.dir = result.dir;
    toast('Installed');
    render();
  } catch (e) {
    line.textContent = '';
    $('.wiz-err', el).textContent = String(e);
    btn.disabled = false;
  }
}

async function finishSetup(fp, w, el) {
  const btn = $('[data-next]', el);
  btn.disabled = true;
  btn.textContent = 'Applying…';
  const setup = { mode: w.mode, name: w.name || null, shell_user: w.mode === 'full' ? w.shellUser : null, server: serverFromWizard(w) };
  try {
    await req(fp, { op: 'setup_apply', setup });
  } catch (e) {
    btn.disabled = false;
    btn.textContent = 'Finish setup';
    $('.wiz-err', el).textContent = String(e);
    return;
  }
  // the agent restarts in its new mode; reconnect when it's back
  S.restarting[fp] = true;
  invoke('disconnect', { fingerprint: fp }).catch(() => {});
  delete S.conn[fp];
  renderMain();
  renderSidebar();
  const pw = S.pw[fp];
  for (let i = 0; i < 30; i++) {
    await sleep(1500);
    try {
      const info = await invoke('connect', { fingerprint: fp, password: pw });
      S.conn[fp] = newConn(info);
      delete S.restarting[fp];
      await loadStatus(fp);
      manageConnected(fp);
      await refreshDevices();
      toast(`${info.name} is set up`);
      renderMain();
      return;
    } catch (_) {}
  }
  delete S.restarting[fp];
  toast("The device didn't come back yet: connect again in a moment.", true);
  renderMain();
}

/* ---------------- dialogs ---------------- */
function modal(html) {
  const root = $('#modal-root');
  root.innerHTML = `<div class="backdrop"><div class="modal">${html}</div></div>`;
  const bd = $('.backdrop', root);
  const close = () => (root.innerHTML = '');
  bd.onclick = (e) => { if (e.target === bd) close(); };
  document.addEventListener('keydown', function k(e) { if (e.key === 'Escape') { close(); document.removeEventListener('keydown', k); } });
  return { el: $('.modal', root), close };
}

function confirmBox(title, text, yes, fn) {
  const m = modal(`<h2>${esc(title)}</h2><p class="muted">${esc(text)}</p><div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>${esc(yes)}</button></div>`);
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => { m.close(); try { await fn(); } catch (_) {} };
}

/** A small dialog to set or clear a device's description. */
function editDescription(fp, after) {
  const d = knownDevice(fp);
  if (!d) return;
  const m = modal(`<h2>Description</h2><p class="muted" style="margin-top:0">A note for yourself about ${esc(d.name)}. It's only kept in this manager.</p>
    <input type="text" class="desc" maxlength="200" placeholder="e.g. living-room Pi, main server" value="${esc(d.description || '')}">
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Save</button></div>`);
  const input = $('.desc', m.el);
  const save = async () => {
    try {
      await invoke('set_description', { fingerprint: fp, description: input.value });
      m.close();
      await refreshDevices();
      after?.();
    } catch (e) { $('.error', m.el).textContent = String(e); }
  };
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = save;
  onEnter(input, save);
  setTimeout(() => { input.focus(); input.select(); }, 30);
}

function forgetDevice(d) {
  confirmBox(`Forget ${d.name}?`, 'This manager unpairs from it. The device keeps running; adding it again needs a new pairing code from it.', 'Forget', async () => {
    await invoke('forget', { fingerprint: d.fingerprint });
    dropConn(d.fingerprint);
    S.selected = null;
    await refreshDevices();
    renderMain();
  });
}

function addDevice(prefill) {
  const m = modal(`<h2>Add a device</h2><p class="muted" style="margin-top:0">Install the agent on it first (<span class="mono">sudo bash install.sh</span>). Devices on your network appear here.</p>
    <div class="list nearby" style="margin:16px 0"></div>
    <label class="field">Or type its address</label>
    <div class="row" style="flex-wrap:nowrap"><input type="text" class="addr" placeholder="192.168.1.50  or  raspberrypi.local" value="${esc(prefill || '')}"><button class="btn primary" data-next>Continue</button></div>
    <div class="error"></div>`);
  const fill = () => {
    const box = $('.nearby', m.el);
    if (!box) return;
    const n = S.devices.nearby;
    box.innerHTML = n.length
      ? n.map((x) => `<button class="list-item" data-addr="${esc(addrOf(x))}"><span class="dot online"></span><span class="meta"><div>${esc(x.name)}</div><div class="muted small">${esc(addrOf(x))} · ${nearbyMode(x)}</div></span><span class="chev">›</span></button>`).join('')
      : `<div class="note">Looking for devices… If yours doesn't show up, type its address below. (Windows may ask whether to allow Apogee on private networks: allow it, or devices can't be found.)</div>`;
    $$('[data-addr]', box).forEach((b) => (b.onclick = () => probeStep(m, b.dataset.addr)));
  };
  fill();
  const timer = setInterval(async () => { if (!document.body.contains(m.el)) return clearInterval(timer); await refreshDevices(); fill(); }, 2000);
  const go = () => probeStep(m, $('.addr', m.el).value.trim());
  $('[data-next]', m.el).onclick = go;
  onEnter($('.addr', m.el), go);
  if (prefill) probeStep(m, prefill);
}

async function probeStep(m, addr) {
  if (!addr) return;
  const err = $('.error', m.el);
  if (err) err.textContent = 'Contacting the device…';
  let p;
  try {
    p = await invoke('probe', { addr });
  } catch (e) {
    if (err) err.textContent = String(e);
    return;
  }
  const newAccount = !p.has_users;
  m.el.innerHTML = `<h2>${esc(p.name)}</h2>
    <p class="muted" style="margin-top:0">${esc(p.os)} · ${esc(p.arch)} · ${!p.setup_done ? 'waiting for setup' : p.mode === 'full' ? 'full-system access' : 'server-only access'}</p>
    <div class="note">The device should show the name <b class="words" style="font-size:18px">${esc(p.words)}</b> (and ID <span class="mono">${esc(p.short_fp)}</span>) at install, or in <span class="mono">sudo satellite-agent code</span>. If it shows something else, don't continue.</div>
    ${p.known ? '' : `<label class="field">Pairing code, shown with that name</label><input type="text" class="code code-input" maxlength="9" placeholder="XXXX-XXXX" autocomplete="off" spellcheck="false">`}
    <label class="field">${newAccount ? 'Create the account: user name' : 'User name'}</label><input type="text" class="user" autocomplete="username" value="admin">
    <label class="field">${newAccount ? 'Password (at least 8 characters)' : 'Password'}</label>${pwField('pw', `autocomplete="${newAccount ? 'new-password' : 'current-password'}"`)}
    ${newAccount ? `<label class="field">Repeat the password</label>${pwField('pw2', 'autocomplete="new-password"')}` : ''}
    <label class="field">Description (optional)</label><input type="text" class="desc" maxlength="200" placeholder="e.g. living-room Pi, main server" autocomplete="off">
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-pair>${p.known ? 'Log in' : 'Pair'}</button></div>`;
  $('[data-x]', m.el).onclick = m.close;
  const code = $('.code', m.el);
  if (code) {
    code.addEventListener('input', () => { let v = code.value.toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, 8); if (v.length > 4) v = v.slice(0, 4) + '-' + v.slice(4); code.value = v; });
    setTimeout(() => code.focus(), 30);
  }
  const pair = async () => {
    const e = $('.error', m.el);
    const user = $('.user', m.el).value.trim(), pw = $('.pw', m.el).value;
    if (newAccount && pw !== $('.pw2', m.el).value) return (e.textContent = "The passwords don't match");
    if (newAccount && pw.length < 8) return (e.textContent = 'The password needs at least 8 characters');
    const b = $('[data-pair]', m.el);
    b.disabled = true;
    e.textContent = 'Pairing…';
    try {
      const fp = await invoke('pair', { addr, code: code ? code.value : '', user, password: pw, description: $('.desc', m.el).value.trim() || null });
      const info = await invoke('request', { fingerprint: fp, op: { op: 'info' } });
      S.pw[fp] = pw;
      S.conn[fp] = newConn(info);
      await loadStatus(fp);
      m.close();
      toast(`${info.name} added`);
      await refreshDevices();
      select(fp);
    } catch (er) {
      e.textContent = String(er);
      b.disabled = false;
    }
  };
  $('[data-pair]', m.el).onclick = pair;
  onEnter($('.pw2', m.el) || $('.pw', m.el), pair);
}

/* ---------------- events from the devices ---------------- */
function onDeviceEvent({ fp, ev }) {
  const c = S.conn[fp];
  if (!c) return;
  const shown = S.selected === fp && !S.page && c.root;
  if (manageEvent(fp, ev)) return;
  if (ev.kind === 'stats') {
    c.stats = ev;
    const sys = ev.system;
    push(c.hist.cpu, sys.cpu_percent);
    push(c.hist.mem, sys.mem_total - sys.mem_available);
    for (const x of c.list || []) {
      const live = (ev.instances || []).find((k) => k.id === x.id);
      const h = (c.ihist[x.id] = c.ihist[x.id] || { fps: [], cpu: [], mem: [] });
      push(h.fps, live?.game?.fps ?? null);
      push(h.cpu, live?.process?.cpu_percent ?? null);
      push(h.mem, live?.process?.rss ?? null);
    }
    paintSideStats(fp);
    if (shown && c.tab === 'overview') renderOverview(fp);
    if (shown && c.tab === 'ioverview') renderInstOverview(fp);
  } else if (ev.kind === 'server') {
    const id = ev.instance || c.list?.[0]?.id;
    if (!id) return;
    const prev = c.st[id]?.state;
    c.st[id] = ev;
    // devices with alerts send their own (a crash among them)
    if (S.settings.crashAlerts && !has(c, 'alerts') && prev && prev !== ev.state && ev.state === 'crashed') toast(`${instOf(c, id)?.name || 'A server'} on ${c.info.name} crashed (${ev.last_exit || ''})`, true);
    renderSidebar();
    if (c.inst === id) { updateConsoleBar(fp); if (shown) renderScope(fp); }
    if (shown && c.tab === 'overview') renderOverview(fp);
    if (shown && c.tab === 'ioverview' && c.inst === id) { renderInstOverview(fp); if (prev !== ev.state) renderMaint(fp); }
    if (shown && c.tab === 'players' && c.inst === id && prev !== ev.state && ['running', 'stopped', 'crashed'].includes(ev.state)) renderPlayers(fp, ev.state === 'running');
  } else if (ev.kind === 'instances') {
    // added, changed or removed (maybe from another manager, or a transfer): ask again
    loadStatus(fp).then(() => {
      for (const k of Object.keys(c.consoles)) if (!instOf(c, k)) dropConsole(fp, k);
      renderSidebar();
      if (!shown) return;
      if (c.inst && !instOf(c, c.inst)) { c.inst = null; c.tab = 'overview'; renderMain(); return; }
      renderScope(fp);
      if (c.tab === 'overview') renderOverview(fp);
      if (c.tab === 'ioverview') renderInstOverview(fp);
      if (c.tab === 'isettings' && !S.guard?.dirty()) renderInstSettings(fp);
      manageRefresh(fp);
      $$('.tab', c.root).forEach((t) => t.classList.toggle('active', t.dataset.tab === c.tab));
    });
  } else if (ev.kind === 'job') {
    // programs like SteamCMD colour their output: the codes would show as junk
    if (ev.line) ev.line = stripAnsi(ev.line).trim();
    // a job that ends at once can say so before the answer with its number is here: kept until it's followed
    if (c.jobs[ev.id]) c.jobs[ev.id](ev);
    else (c.early[ev.id] = c.early[ev.id] || []).push(ev);
  } else if (ev.kind === 'closed') {
    if (S.restarting[fp]) return;
    toast(`Lost the connection to ${c.info.name}: ${ev.reason}`, true);
    dropConn(fp);
  }
}

function onStreamClosed({ fp, id, reason }) {
  const c = S.conn[fp];
  if (!c) return;
  for (const t of allTerms(c)) {
    if (t.id === id) {
      t.closed = true;
      t.term?.write(`\r\n\x1b[2m[${reason}]\x1b[0m\r\n`);
    }
  }
  renderShellTabs(fp);
}

/* ---------------- app settings page ---------------- */
function settingsPage() {
  const el = document.createElement('div');
  el.className = 'page';
  const st = S.settings;
  const opt = (v, label, cur) => `<option value="${esc(v)}" ${String(cur) === String(v) ? 'selected' : ''}>${esc(label)}</option>`;
  const sel = (key, options) => `<select data-set="${key}">${options.map(([v, l]) => opt(v, l, st[key])).join('')}</select>`;
  const sw = (key) => `<label class="switch"><input type="checkbox" data-set="${key}" ${st[key] ? 'checked' : ''}></label>`;
  const row = (title, help, control) => `<div class="set-row"><div><div>${title}</div>${help ? `<div class="muted small">${help}</div>` : ''}</div><div class="set-ctl">${control}</div></div>`;
  el.innerHTML = `<div class="center settings-page">
    <h1 class="greeting" style="font-size:32px">Settings</h1>
    <p class="lede">For this app, on this PC.</p>
    <div class="card"><h3>Appearance</h3>
      ${row('Theme', '', sel('theme', [['system', 'Follow Windows'], ['light', 'Light'], ['dark', 'Dark']]))}
      ${row('Interface size', '', `<div class="scale-ctl"><input type="range" min="50" max="150" step="5" data-scale value="${st.uiScale}" aria-label="Interface size"><span class="mono small scale-val">${st.uiScale}%</span><button class="ghost small" data-scale-reset ${st.uiScale === 100 ? 'hidden' : ''}>Reset</button></div>`)}
      ${row('Sidebar width', 'Or drag the sidebar’s edge.', `<button class="btn small" data-side-reset>Reset to ${DEFAULT_SETTINGS.sidebarWidth} px</button>`)}
    </div>
    <div class="card"><h3>Start-up and dashboard</h3>
      ${row('When Apogee opens', '', sel('startPage', [['dashboard', 'Show the dashboard'], ['last', 'Open the last device I used']]))}
      ${row('Show devices found on the network', '', sw('showNearby'))}
    </div>
    <div class="card"><h3>Terminals</h3>
      ${row('Text size', '', sel('termFontSize', [11, 12, 13, 14, 15, 16, 18, 20].map((n) => [n, `${n} px`])))}
      ${row('Scrollback', '', sel('termScrollback', [[1000, '1,000 lines'], [5000, '5,000 lines'], [10000, '10,000 lines'], [50000, '50,000 lines']]))}
      ${row('Blinking cursor', 'In system terminals.', sw('termCursorBlink'))}
    </div>
    <div class="card"><h3>Editor</h3>
      ${row('Text size', '', sel('editorFontSize', [11, 12, 13, 14, 15, 16, 18, 20].map((n) => [n, `${n} px`])))}
      ${row('Wrap long lines', '', sw('editorWordWrap'))}
      ${row('Minimap', '', sw('editorMinimap'))}
    </div>
    <div class="card"><h3>Overview</h3>
      ${row('Live charts show', '', sel('historyMinutes', [[5, '5 minutes'], [15, '15 minutes'], [30, '30 minutes'], [60, '1 hour']]))}
      ${row('Temperature', '', sel('tempUnit', [['c', 'Celsius (°C)'], ['f', 'Fahrenheit (°F)']]))}
    </div>
    <div class="card"><h3>Safety and alerts</h3>
      ${row('Ask before stopping, restarting or killing a server', '', sw('confirmServerActions'))}
      ${row('Show alerts in the window', '', sw('crashAlerts'))}
      ${row('Windows notifications for alerts', 'While Apogee is in the background.', sw('notifyAlerts'))}
    </div>
    <div class="card"><h3>Updates</h3>
      ${row('Apogee', `Version ${esc(S.version || '')} on this PC.`, '<button class="btn" data-app-check>Check for updates</button>')}
      <div class="app-upd"></div>
      ${row('Earlier versions', `Back to ${esc(S.oldest || '')} at the earliest.`, '<button class="btn" data-app-older>Go back…</button>')}
      ${row('Releases from', 'A GitHub repository (owner/name). Empty: the usual one.', `<input type="text" class="mono" data-repo spellcheck="false" placeholder="${esc(S.managerRepo || 'owner/name')}" value="${esc(st.updateRepo || '')}" style="width:240px">`)}
    </div>
    <div class="card"><h3>About</h3>
      <dl class="kv about"></dl>
      <div class="row" style="margin-top:12px"><button class="btn" data-reset>Reset these settings</button><span class="muted small">Devices, pairings and descriptions are kept.</span></div>
    </div>
  </div>`;
  $('[data-app-check]', el).onclick = checkAppUpdate;
  $('[data-app-older]', el).onclick = olderVersionsDialog;
  renderAppUpdate($('.app-upd', el));
  const repo = $('[data-repo]', el);
  repo.onchange = () => {
    const v = repo.value.trim();
    if (v && !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(v)) { toast('That’s owner/name, like mike/apogee', true); return; }
    setSettings({ updateRepo: v });
  };
  const nums = new Set(['termFontSize', 'termScrollback', 'historyMinutes', 'editorFontSize']);
  $$('[data-set]', el).forEach((x) => (x.onchange = () => {
    const k = x.dataset.set;
    const v = x.type === 'checkbox' ? x.checked : nums.has(k) ? Number(x.value) : x.value;
    setSettings({ [k]: v });
    if (k === 'theme') applyTheme(v);
    if (k.startsWith('term')) applyTermSettings();
    if (k.startsWith('editor')) applyEditorSettings();
  }));
  // interface size: the number follows the slider; the size changes when the slider is let go, so the slider
  // doesn't move away from under the pointer while it's dragged
  const scale = $('[data-scale]', el);
  const setScale = (v) => {
    setSettings({ uiScale: v });
    applyUiScale();
    $('.scale-val', el).textContent = `${v}%`;
    scale.value = v;
    $('[data-scale-reset]', el).hidden = v === 100;
  };
  scale.oninput = () => ($('.scale-val', el).textContent = `${scale.value}%`);
  scale.onchange = () => setScale(Number(scale.value));
  $('[data-scale-reset]', el).onclick = () => setScale(100);
  $('[data-side-reset]', el).onclick = () => { setSettings({ sidebarWidth: DEFAULT_SETTINGS.sidebarWidth }); applySidebarWidth(); window.dispatchEvent(new Event('resize')); };
  // custom themes, after Appearance
  $('.settings-page .card', el).after(themesCard());
  $('[data-reset]', el).onclick = () => confirmBox('Reset the settings?', 'Theme, terminals, charts and the rest go back to how they were at first. Devices and pairings are kept.', 'Reset', () => {
    setSettings({ ...DEFAULT_SETTINGS });
    applyUiScale();
    applySidebarWidth();
    applyCustomTheme(null);
    applyTheme(S.settings.theme);
    applyTermSettings();
    renderMain();
    toast('Settings reset');
  });
  invoke('manager_info').then((me) => {
    $('.about', el).innerHTML = `<dt>Version</dt><dd>${esc(me.version)}</dd><dt>Manager ID</dt><dd class="mono small">${esc(me.short_fp)}</dd><dt>Data folder</dt><dd class="mono small">${esc(me.data_dir || '')}</dd>`;
  }).catch(() => {});
  return el;
}

/* ---------------- start ---------------- */
async function main() {
  await loadSettings();
  await loadThemes();
  initSidebarResize();
  $('#add-device').onclick = () => addDevice();
  $('#brand').onclick = () => select(null);
  $('#app-settings').onclick = () => openAppSettings();
  $('#theme-toggle').onclick = () => {
    const t = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
    setSettings({ theme: t });
    applyTheme(t);
    if (S.page === 'settings') renderMain();
  };
  try {
    const me = await invoke('manager_info');
    S.managerRepo = me.repo || '';
    S.version = me.version;
    S.oldest = me.oldest;
    $('#manager-id').textContent = `Manager ${me.short_fp.slice(0, 9)}`;
    $('#manager-id').title = `This manager's ID: ${me.short_fp}. The device lists it in "satellite-agent status" once paired.`;
  } catch (_) {}
  await appUpdateNews();
  await T.event.listen('device-event', (e) => onDeviceEvent(e.payload));
  await T.event.listen('stream-closed', (e) => onStreamClosed(e.payload));
  await T.event.listen('devices-changed', () => refreshDevices());
  await T.event.listen('upload-progress', (e) => S.conn[e.payload.fp]?.uploads[e.payload.upload]?.(e.payload));
  // files dropped on the window (Tauri gives their paths): the setup wizard takes a package this way
  const dropTarget = () => { const c = S.conn[S.selected]; return c?.wiz?.step === 2 && c.wiz.kind === 'install' && !c.wiz.installed ? c.wiz : null; };
  // ...and the Files tab uploads whatever is dropped on it, into the folder under the pointer; the Mods tab takes plugins
  await T.event.listen('tauri://drag-drop', (e) => {
    const w = dropTarget();
    $('[data-drop]')?.classList.remove('over');
    if (w && e.payload?.paths?.[0]) return w.onDrop(e.payload.paths[0]);
    if (!modsDrop(e.payload?.paths)) filesDrop(e.payload?.paths, e.payload?.position);
  });
  await T.event.listen('tauri://drag-enter', (e) => { if (dropTarget()) $('[data-drop]')?.classList.add('over'); else if (!modsDragOver()) filesDragOver(e.payload?.position); });
  await T.event.listen('tauri://drag-over', (e) => { if (!dropTarget() && !modsDragOver()) filesDragOver(e.payload?.position); });
  await T.event.listen('tauri://drag-leave', () => { $('[data-drop]')?.classList.remove('over'); filesDragLeave(); modsDragLeave(); });
  await refreshDevices();
  if (S.settings.startPage === 'last' && knownDevice(S.settings.lastDevice)) select(S.settings.lastDevice);
  else renderMain();
  setInterval(refreshDevices, 5000);
  setInterval(() => { const c = S.conn[S.selected]; if (c?.root && !S.page) { if (c.tab === 'overview') renderOverview(S.selected); if (c.tab === 'ioverview') renderInstOverview(S.selected); } }, 15000);
}
// after every script (files.js, themes.js) has loaded
document.addEventListener('DOMContentLoaded', main);
