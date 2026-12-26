// The Mods tab of a Rust server (x86-64): Carbon (installing, updating, removing it), its plugins (dropped onto the
// tab), and its settings. The device does the work: see "Mods" in docs/AGENT-API.md.

const hasMods = (c, x) => !!x && x.game === 'rust' && has(c, 'mods');
const modsOf = (c, id) => ((c.mods = c.mods || {})[id] = c.mods[id] || {});
const modsShown = (fp, id) => S.selected === fp && !S.page && S.conn[fp]?.tab === 'mods' && S.conn[fp].inst === id;
/** What a plugin is called here: "Kits 4.0.3". */
const plugName = (p) => `${p.title || p.file}${p.version ? ` ${p.version}` : ''}`;

/* ---------------- asking the device ---------------- */
/** The tab was opened, or the server's state changed: everything again. */
async function loadMods(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  if (!hasMods(c, id && instOf(c, id))) return;
  const m = modsOf(c, id);
  m.state = instState(c, id);
  renderMods(fp);
  try {
    m.status = await req(fp, { op: 'mods_status', instance: id }, true);
    m.err = null;
  } catch (e) { m.err = String(e); }
  if (S.conn[fp] !== c) return;
  if (!m.status?.framework) { m.plugins = m.settings = null; renderMods(fp); return; }
  renderMods(fp);
  await Promise.all([loadPlugins(fp, id), loadModSettings(fp, id)]);
  if (!m.check && !m.checkErr) checkMods(fp, id);
}

async function loadPlugins(fp, id) {
  const c = S.conn[fp];
  const m = modsOf(c, id);
  try {
    const r = await req(fp, { op: 'list_plugins', instance: id }, true);
    m.plugins = r.plugins;
    m.live = r.live;
    m.pluginsErr = null;
  } catch (e) { m.pluginsErr = String(e); }
  if (S.conn[fp] === c) renderMods(fp);
}

async function loadModSettings(fp, id) {
  const c = S.conn[fp];
  const m = modsOf(c, id);
  try {
    m.settings = await req(fp, { op: 'mods_settings', instance: id }, true);
    m.settingsErr = null;
  } catch (e) { m.settingsErr = String(e); }
  if (S.conn[fp] === c) renderMods(fp);
}

async function checkMods(fp, id) {
  const c = S.conn[fp];
  const m = modsOf(c, id);
  m.checking = true; m.checkErr = null; renderMods(fp);
  try { m.check = await req(fp, { op: 'mods_check', instance: id }, true); } catch (e) { m.check = null; m.checkErr = String(e); }
  m.checking = false;
  if (S.conn[fp] === c) renderMods(fp);
}

/** While the tab is open: the plugins of a running server every few seconds, and all of it when its state changes. */
function modsShowTab(fp, tab) {
  const c = S.conn[fp];
  if (!c) return;
  clearInterval(c.modsTimer);
  if (tab !== 'mods') return;
  loadMods(fp);
  let n = 0;
  c.modsTimer = setInterval(() => {
    if (S.conn[fp] !== c) return clearInterval(c.modsTimer);
    const id = c.inst;
    if (document.hidden || !modsShown(fp, id)) return;
    const m = modsOf(c, id);
    if (m.state !== instState(c, id)) return loadMods(fp);
    if (++n % 5 === 0 && m.status?.framework && m.state === 'running') loadPlugins(fp, id);
  }, 1000);
}

/* ---------------- the page ---------------- */
/** Writes a part of the page if it changed, so an open menu, a field being typed in or a hover isn't lost. */
function modsPart(el, html, wire) {
  if (el.dataset.html === html) return;
  el.dataset.html = html;
  el.innerHTML = html;
  wire(el);
}

function renderMods(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const el = c?.root && $('.v-mods', c.root);
  if (!el || !modsShown(fp, id)) return;
  const x = instOf(c, id);
  if (el.dataset.inst !== id) {
    el.dataset.inst = id;
    el.innerHTML = '<div class="m-carbon"></div><div class="m-plugins"></div><div class="m-settings"></div>';
  }
  const m = modsOf(c, id);
  const on = (root, a, f) => { const b = $(`[data-act=${a}]`, root); if (b) b.onclick = f; };
  modsPart($('.m-carbon', el), carbonCard(c, x, m), (r) => {
    on(r, 'install', () => installMods(fp, id));
    on(r, 'check', () => checkMods(fp, id));
    on(r, 'remove', () => removeMods(fp, id));
    on(r, 'restart', () => restartForMods(fp, id));
    on(r, 'log', () => editOnDevice(fp, joinPath(x.dir_shown, 'carbon/logs/Carbon.Preloader.log')));
    const sw = $('.m-on', r);
    if (sw) sw.onchange = async () => {
      sw.disabled = true;
      try { await req(fp, { op: 'mods_enable', instance: id, on: sw.checked }); } catch (_) {}
      loadMods(fp);
    };
  });
  const there = !!m.status?.framework;
  modsPart($('.m-plugins', el), there ? pluginsCard(c, x, m) : '', (r) => {
    on(r, 'add', async () => {
      const paths = await invoke('pick_upload', { folder: false }).catch((e) => (toast(String(e), true), []));
      if (paths.length) addPlugins(fp, id, paths);
    });
    $$('.plug', r).forEach((d) => wirePlugin(fp, id, d, m.plugins.find((p) => p.file === d.dataset.file)));
  });
  modsPart($('.m-settings', el), there ? modSettingsCard(c, x, m) : '', (r) => {
    on(r, 'file', () => editOnDevice(fp, m.settings.path));
    on(r, 'rcon', () => saveModSetting(fp, id, 'Rcon', true));
    $$('[data-key]', r).forEach((i) => (i.onchange = () => changeModSetting(fp, id, i)));
  });
}

/* ---------------- Carbon itself ---------------- */
function carbonCard(c, x, m) {
  const s = m.status;
  const b = busyOf(c, x.id);
  const busy = busyHtml(b, x.id);
  if (!s) return `<div class="card"><h3>Carbon</h3><p class="${m.err ? 'danger-text' : 'muted'} small" style="margin:0">${esc(m.err || 'Loading…')}</p></div>`;
  if (!s.framework) {
    return `<div class="card"><h3>Carbon</h3>
      <p style="margin:0 0 8px">Plugins for this server: kits, teleports, new game modes and more.</p>
      <p class="muted small" style="margin:0 0 12px">Carbon is a free modding framework by the Carbon community (carbonmod.gg), not a part of Apogee. It also runs most plugins made for Oxide. The device downloads it from Carbon’s GitHub releases and checks it; it adds a <span class="mono">carbon</span> folder and changes none of the game’s files. It lists the server as modded, which Facepunch asks of servers whose plugins change the game.</p>
      ${s.oxide ? `<div class="note">Oxide is installed here, and the two can’t run together. To switch: delete the <span class="mono">Oxide.*.dll</span> files in <span class="mono">RustDedicated_Data/Managed</span>, run a game update (it puts the game’s own files back), then install Carbon.</div>`
        : s.problem ? `<div class="note">Carbon can’t be installed here: ${esc(s.problem)}.</div>`
        : `<button class="btn primary" data-act="install" ${b ? 'disabled' : ''}>Install Carbon…</button>`}
      ${busy}</div>`;
  }
  const st = instState(c, x.id);
  // what the running server did, against what it's set to do
  const [dot, text, act] = st === 'running' && s.loaded === true ? (s.enabled ? ['running', 'Loaded and running'] : ['starting', 'Still loaded: it’s off from the next start', 'restart'])
    : st === 'running' && s.loaded === false ? (s.enabled ? ['crashed', 'The server is running without it', 'restart'] : ['', 'Off: the server is running without it'])
    : st === 'running' || st === 'starting' ? ['starting', 'Waiting for the server…']
    : ['', s.enabled ? 'Loads when the server starts' : 'Off: the server starts without it'];
  const k = m.check;
  const newest = m.checking ? 'checking…' : k ? (k.update_available ? `<b>${esc(k.latest)}</b> is out` : `${esc(k.latest)}: up to date`) : `<span class="${m.checkErr ? 'danger-text' : 'muted'}">${esc(m.checkErr || '–')}</span>`;
  return `<div class="card"><h3>Carbon</h3>
    <dl class="kv"><dt>Now</dt><dd><span class="dot ${dot}" style="display:inline-block;margin-right:8px"></span>${text}</dd><dt>Installed</dt><dd class="mono">${esc(s.version || '?')}</dd><dt>Newest</dt><dd>${newest}</dd></dl>
    ${dot === 'crashed' ? '<p class="small" style="margin:10px 0 0">Restarting loads it. If it still doesn’t, its log says why. <button class="ghost small" data-act="log">Open the log</button></p>' : ''}
    <label class="switch" style="margin-top:12px"><input type="checkbox" class="m-on" ${s.enabled ? 'checked' : ''} ${b ? 'disabled' : ''}> Start the server with Carbon</label>
    <div class="row" style="margin-top:12px">${act ? `<button class="btn" data-act="restart" ${b ? 'disabled' : ''}>Restart now</button>` : ''}<button class="btn ${k?.update_available ? 'primary' : ''}" data-act="install" ${b ? 'disabled' : ''}>${k?.update_available ? 'Update…' : 'Reinstall…'}</button><button class="btn" data-act="check" ${m.checking || b ? 'disabled' : ''}>Check for updates</button><span class="spacer"></span><button class="ghost small danger-text" data-act="remove" ${b ? 'disabled' : ''}>Remove…</button></div>
    <p class="muted small" style="margin:8px 0 0">Carbon also updates itself each time the server starts${m.settings?.values?.SelfUpdating?.Enabled === false ? ' (switched off below)' : ''}.</p>
    ${busy}</div>`;
}

/** A dialog for work that stops the server; answers null (cancelled) or { backup, extra }. */
function modsDialog(c, x, title, text, yes, extra = '') {
  return new Promise((resolve) => {
    const m = modal(`<h2>${esc(title)}</h2><p class="muted" style="margin-top:0">${text}</p>${extra}
      <label class="switch"><input type="checkbox" class="m-bk" checked> Back up the saves, plugins and settings first</label>
      ${instUp(c, x.id) ? `<p class="small">“${esc(x.name)}” is running: it saves and stops for this, then starts again. Players are disconnected.</p>` : ''}
      <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>${esc(yes)}</button></div>`);
    $('[data-x]', m.el).onclick = () => { m.close(); resolve(null); };
    $('[data-y]', m.el).onclick = () => { const r = { backup: $('.m-bk', m.el).checked, extra: !!$('.m-extra', m.el)?.checked }; m.close(); resolve(r); };
  });
}

async function installMods(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const m = modsOf(c, id);
  const first = !m.status?.framework;
  const update = m.check?.update_available;
  const a = await modsDialog(c, x, first ? 'Install Carbon?' : update ? `Update Carbon to ${m.check.latest}?` : 'Reinstall Carbon?',
    first ? 'The newest build for this server’s branch, downloaded from Carbon’s GitHub releases (about 21 MB).' : 'Downloads the newest build and replaces Carbon’s own files. Plugins, their data and all settings stay.', first ? 'Install' : update ? 'Update' : 'Reinstall');
  if (!a) return;
  try {
    const r = await runJob(fp, { op: 'mods_install', instance: id, backup_first: a.backup }, `Installing Carbon on ${x.name}`, { busy: { id, what: first ? 'Installing Carbon' : 'Updating Carbon' }, open: () => select(fp, id).then(() => goTab(fp, 'mods')) });
    if (r.loaded === false) toast(`Carbon ${r.to} is installed, but the server started without it: see its log`, true);
    else toast(r.from && r.from !== r.to ? `Carbon ${r.from} → ${r.to}` : `Carbon ${r.to} is installed`);
  } catch (e) { toast(`Carbon wasn’t installed: ${e}`, true); }
  m.check = null;
  if (modsShown(fp, id)) loadMods(fp);
}

async function removeMods(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const a = await modsDialog(c, x, 'Remove Carbon?', 'The server goes back to the plain game. What’s removed goes to the trash.', 'Remove',
    '<label class="switch" style="margin-bottom:8px"><input type="checkbox" class="m-extra"> Also remove the plugins, their data and settings</label><br>');
  if (!a) return;
  try {
    await runJob(fp, { op: 'mods_remove', instance: id, everything: a.extra, backup_first: a.backup }, `Removing Carbon from ${x.name}`, { busy: { id, what: 'Removing Carbon' }, open: () => select(fp, id).then(() => goTab(fp, 'mods')) });
    toast(a.extra ? 'Carbon and its plugins are removed' : 'Carbon is removed; the plugins are kept');
  } catch (e) { toast(`Carbon wasn’t removed: ${e}`, true); }
  delete c.mods[id];
  if (modsShown(fp, id)) loadMods(fp);
}

function restartForMods(fp, id) {
  confirmBox('Restart the server?', 'It saves and stops, then starts again. Players are disconnected.', 'Restart', () => req(fp, { op: 'server_restart', instance: id }));
}

/* ---------------- plugins ---------------- */
const PLUGIN_STATE = { loaded: ['ok', 'Running'], failed: ['bad', 'Failed'], unloaded: ['', 'Unloaded'], waiting: ['', 'Loading…'] };

function pluginsCard(c, x, m) {
  const list = m.plugins || [];
  const failed = list.filter((p) => p.state === 'failed').length;
  const row = (p) => {
    const [cls, label] = !p.on ? ['', 'Off'] : PLUGIN_STATE[p.state] || ['', 'On'];
    const slow = p.state === 'loaded' && p.uptime_secs > 60 && p.hook_ms / (p.uptime_secs * 1000) > 0.02;
    const errors = (p.errors || []).slice(0, 4).map((e) => `<div>Line ${esc(e.line)}: ${esc(e.message)}</div>`).join('');
    return `<div class="plug" data-file="${esc(p.file)}"><div class="plug-about"><b>${esc(p.title)}</b>${p.version ? ` <span class="mono small muted">${esc(p.version)}</span>` : ''}
        <div class="muted small">${esc([p.author && `by ${p.author}`, p.description].filter(Boolean).join(' · ') || p.file)}</div>
        ${errors ? `<div class="danger-text small plug-err">${errors}${p.errors.length > 4 ? `<div>and ${p.errors.length - 4} more</div>` : ''}${p.old_runs ? '<div class="muted">The version before it is still running.</div>' : ''}</div>` : ''}
        ${p.exceptions ? `<div class="danger-text small">${esc(p.exceptions)} error${p.exceptions === 1 ? '' : 's'} while running: the console has them</div>` : ''}</div>
      <div class="plug-state"><span class="pill ${cls}">${label}</span>${slow ? ' <span class="pill bad" title="It takes more than 2% of the server’s time">Slow</span>' : ''}</div>
      <div class="plug-acts">${p.on && m.live ? '<button class="ghost small" data-p="reload">Reload</button>' : ''}${p.config ? '<button class="ghost small" data-p="config">Settings</button>' : ''}<button class="ghost small" data-p="more" title="More" aria-label="More for ${esc(p.title)}">⋯</button>
        <label class="switch" title="${p.on ? 'On' : 'Off'}"><input type="checkbox" data-p="on" aria-label="${esc(p.title)}" ${p.on ? 'checked' : ''}></label></div></div>`;
  };
  return `<div class="card" style="margin-top:16px">
      <div class="row"><div style="flex:1;min-width:0"><h3 style="margin:0">Plugins</h3>
        <div class="muted small" style="margin-top:4px">${m.plugins ? `${list.length ? `${list.length} · ${list.filter((p) => p.on).length} on${failed ? ` · <span class="danger-text">${failed} failed</span>` : ''} · ` : ''}Drop .cs files anywhere on this page. A running server loads them at once.` : esc(m.pluginsErr || 'Loading…')}</div></div>
        <button class="btn primary" data-act="add">Add plugins…</button></div>
      ${list.length ? `<div class="plugs">${list.map(row).join('')}</div>`
        : m.plugins ? '<div class="plug-empty muted">No plugins yet. Get them from the sites you trust (umod.org, codefling.com and others), then drop them here.</div>' : ''}
      <p class="muted small" style="margin:12px 0 0">A plugin is a program: it can do on the device whatever the server’s user can. Only add ones you trust.</p>
    </div>`;
}

function wirePlugin(fp, id, row, p) {
  const c = S.conn[fp];
  const act = async (action, done) => {
    try {
      const r = await req(fp, { op: 'plugin_action', instance: id, file: p.file, action });
      done?.(r);
    } catch (_) {}
    if (S.conn[fp] !== c) return;
    await loadPlugins(fp, id);
    // Carbon needs a moment to compile it
    setTimeout(() => S.conn[fp] === c && modsShown(fp, id) && loadPlugins(fp, id), 1500);
  };
  const remove = () => confirmBox(`Remove ${p.title}?`, 'Its file goes to the trash. Its settings and data stay, for if you add it again.', 'Remove', () => act('remove', (r) => {
    toastAction(`Removed ${p.title}`, 'Undo', async () => {
      for (const i of r.items) await req(fp, { op: 'rename', from: i.to, to: i.from }).catch(() => {});
      loadPlugins(fp, id);
    });
  }));
  $$('[data-p]', row).forEach((b) => {
    const k = b.dataset.p;
    if (k === 'on') b.onchange = () => act(b.checked ? 'on' : 'off');
    if (k === 'reload') b.onclick = () => act('reload', () => toast(`Reloading ${p.title}`));
    if (k === 'config') b.onclick = () => editOnDevice(fp, p.config);
    if (k === 'more') b.onclick = () => menu(b, [
      ...(/\.cs$/i.test(p.file) ? [['Edit the source', () => editOnDevice(fp, p.path)]] : []),
      ...(p.previous != null ? [[`Back to ${p.previous}`, () => act('previous', (r) => toast(`${p.title} is back to ${r.version}`))]] : []),
      '-', ['Remove…', remove, true]]);
  });
}

/** Sends plugin files from the PC, and says what the device made of them. */
async function addPlugins(fp, id, locals) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const name = (p) => p.split(/[\\/]/).pop();
  // anything else isn't sent at all: it could be a folder, or gigabytes
  const send = locals.filter((p) => /\.(cs|cszip)$/i.test(p));
  const refused = locals.filter((p) => !send.includes(p)).map((p) => ({ file: name(p), why: /\.(zip|rar|7z)$/i.test(p) ? 'unpack it first, and drop the .cs file inside it' : 'a plugin is a .cs file' }));
  let added = [];
  if (send.length) {
    const job = `up-${Date.now()}`;
    const label = `Adding ${send.length === 1 ? name(send[0]) : `${send.length} plugins`}`;
    const dir = joinPath(x.dir_shown, `.apogee-plugins/${Date.now()}`);
    transferStart(job, label, () => invoke('stop_transfer', { job }));
    try {
      await req(fp, { op: 'make_dir', path: dir }, true);
      await invoke('upload_items', { fingerprint: fp, locals: send, remoteDir: dir, job });
      const r = await req(fp, { op: 'add_plugins', instance: id, from: dir }, true);
      added = r.added;
      refused.push(...r.refused);
      transferEnd(job, added.length ? `Added ${added.map((p) => p.title || p.file).join(', ')}` : 'Nothing was added');
    } catch (e) {
      transferEnd(job, String(e));
      if (String(e) !== 'stopped') toast(String(e), true);
      return;
    }
  }
  if (refused.length) {
    const m = modal(`<h2>${added.length ? 'Some files weren’t added' : 'Not added'}</h2><dl class="kv">${refused.map((r) => `<dt class="mono small">${esc(r.file)}</dt><dd>${esc(r.why)}</dd>`).join('')}</dl>${added.length ? `<p class="muted small">Added: ${esc(added.map(plugName).join(', '))}</p>` : ''}<div class="actions"><button class="btn primary" data-x>OK</button></div>`);
    $('[data-x]', m.el).onclick = m.close;
  } else if (added.length === 1) {
    const [p] = added;
    toast(`${p.from != null && p.from !== p.version ? `${p.title} ${p.from || '?'} → ${p.version}` : `Added ${plugName(p)}`}${p.off ? ' (it’s off)' : ''}`);
  } else toast(`Added ${added.length} plugins`);
  if (S.conn[fp] !== c || !modsShown(fp, id)) return;
  await loadPlugins(fp, id);
  setTimeout(() => S.conn[fp] === c && modsShown(fp, id) && loadPlugins(fp, id), 2000);
}

/* ---------------- files dropped on the window ---------------- */
function modsDropTarget() {
  const fp = S.selected;
  const c = S.conn[fp];
  return c && modsShown(fp, c.inst) && modsOf(c, c.inst).status?.framework && !$('#modal-root .modal') ? { fp, id: c.inst, view: $('[data-view=mods]', c.root) } : null;
}
function modsDragOver() {
  const t = modsDropTarget();
  if (t) $('.fm-drop', t.view).hidden = false;
  return !!t;
}
function modsDragLeave() { $$('[data-view=mods] .fm-drop').forEach((d) => (d.hidden = true)); }
function modsDrop(paths) {
  const t = modsDropTarget();
  modsDragLeave();
  if (t && paths?.length) addPlugins(t.fp, t.id, paths);
  return !!t;
}

/* ---------------- Carbon's settings ---------------- */
/** The settings shown, by their place in carbon/config.json: [group, [path, title, help, options?]]. The ones a
    version of Carbon doesn't have are left out; the rest of the file is for the editor. */
const RESTART = ' Counts from the next start.';
const MOD_SETTINGS = [
  ['Listing', [
    ['IsModded', 'List as modded', 'Shows the server under Modded in the game’s server list.'],
  ]],
  ['Plugins', [
    ['Watchers.ScriptWatchers', 'Load changes at once', 'A plugin loads, reloads or unloads as soon as its file changes. Off, it waits for Reload.'],
    ['Watchers.ScriptWatcherOption', 'Look for plugins in', '', [[0, 'The plugins folder'], [1, 'Its subfolders too']]],
    ['Compiler.UnloadOnFailure', 'Stop a plugin whose update fails', 'Off, the version before it keeps running.'],
    ['Permissions.BypassAdminCooldowns', 'No cooldowns for admins', ''],
    ['Misc.BypassAdminCooldowns', 'No cooldowns for admins', ''],
    ['Language', 'Language', 'For plugins that come in several: en, de, fr…'],
    ['Debugging.HookLagSpikeThreshold', 'Lag warning', 'Milliseconds a plugin may take at once before the console says so.'],
  ]],
  ['Updates', [
    ['SelfUpdating.Enabled', 'Update Carbon at each start', `Keeps it working after a game update.${RESTART}`],
    ['SelfUpdating.HookUpdates', 'Update its hooks at each start', `The part that follows the game’s changes.${RESTART}`],
  ]],
  ['Logs and privacy', [
    ['Logging.LogFileMode', 'Write log files', '', [[0, 'Never'], [1, 'Every few seconds'], [2, 'At once']]],
    ['Logging.LogVerbosity', 'Debug detail', '0 is none; higher is more.'],
    ['Analytics.Enabled', 'Send usage statistics to Carbon', `Versions, how many plugins there are, and the names of plugins that are slow or fail.${RESTART}`],
  ]],
];
const settingAt = (values, path) => path.split('.').reduce((v, k) => v?.[k], values);

function modSettingsCard(c, x, m) {
  const s = m.settings;
  const head = '<div class="row"><h3 style="margin:0;flex:1">Carbon’s settings</h3>';
  const card = (body) => `<div class="card" style="margin-top:16px">${body}</div>`;
  if (!s) return card(`${head}</div><p class="${m.settingsErr ? 'danger-text' : 'muted'} small" style="margin:8px 0 0">${esc(m.settingsErr || 'Loading…')}</p>${m.settingsErr ? `<p class="small" style="margin:8px 0 0">Open <span class="mono">carbon/config.json</span> in Files to repair it.</p>` : ''}`);
  if (!s.exists) return card(`${head}</div><p class="muted small" style="margin:8px 0 0">Carbon makes them on its first start: start the server once, then change them here.</p>`);
  const control = (path, title, v, options) => {
    const a = `data-key="${path}" aria-label="${esc(title)}"`;
    if (options) return `<select ${a}>${(options.some(([o]) => o === v) ? options : [...options, [v, v]]).map(([o, l]) => `<option value="${esc(o)}" ${o === v ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`;
    if (typeof v === 'boolean') return `<label class="switch"><input type="checkbox" ${a} ${v ? 'checked' : ''}></label>`;
    if (typeof v === 'number') return `<input type="number" class="num" ${a} value="${esc(v)}">`;
    return `<input type="text" class="num" ${a} spellcheck="false" value="${esc(v ?? '')}">`;
  };
  const groups = MOD_SETTINGS.map(([g, rows]) => {
    const html = rows.map(([path, title, help, options]) => {
      const v = settingAt(s.values, path);
      return v === undefined ? '' : `<div class="set-row"><div><div>${esc(title)}</div>${help ? `<div class="muted small">${esc(help)}</div>` : ''}</div><div class="set-ctl">${control(path, title, v, options)}</div></div>`;
    }).join('');
    return html && `<div class="mod-group"><div class="muted small mod-group-t">${esc(g)}</div>${html}</div>`;
  }).join('');
  return card(`${head}<button class="ghost small" data-act="file">Edit the file…</button></div>
    ${s.values?.Rcon === false ? '<div class="note" style="margin-top:12px">Carbon keeps the server’s RCON from starting, so Apogee can’t see the players, the chat or the plugins’ state. <button class="btn small" data-act="rcon">Switch it on</button> Then restart the server.</div>' : ''}${groups}`);
}

function changeModSetting(fp, id, input) {
  const m = modsOf(S.conn[fp], id);
  const path = input.dataset.key;
  const old = settingAt(m.settings.values, path);
  const v = input.type === 'checkbox' ? input.checked : typeof old === 'number' ? Number(input.value) : input.value.trim();
  const back = () => { if (input.type === 'checkbox') input.checked = old; else input.value = old ?? ''; };
  if (typeof v === 'number' && (input.value.trim() === '' || !Number.isInteger(v))) { toast('A whole number', true); return back(); }
  if (path === 'IsModded' && v === false) {
    choose('List it under Community?', 'Facepunch only allows that for servers whose plugins don’t change the game. Others can be taken off the server list for it.', [['x', 'Cancel'], ['y', 'List under Community', true]]).then((k) => (k === 'y' ? saveModSetting(fp, id, path, v) : back()));
    return;
  }
  saveModSetting(fp, id, path, v);
}

async function saveModSetting(fp, id, path, v) {
  const c = S.conn[fp];
  const m = modsOf(c, id);
  try {
    const r = await req(fp, { op: 'set_mods_settings', instance: id, changes: { [path]: v }, expect_mtime_ms: m.settings.mtime_ms });
    m.settings = r;
    toast(r.applied ? 'Saved' : 'Saved for the next start');
  } catch (_) {
    // show what the device has now
    const el = $('.m-settings', c.root);
    if (el) delete el.dataset.html;
    return loadModSettings(fp, id);
  }
  renderMods(fp);
}

/** A file was saved in the editor: a plugin's settings only count once it's reloaded, and Carbon's once it reads them. */
function modsFileSaved(fp, path) {
  const c = S.conn[fp];
  const x = (c?.list || []).find((i) => hasMods(c, i) && path.startsWith(`${i.dir_shown}/carbon/`));
  if (!x || instState(c, x.id) !== 'running') return;
  if (path === `${x.dir_shown}/carbon/config.json`) {
    req(fp, { op: 'set_mods_settings', instance: x.id, changes: {} }).then((r) => r.applied && toast('Saved, and Carbon has read it'), () => {});
    return;
  }
  const p = modsOf(c, x.id).plugins?.find((y) => y.on && y.config === path);
  if (p) toastAction(`Saved. ${p.title} takes it when it’s reloaded`, 'Reload', () => req(fp, { op: 'plugin_action', instance: x.id, file: p.file, action: 'reload' }).then(() => toast(`Reloading ${p.title}`), () => {}));
}
