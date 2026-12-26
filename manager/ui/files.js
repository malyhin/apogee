'use strict';
/* Apogee: the Files tab. A file list (browse, select, drag to move, drop from the PC to upload, download
   as a zip, rename, trash with undo, unpack) beside a Monaco editor with tabs. Uses app.js's helpers and state. */

/* ---------------- small helpers ---------------- */
const parentOf = (p) => { const t = p.replace(/\/+$/, ''); const i = t.lastIndexOf('/'); return i <= 0 ? '/' : t.slice(0, i); };
const joinPath = (dir, name) => `${dir.replace(/\/+$/, '')}/${name}`;
const baseName = (p) => p.replace(/\/+$/, '').split('/').pop() || '/';
const ICON_DIR = '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="M1.75 4.25c0-.55.45-1 1-1h3.4l1.4 1.5h5.7c.55 0 1 .45 1 1v6.5c0 .55-.45 1-1 1H2.75c-.55 0-1-.45-1-1z" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/></svg>';
const ICON_FILE = '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="M4 1.75h5l3.25 3.25v8.25c0 .55-.45 1-1 1H4c-.55 0-1-.45-1-1V2.75c0-.55.45-1 1-1z M9 1.75V5h3.25" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/></svg>';
const ICON_UP = '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="M8 13V3M3.5 7.5 8 3l4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const ICON_REFRESH = '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="M13.25 8A5.25 5.25 0 1 1 11.7 4.3M13.25 2.5v3.25H10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const isArchive = (n) => /\.(zip|tar|tar\.gz|tgz|tar\.xz|txz|tar\.bz2|tbz2?)$/i.test(n);
const inTrash = (p) => p.split('/').includes('.satellite-trash');
const fmtDate = (unix) => {
  if (!unix) return '';
  const d = new Date(unix * 1000), now = new Date();
  const same = d.toDateString() === now.toDateString();
  return same ? d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : d.toLocaleDateString([], { year: d.getFullYear() === now.getFullYear() ? undefined : 'numeric', month: 'short', day: 'numeric' });
};
const fmtMode = (m) => (m ? [6, 3, 0].map((s) => ['r', 'w', 'x'].map((ch, i) => ((m >> s) & (4 >> i) ? ch : '-')).join('')).join('') : '');

/** A small prompt dialog; resolves to the text, or null when cancelled. */
function askText(title, label, value = '', yes = 'OK') {
  return new Promise((resolve) => {
    const m = modal(`<h2>${esc(title)}</h2><label class="field">${esc(label)}</label><input type="text" class="ask" value="${esc(value)}" spellcheck="false"><div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>${esc(yes)}</button></div>`);
    const i = $('.ask', m.el);
    const done = (v) => { m.close(); resolve(v); };
    $('[data-x]', m.el).onclick = () => done(null);
    $('[data-y]', m.el).onclick = () => done(i.value.trim() || null);
    onEnter(i, () => done(i.value.trim() || null));
    setTimeout(() => { i.focus(); const dot = value.lastIndexOf('.'); i.setSelectionRange(0, dot > 0 ? dot : value.length); }, 30);
  });
}

/** A dialog with up to three choices; resolves to the chosen key, or null. */
function choose(title, text, choices) {
  return new Promise((resolve) => {
    const m = modal(`<h2>${esc(title)}</h2><p class="muted">${esc(text)}</p><div class="actions">${choices.map(([k, l, primary]) => `<button class="btn ${primary === 'danger' ? 'danger' : primary ? 'primary' : ''}" data-k="${esc(k)}">${esc(l)}</button>`).join('')}</div>`);
    $$('[data-k]', m.el).forEach((b) => (b.onclick = () => { m.close(); resolve(b.dataset.k); }));
    const bd = $('.backdrop');
    if (bd) bd.addEventListener('click', (e) => { if (e.target === bd) resolve(null); });
  });
}

/* ---------------- transfers panel: uploads, downloads and jobs on the device ---------------- */
const transfers = {};
function transferStart(key, label, onStop) {
  let box = $('#transfers');
  if (!box) {
    box = document.createElement('div');
    box.id = 'transfers';
    document.body.appendChild(box);
  }
  const el = document.createElement('div');
  el.className = 'transfer';
  el.innerHTML = `<div class="row" style="flex-wrap:nowrap"><span class="t-label"></span><span class="spacer"></span><button class="ghost small" data-stop>Stop</button></div><div class="progress"><i></i></div><div class="t-line muted small"></div>`;
  $('.t-label', el).textContent = label;
  $('[data-stop]', el).onclick = () => { onStop?.(); $('[data-stop]', el).disabled = true; };
  if (!onStop) $('[data-stop]', el).hidden = true;
  box.appendChild(el);
  transfers[key] = el;
  activitySet(key, { label, frac: null, line: '', open: () => el.scrollIntoView({ block: 'nearest' }) || el.animate([{ outline: '2px solid var(--accent)' }, { outline: '2px solid transparent' }], 900) });
  return el;
}
function transferUpdate(key, frac, line) {
  const el = transfers[key];
  if (!el) return;
  if (frac != null) $('.progress > i', el).style.width = `${Math.max(0, Math.min(1, frac)) * 100}%`;
  if (line != null) $('.t-line', el).textContent = line;
  activitySet(key, { ...(S.activity[key] || {}), ...(frac != null ? { frac } : {}), ...(line != null ? { line } : {}) });
}
function transferEnd(key, msg, action) {
  const el = transfers[key];
  if (!el) return;
  delete transfers[key];
  activityDone(key);
  $('.progress', el).remove();
  $('[data-stop]', el).remove();
  $('.t-line', el).innerHTML = '';
  $('.t-line', el).textContent = msg || '';
  if (action) {
    const b = document.createElement('button');
    b.className = 'ghost small';
    b.textContent = action[0];
    b.onclick = action[1];
    $('.row', el).appendChild(b);
  }
  setTimeout(() => el.remove(), action ? 9000 : 4000);
}

/** Runs a job on the device (copy, move, unpack) with a line in the transfers panel. Resolves to its result. */
async function deviceJob(fp, op, label) {
  const c = S.conn[fp];
  const { job } = await req(fp, op);
  const key = `job-${fp}-${job}`;
  transferStart(key, label, () => req(fp, { op: 'stop_job', job }, true).catch(() => {}));
  return new Promise((resolve, reject) => {
    followJob(c, job, (e) => {
      if (e.progress != null || e.line) transferUpdate(key, e.progress, e.line);
      if (e.done) {
        delete c.jobs[job];
        transferEnd(key, e.ok ? 'Done' : e.line || 'Failed');
        e.ok ? resolve(e.result) : reject(e.line || 'failed');
      }
    });
  });
}

/* ---------------- the Files tab ---------------- */
function filesState(c) {
  return (c.fm = c.fm || { path: null, entries: [], sel: new Set(), anchor: null, showHidden: false, editors: [], active: null, listW: 340 });
}

function buildFiles(fp) {
  const c = S.conn[fp];
  const view = $('[data-view=files]', c.root);
  view.innerHTML = `<div class="fm">
    <section class="fm-list">
      <div class="fm-bar">
        <button class="ghost icon-btn" data-fm="up" title="Up one folder (Backspace)">${ICON_UP}</button>
        <div class="crumbs"></div>
        <span class="spacer"></span>
        <input type="search" class="fm-q" placeholder="Search" title="Ctrl+F · * stands for anything, as in *.json" aria-label="Search this folder and the ones in it" spellcheck="false">
        <button class="ghost icon-btn" data-fm="refresh" title="Refresh">${ICON_REFRESH}</button>
        <button class="btn small" data-fm="new">New</button>
        <button class="btn small" data-fm="upload">Upload</button>
        <button class="btn small" data-fm="download" disabled>Download</button>
      </div>
      <div class="fm-trashbar" hidden><span>The trash. Items here can be moved back, or deleted for good.</span><span class="spacer"></span><button class="btn small danger" data-fm="empty">Empty the trash</button></div>
      <div class="fm-head"><span>Name</span><span>Size</span><span>Modified</span></div>
      <div class="fm-rows" tabindex="0"></div>
      <div class="fm-foot"><span class="fm-count muted small"></span><span class="spacer"></span><label class="switch small"><input type="checkbox" data-fm="hidden"> Hidden files</label><button class="ghost small" data-fm="trash">Trash</button></div>
      <div class="fm-drop" hidden><div class="fm-drop-card">Drop to upload into <b class="mono"></b></div></div>
    </section>
    <div class="fm-split" hidden title="Drag to resize"></div>
    <section class="fm-editor" hidden>
      <div class="ed-tabs"></div>
      <div class="ed-host"></div>
      <div class="ed-status"><span class="ed-path mono"></span><span class="spacer"></span><span class="ed-pos"></span><span class="ed-lang"></span><span class="ed-state"></span></div>
    </section>
  </div>`;
  const st = filesState(c);
  const on = (k, f) => { const b = $(`[data-fm=${k}]`, view); if (b) b.onclick = f; };
  on('up', () => openDir(fp, parentOf(st.path)));
  on('refresh', () => openDir(fp, st.path));
  on('new', (e) => menu(e.currentTarget, [['New folder', () => newItem(fp, true)], ['New file', () => newItem(fp, false)]]));
  on('upload', (e) => menu(e.currentTarget, [['Files…', () => pickUpload(fp, false)], ['A folder…', () => pickUpload(fp, true)]]));
  on('download', () => downloadSel(fp));
  on('trash', () => openDir(fp, trashPathFor(fp)));
  on('empty', () => emptyTrash(fp));
  const hid = $('[data-fm=hidden]', view);
  hid.checked = st.showHidden;
  hid.onchange = () => { st.showHidden = hid.checked; renderRows(fp); };
  const rows = $('.fm-rows', view);
  const q = $('.fm-q', view);
  q.oninput = () => setSearch(fp, q.value);
  q.onkeydown = (e) => {
    if (e.key === 'Escape') { e.preventDefault(); clearSearch(fp); rows.focus(); }
    if (e.key === 'ArrowDown' || e.key === 'Enter') { e.preventDefault(); rows.focus(); filesKey(fp, new KeyboardEvent('keydown', { key: 'ArrowDown' })); }
  };
  rows.addEventListener('keydown', (e) => filesKey(fp, e));
  rows.addEventListener('contextmenu', (e) => { if (e.target === rows) { e.preventDefault(); clearSel(fp); rowMenu(fp, e); } });
  rows.addEventListener('mousedown', (e) => { if (e.target === rows) { clearSel(fp); rows.focus(); } });
  // the splitter between the list and the editor
  const split = $('.fm-split', view);
  split.onpointerdown = (e) => {
    split.setPointerCapture(e.pointerId);
    const x0 = e.clientX, w0 = st.listW;
    split.onpointermove = (m) => { st.listW = Math.max(220, Math.min(720, w0 + m.clientX - x0)); layoutFiles(fp); };
    split.onpointerup = () => { split.onpointermove = null; c.editor?.layout(); };
  };
  layoutFiles(fp);
  openDir(fp, st.path || '.');
}

function layoutFiles(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const view = $('[data-view=files]', c.root);
  const open = st.editors.length > 0;
  $('.fm', view).style.gridTemplateColumns = open ? `${st.listW}px 6px minmax(0, 1fr)` : 'minmax(0, 1fr)';
  $('.fm-split', view).hidden = !open;
  $('.fm-editor', view).hidden = !open;
  $('.fm-list', view).classList.toggle('narrow', open);
  requestAnimationFrame(() => { c.editor?.layout(); const cr = $('.crumbs', view); if (cr) cr.scrollLeft = cr.scrollWidth; });
}

/** The trash things deleted from the open folder go to (the device says which, with each listing). */
function trashPathFor(fp) {
  const st = filesState(S.conn[fp]);
  return st.trash || '/.satellite-trash';
}

async function openDir(fp, path, keepSel = false) {
  const c = S.conn[fp];
  const st = filesState(c);
  const view = $('[data-view=files]', c.root);
  try {
    const r = await invoke('request', { fingerprint: fp, op: { op: 'list_dir', path } });
    if (st.path !== r.path && !keepSel) st.sel.clear();
    st.path = r.path;
    if (r.trash && !inTrash(r.path)) st.trash = r.trash;
    st.entries = r.entries;
  } catch (e) {
    if (String(e).includes('No such file') && (inTrash(path) || path === st.trash)) {
      st.path = path;
      st.entries = [];
    } else {
      toast(String(e), true);
      if (st.path == null && path !== '/') return openDir(fp, '/');
      return;
    }
  }
  // the same folder read again keeps its search, and searches again; another folder starts without one
  if (!st.q || st.searchedIn !== st.path) clearSearch(fp, false);
  if (st.q && has(c, 'file_search')) searchDevice(fp); // (the selection waits for what it finds)
  else { if (st.q) st.found = foundHere(st); pruneSel(st); }
  renderCrumbs(fp);
  renderRows(fp);
  $('.fm-trashbar', view).hidden = !(inTrash(st.path) || st.path === st.trash);
}

function renderCrumbs(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const box = $('[data-view=files] .crumbs', c.root);
  const parts = st.path.split('/').filter(Boolean);
  const segs = [['/', c.info.mode === 'full' ? '/' : 'Server folder']];
  parts.forEach((p, i) => segs.push(['/' + parts.slice(0, i + 1).join('/'), p === '.satellite-trash' ? 'Trash' : p]));
  box.innerHTML = segs.map(([p, l], i) => `${i ? '<span class="sep">/</span>' : ''}<button class="crumb" data-path="${esc(p)}" data-drop-dir="${esc(p)}">${esc(l)}</button>`).join('');
  $$('.crumb', box).forEach((b) => (b.onclick = () => openDir(fp, b.dataset.path)));
  box.ondblclick = async (e) => {
    if (e.target !== box) return;
    const p = await askText('Go to a folder', 'Path', st.path, 'Go');
    if (p) openDir(fp, p);
  };
  box.scrollLeft = box.scrollWidth;
}

/** In the trash, each deletion is a folder named by its time: show it as "Deleted 20 Dec 18:42". */
function trashLabel(dir, e) {
  if (!e.is_dir || baseName(dir) !== '.satellite-trash' || !/^\d{9,}$/.test(e.name)) return e.name;
  const d = new Date(Number(e.name) * 1000);
  return `Deleted ${d.toLocaleDateString([], { month: 'short', day: 'numeric' })} ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
}

/** What the list holds: the folder's items, or what a search found (named by their path from the folder). */
const listed = (st) => st.found || st.entries;
function visibleEntries(st) {
  return listed(st).filter((e) => st.showHidden || !/(^|\/)\./.test(e.name));
}
function pruneSel(st) {
  const names = new Set(listed(st).map((e) => e.name));
  for (const n of [...st.sel]) if (!names.has(n)) st.sel.delete(n);
}
/** The selection as paths. Something inside a selected folder goes with that folder. */
function selPaths(st) {
  const all = [...st.sel].map((n) => joinPath(st.path, n));
  return all.filter((p) => !all.some((o) => p.startsWith(`${o}/`)));
}

/* ---------------- search: this folder at once, the ones in it by the device ---------------- */
function setSearch(fp, text) {
  const c = S.conn[fp];
  const st = filesState(c);
  const q = text.trim().toLowerCase();
  if (q === (st.q || '')) return;
  stopSearch(fp);
  st.sel.clear();
  st.q = q;
  st.searchedIn = st.path;
  st.found = null;
  st.foundMore = st.searching = false;
  st.searchErr = null;
  if (q) {
    st.found = foundHere(st);
    st.searching = has(c, 'file_search');
    if (st.searching) st.searchTimer = setTimeout(() => searchDevice(fp), 250);
  }
  renderRows(fp);
}
/** The open folder's own items that fit the search, told apart as the device does it. */
function foundHere(st) {
  const plain = (t) => t.replace(/[.+?^${}()|[\]\\]/g, '\\$&');
  const like = new RegExp(st.q.includes('*') ? `^${st.q.split('*').map(plain).join('.*')}$` : plain(st.q), 's');
  return st.entries.filter((e) => like.test(e.name.toLowerCase()));
}
function clearSearch(fp, draw = true) {
  const st = filesState(S.conn[fp]);
  const q = $('[data-view=files] .fm-q', S.conn[fp].root);
  if (q) q.value = '';
  if (!st.q) return;
  if (draw) return setSearch(fp, '');
  stopSearch(fp);
  st.q = '';
  st.found = null;
  st.searching = false;
}
function stopSearch(fp) {
  const st = filesState(S.conn[fp]);
  clearTimeout(st.searchTimer);
  if (st.run?.job) req(fp, { op: 'stop_job', job: st.run.job }, true).catch(() => {});
  st.run = null;
}
async function searchDevice(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  if (!has(c, 'file_search')) return;
  stopSearch(fp);
  const run = (st.run = {}); // only the newest one's answer counts
  try {
    const { job } = await req(fp, { op: 'search_files', path: st.path, query: st.q }, true);
    run.job = job;
    const done = new Promise((resolve, reject) => followJob(c, job, (e) => { if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); } }));
    if (st.run !== run) req(fp, { op: 'stop_job', job }, true).catch(() => {});
    const r = await done;
    if (st.run !== run) return;
    st.found = r.entries;
    st.foundMore = r.truncated;
    st.searchErr = null;
  } catch (e) {
    if (st.run !== run) return;
    st.searchErr = String(e);
  }
  st.run = null;
  st.searching = false;
  pruneSel(st);
  if (S.conn[fp] === c) renderRows(fp);
}

/** The line under the list. */
function countText(st, list) {
  const n = list.length, hidden = listed(st).length - n;
  const what = !st.q ? `${n} item${n === 1 ? '' : 's'}` : st.searching ? `${n} found, searching…` : st.foundMore ? `The nearest ${n}: search for something more exact to see others` : `${n} found`;
  return `${what}${hidden ? ` (${hidden} hidden)` : ''}${st.sel.size ? ` · ${st.sel.size} selected` : ''}`;
}

function renderRows(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const view = $('[data-view=files]', c.root);
  const rows = $('.fm-rows', view);
  const list = visibleEntries(st);
  const openPath = st.editors.find((x) => x.path === st.active)?.path;
  rows.innerHTML = list.length
    ? list.map((e) => {
        const p = joinPath(st.path, e.name);
        return `<div class="fm-row ${st.sel.has(e.name) ? 'sel' : ''} ${p === openPath ? 'open' : ''} ${e.is_dir ? 'dir' : ''}" data-name="${esc(e.name)}" ${e.is_dir ? `data-drop-dir="${esc(p)}"` : ''} title="${esc(e.name)} · ${fmtMode(e.mode)}${e.is_link ? ' · link' : ''}">
          <span class="fm-name"><span class="fm-icon">${e.is_dir ? ICON_DIR : ICON_FILE}</span><span class="fm-text ${e.is_link ? 'link' : ''}">${esc(e.name.includes('/') ? baseName(e.name) : trashLabel(st.path, e))}</span>${e.name.includes('/') ? `<span class="fm-in">${esc(parentOf(`/${e.name}`).slice(1))}</span>` : ''}</span>
          <span class="fm-size">${e.is_dir ? '' : fmtBytes(e.size)}</span><span class="fm-date">${fmtDate(e.modified_unix)}</span></div>`;
      }).join('')
    : st.q ? `<div class="fm-empty ${st.searchErr ? 'danger-text' : 'muted'}">${st.searching ? 'Searching…' : esc(st.searchErr || (listed(st).length ? 'Only hidden files found.' : 'Nothing found.'))}</div>`
    : `<div class="fm-empty muted">${inTrash(st.path) ? 'The trash is empty.' : 'This folder is empty. Drop files here to upload them.'}</div>`;
  $('.fm-count', view).textContent = countText(st, list);
  $('[data-fm=download]', view).disabled = !st.sel.size;
  $('[data-fm=up]', view).disabled = st.path === '/';
  $$('.fm-row', rows).forEach((r) => {
    r.onmousedown = (e) => rowDown(fp, r, e);
    r.ondblclick = () => openEntry(fp, r.dataset.name);
    r.oncontextmenu = (e) => {
      e.preventDefault();
      if (!st.sel.has(r.dataset.name)) { st.sel.clear(); st.sel.add(r.dataset.name); paintSel(fp); }
      rowMenu(fp, e);
    };
  });
}

/** Shows the selection without rebuilding the rows (a rebuild between two clicks would lose the double-click). */
function paintSel(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const view = $('[data-view=files]', c.root);
  $$('.fm-row', view).forEach((r) => r.classList.toggle('sel', st.sel.has(r.dataset.name)));
  $('.fm-count', view).textContent = countText(st, visibleEntries(st));
  $('[data-fm=download]', view).disabled = !st.sel.size;
}

function clearSel(fp) {
  const st = filesState(S.conn[fp]);
  if (!st.sel.size) return;
  st.sel.clear();
  paintSel(fp);
}

/** Selection like a desktop file manager (click, Ctrl, Shift), and the start of a drag to move or copy. */
function rowDown(fp, r, e) {
  if (e.button !== 0) return;
  const st = filesState(S.conn[fp]);
  const name = r.dataset.name;
  const names = visibleEntries(st).map((x) => x.name);
  $('[data-view=files] .fm-rows', S.conn[fp].root).focus();
  if (e.shiftKey && st.anchor) {
    const a = names.indexOf(st.anchor), b = names.indexOf(name);
    if (!e.ctrlKey) st.sel.clear();
    names.slice(Math.min(a, b), Math.max(a, b) + 1).forEach((n) => st.sel.add(n));
  } else if (e.ctrlKey || e.metaKey) {
    st.sel.has(name) ? st.sel.delete(name) : st.sel.add(name);
    st.anchor = name;
  } else if (!st.sel.has(name)) {
    st.sel.clear();
    st.sel.add(name);
    st.anchor = name;
  } else {
    // clicking a selected row: keep the selection for a drag; a plain click narrows it on release
    const narrow = () => { st.sel.clear(); st.sel.add(name); st.anchor = name; paintSel(fp); };
    startDrag(fp, e, narrow);
    return;
  }
  paintSel(fp);
  if (!e.shiftKey && !e.ctrlKey) startDrag(fp, e, null);
}

/** Dragging rows onto a folder (or a part of the path above) moves them; with Ctrl held it copies them. */
function startDrag(fp, down, onClick) {
  const st = filesState(S.conn[fp]);
  let ghost = null, target = null;
  const move = (e) => {
    if (!ghost) {
      if (Math.hypot(e.clientX - down.clientX, e.clientY - down.clientY) < 6) return;
      ghost = document.createElement('div');
      ghost.className = 'drag-ghost';
      document.body.appendChild(ghost);
    }
    const copy = e.ctrlKey;
    ghost.textContent = `${copy ? 'Copy' : 'Move'} ${st.sel.size === 1 ? baseName([...st.sel][0]) : `${st.sel.size} items`}`;
    ghost.style.transform = `translate(${e.clientX + 14}px, ${e.clientY + 10}px)`;
    const el = document.elementFromPoint(e.clientX, e.clientY)?.closest('[data-drop-dir]');
    const dir = el?.dataset.dropDir;
    const ok = dir && ![...st.sel].some((n) => dir === joinPath(st.path, n) || dir.startsWith(joinPath(st.path, n) + '/')) && [...st.sel].some((n) => parentOf(joinPath(st.path, n)) !== dir);
    if (target !== (ok ? el : null)) {
      target?.classList.remove('drop-on');
      target = ok ? el : null;
      target?.classList.add('drop-on');
    }
  };
  const up = (e) => {
    document.removeEventListener('mousemove', move);
    document.removeEventListener('mouseup', up);
    if (!ghost) { onClick?.(); return; }
    ghost.remove();
    target?.classList.remove('drop-on');
    if (target) transferSel(fp, target.dataset.dropDir, e.ctrlKey);
  };
  document.addEventListener('mousemove', move);
  document.addEventListener('mouseup', up);
}

async function transferSel(fp, dest, copy, paths) {
  const st = filesState(S.conn[fp]);
  const items = paths || selPaths(st);
  if (!items.length) return;
  try {
    await deviceJob(fp, { op: 'transfer', paths: items, dest_dir: dest, copy }, `${copy ? 'Copying' : 'Moving'} ${items.length === 1 ? baseName(items[0]) : `${items.length} items`} to ${baseName(dest)}`);
    // open editors follow their files
    if (!copy) {
      for (const ed of st.editors) for (const p of items) if (ed.path === p || ed.path.startsWith(p + '/')) { const np = dest.replace(/\/+$/, '') + ed.path.slice(parentOf(p).replace(/\/+$/, '').length); if (st.active === ed.path) st.active = np; ed.path = np; }
      renderEditorTabs(fp);
      updateStatus(fp);
    }
  } catch (e) {
    toast(String(e), true);
  }
  openDir(fp, st.path);
}

function filesKey(fp, e) {
  const st = filesState(S.conn[fp]);
  const names = visibleEntries(st).map((x) => x.name);
  const cur = st.anchor && names.includes(st.anchor) ? names.indexOf(st.anchor) : -1;
  const pick = (i) => { if (i < 0 || i >= names.length) return; st.sel.clear(); st.sel.add(names[i]); st.anchor = names[i]; paintSel(fp); $(`[data-view=files] .fm-row[data-name="${CSS.escape(names[i])}"]`, S.conn[fp].root)?.scrollIntoView({ block: 'nearest' }); };
  const k = e.key;
  if (k === 'ArrowDown') { e.preventDefault(); pick(cur + 1); }
  else if (k === 'ArrowUp') { e.preventDefault(); pick(Math.max(0, cur - 1)); }
  else if (k === 'Enter' && st.sel.size === 1) openEntry(fp, [...st.sel][0]);
  else if (k === 'Backspace' || (k === 'ArrowUp' && e.altKey)) { e.preventDefault(); openDir(fp, parentOf(st.path)); }
  else if (k === 'F2' && st.sel.size === 1) renameSel(fp);
  else if (k === 'Delete') deleteSel(fp, e.shiftKey);
  else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'f') { e.preventDefault(); const q = $('[data-view=files] .fm-q', S.conn[fp].root); q.focus(); q.select(); }
  else if (k === 'Escape') clearSearch(fp);
  else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'a') { e.preventDefault(); names.forEach((n) => st.sel.add(n)); paintSel(fp); }
  else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'c') clip(fp, false);
  else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'x') clip(fp, true);
  else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'v') paste(fp);
}

/** Copy/cut and paste work within one device. */
function clip(fp, cut) {
  const st = filesState(S.conn[fp]);
  if (!st.sel.size) return;
  S.clip = { fp, cut, paths: selPaths(st) };
  toast(`${cut ? 'Cut' : 'Copied'} ${S.clip.paths.length === 1 ? baseName(S.clip.paths[0]) : `${S.clip.paths.length} items`}: paste in another folder`);
}
async function paste(fp) {
  const st = filesState(S.conn[fp]);
  if (!S.clip || S.clip.fp !== fp) return;
  const { cut, paths } = S.clip;
  if (cut) S.clip = null;
  await transferSel(fp, st.path, !cut, paths);
}

/** A small menu under a button or at the pointer. */
function menu(anchor, items, at) {
  $('#menu')?.remove();
  const m = document.createElement('div');
  m.id = 'menu';
  m.className = 'menu';
  m.innerHTML = items.map((it, i) => (it === '-' ? '<div class="menu-sep"></div>' : `<button data-i="${i}" ${it[2] ? 'class="danger"' : ''}>${esc(it[0])}</button>`)).join('');
  document.body.appendChild(m);
  const r = at ? { left: at.x, bottom: at.y, right: at.x } : anchor.getBoundingClientRect();
  const w = m.offsetWidth, h = m.offsetHeight;
  m.style.left = `${Math.min(r.left, innerWidth - w - 8)}px`;
  m.style.top = `${Math.min(r.bottom + 4, innerHeight - h - 8)}px`;
  $$('button', m).forEach((b) => (b.onclick = () => { m.remove(); items[b.dataset.i][1](); }));
  setTimeout(() => {
    const close = (e) => { if (!m.contains(e.target)) { m.remove(); document.removeEventListener('mousedown', close); } };
    document.addEventListener('mousedown', close);
  }, 0);
  m.addEventListener('keydown', (e) => { if (e.key === 'Escape') m.remove(); });
}

function rowMenu(fp, e) {
  const st = filesState(S.conn[fp]);
  const sel = [...st.sel];
  const one = sel.length === 1 ? listed(st).find((x) => x.name === sel[0]) : null;
  const trash = inTrash(st.path) || st.path === st.trash;
  const items = [];
  if (one) items.push([one.is_dir ? 'Open' : 'Edit', () => openEntry(fp, one.name)]);
  if (one?.name.includes('/')) items.push(['Show in its folder', () => showInFolder(fp, one.name)]);
  if (sel.length) items.push(['Download', () => downloadSel(fp)]);
  if (one && !one.is_dir && isArchive(one.name)) items.push(['Unpack here', () => unpack(fp, one.name)]);
  if (items.length) items.push('-');
  if (one) items.push(['Rename', () => renameSel(fp)]);
  if (sel.length) items.push(['Copy', () => clip(fp, false)], ['Cut', () => clip(fp, true)]);
  if (S.clip?.fp === fp) items.push([`Paste ${S.clip.paths.length === 1 ? baseName(S.clip.paths[0]) : `${S.clip.paths.length} items`}`, () => paste(fp)]);
  items.push(['New folder', () => newItem(fp, true)], ['New file', () => newItem(fp, false)], ['Upload files…', () => pickUpload(fp, false)]);
  if (sel.length) items.push('-', [trash ? 'Delete for good' : 'Move to the trash', () => deleteSel(fp, trash), true]);
  menu(null, items, { x: e.clientX, y: e.clientY });
}

/** Opens the folder a found item is in, with the item selected. */
async function showInFolder(fp, name) {
  const st = filesState(S.conn[fp]);
  const p = joinPath(st.path, name);
  await openDir(fp, parentOf(p));
  if (st.path !== parentOf(p)) return;
  st.sel.add(baseName(p));
  st.anchor = baseName(p);
  paintSel(fp);
  $('[data-view=files] .fm-row.sel', S.conn[fp].root)?.scrollIntoView({ block: 'nearest' });
}

async function openEntry(fp, name) {
  const st = filesState(S.conn[fp]);
  const e = listed(st).find((x) => x.name === name);
  if (!e) return;
  const p = joinPath(st.path, name);
  if (e.is_dir) return openDir(fp, p);
  if (e.size > 3 * 1024 * 1024) {
    const k = await choose(`${baseName(name)} is ${fmtBytes(e.size)}`, 'Too large to edit here. You can download it instead.', [['x', 'Cancel'], ['dl', 'Download', true]]);
    if (k === 'dl') downloadItems(fp, [{ path: p, is_dir: false }], baseName(name));
    return;
  }
  openEditor(fp, p);
}

async function newItem(fp, folder) {
  const st = filesState(S.conn[fp]);
  const name = await askText(folder ? 'New folder' : 'New file', 'Name', folder ? 'New folder' : 'new.txt', 'Create');
  if (!name) return;
  if (name.includes('/')) return toast('A name can’t contain "/"', true);
  try {
    await req(fp, folder ? { op: 'make_dir', path: joinPath(st.path, name) } : { op: 'create_file', path: joinPath(st.path, name) });
    clearSearch(fp, false);
    st.sel.clear();
    st.sel.add(name);
    st.anchor = name;
    await openDir(fp, st.path, true);
    if (!folder) openEditor(fp, joinPath(st.path, name));
  } catch (_) {}
}

async function renameSel(fp) {
  const st = filesState(S.conn[fp]);
  const [name] = [...st.sel];
  const to = await askText('Rename', 'New name', baseName(name), 'Rename');
  if (!to || to === baseName(name)) return;
  if (to.includes('/')) return toast('A name can’t contain "/"', true);
  try {
    const from = joinPath(st.path, name), dest = joinPath(parentOf(from), to);
    await req(fp, { op: 'rename', from, to: dest });
    for (const ed of st.editors) if (ed.path === from) { ed.path = dest; ed.name = to; }
    renderEditorTabs(fp);
    st.sel.clear();
    st.anchor = name.slice(0, name.length - baseName(name).length) + to;
    st.sel.add(st.anchor);
    openDir(fp, st.path, true);
  } catch (_) {}
}

/** Delete moves to the trash, with Undo; in the trash, Delete removes for good after asking. */
async function deleteSel(fp, forever) {
  const st = filesState(S.conn[fp]);
  const paths = selPaths(st);
  if (!paths.length) return;
  const what = paths.length === 1 ? baseName(paths[0]) : `${paths.length} items`;
  const here = inTrash(st.path) || st.path === st.trash;
  if (forever || here) {
    if (!here) return toast('Move it to the trash first; it can be deleted for good from there', true);
    const k = await choose(`Delete ${what} for good?`, 'This can’t be undone.', [['x', 'Cancel'], ['y', 'Delete', true]]);
    if (k !== 'y') return;
    try { await req(fp, { op: 'delete_forever', paths }); } catch (_) {}
    return openDir(fp, st.path);
  }
  try {
    const r = await req(fp, { op: 'trash', paths });
    closeEditorsUnder(fp, paths);
    toastAction(`Moved ${what} to the trash`, 'Undo', async () => {
      for (const it of r.items) await req(fp, { op: 'rename', from: it.to, to: it.from }).catch(() => {});
      openDir(fp, st.path);
    });
  } catch (_) {}
  openDir(fp, st.path);
}

async function emptyTrash(fp) {
  const st = filesState(S.conn[fp]);
  if (!st.entries.length) return;
  const k = await choose('Empty the trash?', `${st.entries.length} item${st.entries.length === 1 ? '' : 's'} will be deleted for good. This can’t be undone.`, [['x', 'Cancel'], ['y', 'Empty the trash', true]]);
  if (k !== 'y') return;
  try { await req(fp, { op: 'delete_forever', paths: st.entries.map((e) => joinPath(st.path, e.name)) }); } catch (_) {}
  openDir(fp, st.path);
}

async function unpack(fp, name) {
  const st = filesState(S.conn[fp]);
  try {
    const r = await deviceJob(fp, { op: 'extract', archive: joinPath(st.path, name), dest_dir: parentOf(joinPath(st.path, name)) }, `Unpacking ${baseName(name)}`);
    await openDir(fp, st.path);
    toast(`Unpacked into ${baseName(r.dir)}`);
  } catch (e) { toast(String(e), true); }
}

/* ---------------- uploads and downloads ---------------- */
async function pickUpload(fp, folder) {
  const paths = await invoke('pick_upload', { folder }).catch((e) => (toast(String(e), true), []));
  if (paths.length) uploadPaths(fp, paths, filesState(S.conn[fp]).path);
}

async function uploadPaths(fp, locals, dir) {
  const st = filesState(S.conn[fp]);
  const names = locals.map((p) => p.split(/[\\/]/).pop());
  // replacing what's there is a choice, not a surprise
  if (dir === st.path) {
    const clash = names.filter((n) => st.entries.some((e) => e.name === n));
    if (clash.length) {
      const k = await choose(`Replace ${clash.length === 1 ? clash[0] : `${clash.length} items`}?`, `${clash.length === 1 ? 'An item' : 'Items'} with the same name ${clash.length === 1 ? 'is' : 'are'} already in this folder. Uploading replaces ${clash.length === 1 ? 'it' : 'them'}.`, [['x', 'Cancel'], ['y', 'Replace', true]]);
      if (k !== 'y') return;
    }
  }
  const job = `up-${Date.now()}`;
  const label = `Uploading ${names.length === 1 ? names[0] : `${names.length} items`}`;
  transferStart(job, label, () => invoke('stop_transfer', { job }));
  try {
    const n = await invoke('upload_items', { fingerprint: fp, locals, remoteDir: dir, job });
    transferEnd(job, `Uploaded ${n} file${n === 1 ? '' : 's'}`);
  } catch (e) {
    transferEnd(job, String(e));
    if (String(e) !== 'stopped') toast(String(e), true);
  }
  if (S.conn[fp] && filesState(S.conn[fp]).path === dir) openDir(fp, dir, true);
}

function downloadSel(fp) {
  const st = filesState(S.conn[fp]);
  const items = selPaths(st).map((path) => ({ path, is_dir: !!listed(st).find((x) => joinPath(st.path, x.name) === path)?.is_dir }));
  if (!items.length) return;
  const single = items.length === 1;
  const name = single ? baseName(items[0].path) + (items[0].is_dir ? '.zip' : '') : `${baseName(st.path) === '/' ? S.conn[fp].info.name : baseName(st.path)}.zip`;
  downloadItems(fp, items, name);
}

async function downloadItems(fp, items, suggested) {
  const job = `down-${Date.now()}`;
  let started = false;
  try {
    // the Save dialog comes first; the panel appears once there's something to show
    const p = invoke('download_items', { fingerprint: fp, items, suggested, job });
    const t = setTimeout(() => { started = true; if (!transfers[job]) transferStart(job, `Downloading ${suggested}`, () => invoke('stop_transfer', { job })); }, 400);
    const saved = await p;
    clearTimeout(t);
    if (!saved) { if (started) transferEnd(job, 'Cancelled'); return; }
    if (!transfers[job]) transferStart(job, `Downloading ${suggested}`);
    transferEnd(job, `Saved ${saved.split(/[\\/]/).pop()}`, ['Show in folder', () => invoke('reveal', { path: saved }).catch(() => {})]);
  } catch (e) {
    if (started) transferEnd(job, String(e));
    if (String(e) !== 'stopped') toast(String(e), true);
  }
}
listenTransfers();
function listenTransfers() {
  // progress for uploads and downloads comes from the Rust side
  const go = () => T.event.listen('transfer-progress', ({ payload: p }) => {
    if (!transfers[p.job] && p.done < p.total) transferStart(p.job, p.job.startsWith('up') ? 'Uploading' : `Downloading ${p.name || ''}`, () => invoke('stop_transfer', { job: p.job }));
    transferUpdate(p.job, p.total ? p.done / p.total : null, `${fmtBytes(p.done)} of ${fmtBytes(p.total)}${p.name ? ` · ${p.name}` : ''}`);
  });
  if (T?.event) go();
}

/** Files dropped on the window from the PC: uploaded into the folder under the pointer, or the open one. */
function filesDropTarget(pos) {
  const fp = S.selected;
  const c = S.conn[fp];
  if (!c || c.tab !== 'files' || !c.fm) return null;
  const view = $('[data-view=files]', c.root);
  const list = $('.fm-list', view);
  const r = list.getBoundingClientRect();
  const x = pos ? pos.x / devicePixelRatio : r.left + 10, y = pos ? pos.y / devicePixelRatio : r.top + 10;
  if (x < r.left || x > r.right || y < r.top || y > r.bottom) return null;
  const el = document.elementFromPoint(x, y)?.closest('.fm-row.dir');
  return { fp, view, el, dir: el ? el.dataset.dropDir : c.fm.path };
}
function filesDragOver(pos) {
  const t = filesDropTarget(pos);
  $$('.drop-on').forEach((x) => x.classList.remove('drop-on'));
  $$('.fm-drop').forEach((x) => (x.hidden = true));
  if (!t) return false;
  if (t.el) t.el.classList.add('drop-on');
  else { const d = $('.fm-drop', t.view); d.hidden = false; $('b', d).textContent = baseName(t.dir); }
  return true;
}
function filesDrop(paths, pos) {
  const t = filesDropTarget(pos);
  filesDragLeave();
  if (!t || !paths?.length) return false;
  uploadPaths(t.fp, paths, t.dir);
  return true;
}
function filesDragLeave() {
  $$('.drop-on').forEach((x) => x.classList.remove('drop-on'));
  $$('.fm-drop').forEach((x) => (x.hidden = true));
}

/* ---------------- the editor (Monaco) ---------------- */
const LANGS = { js: 'javascript', mjs: 'javascript', cjs: 'javascript', ts: 'typescript', json: 'json', jsonc: 'json', css: 'css', scss: 'scss', less: 'less', html: 'html', htm: 'html', xml: 'xml', svg: 'xml', csproj: 'xml', md: 'markdown', py: 'python', lua: 'lua', sh: 'shell', bash: 'shell', zsh: 'shell', env: 'shell', yml: 'yaml', yaml: 'yaml', ini: 'ini', cfg: 'ini', conf: 'ini', toml: 'ini', properties: 'ini', service: 'ini', cs: 'csharp', cpp: 'cpp', cc: 'cpp', c: 'cpp', h: 'cpp', hpp: 'cpp', rs: 'rust', go: 'go', java: 'java', rb: 'ruby', pl: 'perl', ps1: 'powershell', bat: 'bat', cmd: 'bat', sql: 'sql' };
function langFor(name) {
  const n = name.toLowerCase();
  if (n === 'dockerfile') return 'dockerfile';
  if (n.endsWith('.env') || n === '.bashrc' || n === '.profile') return 'shell';
  return LANGS[n.split('.').pop()] || 'plaintext';
}

let monacoP = null;
/** Loads Monaco once (it's ~5 MB, so only when the editor is first used). Resolves to the monaco API, or null. */
function loadMonaco() {
  if (monacoP) return monacoP;
  monacoP = new Promise((resolve) => {
    const base = new URL('vendor/monaco/vs', location.href).href;
    window.MonacoEnvironment = { getWorkerUrl: () => `${base}/base/worker/workerMain.js` };
    const s = document.createElement('script');
    s.src = 'vendor/monaco/vs/loader.js';
    s.onload = () => {
      window.require.config({ paths: { vs: base } });
      window.require(['vs/editor/editor.main'], () => { defineMonacoThemes(); resolve(window.monaco); }, () => resolve(null));
    };
    s.onerror = () => resolve(null);
    document.head.appendChild(s);
  });
  return monacoP;
}

/** Monaco's colours follow the app's (and the custom theme's) variables. */
function defineMonacoThemes() {
  const m = window.monaco;
  if (!m) return;
  const cs = getComputedStyle(document.documentElement);
  const v = (n) => cs.getPropertyValue(n).trim();
  const hex = (c) => { const x = document.createElement('canvas').getContext('2d'); x.fillStyle = c || '#000'; return x.fillStyle.startsWith('#') ? x.fillStyle : '#000000'; };
  const dark = document.documentElement.dataset.theme === 'dark';
  m.editor.defineTheme('apogee', {
    base: dark ? 'vs-dark' : 'vs',
    inherit: true,
    rules: [],
    colors: {
      'editor.background': hex(v('--panel')),
      'editor.foreground': hex(v('--text')),
      'editorLineNumber.foreground': hex(v('--faint')),
      'editorLineNumber.activeForeground': hex(v('--muted')),
      'editor.lineHighlightBackground': hex(v('--panel-2')),
      'editorCursor.foreground': hex(v('--accent')),
      'editorWidget.background': hex(v('--bg')),
      'minimap.background': hex(v('--panel')),
    },
  });
  m.editor.setTheme('apogee');
}

function editorOptions() {
  return { fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--mono'), fontSize: S.settings.editorFontSize, wordWrap: S.settings.editorWordWrap ? 'on' : 'off', minimap: { enabled: S.settings.editorMinimap }, automaticLayout: true, scrollBeyondLastLine: false, renderWhitespace: 'selection', tabSize: 4, insertSpaces: true, detectIndentation: true, smoothScrolling: true, theme: 'apogee' };
}
function applyEditorSettings() {
  for (const c of Object.values(S.conn)) c.editor?.updateOptions(editorOptions());
  defineMonacoThemes();
}

async function openEditor(fp, path) {
  const c = S.conn[fp];
  const st = filesState(c);
  let ed = st.editors.find((x) => x.path === path);
  if (!ed) {
    let r;
    try {
      r = await invoke('request', { fingerprint: fp, op: { op: 'read_text', path } });
    } catch (e) {
      const msg = String(e);
      if (msg.includes('not a text file')) {
        const k = await choose(`${baseName(path)} isn't a text file`, 'It can’t be edited here. You can download it instead.', [['x', 'Cancel'], ['dl', 'Download', true]]);
        if (k === 'dl') downloadItems(fp, [{ path, is_dir: false }], baseName(path));
      } else toast(msg, true);
      return;
    }
    const monaco = await loadMonaco();
    ed = { path: r.path, name: baseName(r.path), mtime: r.mtime_ms, lang: langFor(baseName(r.path)), text: r.text };
    if (monaco) {
      ed.model = monaco.editor.createModel(r.text, ed.lang);
      ed.saved = ed.model.getAlternativeVersionId();
      ed.model.onDidChangeContent(() => { renderEditorTabs(fp); updateStatus(fp); });
    }
    st.editors.push(ed);
  }
  st.active = ed.path;
  layoutFiles(fp);
  showEditor(fp);
}

const isDirty = (ed) => (ed.model ? ed.model.getAlternativeVersionId() !== ed.saved : ed.textDirty);

function showEditor(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const view = $('[data-view=files]', c.root);
  const host = $('.ed-host', view);
  const ed = st.editors.find((x) => x.path === st.active);
  if (!ed) return;
  if (window.monaco && ed.model) {
    if (!c.editor) {
      host.innerHTML = '';
      c.editor = window.monaco.editor.create(host, { ...editorOptions(), model: ed.model });
      c.editor.addCommand(window.monaco.KeyMod.CtrlCmd | window.monaco.KeyCode.KeyS, () => saveEditor(fp));
      c.editor.onDidChangeCursorPosition(() => updateStatus(fp));
    } else {
      const prev = st.editors.find((x) => x.model === c.editor.getModel());
      if (prev) prev.view = c.editor.saveViewState();
      c.editor.setModel(ed.model);
    }
    if (ed.view) c.editor.restoreViewState(ed.view);
    c.editor.focus();
  } else {
    // Monaco didn't load: a plain text box still edits the file
    host.innerHTML = '<textarea class="ed-plain" spellcheck="false"></textarea>';
    const ta = $('textarea', host);
    ta.value = ed.text;
    ta.oninput = () => { ed.text = ta.value; ed.textDirty = true; renderEditorTabs(fp); updateStatus(fp); };
    ta.onkeydown = (e) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') { e.preventDefault(); saveEditor(fp); } };
  }
  renderEditorTabs(fp);
  updateStatus(fp);
  renderRows(fp);
}

function renderEditorTabs(fp) {
  const c = S.conn[fp];
  if (!c?.root) return;
  const st = filesState(c);
  const tabs = $('[data-view=files] .ed-tabs', c.root);
  tabs.innerHTML = st.editors.map((ed) => `<button class="ed-tab ${ed.path === st.active ? 'on' : ''}" data-path="${esc(ed.path)}" title="${esc(ed.path)}"><span>${esc(ed.name)}</span>${isDirty(ed) ? '<i class="dirty" title="Unsaved changes"></i>' : ''}<span class="x" data-close="${esc(ed.path)}" title="Close">×</span></button>`).join('');
  $$('.ed-tab', tabs).forEach((b) => (b.onclick = (e) => {
    if (e.target.dataset.close) return closeEditor(fp, e.target.dataset.close);
    st.active = b.dataset.path;
    showEditor(fp);
  }));
}

function updateStatus(fp) {
  const c = S.conn[fp];
  const st = filesState(c);
  const ed = st.editors.find((x) => x.path === st.active);
  const view = $('[data-view=files]', c.root);
  if (!ed) return;
  $('.ed-path', view).textContent = ed.path;
  $('.ed-lang', view).textContent = ed.lang === 'plaintext' ? 'Plain text' : ed.lang;
  const p = c.editor?.getPosition();
  $('.ed-pos', view).textContent = p && window.monaco && ed.model ? `Ln ${p.lineNumber}, Col ${p.column}` : '';
  $('.ed-state', view).textContent = isDirty(ed) ? 'Unsaved · Ctrl+S saves' : 'Saved';
}

async function saveEditor(fp, force = false) {
  const c = S.conn[fp];
  const st = filesState(c);
  const ed = st.editors.find((x) => x.path === st.active);
  if (!ed) return false;
  const text = ed.model ? ed.model.getValue() : ed.text;
  const version = ed.model?.getAlternativeVersionId();
  try {
    const r = await invoke('request', { fingerprint: fp, op: { op: 'write_text', path: ed.path, text, expect_mtime_ms: force ? null : ed.mtime } });
    ed.mtime = r.mtime_ms;
    if (ed.model) ed.saved = version; else ed.textDirty = false;
    renderEditorTabs(fp);
    updateStatus(fp);
    if (st.path === parentOf(ed.path) && !st.q) openDir(fp, st.path, true);
    modsFileSaved(fp, ed.path);
    return true;
  } catch (e) {
    const msg = String(e);
    if (msg.includes('changed on the device') || msg.includes('deleted on the device')) {
      const k = await choose(`${ed.name} changed on the device`, 'Something else (the server, perhaps) changed it since you opened it. Saving now replaces those changes with yours.', [['x', 'Keep editing'], ['reload', 'Reload theirs'], ['over', 'Save mine', true]]);
      if (k === 'over') return saveEditor(fp, true);
      if (k === 'reload') await reloadEditor(fp, ed);
      return false;
    }
    toast(msg, true);
    return false;
  }
}

async function reloadEditor(fp, ed) {
  try {
    const r = await invoke('request', { fingerprint: fp, op: { op: 'read_text', path: ed.path } });
    ed.mtime = r.mtime_ms;
    if (ed.model) { ed.model.setValue(r.text); ed.saved = ed.model.getAlternativeVersionId(); } else { ed.text = r.text; ed.textDirty = false; showEditor(fp); }
    renderEditorTabs(fp);
    updateStatus(fp);
  } catch (e) { toast(String(e), true); }
}

async function closeEditor(fp, path, ask = true) {
  const c = S.conn[fp];
  const st = filesState(c);
  const i = st.editors.findIndex((x) => x.path === path);
  if (i < 0) return;
  const ed = st.editors[i];
  if (ask && isDirty(ed)) {
    st.active = path;
    showEditor(fp);
    const k = await choose(`Save ${ed.name}?`, 'It has changes that aren’t saved on the device.', [['x', 'Cancel'], ['drop', 'Don’t save'], ['save', 'Save', true]]);
    if (k === 'x' || k === null) return;
    if (k === 'save' && !(await saveEditor(fp))) return;
  }
  st.editors.splice(i, 1);
  ed.model?.dispose();
  if (st.active === path) st.active = st.editors[Math.max(0, i - 1)]?.path ?? null;
  if (!st.editors.length) { c.editor?.dispose(); c.editor = null; $('[data-view=files] .ed-host', c.root).innerHTML = ''; }
  layoutFiles(fp);
  if (st.active) showEditor(fp); else { renderEditorTabs(fp); renderRows(fp); }
}

function closeEditorsUnder(fp, paths) {
  const st = filesState(S.conn[fp]);
  for (const ed of [...st.editors]) if (paths.some((p) => ed.path === p || ed.path.startsWith(p + '/'))) closeEditor(fp, ed.path, false);
}

/** Unsaved editors on a device, before disconnecting or leaving. */
const unsavedEditors = (fp) => (S.conn[fp]?.fm?.editors || []).filter(isDirty);

/** Opens a file in the Files tab's editor (from elsewhere, e.g. Settings → server.env). */
async function editOnDevice(fp, path) {
  showTab(fp, 'files');
  const st = filesState(S.conn[fp]);
  if (!st.path) await openDir(fp, parentOf(path));
  openEditor(fp, path);
}
