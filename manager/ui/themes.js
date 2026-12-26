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
  const elemTall = r && r.width ? r.height / r.width : 0.5;
  const imgTall = f.w && f.h ? f.h / f.w : 0.5625;
  const z = f.zoom || 150;
  return elemTall > imgTall ? `auto ${z}%` : `${z}% auto`;
}

/** The CSS background for a fill. */
function fillCss(f, partSel) {
  if (!f) return '';
  if (f.type === 'color') return `background: ${f.color} !important;`;
  if (f.type === 'gradient') {
    const stops = (f.stops || []).map((s) => `${s.color} ${s.at}%`).join(', ');
    return `background: ${f.kind === 'radial' ? `radial-gradient(circle at ${f.cx ?? 50}% ${f.cy ?? 50}%, ${stops})` : `linear-gradient(${f.angle ?? 180}deg, ${stops})`} !important;`;
  }
  if (f.type === 'image' && f.src) {
    const size = { cover: 'cover', contain: 'contain', tile: 'auto', stretch: '100% 100%', part: f.fit === 'part' ? partSize(f, partSel) : '' }[f.fit || 'cover'];
    const repeat = f.fit === 'tile' ? 'repeat' : 'no-repeat';
    const pos = f.fit === 'part' || f.fit === 'cover' ? `${f.x ?? 50}% ${f.y ?? 50}%` : 'center';
    // a tint over the picture keeps text readable
    const tint = f.tintAlpha > 0 ? `linear-gradient(${hexA(f.tint, f.tintAlpha)}, ${hexA(f.tint, f.tintAlpha)}), ` : '';
    return `background: ${tint}url("${f.src}") ${pos} / ${size} ${repeat} !important; background-color: ${f.base || 'transparent'} !important;`;
  }
  return '';
}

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

function editTheme(id) {
  let t = themeById(id);
  if (!t) return;
  if (t.preset) {
    // presets stay as they are: editing one starts a copy
    t = { ...JSON.parse(JSON.stringify(t)), id: `t${Date.now().toString(36)}`, name: `${t.name} (mine)`, preset: undefined, fonts: t.fonts || {} };
  }
  TE = { theme: JSON.parse(JSON.stringify(t)), orig: themeById(S.settings.customTheme) || null, tab: 'parts', part: null, isNew: !S.themes.some((x) => x.id === t.id) };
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
  renderThemePanel();
  livePreview();
}

function closeThemePanel(keep) {
  if (!keep) applyCustomTheme(TE?.orig || null);
  TE?.cssEditor?.dispose();
  TE = null;
  $('#theme-panel')?.remove();
  $('#app').classList.remove('theming');
  stopPick();
  window.dispatchEvent(new Event('resize'));
  if (S.page === 'settings') renderMain();
}

let previewTimer = null;
function livePreview() {
  clearTimeout(previewTimer);
  previewTimer = setTimeout(() => TE && applyCustomTheme(TE.theme), 60);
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
    <div class="tp-tabs">${[['colors', 'Colours and type'], ['parts', 'Parts'], ['css', 'CSS']].map(([k, l]) => `<button class="${TE.tab === k ? 'on' : ''}" data-tab="${k}">${l}</button>`).join('')}</div>
    <div class="tp-body"></div>
    <div class="tp-foot"><button class="btn" data-tp="pick" title="Click any part of the window to edit it">Pick a part</button><span class="spacer"></span><button class="btn" data-tp="cancel">Cancel</button><button class="btn primary" data-tp="save">Save</button></div>`;
  $('.tp-name', p).oninput = (e) => (t.name = e.target.value);
  $$('.tp-tabs button', p).forEach((b) => (b.onclick = () => { TE.tab = b.dataset.tab; renderThemePanel(); }));
  $('[data-tp=close]', p).onclick = () => closeThemePanel(false);
  $('[data-tp=cancel]', p).onclick = () => closeThemePanel(false);
  $('[data-tp=save]', p).onclick = saveThemeDraft;
  $('[data-tp=pick]', p).onclick = startPick;
  const body = $('.tp-body', p);
  if (TE.tab === 'colors') renderColorsTab(body);
  else if (TE.tab === 'parts') renderPartsTab(body);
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
    d.innerHTML = `<label>${label}</label><input type="text" placeholder="${ph}" value="${esc(t.fonts[k] ? t.fonts[k].replace(/"/g, '') : '')}" list="font-list">`;
    $('input', d).oninput = (e) => { const v = e.target.value.trim(); if (v) t.fonts[k] = `"${v.replace(/"/g, '')}"`; else delete t.fonts[k]; livePreview(); };
    f.appendChild(d);
  }
  if (!$('#font-list')) document.body.insertAdjacentHTML('beforeend', `<datalist id="font-list">${['Segoe UI Variable Text', 'Segoe UI', 'Bahnschrift', 'Calibri', 'Candara', 'Corbel', 'Georgia', 'Cambria', 'Constantia', 'Palatino Linotype', 'Cascadia Mono', 'Consolas', 'Inter', 'IBM Plex Sans', 'JetBrains Mono'].map((x) => `<option value="${x}">`).join('')}</datalist>`);
}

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

function renderPartEditor(box, part) {
  const t = TE.theme;
  const s = (t.parts[part.id] ||= {});
  const changed = () => { if (!s.fill && !s.text && !s.border && s.radius == null) delete t.parts[part.id]; else t.parts[part.id] = s; livePreview(); };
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
  if (part.props.includes('text')) box.appendChild(colorField('Text', s.text, (v) => { s.text = v; changed(); }));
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
  reset.onclick = () => { delete t.parts[part.id]; livePreview(); renderThemePanel(); };
  box.appendChild(reset);
}

function renderGradient(box, f, changed) {
  const preview = () => { const p = $('.tp-grad-preview', box); if (p) p.style.background = fillCss(f).replace(' !important', '').replace('background: ', '').replace(/;$/, ''); };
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
function readPicture(file) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onerror = () => reject('couldn’t read the picture');
    fr.onload = () => {
      const img = new Image();
      img.onerror = () => reject('that isn’t a picture this app can show');
      img.onload = () => {
        const max = 2560;
        const k = Math.min(1, max / Math.max(img.width, img.height));
        const cv = document.createElement('canvas');
        cv.width = Math.round(img.width * k);
        cv.height = Math.round(img.height * k);
        cv.getContext('2d').drawImage(img, 0, 0, cv.width, cv.height);
        resolve({ src: cv.toDataURL('image/webp', 0.86), w: cv.width, h: cv.height });
      };
      img.src = fr.result;
    };
    fr.readAsDataURL(file);
  });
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
    try { const p = await readPicture(file); f.src = p.src; f.w = p.w; f.h = p.h; changed(); renderThemePanel(); } catch (e) { toast(String(e), true); }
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
    const aspect = r && r.width && r.height ? r.height / r.width : 0.5;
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
  for (const [k, s] of Object.entries(t.parts)) if (!s || (!s.fill && !s.text && !s.border && s.radius == null)) delete t.parts[k];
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
  const cur = S.settings.customTheme || '';
  const mine = S.themes || [];
  const t = themeById(cur);
  const el = document.createElement('div');
  el.className = 'card';
  el.innerHTML = `<h3>Custom theme</h3>
    <div class="set-row"><div><div>Theme</div><div class="muted small">Restyle any part: colours, gradients, pictures, fonts, or your own CSS.</div></div>
      <div class="set-ctl"><select data-theme-pick><option value="">None</option>
        <optgroup label="Presets">${PRESETS.map((p) => `<option value="${p.id}" ${cur === p.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}</optgroup>
        ${mine.length ? `<optgroup label="Yours">${mine.map((p) => `<option value="${esc(p.id)}" ${cur === p.id ? 'selected' : ''}>${esc(p.name)}</option>`).join('')}</optgroup>` : ''}
      </select></div></div>
    <div class="row" style="margin-top:8px">
      <button class="btn small" data-th="new">New theme</button>
      <button class="btn small" data-th="edit" ${t ? '' : 'disabled'}>${t?.preset ? 'Edit a copy' : 'Edit'}</button>
      <button class="btn small" data-th="import">Import…</button>
      <button class="btn small" data-th="export" ${t ? '' : 'disabled'}>Export…</button>
      <span class="spacer"></span>
      <button class="ghost small danger-text" data-th="delete" ${t && !t.preset ? '' : 'disabled'}>Delete</button>
      <input type="file" accept=".json,.css,application/json,text/css" hidden>
    </div>`;
  $('[data-theme-pick]', el).onchange = (e) => {
    setSettings({ customTheme: e.target.value || null });
    applyCustomTheme(themeById(e.target.value) || null);
    renderMain();
  };
  const on = (k, f) => ($(`[data-th=${k}]`, el).onclick = f);
  on('new', newTheme);
  on('edit', () => editTheme(cur));
  on('export', () => exportTheme(t));
  on('delete', () => confirmBox(`Delete ${t.name}?`, 'The theme file is removed from this PC. Exported copies are kept.', 'Delete', async () => {
    await invoke('delete_theme', { id: t.id });
    await loadThemesList();
    setSettings({ customTheme: null });
    applyCustomTheme(null);
    renderMain();
  }));
  const input = $('input[type=file]', el);
  on('import', () => input.click());
  input.onchange = () => importTheme(input.files[0]);
  return el;
}

async function exportTheme(t) {
  const { preset, ...clean } = t;
  const name = `${(t.name || 'theme').replace(/[^\w -]+/g, '').trim() || 'theme'}.apogee-theme.json`;
  try {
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
