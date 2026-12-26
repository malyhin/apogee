'use strict';
/* Apogee: custom themes. A theme is data: global colours and fonts, and per-part fills (a colour, a
   gradient, or a picture, whole or a chosen part of it), plus free CSS. It becomes a stylesheet applied over the
   app's own. Themes are kept in the manager's folder (themes/*.json) and can be exported and imported as files. */

/** The parts of the window a theme can restyle. Order matters for picking: more specific parts first. */
const PARTS = [
  { id: 'primary', label: 'Main buttons', sel: '.btn.primary', props: ['fill', 'text', 'radius'] },
  { id: 'danger', label: 'Danger buttons', sel: '.btn.danger', props: ['fill', 'text', 'border', 'radius'] },
  { id: 'button', label: 'Buttons', sel: '.btn', props: ['fill', 'text', 'border', 'radius'] },
  { id: 'tab', label: 'Selected tab', sel: '.tab.active, .ed-tab.on, .term-tab.on', props: ['fill', 'text', 'border'] },
  { id: 'device', label: 'Selected device', sel: '.dev-item.active', props: ['fill', 'text', 'radius'] },
  { id: 'input', label: 'Text fields', sel: 'input[type=text], input[type=password], textarea, select', props: ['fill', 'text', 'border', 'radius'] },
  { id: 'row', label: 'File rows', sel: '.fm-row', props: ['fill', 'text'] },
  { id: 'terminal', label: 'Terminals', sel: '.term-wrap', props: ['color', 'text'] },
  { id: 'modal', label: 'Dialogs', sel: '.modal', props: ['fill', 'text', 'border', 'radius'] },
  { id: 'toast', label: 'Messages', sel: '#toast', props: ['fill', 'text', 'radius'] },
  { id: 'card', label: 'Cards and panels', sel: '.card, .list-item, .option, .fm-list, .fm-editor', props: ['fill', 'text', 'border', 'radius'] },
  { id: 'topbar', label: 'Device header', sel: '.topbar, .tabs', props: ['fill', 'text', 'border'] },
  { id: 'sidebar', label: 'Sidebar', sel: '#sidebar', props: ['fill', 'text', 'border'] },
  { id: 'app', label: 'Window background', sel: '#main', props: ['fill', 'text'] },
];

/** Global colours, as the app's CSS variables. */
const VARS = [
  ['accent', '--accent', 'Accent'],
  ['text', '--text', 'Text'],
  ['muted', '--muted', 'Quiet text'],
  ['bg', '--bg', 'Background'],
  ['panel', '--panel', 'Cards'],
  ['panel2', '--panel-2', 'Raised surfaces'],
  ['sidebar', '--sidebar', 'Sidebar'],
  ['border', '--border', 'Lines'],
  ['ok', '--ok', 'Good'],
  ['warn', '--warn', 'Warning'],
  ['bad', '--bad', 'Problem'],
];

/* ---------------- Green Forest: frosted glass and film grain over a forest (its pictures are in themes/) ---------------- */
/** Film grain: a small tile of noise the browser draws itself. It's mostly dark, so it doesn't grey the picture.
 * Keep it faint: Windows' own Acrylic has its noise at 0.02, and grain shows more the darker the theme. */
const grain = (strength) => `url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='220' height='220'%3E%3Cfilter id='n' x='0' y='0' width='100%25' height='100%25' color-interpolation-filters='sRGB'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' stitchTiles='stitch'/%3E%3CfeColorMatrix values='1 1 1 0 -1.25 1 1 1 0 -1.25 1 1 1 0 -1.25 0 0 0 0 1'/%3E%3C/filter%3E%3Crect width='220' height='220' filter='url(%23n)' opacity='${strength}'/%3E%3C/svg%3E")`;

/** What the variants share. The panel colours stay solid in `vars` (the editor and menus use them); the glass is here. */
const forestCss = (o) => `/* The look: change these to taste. */
:root[data-theme] {
  --glass: ${o.glass}; /* cards, the header, devices and instances */
  --glass-raised: ${o.raised}; /* cards under the pointer, the selected device or instance */
  --glass-field: ${o.field}; /* text fields */
  --glass-edge: ${o.edge}; /* the light along a card's top edge */
  --glass-blur: ${o.blur}px;
  --haze: ${o.haze}px; /* how soft the picture itself is */
  --grain: ${grain(o.grain)};
  --on-accent: ${o.onAccent};
  --faint: ${o.faint};
  --shadow: 0 1px 0 0 var(--glass-edge) inset, 0 8px 24px #0000003d;
}

/* The picture: a haze (blur) and a shade over it, then grain. Glass comes above the grain and blurs it away. */
#main { z-index: 0; }
#sidebar { z-index: 1; }
#main::before, #main::after, #sidebar::before, #sidebar::after { content: ""; position: absolute; inset: 0; z-index: -3; pointer-events: none; }
#main::after, #sidebar::after { z-index: -2; }
#main::before { backdrop-filter: blur(var(--haze)); ${o.mask ? `mask-image: ${o.mask}; ` : ''}}
#sidebar::before { backdrop-filter: blur(26px) saturate(1.25); }
#main::after { background: var(--grain), ${o.shade}; }
#sidebar::after { background: var(--grain); }

/* A device's or instance's title and tabs: one sheet of glass behind both, up to the top of the window. */
.tabs { position: relative; }
.tabs::before { content: ""; position: absolute; inset: -240px 0 0; z-index: -1; pointer-events: none; background-color: var(--glass); backdrop-filter: blur(var(--glass-blur)) saturate(1.3); }

/* Glass. */
.card, .list-item, .fm-list, .fm-editor, .sched, .dev-item, .inst-item, .act-item { background-color: var(--glass); backdrop-filter: blur(var(--glass-blur)) saturate(1.3); }
.dev-item, .inst-item { box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--text) 7%, transparent); }
.option { background-color: var(--glass-field); }
.list-item:hover, .dev-item:hover, .inst-item:hover, .act-item:hover, .dev-item.active, .dev-item.active:hover, .inst-item.active { background-color: var(--glass-raised); }
input[type=text], input[type=password], input[type=search], input.num, input.s-time, .w-seed, textarea, select { background-color: var(--glass-field); }
.btn:not(.primary) { background-color: color-mix(in srgb, var(--text) 7%, transparent); border-color: color-mix(in srgb, var(--text) 18%, transparent); }
.btn:not(.primary):hover { background-color: color-mix(in srgb, var(--text) 14%, transparent); }
.backdrop { background: ${o.dim}; backdrop-filter: blur(8px); }

/* Windows' "Transparency effects" turned off: solid panels, no blur. */
@media (prefers-reduced-transparency: reduce) {
  :root[data-theme] { --glass: var(--panel); --glass-raised: var(--panel-2); --glass-field: var(--bg); }
  .card, .list-item, .fm-list, .fm-editor, .sched, .dev-item, .inst-item, .act-item, .tabs::before, .backdrop { backdrop-filter: none; }
}`;

/** The same picture behind the page and, darker and blurred, behind the sidebar; terminals in the forest's black. */
const forestParts = (src, main, side, term, w = 2400, h = 1500) => ({
  app: { fill: { type: 'image', src, w, h, fit: 'cover', x: 50, y: 50, ...main } },
  sidebar: { fill: { type: 'image', src, w, h, fit: 'cover', x: 0, y: 50, ...side }, border: '#ffffff14' },
  terminal: { fill: { type: 'color', color: term[0] }, text: term[1] },
});

/** Built-in presets: starting points, and examples of what a theme can do. */
const PRESETS = [
  { id: 'preset-midnight', name: 'Midnight', preset: true, base: 'dark', vars: { bg: '#0b0d14', panel: '#11141c', panel2: '#1a1e28', sidebar: '#07080d', border: '#262b38', text: '#eef0f5', muted: '#a3a9b8', accent: '#5b8cf5' }, parts: {}, css: '' },
  { id: 'preset-moss', name: 'Moss', preset: true, base: 'light', vars: { bg: '#f6f6f1', panel: '#ffffff', panel2: '#eef0e8', sidebar: '#ecefe4', border: '#dde1d3', text: '#1f2419', muted: '#646b5c', accent: '#5f7f52' }, parts: {}, css: '' },
  { id: 'preset-graphite', name: 'Graphite', preset: true, base: 'dark', vars: { bg: '#141415', panel: '#19191b', panel2: '#232325', sidebar: '#0f0f10', border: '#2c2c2f', text: '#ededed', muted: '#a1a1a6', accent: '#e0a43c' }, parts: {}, css: '' },
  {
    id: 'preset-ember', name: 'Ember', preset: true, base: 'dark',
    vars: { bg: '#161513', panel: '#1c1a18', panel2: '#262421', sidebar: '#12110f', border: '#302c28', text: '#efe9de', muted: '#aaa398', accent: '#e07a4a' },
    parts: { sidebar: { fill: { type: 'gradient', kind: 'linear', angle: 180, stops: [{ color: '#2a1b14', at: 0 }, { color: '#12110f', at: 70 }] } } },
    css: '',
  },
  {
    // pines on a slope in drifting fog: cool, soft, the haziest glass
    id: 'preset-forest-mist', name: 'Green Forest: Mist', preset: true, base: 'dark',
    vars: { bg: '#0d1511', panel: '#121d17', panel2: '#1c2a22', sidebar: '#0a120e', border: '#2b3d33', text: '#ebf2ec', muted: '#b3c2b7', accent: '#9bd3a8', ok: '#7fd394', warn: '#e4b863', bad: '#f08d7d' },
    preview: { fill: { type: 'image', src: 'themes/forest-mist-preview.webp', w: 640, h: 400, fit: 'cover', x: 50, y: 50, tint: '#0a130e', tintAlpha: 0.12 }, font: '"Palatino Linotype"' },
    parts: forestParts('themes/forest-mist.webp', { tint: '#0a130e', tintAlpha: 0.46, base: '#0d1511' }, { tint: '#08110c', tintAlpha: 0.6, base: '#0a120e' }, ['#09110d', '#dfeae1']),
    css: forestCss({ glass: '#101c1699', raised: '#22342bb8', field: '#08110ca6', edge: '#ffffff12', blur: 22, haze: 5, grain: 0.012, onAccent: '#0b1a11', faint: '#8a9c90', dim: '#060c0999', mask: 'linear-gradient(200deg, transparent 12%, #000 62%)', shade: 'linear-gradient(180deg, #08110c8c 0%, #08110c1f 34%, #08110c66 100%)' }),
  },
  {
    // treetops from straight above: near-black gaps, emerald crowns, the clearest
    id: 'preset-forest-canopy', name: 'Green Forest: Canopy', preset: true, base: 'dark',
    vars: { bg: '#06100b', panel: '#0b1912', panel2: '#13271c', sidebar: '#040c08', border: '#1d3628', text: '#e6f3ea', muted: '#a3bcad', accent: '#46cc8a', ok: '#5fd693', warn: '#e6b455', bad: '#f0857a' },
    preview: { fill: { type: 'image', src: 'themes/forest-canopy-preview.webp', w: 640, h: 400, fit: 'cover', x: 50, y: 50, tint: '#030b07', tintAlpha: 0.1 }, font: '"Palatino Linotype"' },
    parts: forestParts('themes/forest-canopy.webp', { tint: '#030b07', tintAlpha: 0.5, base: '#06100b' }, { x: 100, tint: '#030b07', tintAlpha: 0.62, base: '#040c08' }, ['#040b07', '#d6ebde']),
    css: forestCss({ glass: '#08150e9e', raised: '#143022bf', field: '#040c08a6', edge: '#8dffc414', blur: 14, haze: 1.2, grain: 0.01, onAccent: '#03140b', faint: '#7b9786', dim: '#020805a6', shade: 'radial-gradient(120% 90% at 60% 30%, transparent 30%, #020805a6 100%), linear-gradient(180deg, #030b0799 0%, transparent 30%)' }),
  },
  {
    // ferns and leaves underfoot: earthy, a moss accent
    id: 'preset-forest-ferns', name: 'Green Forest: Ferns', preset: true, base: 'dark',
    vars: { bg: '#0c100c', panel: '#131913', panel2: '#1f281d', sidebar: '#090d09', border: '#2e392b', text: '#eef1e6', muted: '#b4bda7', accent: '#b0cf69', ok: '#86cf7c', warn: '#e8b551', bad: '#ee8b75' },
    preview: { fill: { type: 'image', src: 'themes/forest-ferns-preview.webp', w: 640, h: 400, fit: 'cover', x: 50, y: 50, tint: '#090d08', tintAlpha: 0.05 }, font: '"Palatino Linotype"' },
    parts: forestParts('themes/forest-ferns.webp', { tint: '#090d08', tintAlpha: 0.42, base: '#0c100c' }, { tint: '#070b07', tintAlpha: 0.58, base: '#090d09' }, ['#090c08', '#e6ead9']),
    css: forestCss({ glass: '#11170fad', raised: '#283322bf', field: '#090d08b3', edge: '#f4ffd612', blur: 10, haze: 2.4, grain: 0.013, onAccent: '#141a08', faint: '#8d9880', dim: '#060805a6', shade: 'radial-gradient(110% 90% at 55% 45%, transparent 25%, #070a06b3 100%), linear-gradient(180deg, #090d0880 0%, transparent 28%)' }),
  },
];

const blankTheme = () => ({ id: `t${Date.now().toString(36)}`, name: 'My theme', base: 'auto', vars: {}, fonts: {}, parts: {}, css: '', version: 1 });
const allThemes = () => [...PRESETS, ...(S.themes || [])];
const themeById = (id) => allThemes().find((t) => t.id === id);

/* ---------------- theme → CSS ---------------- */
function hexA(hex, a) {
  const h = (hex || '#000000').slice(0, 7);
  if (a >= 1) return h;
  return h + Math.round(Math.max(0, a) * 255).toString(16).padStart(2, '0');
}

/** "A part of it": the picture always covers the part, and zoom enlarges it from there. The shape of the part
 * decides whether width or height leads. */
function partSize(f, partSel) {
  const el = partSel ? document.querySelector(partSel.split(',')[0]) : null;
  const r = el?.getBoundingClientRect();
  const elemTall = partSel === PREVIEW.sel ? PREVIEW.tall : r && r.width ? r.height / r.width : 0.5;
  const imgTall = f.w && f.h ? f.h / f.w : 0.5625;
  const z = f.zoom || 150;
  return elemTall > imgTall ? `auto ${z}%` : `${z}% auto`;
}

/** A fill as CSS: its background, and the colour behind a picture. Null when there's nothing to show. */
function fillStyle(f, partSel) {
  if (!f) return null;
  if (f.type === 'color') return { background: f.color };
  if (f.type === 'gradient') {
    const stops = (f.stops || []).map((s) => `${s.color} ${s.at}%`).join(', ');
    return { background: f.kind === 'radial' ? `radial-gradient(circle at ${f.cx ?? 50}% ${f.cy ?? 50}%, ${stops})` : `linear-gradient(${f.angle ?? 180}deg, ${stops})` };
  }
  if (f.type === 'image' && f.src) {
    const size = { cover: 'cover', contain: 'contain', tile: 'auto', stretch: '100% 100%', part: f.fit === 'part' ? partSize(f, partSel) : '' }[f.fit || 'cover'];
    const repeat = f.fit === 'tile' ? 'repeat' : 'no-repeat';
    const pos = f.fit === 'part' || f.fit === 'cover' ? `${f.x ?? 50}% ${f.y ?? 50}%` : 'center';
    // a tint over the picture keeps text readable
    const tint = f.tintAlpha > 0 ? `linear-gradient(${hexA(f.tint, f.tintAlpha)}, ${hexA(f.tint, f.tintAlpha)}), ` : '';
    return { background: `${tint}url("${f.src}") ${pos} / ${size} ${repeat}`, base: f.base || 'transparent' };
  }
  return null;
}
const fillCss = (f, partSel) => {
  const c = fillStyle(f, partSel);
  return c ? `background: ${c.background} !important;${c.base ? ` background-color: ${c.base} !important;` : ''}` : '';
};

function themeCss(t) {
  if (!t) return '';
  const out = [];
  const vars = VARS.filter(([k]) => t.vars?.[k]).map(([k, v]) => `${v}: ${t.vars[k]};`);
  if (t.vars?.accent) vars.push(`--accent-hover: color-mix(in srgb, ${t.vars.accent} 85%, ${t.base === 'light' ? '#000' : '#fff'}); --accent-soft: color-mix(in srgb, ${t.vars.accent} 18%, transparent); --on-accent: #fff;`);
  if (t.vars?.border) vars.push(`--border-strong: color-mix(in srgb, ${t.vars.border} 80%, var(--text));`);
  if (t.vars?.text) vars.push(`--chart: ${t.vars.text}; --hover: color-mix(in srgb, ${t.vars.text} 7%, transparent);`);
  if (t.vars?.panel2) vars.push(`--track: ${t.vars.panel2};`);
  const term = t.parts?.terminal;
  if (term?.fill?.type === 'color') vars.push(`--term-bg: ${term.fill.color};`);
  if (term?.text) vars.push(`--term-fg: ${term.text};`);
  if (t.fonts?.sans) vars.push(`--sans: ${t.fonts.sans}, "Segoe UI", system-ui, sans-serif;`);
  if (t.fonts?.serif) vars.push(`--serif: ${t.fonts.serif}, Georgia, serif;`);
  if (t.fonts?.mono) vars.push(`--mono: ${t.fonts.mono}, Consolas, monospace;`);
  if (vars.length) out.push(`:root, :root[data-theme] { ${vars.join(' ')} }`);
  for (const p of PARTS) {
    const s = t.parts?.[p.id];
    if (!s || p.id === 'terminal') continue;
    const sel = `:root :is(${p.sel})`;
    const decl = [];
    if (s.fill) decl.push(fillCss(s.fill, p.sel));
    if (s.text) decl.push(`color: ${s.text} !important;`);
    if (s.border) decl.push(p.id === 'tab' ? `border-bottom-color: ${s.border} !important;` : `border-color: ${s.border} !important;`);
    if (s.radius != null) decl.push(`border-radius: ${s.radius}px !important;`);
    if (decl.length) out.push(`${sel} { ${decl.join(' ')} }`);
    // a filled button still shows hover and press
    if (s.fill && ['primary', 'button', 'danger'].includes(p.id)) out.push(`${sel}:hover:not([disabled]) { filter: brightness(1.08); }`);
  }
  if (t.css) out.push(`/* the theme's own CSS */\n${t.css}`);
  return out.join('\n');
}

/* ---------------- a theme's preview: the small window it's chosen by ---------------- */
/** Edited like a part of the window, but kept in the theme's `preview`. `tall` is its shape (.th-box in style.css). */
const PREVIEW = { id: 'preview', label: 'Preview', sel: '.th-box', tall: 10 / 16, props: ['fill', 'text', 'border', 'radius'] };
/** Its picture is shown small, so it's kept small. */
const PREVIEW_PX = 640;
/** The app's own colours (as in style.css), for what a theme leaves out. */
const PLAIN = {
  light: { bg: '#ffffff', panel: '#ffffff', sidebar: '#f7f7f7', border: '#e5e5e5', text: '#171717', muted: '#6b6b6b', accent: '#171717' },
  dark: { bg: '#0f0f0f', panel: '#181818', sidebar: '#0a0a0a', border: '#2b2b2b', text: '#ededed', muted: '#a3a3a3', accent: '#f5f5f5' },
};
const fixedBase = (t) => t?.base === 'light' || t?.base === 'dark';

/** The preview of a theme, or of the app's own look (null). What the theme's `preview` doesn't say comes from the
 * theme itself, so every theme has one. Values are set one by one: a bad one in an imported file is ignored. */
function themeBox(t) {
  const el = document.createElement('span');
  el.innerHTML = '<span class="th-side"><i></i><i></i><i></i></span><span class="th-name"><b></b><i></i></span>';
  const p = t?.preview || {}, c = { ...PLAIN[fixedBase(t) ? t.base : resolveTheme(S.settings.theme)], ...(t?.vars || {}) };
  const side = $('.th-side', el), box = $('.th-name', el), name = $('b', box);
  el.className = `th-box${p.layout === 'name' ? ' name-only' : ''}`;
  name.textContent = t ? t.name || 'My theme' : 'None';
  const paint = (n, fill, or) => {
    n.style.background = or;
    let f = null;
    try { f = fillStyle(fill, PREVIEW.sel); } catch (_) { /* a broken fill: the plain colour stays */ }
    if (f) n.style.background = f.background;
    if (f?.base && f.base !== 'transparent') n.style.backgroundColor = f.base;
  };
  paint(el, fillReady(p.fill) ? p.fill : t?.parts?.app?.fill, c.bg);
  const sideFill = t?.parts?.sidebar?.fill;
  paint(side, sideFill?.type === 'image' ? null : sideFill, sideFill?.type === 'image' ? `color-mix(in srgb, ${c.sidebar} 72%, transparent)` : c.sidebar);
  paint(box, null, p.box || `color-mix(in srgb, ${c.panel} 82%, transparent)`);
  el.style.borderColor = p.border || c.border;
  if (p.radius != null) el.style.borderRadius = `${p.radius}px`;
  side.style.borderColor = box.style.borderColor = c.border;
  $$('i', side).forEach((i) => (i.style.background = c.muted));
  name.style.color = p.text || c.text;
  name.style.fontFamily = `${p.font || t?.fonts?.sans || 'var(--sans)'}, var(--sans)`;
  $('i', box).style.background = c.accent;
  return el;
}
/** Whether a fill has something to show yet (a picture may not have been chosen). */
const fillReady = (f) => !!f && (f.type !== 'image' || !!f.src);

/** While a theme is being edited the window shows the draft, so another can't be chosen until that's done. */
function lockThemeList() {
  const pick = $('.th-pick');
  if (pick) pick.inert = !!TE;
}

/** Previews that follow the app's light or dark mode are drawn again when it changes. */
function refreshThemeBoxes() {
  $$('.th-tile').forEach((tile) => {
    const t = themeById($('input', tile).value) || null;
    if (!fixedBase(t)) $('.th-box', tile).replaceWith(themeBox(t));
  });
}

/** Applies a theme (or none) to the window. */
function applyCustomTheme(t) {
  let el = $('#user-theme');
  if (!el) {
    el = document.createElement('style');
    el.id = 'user-theme';
    document.head.appendChild(el);
  }
  el.textContent = themeCss(t);
  S.themeBase = t && t.base !== 'auto' ? t.base : null;
  applyTheme(S.settings.theme);
  if (typeof defineMonacoThemes === 'function') defineMonacoThemes();
}

// pictures framed by the part's shape are re-measured when the window changes size
let resizeTimer = null;
window.addEventListener('resize', () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    const t = TE?.theme || themeById(S.settings.customTheme);
    if (t && Object.values(t.parts || {}).some((x) => x?.fill?.fit === 'part')) $('#user-theme').textContent = themeCss(t);
  }, 150);
});

async function loadThemes() {
  try { S.themes = await invoke('list_themes'); } catch (_) { S.themes = []; }
  applyCustomTheme(themeById(S.settings.customTheme) || null);
}

/* ---------------- the theme editor (a panel beside the app, so changes show live) ---------------- */
let TE = null; // { theme (draft), orig, tab, part }

async function editTheme(id, tab = 'parts') {
  let t = themeById(id);
  if (!t) return;
  if (t.preset) {
    // presets stay as they are: editing one starts a copy
    try { t = await withPictures(t); } catch (e) { return toast(String(e), true); }
    t = { ...t, id: `t${Date.now().toString(36)}`, name: `${t.name} (mine)`, preset: undefined, fonts: t.fonts || {} };
  }
  TE = { theme: JSON.parse(JSON.stringify(t)), orig: themeById(S.settings.customTheme) || null, tab, part: null, isNew: !S.themes.some((x) => x.id === t.id) };
  TE.theme.vars ||= {};
  TE.theme.fonts ||= {};
  TE.theme.parts ||= {};
  openThemePanel();
}

function newTheme() {
  const t = blankTheme();
  TE = { theme: t, orig: themeById(S.settings.customTheme) || null, tab: 'colors', part: null, isNew: true };
  openThemePanel();
}

function openThemePanel() {
  let p = $('#theme-panel');
  if (!p) {
    p = document.createElement('aside');
    p.id = 'theme-panel';
    $('#app').appendChild(p);
  }
  $('#app').classList.add('theming');
  lockThemeList();
  renderThemePanel();
  livePreview();
}

function closeThemePanel(keep) {
  if (!keep) applyCustomTheme(TE?.orig || null);
  TE?.cssEditor?.dispose();
  TE = null;
  $('#theme-panel')?.remove();
  $('#app').classList.remove('theming');
  lockThemeList();
  stopPick();
  window.dispatchEvent(new Event('resize'));
  if (S.page === 'settings') renderMain();
}

let previewTimer = null;
function livePreview() {
  clearTimeout(previewTimer);
  previewTimer = setTimeout(() => {
    if (!TE) return;
    applyCustomTheme(TE.theme);
    drawThemeBox();
  }, 60);
}
/** The preview in the editor's Preview tab. */
function drawThemeBox() {
  if (TE) $('.tp-preview')?.replaceChildren(themeBox(TE.theme));
}

function renderThemePanel() {
  const p = $('#theme-panel');
  if (!p || !TE) return;
  const t = TE.theme;
  TE.cssEditor?.dispose();
  TE.cssEditor = null;
  p.innerHTML = `<div class="tp-head">
      <input type="text" class="tp-name" value="${esc(t.name)}" aria-label="Theme name">
      <button class="ghost icon-btn" data-tp="close" title="Close without saving" aria-label="Close">×</button>
    </div>
    <div class="tp-tabs">${[['colors', 'Colours and type'], ['parts', 'Parts'], ['css', 'CSS'], ['preview', 'Preview']].map(([k, l]) => `<button class="${TE.tab === k ? 'on' : ''}" data-tab="${k}">${l}</button>`).join('')}</div>
    <div class="tp-body"></div>
    <div class="tp-foot"><button class="btn" data-tp="pick" title="Click any part of the window to edit it">Pick a part</button><span class="spacer"></span><button class="btn" data-tp="cancel">Cancel</button><button class="btn primary" data-tp="save">Save</button></div>`;
  $('.tp-name', p).oninput = (e) => { t.name = e.target.value; drawThemeBox(); };
  $$('.tp-tabs button', p).forEach((b) => (b.onclick = () => { TE.tab = b.dataset.tab; renderThemePanel(); }));
  $('[data-tp=close]', p).onclick = () => closeThemePanel(false);
  $('[data-tp=cancel]', p).onclick = () => closeThemePanel(false);
  $('[data-tp=save]', p).onclick = saveThemeDraft;
  $('[data-tp=pick]', p).onclick = startPick;
  const body = $('.tp-body', p);
  if (TE.tab === 'colors') renderColorsTab(body);
  else if (TE.tab === 'parts') renderPartsTab(body);
  else if (TE.tab === 'preview') renderPreviewTab(body);
  else renderCssTab(body);
}

/** A colour control: a picker, its transparency, and a reset to the app's own colour. */
function colorField(label, value, onChange, { allowAlpha = true, resettable = true } = {}) {
  const wrap = document.createElement('div');
  wrap.className = 'tp-field';
  const hex = (value || '').slice(0, 7) || '#888888';
  const alpha = value && value.length === 9 ? parseInt(value.slice(7), 16) / 255 : 1;
  wrap.innerHTML = `<label>${esc(label)}</label><div class="tp-color ${value ? '' : 'unset'}">
    <input type="color" value="${esc(hex)}">
    ${allowAlpha ? `<input type="range" min="0" max="100" value="${Math.round(alpha * 100)}" title="Opacity" aria-label="Opacity">` : ''}
    ${resettable ? `<button class="ghost small" data-reset title="Use the app's own">${value ? 'Reset' : 'Default'}</button>` : ''}
  </div>`;
  const c = $('input[type=color]', wrap), a = $('input[type=range]', wrap);
  const fire = () => { wrap.querySelector('.tp-color').classList.remove('unset'); onChange(hexA(c.value, a ? a.value / 100 : 1)); };
  c.oninput = fire;
  if (a) a.oninput = fire;
  const r = $('[data-reset]', wrap);
  if (r) r.onclick = () => { onChange(null); wrap.querySelector('.tp-color').classList.add('unset'); };
  return wrap;
}

function renderColorsTab(body) {
  const t = TE.theme;
  body.innerHTML = `<div class="tp-field"><label>Starts from</label><select class="tp-base">${[['auto', 'The app setting (light or dark)'], ['light', 'Light'], ['dark', 'Dark']].map(([v, l]) => `<option value="${v}" ${t.base === v ? 'selected' : ''}>${l}</option>`).join('')}</select></div><div class="tp-group"></div>
    <h4>Fonts</h4><div class="tp-fonts"></div><p class="muted small">Any font installed on this PC, by name. Empty: the app's own.</p>`;
  $('.tp-base', body).onchange = (e) => { t.base = e.target.value; livePreview(); };
  const g = $('.tp-group', body);
  for (const [k, , label] of VARS) g.appendChild(colorField(label, t.vars[k], (v) => { if (v) t.vars[k] = v; else delete t.vars[k]; livePreview(); }, { allowAlpha: k === 'border' }));
  const f = $('.tp-fonts', body);
  for (const [k, label, ph] of [['sans', 'Text', 'Segoe UI Variable'], ['serif', 'Titles', 'Iowan Old Style'], ['mono', 'Code and terminals', 'Cascadia Mono']]) {
    const d = document.createElement('div');
    d.className = 'tp-field';
    d.innerHTML = FONT_FIELD(label, ph, t.fonts[k]);
    $('input', d).oninput = (e) => { const v = fontValue(e.target.value); if (v) t.fonts[k] = v; else delete t.fonts[k]; livePreview(); };
    f.appendChild(d);
  }
  fontList();
}

/** Nothing set for a part (or the preview). */
const blankPart = (s) => !s || !Object.values(s).some((v) => v != null && v !== '');

function renderPartsTab(body) {
  const t = TE.theme;
  body.innerHTML = `<p class="muted small" style="margin:0 0 8px">Choose a part, or use <b>Pick a part</b> and click it in the window.</p><div class="tp-parts"></div>`;
  const list = $('.tp-parts', body);
  for (const part of PARTS) {
    const s = t.parts[part.id];
    const set = s && (s.fill || s.text || s.border || s.radius != null);
    const sec = document.createElement('div');
    sec.className = `tp-part ${TE.part === part.id ? 'open' : ''}`;
    sec.innerHTML = `<button class="tp-part-head"><span>${esc(part.label)}</span>${set ? '<i class="tp-dot" title="Changed"></i>' : ''}<span class="spacer"></span><span class="chev">${TE.part === part.id ? '⌃' : '⌄'}</span></button><div class="tp-part-body"></div>`;
    $('.tp-part-head', sec).onclick = () => { TE.part = TE.part === part.id ? null : part.id; renderThemePanel(); };
    if (TE.part === part.id) renderPartEditor($('.tp-part-body', sec), part);
    list.appendChild(sec);
  }
  if (TE.part) requestAnimationFrame(() => $('.tp-part.open', body)?.scrollIntoView({ block: 'nearest' }));
}

const FONT_FIELD = (label, ph, value) => `<label>${label}</label><input type="text" placeholder="${ph}" value="${esc(value ? value.replace(/"/g, '') : '')}" list="font-list">`;
const fontValue = (v) => (v.trim() ? `"${v.trim().replace(/"/g, '')}"` : null);
function fontList() {
  if (!$('#font-list')) document.body.insertAdjacentHTML('beforeend', `<datalist id="font-list">${['Segoe UI Variable Text', 'Segoe UI', 'Bahnschrift', 'Calibri', 'Candara', 'Corbel', 'Georgia', 'Cambria', 'Constantia', 'Palatino Linotype', 'Cascadia Mono', 'Consolas', 'Inter', 'IBM Plex Sans', 'JetBrains Mono'].map((x) => `<option value="${x}">`).join('')}</datalist>`);
}

/** How the theme looks in the list in Settings: its background, and the name on it. */
function renderPreviewTab(body) {
  const t = TE.theme;
  const s = (t.preview ||= {});
  const set = (k, v) => { if (v == null) delete s[k]; else s[k] = v; t.preview = s; drawThemeBox(); };
  body.innerHTML = `<div class="tp-preview"></div>
    <p class="muted small" style="margin:0 0 12px">How this theme looks in the list in Settings. The name is the one at the top of this panel. What you leave alone follows the theme.</p>
    <div class="tp-field"><label>Shows</label><div class="seg">${[['window', 'A small window'], ['name', 'Just the name']].map(([k, l]) => `<button class="${(s.layout || 'window') === k ? 'on' : ''}" data-layout="${k}">${l}</button>`).join('')}</div></div>
    <div class="tp-field tp-pfont">${FONT_FIELD('Name’s font', 'As the theme’s text', s.font)}</div><div class="tp-pbox"></div><div class="tp-pmore"></div>`;
  drawThemeBox();
  fontList();
  $$('[data-layout]', body).forEach((b) => (b.onclick = () => { set('layout', b.dataset.layout === 'name' ? 'name' : null); renderThemePanel(); }));
  $('.tp-pfont input', body).oninput = (e) => set('font', fontValue(e.target.value));
  $('.tp-pbox', body).appendChild(colorField('Box behind the name', s.box, (v) => set('box', v)));
  renderPartEditor($('.tp-pmore', body), PREVIEW);
}

function renderPartEditor(box, part) {
  const t = TE.theme;
  const store = part === PREVIEW ? t : t.parts;
  const s = (store[part.id] ||= {});
  const changed = () => { if (blankPart(s)) delete store[part.id]; else store[part.id] = s; livePreview(); };
  if (part.props.includes('fill') || part.props.includes('color')) {
    const kinds = part.props.includes('fill') ? [['none', 'Default'], ['color', 'Colour'], ['gradient', 'Gradient'], ['image', 'Picture']] : [['none', 'Default'], ['color', 'Colour']];
    const cur = s.fill?.type || 'none';
    const seg = document.createElement('div');
    seg.className = 'tp-field';
    seg.innerHTML = `<label>Background</label><div class="seg">${kinds.map(([k, l]) => `<button class="${cur === k ? 'on' : ''}" data-k="${k}">${l}</button>`).join('')}</div><div class="tp-fill"></div>`;
    $$('.seg button', seg).forEach((b) => (b.onclick = () => {
      const k = b.dataset.k;
      if (k === 'none') s.fill = null;
      else if (k === 'color') s.fill = { type: 'color', color: s.fill?.color || s.fill?.stops?.[0]?.color || t.vars.accent || '#888888' };
      else if (k === 'gradient') s.fill = { type: 'gradient', kind: 'linear', angle: 135, stops: [{ color: s.fill?.color || t.vars.accent || '#888888', at: 0 }, { color: t.vars.panel || '#212121', at: 100 }] };
      else s.fill = { type: 'image', src: s.fill?.src || null, fit: 'cover', zoom: 150, x: 50, y: 50, tint: '#000000', tintAlpha: 0.25 };
      changed();
      renderThemePanel();
    }));
    box.appendChild(seg);
    const fbox = $('.tp-fill', seg);
    if (s.fill?.type === 'color') fbox.appendChild(colorField('Colour', s.fill.color, (v) => { s.fill.color = v || '#000000'; changed(); }, { resettable: false }));
    if (s.fill?.type === 'gradient') renderGradient(fbox, s.fill, changed);
    if (s.fill?.type === 'image') renderImageFill(fbox, s.fill, part, changed);
  }
  if (part.props.includes('text')) box.appendChild(colorField(part === PREVIEW ? 'Name' : 'Text', s.text, (v) => { s.text = v; changed(); }));
  if (part.props.includes('border')) box.appendChild(colorField(part.id === 'tab' ? 'Underline' : 'Border', s.border, (v) => { s.border = v; changed(); }));
  if (part.props.includes('radius')) {
    const r = document.createElement('div');
    r.className = 'tp-field';
    r.innerHTML = `<label>Corners</label><div class="row" style="flex-wrap:nowrap"><input type="range" min="0" max="28" value="${s.radius ?? 8}"><span class="mono small tp-rv">${s.radius == null ? 'default' : `${s.radius}px`}</span><button class="ghost small">Default</button></div>`;
    $('input', r).oninput = (e) => { s.radius = Number(e.target.value); $('.tp-rv', r).textContent = `${s.radius}px`; changed(); };
    $('button', r).onclick = () => { s.radius = null; $('.tp-rv', r).textContent = 'default'; changed(); };
    box.appendChild(r);
  }
  const reset = document.createElement('button');
  reset.className = 'ghost small';
  reset.textContent = `Reset ${part.label.toLowerCase()}`;
  reset.onclick = () => { delete store[part.id]; livePreview(); renderThemePanel(); };
  box.appendChild(reset);
}

function renderGradient(box, f, changed) {
  const preview = () => { const p = $('.tp-grad-preview', box); if (p) p.style.background = fillStyle(f).background; };
  box.innerHTML = `<div class="tp-grad-preview"></div>
    <div class="tp-field"><label>Kind</label><div class="seg">${[['linear', 'Straight'], ['radial', 'Round']].map(([k, l]) => `<button class="${f.kind === k ? 'on' : ''}" data-kind="${k}">${l}</button>`).join('')}</div></div>
    ${f.kind === 'linear' ? `<div class="tp-field"><label>Direction</label><div class="row" style="flex-wrap:nowrap"><input type="range" min="0" max="360" value="${f.angle}" class="tp-angle"><span class="mono small tp-av">${f.angle}°</span></div></div>` : ''}
    <div class="tp-stops"></div><button class="ghost small" data-add ${f.stops.length >= 5 ? 'disabled' : ''}>Add a colour</button>`;
  $$('[data-kind]', box).forEach((b) => (b.onclick = () => { f.kind = b.dataset.kind; changed(); renderThemePanel(); }));
  const ang = $('.tp-angle', box);
  if (ang) ang.oninput = () => { f.angle = Number(ang.value); $('.tp-av', box).textContent = `${f.angle}°`; preview(); changed(); };
  const stops = $('.tp-stops', box);
  f.stops.forEach((st, i) => {
    const row = colorField(`Colour ${i + 1}`, st.color, (v) => { st.color = v || '#000000'; preview(); changed(); }, { resettable: false });
    const pos = document.createElement('div');
    pos.className = 'row';
    pos.style.flexWrap = 'nowrap';
    pos.innerHTML = `<input type="range" min="0" max="100" value="${st.at}" title="Where it sits" aria-label="Position"><span class="mono small">${st.at}%</span>${f.stops.length > 2 ? '<button class="ghost small" title="Remove">×</button>' : ''}`;
    $('input', pos).oninput = (e) => { st.at = Number(e.target.value); $('span', pos).textContent = `${st.at}%`; preview(); changed(); };
    const rm = $('button', pos);
    if (rm) rm.onclick = () => { f.stops.splice(i, 1); changed(); renderThemePanel(); };
    row.appendChild(pos);
    stops.appendChild(row);
  });
  $('[data-add]', box).onclick = () => { f.stops.push({ color: '#ffffff', at: 100 }); f.stops.sort((a, b) => a.at - b.at); changed(); renderThemePanel(); };
  preview();
}

/** Pictures are scaled down and re-encoded on this PC, so a theme file stays small. */
function encodePicture(src, max = 2560) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onerror = () => reject('that isn’t a picture this app can show');
    img.onload = () => {
      const k = Math.min(1, max / Math.max(img.width, img.height));
      const cv = document.createElement('canvas');
      cv.width = Math.round(img.width * k);
      cv.height = Math.round(img.height * k);
      cv.getContext('2d').drawImage(img, 0, 0, cv.width, cv.height);
      resolve({ src: cv.toDataURL('image/webp', 0.86), w: cv.width, h: cv.height });
    };
    img.src = src;
  });
}
function readPicture(file, max) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onerror = () => reject('couldn’t read the picture');
    fr.onload = () => encodePicture(fr.result, max).then(resolve, reject);
    fr.readAsDataURL(file);
  });
}

/** A copy of a theme with its pictures inside it. A preset's pictures are files of the app; a copy or an exported
 * file has to work without them. */
async function withPictures(t) {
  const copy = JSON.parse(JSON.stringify(t));
  const done = {};
  for (const s of [...Object.values(copy.parts || {}), copy.preview]) {
    const f = s?.fill;
    if (f?.type === 'image' && f.src && !f.src.startsWith('data:')) Object.assign(f, (done[f.src] ||= await encodePicture(f.src)));
  }
  return copy;
}

function renderImageFill(box, f, part, changed) {
  const fits = [['cover', 'Fill'], ['part', 'A part of it'], ['contain', 'Fit'], ['tile', 'Tile'], ['stretch', 'Stretch']];
  box.innerHTML = `<div class="tp-field"><label>Picture</label><div class="row"><button class="btn small" data-choose>${f.src ? 'Change…' : 'Choose a picture…'}</button><input type="file" accept="image/*" hidden><span class="muted small">${f.src ? `${Math.round(f.src.length / 1024)} KB` : ''}</span></div></div>
    ${f.src ? `<div class="tp-field"><label>How it fits</label><div class="seg wrap">${fits.map(([k, l]) => `<button class="${(f.fit || 'cover') === k ? 'on' : ''}" data-fit="${k}">${l}</button>`).join('')}</div></div>
    ${f.fit === 'part' || f.fit === 'cover' ? `<div class="tp-field"><label>${f.fit === 'part' ? 'Drag to choose the part, zoom to frame it' : 'Drag to move it'}</label><div class="tp-crop"><div class="tp-crop-img"></div></div>
      ${f.fit === 'part' ? `<div class="row" style="flex-wrap:nowrap"><span class="small muted">Zoom</span><input type="range" min="100" max="600" value="${f.zoom || 150}" class="tp-zoom"><span class="mono small tp-zv">${f.zoom || 150}%</span></div>` : ''}</div>` : ''}
    <div class="tp-tint"></div><p class="muted small" style="margin:0 0 12px">If text is hard to read on it, raise the tint or set the Text colour below.</p>` : ''}`;
  const input = $('input[type=file]', box);
  $('[data-choose]', box).onclick = () => input.click();
  input.onchange = async () => {
    const file = input.files[0];
    if (!file) return;
    try { const p = await readPicture(file, part === PREVIEW ? PREVIEW_PX : undefined); f.src = p.src; f.w = p.w; f.h = p.h; changed(); renderThemePanel(); } catch (e) { toast(String(e), true); }
  };
  if (!f.src) return;
  $$('[data-fit]', box).forEach((b) => (b.onclick = () => { f.fit = b.dataset.fit; changed(); renderThemePanel(); }));
  const tint = $('.tp-tint', box);
  tint.appendChild(colorField('Tint over it', hexA(f.tint || '#000000', f.tintAlpha ?? 0), (v) => {
    if (!v) { f.tintAlpha = 0; } else { f.tint = v.slice(0, 7); f.tintAlpha = v.length === 9 ? parseInt(v.slice(7), 16) / 255 : 1; }
    changed();
  }));
  // the crop frame has the shape of the part it dresses, so what's framed is what shows
  const crop = $('.tp-crop', box);
  if (crop) {
    const el = document.querySelector(part.sel.split(',')[0]);
    const r = el?.getBoundingClientRect();
    const aspect = part.tall || (r && r.width && r.height ? r.height / r.width : 0.5);
    crop.style.aspectRatio = `${1 / Math.max(0.12, Math.min(aspect, 3))}`;
    const im = $('.tp-crop-img', crop);
    const draw = () => { im.style.background = `url("${f.src}") ${f.x ?? 50}% ${f.y ?? 50}% / ${f.fit === 'part' ? partSize(f, part.sel) : 'cover'} no-repeat`; };
    draw();
    crop.onpointerdown = (e) => {
      crop.setPointerCapture(e.pointerId);
      const x0 = e.clientX, y0 = e.clientY, fx = f.x ?? 50, fy = f.y ?? 50;
      const w = crop.clientWidth, h = crop.clientHeight;
      crop.onpointermove = (m) => {
        // dragging the picture right shows more of its left side
        f.x = Math.max(0, Math.min(100, fx - ((m.clientX - x0) / w) * 100));
        f.y = Math.max(0, Math.min(100, fy - ((m.clientY - y0) / h) * 100));
        draw();
        changed();
      };
      crop.onpointerup = () => (crop.onpointermove = null);
    };
    const z = $('.tp-zoom', box);
    if (z) z.oninput = () => { f.zoom = Number(z.value); $('.tp-zv', box).textContent = `${f.zoom}%`; draw(); changed(); };
  }
}

async function renderCssTab(body) {
  const t = TE.theme;
  body.innerHTML = `<p class="muted small" style="margin:0 0 8px">Anything the other tabs can't do. It goes after them, so it wins. The app's colours are variables (var(--accent), var(--panel), …).</p><div class="tp-css"></div>`;
  const host = $('.tp-css', body);
  const monaco = await loadMonaco();
  if (!TE || TE.tab !== 'css' || !document.body.contains(host)) return;
  if (monaco) {
    TE.cssEditor = monaco.editor.create(host, { ...editorOptions(), value: t.css || '', language: 'css', minimap: { enabled: false }, lineNumbers: 'off', wordWrap: 'on' });
    TE.cssEditor.onDidChangeModelContent(() => { t.css = TE.cssEditor.getValue(); livePreview(); });
  } else {
    host.innerHTML = '<textarea class="ed-plain" spellcheck="false"></textarea>';
    const ta = $('textarea', host);
    ta.value = t.css || '';
    ta.oninput = () => { t.css = ta.value; livePreview(); };
  }
}

async function saveThemeDraft() {
  const t = TE.theme;
  t.name = (t.name || '').trim() || 'My theme';
  for (const [k, s] of Object.entries(t.parts)) if (blankPart(s)) delete t.parts[k];
  if (blankPart(t.preview)) delete t.preview;
  try {
    await invoke('save_theme', { theme: t });
  } catch (e) { return toast(String(e), true); }
  await loadThemesList();
  setSettings({ customTheme: t.id });
  closeThemePanel(true);
  applyCustomTheme(themeById(t.id));
  toast(`${t.name} saved`);
}

async function loadThemesList() {
  try { S.themes = await invoke('list_themes'); } catch (_) {}
}

/* ---------------- pick a part: click anything in the window ---------------- */
let picking = null;
function startPick() {
  if (picking) return stopPick();
  const hl = document.createElement('div');
  hl.className = 'pick-outline';
  document.body.appendChild(hl);
  $('[data-tp=pick]')?.classList.add('on');
  const find = (el) => {
    if (!el || el.closest('#theme-panel')) return null;
    // the part whose element is nearest the pointer
    let best = null;
    for (const p of PARTS) {
      const m = el.closest(p.sel);
      if (m && (!best || best.m.contains(m))) best = { p, m };
    }
    return best;
  };
  const move = (e) => {
    const b = find(e.target);
    if (!b) { hl.hidden = true; return; }
    const r = b.m.getBoundingClientRect();
    Object.assign(hl.style, { left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
    hl.dataset.label = b.p.label;
    hl.hidden = false;
  };
  const click = (e) => {
    const b = find(e.target);
    if (!b) return;
    e.preventDefault();
    e.stopPropagation();
    stopPick();
    TE.tab = 'parts';
    TE.part = b.p.id;
    renderThemePanel();
  };
  const key = (e) => { if (e.key === 'Escape') stopPick(); };
  document.addEventListener('mousemove', move, true);
  document.addEventListener('click', click, true);
  document.addEventListener('keydown', key, true);
  picking = () => {
    document.removeEventListener('mousemove', move, true);
    document.removeEventListener('click', click, true);
    document.removeEventListener('keydown', key, true);
    hl.remove();
    $('[data-tp=pick]')?.classList.remove('on');
  };
}
function stopPick() {
  picking?.();
  picking = null;
}

/* ---------------- the Themes card in the app settings ---------------- */
function themesCard() {
  const cur = () => themeById(S.settings.customTheme) || null;
  const mine = S.themes || [];
  const el = document.createElement('div');
  el.className = 'card';
  el.innerHTML = `<h3>Custom theme</h3>
    <div class="muted small">Restyle any part: colours, gradients, pictures, fonts, or your own CSS.</div>
    <div class="th-pick" role="radiogroup" aria-label="Theme"></div>
    <div class="row" style="margin-top:16px">
      <button class="btn small" data-th="new">New theme</button>
      <button class="btn small" data-th="edit"></button>
      <button class="btn small" data-th="preview">Customise preview</button>
      <button class="btn small" data-th="import">Import…</button>
      <button class="btn small" data-th="export">Export…</button>
      <span class="spacer"></span>
      <button class="ghost small danger-text" data-th="delete">Delete</button>
      <input type="file" accept=".json,.css,application/json,text/css" hidden>
    </div>`;
  // the buttons act on the chosen theme; the list stays as it is while you go through it
  const sync = () => {
    const t = cur();
    $('[data-th=edit]', el).textContent = t?.preset ? 'Edit a copy' : 'Edit';
    for (const k of ['edit', 'preview', 'export']) $(`[data-th=${k}]`, el).disabled = !t;
    $('[data-th=preview]', el).title = t?.preset ? 'Opens a copy: presets themselves don’t change' : '';
    $('[data-th=delete]', el).disabled = !t || !!t.preset;
  };
  const tile = (t) => {
    const l = document.createElement('label');
    l.className = 'th-tile';
    l.title = t ? t.name : 'The app’s own look';
    l.innerHTML = '<input type="radio" name="custom-theme">';
    const r = $('input', l);
    r.value = t?.id || '';
    r.checked = (cur()?.id || '') === r.value;
    r.onchange = () => {
      setSettings({ customTheme: r.value || null });
      applyCustomTheme(cur());
      sync();
    };
    l.appendChild(themeBox(t));
    return l;
  };
  const pick = $('.th-pick', el);
  pick.inert = !!TE;
  for (const [label, list] of [['Presets', [null, ...PRESETS]], ['Yours', mine]]) {
    if (!list.length) continue;
    pick.insertAdjacentHTML('beforeend', `<div class="th-label">${label}</div><div class="th-grid"></div>`);
    pick.lastChild.append(...list.map(tile));
  }
  sync();
  const on = (k, f) => ($(`[data-th=${k}]`, el).onclick = f);
  on('new', newTheme);
  on('edit', () => editTheme(cur().id));
  on('preview', () => editTheme(cur().id, 'preview'));
  on('export', () => exportTheme(cur()));
  on('delete', () => { const t = cur(); confirmBox(`Delete ${t.name}?`, 'The theme file is removed from this PC. Exported copies are kept.', 'Delete', async () => {
    await invoke('delete_theme', { id: t.id });
    await loadThemesList();
    setSettings({ customTheme: null });
    applyCustomTheme(null);
    renderMain();
  }); });
  const input = $('input[type=file]', el);
  on('import', () => input.click());
  input.onchange = () => importTheme(input.files[0]);
  return el;
}

async function exportTheme(t) {
  const name = `${(t.name || 'theme').replace(/[^\w -]+/g, '').trim() || 'theme'}.apogee-theme.json`;
  try {
    const { preset, ...clean } = await withPictures(t);
    const p = await invoke('save_text_as', { title: 'Export the theme', name, text: JSON.stringify({ ...clean, apogeeTheme: 1 }, null, 2), extension: 'json' });
    if (p) toast(`Exported to ${p.split(/[\\/]/).pop()}`);
  } catch (e) { toast(String(e), true); }
}

/** Imports a theme file (.apogee-theme.json, or .satellite-theme.json from before the rename) or plain CSS, the way Vencord themes are shared. */
function importTheme(file) {
  if (!file) return;
  const fr = new FileReader();
  fr.onload = async () => {
    let t;
    const text = String(fr.result);
    if (/\.css$/i.test(file.name)) {
      t = { ...blankTheme(), name: file.name.replace(/\.css$/i, ''), css: text };
    } else {
      try { t = JSON.parse(text); } catch (_) { return toast('That file isn’t a theme (not JSON or CSS)', true); }
      if (!t || typeof t !== 'object' || (!t.vars && !t.parts && !t.css)) return toast('That file isn’t an Apogee theme', true);
      t = { ...blankTheme(), ...t, id: `t${Date.now().toString(36)}`, vars: t.vars || {}, parts: t.parts || {}, fonts: t.fonts || {} };
      if (typeof t.preview !== 'object') delete t.preview;
      delete t.preset;
      delete t.satelliteTheme;
      delete t.apogeeTheme;
    }
    try {
      await invoke('save_theme', { theme: t });
      await loadThemesList();
      setSettings({ customTheme: t.id });
      applyCustomTheme(t);
      renderMain();
      toast(`${t.name} imported`);
    } catch (e) { toast(String(e), true); }
  };
  fr.readAsText(file);
}
