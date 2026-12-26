// Looking after servers: backups, game updates and wipes, schedules, players, reachability (an instance's tabs
// and overview), and alerts, agent updates and diagnostics (a device's). The device does the work; see
// docs/AGENT-API.md for every request used here.

/** What the device's agent can do (`info.features`); an older agent lists nothing. */
const has = (c, f) => (c?.info.features || []).includes(f);
const isRust = (x) => x && (x.game === 'rust' || x.game === 'rust-ferrite');
const fmtWhen = (unix) => new Date(unix * 1000).toLocaleString([], { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
const fmtStamp = (unix) => new Date(unix * 1000).toLocaleString([], { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
const fmtIn = (unix) => { const s = unix - Date.now() / 1000; return s <= 60 ? 'in a moment' : `in ${fmtDur(s)}`; };
const instName = (c, id) => instOf(c, id)?.name || id;

/* ---------------- jobs: long work on the device, shown in Activity ---------------- */
let jobSeq = 0;
/**
 * Runs a request that answers with a job and follows it. Activity in the sidebar shows it while it runs;
 * `busy` (optional: { fp, id, what }) also shows it on the instance's own pages. Resolves to the job's result.
 */
function runJob(fp, op, label, { open = null, busy = null } = {}) {
  const c = S.conn[fp];
  const key = `${fp}:job${++jobSeq}`;
  const a = { label, frac: null, line: '', open };
  const b = busy ? { what: busy.what, line: '', frac: null } : null;
  if (b) { c.ibusy = c.ibusy || {}; c.ibusy[busy.id] = b; manageRefresh(fp); }
  activitySet(key, a);
  const end = () => { activityDone(key); if (b && c.ibusy?.[busy.id] === b) { delete c.ibusy[busy.id]; manageRefresh(fp); } };
  return new Promise((resolve, reject) => {
    req(fp, op, true).then((r) => {
      followJob(c, r.job, (e) => {
        if (e.progress != null) { a.frac = e.progress; if (b) b.frac = e.progress; }
        if (e.line) { a.line = e.line; if (b) b.line = e.line; }
        renderActivitySoon();
        if (b) paintBusy(fp, busy.id, b);
        if (e.done) { delete c.jobs[r.job]; end(); e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
      });
    }).catch((e) => { end(); reject(e); });
  });
}
/** The connection to a device ended: its jobs can't be followed any more. */
function dropJobsOf(fp) {
  for (const k of Object.keys(S.activity || {})) if (k.startsWith(`${fp}:job`)) delete S.activity[k];
  renderActivitySoon();
}
const busyOf = (c, id) => c?.ibusy?.[id];
const pctOf = (b) => (b.frac != null ? `${Math.round(b.frac * 100)}%` : '');
const busyHtml = (b, id) => (b ? `<div class="job-row" data-busy="${esc(id)}"><div class="row" style="gap:8px"><span class="small"><b>${esc(b.what)}</b></span><span class="muted small job-line">${esc(b.line || '')}</span><span class="spacer"></span><span class="mono small muted job-pct">${pctOf(b)}</span></div><div class="progress ${b.frac == null ? 'busy' : ''}"><i style="width:${(b.frac ?? 0) * 100}%"></i></div></div>` : '');
/** A job's progress, written into the rows already on screen (re-drawing the page would close open dropdowns). */
function paintBusy(fp, id, b) {
  const root = S.conn[fp]?.root;
  if (!root) return;
  for (const row of root.querySelectorAll(`.job-row[data-busy="${CSS.escape(id)}"]`)) {
    $('.job-line', row).textContent = b.line || '';
    $('.job-pct', row).textContent = pctOf(b);
    const bar = $('.progress', row);
    bar.classList.toggle('busy', b.frac == null);
    $('i', bar).style.width = `${(b.frac ?? 0) * 100}%`;
  }
}

/** Re-draws whichever of these pages is on screen. */
function manageRefresh(fp) {
  const c = S.conn[fp];
  if (!c?.root || S.selected !== fp || S.page) return;
  if (c.tab === 'ioverview') renderMaint(fp);
  if (c.tab === 'backups') renderBackups(fp);
  if (c.tab === 'mods') renderMods(fp);
  if (c.tab === 'schedules') renderSchedules(fp);
  if (c.tab === 'alerts') renderAlerts(fp, true);
}
const refreshFrames = {};
function manageRefreshSoon(fp) {
  if (refreshFrames[fp]) return;
  refreshFrames[fp] = requestAnimationFrame(() => { delete refreshFrames[fp]; manageRefresh(fp); });
}

/** Waits until an instance is stopped (it was asked to stop). */
async function waitStopped(fp, id, secs = 180) {
  for (let i = 0; i < secs * 2; i++) {
    const c = S.conn[fp];
    if (!c) throw 'the connection ended';
    if (!['running', 'starting', 'stopping'].includes(instState(c, id))) return;
    await sleep(500);
  }
  throw `it didn't stop within ${secs / 60} minutes`;
}

/* ---------------- the views ---------------- */
/** The instance tabs these features add, in order after Console. */
function manageInstanceTabs(c, x) {
  const t = [];
  if (isRust(x) && has(c, 'players')) t.push(['players', 'Players']);
  if (hasMods(c, x)) t.push(['mods', 'Mods']);
  if (has(c, 'backups')) t.push(['backups', 'Backups']);
  if (has(c, 'schedules')) t.push(['schedules', 'Schedules']);
  return t;
}
const manageViewsHtml = () => ['players', 'backups', 'schedules', 'alerts'].map((v) => `<div class="view" data-view="${v}"><div class="scroll"><div class="v-${v}"></div></div></div>`).join('')
  + '<div class="view" data-view="mods"><div class="scroll"><div class="v-mods"></div></div><div class="fm-drop" hidden><div class="fm-drop-card">Drop to add to the plugins</div></div></div>';

/** A tab of these was opened. */
function manageShowTab(fp, tab) {
  if (tab === 'players') renderPlayers(fp, true);
  if (tab === 'backups') loadBackups(fp);
  if (tab === 'schedules') loadSchedules(fp);
  if (tab === 'alerts') loadAlerts(fp);
  if (tab === 'ioverview') renderMaint(fp);
  modsShowTab(fp, tab);
  const c = S.conn[fp];
  if (c) {
    clearInterval(c.playersTimer);
    let n = 0;
    if (tab === 'players') c.playersTimer = setInterval(() => {
      if (S.conn[fp] !== c || c.tab !== 'players' || S.selected !== fp || document.hidden) return;
      paintPlayersAge(fp);
      if (++n % 10 === 0) loadPlayers(fp, true);
    }, 1000);
  }
}

/** Events these pages follow. True when handled. */
function manageEvent(fp, ev) {
  const c = S.conn[fp];
  if (ev.kind === 'alert') {
    gotAlerts(fp, [ev], true);
    return true;
  }
  if (ev.kind === 'chat') {
    const list = ((c.chat = c.chat || {})[ev.instance] = c.chat[ev.instance] || []);
    list.push(ev);
    if (list.length > 300) list.splice(0, list.length - 300);
    if (S.selected === fp && c.tab === 'players' && c.inst === ev.instance) appendChat(fp, ev);
    return true;
  }
  if (ev.kind === 'schedules') {
    if (c.tab === 'schedules' && S.selected === fp) loadSchedules(fp);
    else c.schedules = null;
    return true;
  }
  return false;
}

/** Just connected (or reconnected): alerts that came while no manager was looking. */
async function manageConnected(fp) {
  const c = S.conn[fp];
  if (!has(c, 'alerts')) return;
  const seen = (S.settings.alertSeen || {})[fp] || 0;
  try {
    const r = await req(fp, { op: 'list_alerts', after: seen }, true);
    if (!seen) { markAlertsSeen(fp, r.alerts); return; } // the first time: nothing is "new"
    gotAlerts(fp, r.alerts, false);
  } catch (_) {}
}

/* ---------------- alerts (a device's Alerts tab) ---------------- */
const ALERT_LABEL = { crash: 'Crash', not_back: 'Didn’t come back', task_failed: 'Task failed', disk: 'Disk', temperature: 'Temperature', update_available: 'Update', agent_updated: 'Agent updated', agent_rolled_back: 'Agent rolled back', test: 'Test' };
const ALERT_BAD = new Set(['crash', 'not_back', 'task_failed', 'disk', 'temperature', 'agent_rolled_back']);
function markAlertsSeen(fp, list) {
  const top = Math.max(0, ...list.map((a) => a.id));
  const seen = { ...(S.settings.alertSeen || {}) };
  if (top > (seen[fp] || 0)) { seen[fp] = top; setSettings({ alertSeen: seen }); }
}
function unseenAlerts(fp) {
  const c = S.conn[fp];
  const seen = (S.settings.alertSeen || {})[fp] || 0;
  return (c?.alerts || []).filter((a) => a.id > seen).length + (c?.alertsMissed || 0);
}
/** New alerts from the device: kept, shown, and told about (a toast, and a Windows notification). */
function gotAlerts(fp, list, live) {
  const c = S.conn[fp];
  if (!c || !list.length) return;
  const known = new Set((c.alerts || []).map((a) => a.id));
  const fresh = list.filter((a) => !known.has(a.id));
  if (c.alerts) c.alerts = [...c.alerts, ...fresh].sort((a, b) => b.id - a.id).slice(0, 300);
  else c.alertsMissed = (c.alertsMissed || 0) + fresh.length;
  // the ones already told about in this run of the app (after a reconnect, the device lists them again)
  const told = (S.alertsTold = S.alertsTold || {})[fp] || 0;
  const news = fresh.filter((x) => x.id > told);
  if (news.length) S.alertsTold[fp] = Math.max(told, ...news.map((x) => x.id));
  if (!news.length) { renderScope(fp); return; }
  const looking = S.selected === fp && c.tab === 'alerts' && !S.page && document.hasFocus();
  if (looking) { markAlertsSeen(fp, news); renderAlerts(fp, true); return; }
  renderScope(fp);
  const dev = c.info.name;
  const show = () => { select(fp, null).then(() => goTab(fp, 'alerts')); };
  const a = news[news.length - 1];
  const text = news.length === 1 ? `${dev}: ${a.message}` : `${news.length} alerts on ${dev}${live ? '' : ' since you last looked'}`;
  if (S.settings.crashAlerts !== false) toastAction(text, 'Show', show);
  if (S.settings.notifyAlerts !== false && (!document.hasFocus() || !live)) {
    invoke('notify', { title: news.length === 1 ? `${dev} · ${ALERT_LABEL[a.type] || 'Alert'}` : dev, body: news.length === 1 ? a.message : text }).catch(() => {});
  }
}

async function loadAlerts(fp) {
  const c = S.conn[fp];
  renderAlerts(fp);
  try {
    const [list, set] = await Promise.all([req(fp, { op: 'list_alerts', after: 0 }), req(fp, { op: 'get_alert_settings' })]);
    c.alerts = list.alerts.sort((a, b) => b.id - a.id);
    c.alertsMissed = 0;
    c.alertSet = set;
    markAlertsSeen(fp, c.alerts);
    renderScope(fp);
  } catch (_) {
    c.alerts = c.alerts || [];
  }
  renderAlerts(fp);
}

/** The alerts kept on the device; with an agent that can clear them, to pick and clear. */
function alertListHtml(c) {
  if (!c.alerts.length) return '<p class="muted small" style="margin:0">None.</p>';
  const can = has(c, 'clear_alerts');
  const sel = (c.alertSel = new Set([...(c.alertSel || [])].filter((id) => c.alerts.some((a) => a.id === id))));
  return `${can ? `<div class="alert-bar"><label><input type="checkbox" data-al="all" ${sel.size === c.alerts.length ? 'checked' : ''}> <span class="muted small">${sel.size ? `${sel.size} selected` : 'Select all'}</span></label><span class="spacer"></span>${sel.size ? '<button class="btn small" data-al="clear-sel">Clear selected</button>' : ''}<button class="ghost small" data-al="clear-all">Clear all</button></div>` : ''}
    <div class="alert-list">${c.alerts.map((a) => `<div class="alert-item ${sel.has(a.id) ? 'sel' : ''}">${can ? `<input type="checkbox" data-al="one" data-id="${a.id}" ${sel.has(a.id) ? 'checked' : ''} aria-label="Select">` : ''}<span class="pill ${ALERT_BAD.has(a.type) ? 'bad' : ''}">${esc(ALERT_LABEL[a.type] || a.type)}</span><div class="meta"><div>${esc(a.message)}</div><div class="muted small">${a.instance ? `${esc(instName(c, a.instance))} · ` : ''}<span title="${esc(fmtStamp(a.time_unix))}">${ago(a.time_unix)} ago</span></div></div>${can ? `<button class="ghost small alert-x" data-al="clear" data-id="${a.id}" title="Clear" aria-label="Clear this alert">×</button>` : ''}</div>`).join('')}</div>`;
}

/** Draws the list into its box, where it was scrolled to, and wires it. */
function paintAlertList(fp) {
  const c = S.conn[fp];
  const box = c?.root && $('.v-alerts .alert-box', c.root);
  if (!box) return;
  const at = $('.alert-list', box)?.scrollTop || 0;
  box.innerHTML = alertListHtml(c);
  const list = $('.alert-list', box);
  if (list) list.scrollTop = at;
  const all = $('[data-al=all]', box);
  if (all) all.indeterminate = c.alertSel.size > 0 && c.alertSel.size < c.alerts.length;
  const on = {
    all: () => { c.alertSel = new Set(all.checked ? c.alerts.map((a) => a.id) : []); paintAlertList(fp); },
    one: (b) => { const id = Number(b.dataset.id); if (b.checked) c.alertSel.add(id); else c.alertSel.delete(id); paintAlertList(fp); $(`[data-al=one][data-id="${id}"]`, box)?.focus(); },
    clear: (b) => clearAlerts(fp, [Number(b.dataset.id)]),
    'clear-sel': () => clearAlerts(fp, [...c.alertSel]),
    // by id, like the others: one that comes in meanwhile stays
    'clear-all': () => { const ids = c.alerts.map((a) => a.id); confirmBox('Clear all alerts?', `${ids.length === 1 ? 'The alert is' : `All ${ids.length} are`} deleted from ${c.info.name}.`, 'Clear all', () => clearAlerts(fp, ids)); },
  };
  $$('[data-al]', box).forEach((b) => { b[b.type === 'checkbox' ? 'onchange' : 'onclick'] = () => on[b.dataset.al](b); });
}

async function clearAlerts(fp, ids) {
  const c = S.conn[fp];
  try { await req(fp, { op: 'clear_alerts', ids }); } catch (_) { return; }
  const gone = new Set(ids);
  c.alerts = c.alerts.filter((a) => !gone.has(a.id));
  renderScope(fp);
  paintAlertList(fp);
}

/** The Alerts tab. `listOnly`: just the list (a new alert; the settings beside it may have unsaved changes). */
function renderAlerts(fp, listOnly = false) {
  const c = S.conn[fp];
  const el = c?.root && $('.v-alerts', c.root);
  if (!el) return;
  const box = $('.alert-box', el);
  if (listOnly && box && c.alerts) { paintAlertList(fp); return; }
  const s = c.alertSet;
  if (!s || !c.alerts) { el.innerHTML = '<p class="muted">Loading…</p>'; return; }
  const sw = (k, label, sub) => `<div class="set-row"><div><div>${label}</div>${sub ? `<div class="muted small">${sub}</div>` : ''}</div><label class="switch"><input type="checkbox" data-k="${k}" ${s[k] ? 'checked' : ''}></label></div>`;
  const num = (k, label, sub, unit, max) => `<div class="set-row"><div><div>${label}</div>${sub ? `<div class="muted small">${sub}</div>` : ''}</div><div class="row" style="gap:6px;flex-wrap:nowrap"><input type="number" class="num" data-n="${k}" min="0" max="${max}" value="${s[k]}"><span class="muted small">${unit}</span></div></div>`;
  el.innerHTML = `<div class="grid" style="grid-template-columns:minmax(0,1.3fr) minmax(0,1fr);align-items:start">
    <div class="card"><h3>Recent alerts</h3><div class="alert-box"></div></div>
    <div class="card"><h3>Send them to</h3>
      <label class="field" style="margin-top:0">Discord webhook</label><input type="text" class="a-discord mono" spellcheck="false" placeholder="https://discord.com/api/webhooks/…" value="${esc(s.discord_url)}">
      <div class="muted small" style="margin-top:4px">Channel settings → Integrations → Webhooks → Copy Webhook URL.</div>
      <label class="field">Any other webhook (JSON)</label><input type="text" class="a-hook mono" spellcheck="false" placeholder="https://…" value="${esc(s.webhook_url)}">
      <div class="muted small" style="margin-top:4px">Gets a JSON POST for each alert.</div>
      <h3 style="margin-top:20px">Raise one for</h3>
      ${sw('crash', 'A crash', '')}
      ${sw('not_back', 'A server that doesn’t come back', 'Not ready 15 minutes after a restart, update or wipe.')}
      ${sw('task_failed', 'A scheduled task that fails', '')}
      ${sw('update_available', 'A game update', 'When a schedule checks for one and finds it.')}
      ${num('disk_percent', 'A full disk', '0: off.', '%', 100)}
      ${num('temp_c', 'A hot device', '0: off.', '°C', 120)}
      <div class="row" style="margin-top:16px"><button class="btn" data-act="test">Send a test</button></div>
    </div>
  </div>`;
  paintAlertList(fp);
  const now = () => JSON.stringify([$('.a-discord', el).value.trim(), $('.a-hook', el).value.trim(), ...$$('[data-k]', el).map((i) => i.checked), ...$$('[data-n]', el).map((i) => i.value)]);
  const saved = now();
  const dirty = () => document.body.contains(el) && now() !== saved;
  const bar = saveBar(el.closest('.view'), { dirty, save: () => saveIt(), cancel: () => renderAlerts(fp) });
  el.oninput = el.onchange = () => bar.update();
  (S.devGuards = S.devGuards || {})[`${fp}:alerts`] = { fp, id: null, tab: 'alerts', what: 'The alert settings', dirty, save: () => bar.save(), discard: () => renderAlerts(fp) };
  const saveIt = async () => {
    const next = { ...s, discord_url: $('.a-discord', el).value.trim(), webhook_url: $('.a-hook', el).value.trim() };
    delete next.discord_set; delete next.webhook_set;
    for (const i of $$('[data-k]', el)) next[i.dataset.k] = i.checked;
    for (const i of $$('[data-n]', el)) next[i.dataset.n] = Math.max(0, Math.min(Number(i.max), parseInt(i.value, 10) || 0));
    for (const u of [next.discord_url, next.webhook_url]) if (u && !/^https?:\/\//.test(u)) { toast('A webhook address starts with https://', true); return false; }
    try { c.alertSet = await req(fp, { op: 'set_alert_settings', settings: next }); toast('Saved'); renderAlerts(fp); return true; } catch (_) { return false; }
  };
  $('[data-act=test]', el).onclick = async (e) => {
    if (dirty()) return toast('Save first: the test goes to the saved addresses.', true);
    e.target.disabled = true;
    try {
      const r = await req(fp, { op: 'test_alert' });
      const to = [r.discord && 'Discord', r.webhook && 'the webhook'].filter(Boolean);
      if (r.error) toast(`The test didn't get through: ${r.error}`, true);
      else toast(to.length ? `Sent to ${to.join(' and ')}` : 'Kept on the device (no webhook set)');
    } catch (_) {}
    e.target.disabled = false;
  };
}

/* ---------------- an instance's overview: the game, wipes, reachability ---------------- */
function renderMaint(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  const el = c?.root && $('.imaint', c.root);
  if (!el) return;
  if (!x || !isRust(x) || !(has(c, 'game_update') || has(c, 'wipe') || has(c, 'reach'))) { el.innerHTML = ''; return; }
  const m = ((c.maint = c.maint || {})[id] = c.maint[id] || {});
  const b = busyOf(c, id);
  const native = x.game === 'rust';
  const u = m.update;
  const r = m.reach;
  const brOpts = (u?.branches || []).filter((br) => !br.password);
  const cur = x.branch || 'public';
  const gameCard = has(c, 'game_update') ? `<div class="card"><h3>Game version</h3>
    ${native ? `
      ${u ? `<dl class="kv"><dt>Installed</dt><dd>build <span class="mono">${esc(u.installed_build || '?')}</span> · ${esc(u.installed_branch)}</dd><dt>Newest</dt><dd>${u.latest_build ? `build <span class="mono">${esc(u.latest_build)}</span> on ${esc(u.branch)}` : `no build on ${esc(u.branch)}`}</dd></dl>
        <p class="small" style="margin:10px 0 0">${u.update_available ? `<b>${u.installed_branch !== u.branch ? `Switches to ${esc(u.branch)}` : 'An update is available'}.</b>` : '<span class="muted">Up to date.</span>'}</p>`
        : `<p class="muted small" style="margin:0">On the <b>${esc(cur)}</b> branch. ${m.updateErr ? `<span class="danger-text">${esc(m.updateErr)}</span>` : ''}</p>`}
      <label class="field">Branch</label>
      <div class="row" style="flex-wrap:nowrap"><select class="m-branch">${(brOpts.length ? brOpts : [{ name: cur }]).map((br) => `<option value="${esc(br.name)}" ${br.name === cur ? 'selected' : ''}>${esc(br.name)}${br.description ? ` · ${esc(br.description)}` : ''}${br.updated_unix ? ` · ${new Date(br.updated_unix * 1000).toLocaleDateString()}` : ''}</option>`).join('')}</select></div>
      <label class="switch" style="margin-top:12px"><input type="checkbox" class="m-bk" ${m.backupFirst !== false ? 'checked' : ''}> Back up the saves first</label>
      <div class="row" style="margin-top:12px"><button class="btn primary go" data-act="update" ${b ? 'disabled' : ''}>Update now</button><button class="btn" data-act="check" ${m.checking || b ? 'disabled' : ''}>${m.checking ? 'Checking…' : 'Check for updates'}</button></div>
      ${instUp(c, id) ? '<p class="muted small" style="margin:8px 0 0">Updating restarts it.</p>' : ''}`
      : '<p class="muted small" style="margin:0">Rust (Ferrite) updates come as a new package from build.sh on your PC: install it as a new instance, then copy the saves across (Backups → restore, or Files).</p>'}
  </div>` : '';
  const wipeCard = has(c, 'wipe') ? `<div class="card"><h3>Wipe</h3>
    <p class="muted small" style="margin:0 0 12px">A fresh map, and fresh blueprints if you want.</p>
    <div class="row"><button class="btn danger" data-act="wipe" ${b ? 'disabled' : ''}>Wipe…</button>${has(c, 'schedules') ? '<button class="ghost small" data-act="wipe-plan">Plan wipes…</button>' : ''}</div>
    ${m.wiped ? `<p class="muted small" style="margin:10px 0 0">Wiped ${ago(m.wiped.at)} ago: ${m.wiped.removed} files${m.wiped.size ? `, size ${esc(m.wiped.size)}` : ''}${m.wiped.seed ? `, seed ${esc(m.wiped.seed)}` : ''}.</p>` : ''}
  </div>` : '';
  const reachCard = has(c, 'reach') ? `<div class="card"><h3>Can players reach it?</h3>
    ${r ? `<p style="margin:0 0 8px"><span class="dot ${{ yes: 'running', unknown: 'starting', no: 'crashed' }[r.reachable] || 'crashed'}" style="display:inline-block;margin-right:8px"></span>${{ yes: '<b>Yes</b>: it answers at its public address', unknown: '<b>Not confirmed</b>: no answer at its public address', no: r.running ? '<b>No</b>: it isn’t answering yet' : '<b>No</b>: it isn’t running' }[r.reachable] || (r.listed ? 'Steam lists it' : 'Not listed on Steam')}</p>
      <dl class="kv"><dt>Public address</dt><dd class="mono">${esc(r.public_ip || '?')}:${r.game_port ?? '?'}</dd>${(r.lan || []).length ? `<dt>On your network</dt><dd class="mono">${esc(r.lan.join(', '))}</dd>` : ''}<dt>Steam’s list</dt><dd>${r.listed ? 'listed' : 'not listed'}</dd></dl>
      ${r.hint ? `<p class="small" style="margin:10px 0 0">${esc(r.hint)}</p>` : ''}
      <p class="muted small" style="margin:8px 0 0">Checked ${ago(m.reachAt)} ago.</p>`
      : `<p class="muted small" style="margin:0 0 12px">${m.reachErr ? `<span class="danger-text">${esc(m.reachErr)}</span>` : 'Tries its public address, and Steam’s server list.'}</p>`}
    <div class="row" style="margin-top:12px"><button class="btn" data-act="reach" ${m.reaching ? 'disabled' : ''}>${m.reaching ? 'Checking…' : r ? 'Check again' : 'Check'}</button></div>
  </div>` : '';
  el.innerHTML = `${b ? `<div class="card" style="margin-top:16px">${busyHtml(b, id)}</div>` : ''}<div class="grid maint-grid">${gameCard}${wipeCard}${reachCard}</div>`;
  const on = (a, f) => { const btn = $(`[data-act=${a}]`, el); if (btn) btn.onclick = f; };
  const bk = $('.m-bk', el);
  if (bk) bk.onchange = () => (m.backupFirst = bk.checked);
  on('check', () => checkGameUpdate(fp, id));
  on('update', () => gameUpdate(fp, id, $('.m-branch', el)?.value || cur, m.backupFirst !== false));
  on('wipe', () => wipeDialog(fp, id));
  on('wipe-plan', () => scheduleDialog(fp, id, presetSchedule(id, 'forced')));
  on('reach', async () => {
    m.reaching = true; m.reachErr = null; renderMaint(fp);
    try { m.reach = await req(fp, { op: 'reachability', instance: id }, true); m.reachAt = Date.now() / 1000; } catch (e) { m.reachErr = String(e); }
    m.reaching = false;
    renderMaint(fp);
  });
}

async function checkGameUpdate(fp, id) {
  const c = S.conn[fp];
  const m = c.maint[id];
  m.checking = true; m.updateErr = null; renderMaint(fp);
  try { m.update = await req(fp, { op: 'game_update_check', instance: id }, true); } catch (e) { m.updateErr = String(e); m.update = null; }
  m.checking = false;
  renderMaint(fp);
}

/** Saves a changed branch on the instance first, then updates. */
async function gameUpdate(fp, id, branch, backupFirst) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const want = branch === 'public' ? '' : branch;
  const switching = (x.branch || '') !== want;
  const k = await choose(switching ? `Switch to ${branch}?` : `Update “${x.name}”?`, `${instUp(c, id) ? 'Players are told it’s going down, it saves and stops, then ' : ''}SteamCMD downloads ${switching ? `the ${branch} branch` : 'the update'}${backupFirst ? ', after a backup of the saves' : ''}. ${instUp(c, id) ? 'It starts again when that’s done.' : ''}`, [['x', 'Cancel'], ['go', switching ? 'Switch and update' : 'Update', true]]);
  if (k !== 'go') return;
  try {
    if (switching) await saveSpec(fp, id, { branch: want });
    const r = await runJob(fp, { op: 'game_update', instance: id, backup_first: backupFirst }, `Updating ${x.name}`, { busy: { id, what: 'Updating' }, open: () => select(fp, id) });
    toast(r.from === r.to ? `${x.name} was already on build ${r.to}` : `${x.name} updated: build ${r.from || '?'} → ${r.to}`);
    if (c.maint?.[id]) c.maint[id].update = null;
    checkGameUpdate(fp, id);
  } catch (e) { toast(`Updating ${x.name} failed: ${e}`, true); }
}

/** Changes a few fields of an instance (keeping the rest). */
async function saveSpec(fp, id, patch) {
  const x = instOf(S.conn[fp], id);
  // the folder as the device shows it (in server-only mode, from the instances' folder), as the settings page sends it
  const spec = { ...x, ...patch, dir: x.dir_shown };
  delete spec.dir_shown; delete spec.status;
  const r = await req(fp, { op: 'update_instance', id, spec });
  await loadStatus(fp);
  return r;
}

function wipeDialog(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const m = modal(`<h2>Wipe “${esc(x.name)}”</h2>
    <p class="muted" style="margin-top:0">${instUp(c, id) ? 'Players are disconnected: it saves and stops, wipes, then starts again on the new map.' : 'It wipes now; the new map is made at its next start.'}</p>
    <label class="field">What</label>
    <div class="seg" role="radiogroup"><button data-bp="0" class="on">Map</button><button data-bp="1">Map and blueprints</button></div>
    <div class="muted small w-what" style="margin-top:6px"></div>
    <label class="field">Map</label>
    <div class="w-map"></div>
    <label class="switch" style="margin-top:16px"><input type="checkbox" class="w-bk" checked> Back up the saves first</label>
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn danger" data-y>Wipe</button></div>`);
  let bp = false;
  const pick = mapPicker($('.w-map', m.el), fp, id, { seed: 'keep', size: null });
  const what = () => ($('.w-what', m.el).textContent = bp ? 'The map, buildings and items, and everyone’s learned blueprints.' : 'The map, buildings and items. Learned blueprints stay.');
  what();
  $$('[data-bp]', m.el).forEach((b) => (b.onclick = () => { bp = b.dataset.bp === '1'; $$('[data-bp]', m.el).forEach((o) => o.classList.toggle('on', o === b)); what(); }));
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const map = pick();
    if (map.error) { $('.error', m.el).textContent = map.error; return; }
    const backup = $('.w-bk', m.el).checked;
    m.close();
    try {
      const r = await runJob(fp, { op: 'wipe', instance: id, blueprints: bp, seed: map.seed, size: map.size, backup_first: backup }, `Wiping ${x.name}`, { busy: { id, what: 'Wiping' }, open: () => select(fp, id) });
      ((c.maint = c.maint || {})[id] = c.maint[id] || {}).wiped = { at: Date.now() / 1000, removed: r.removed.length, seed: r.seed, size: r.size };
      toast(`${x.name} wiped${r.seed || r.size ? `: ${[r.size && `size ${r.size}`, r.seed && `seed ${r.seed}`].filter(Boolean).join(', ')}` : ''}`);
      renderMaint(fp);
    } catch (e) { toast(`Wiping ${x.name} failed: ${e}`, true); }
  };
}

/**
 * Which map a wipe leaves: keep the current one, a random seed (servers that make their own maps), or a chosen
 * size and seed (from the maps already in the world's folder, or typed in). Ferrite can't make maps, so it only
 * offers the ones made for it. Returns a getter: { seed: 'keep' | 'random' | '123', size: number | null } or { error }.
 */
const MAP_SIZES = [2000, 2500, 3000, 3500, 4000, 4500, 5000];
function mapPicker(box, fp, id, initial, onChange = null) {
  let info = null;
  let mode = initial.seed === 'random' ? 'random' : initial.seed && initial.seed !== 'keep' || initial.size ? 'choose' : 'keep';
  let size = initial.size, seed = /^\d+$/.test(initial.seed || '') ? Number(initial.seed) : null;
  const value = () => {
    if (!info) return { error: 'Still loading the maps…' };
    if (mode === 'keep') return { seed: 'keep', size: null };
    if (mode === 'random') return { seed: 'random', size: size && size !== info.current.size ? size : null };
    if (!(seed >= 1 && seed <= 2147483647)) return { error: 'A seed is a number from 1 to 2147483647.' };
    if (!(size >= 1000 && size <= 6000)) return { error: 'A map is 1000 to 6000 in size.' };
    if (!info.generates && !info.maps.some((x) => x.size === size && x.seed === seed)) return { error: `There’s no map of size ${size} with seed ${seed} for this server.` };
    return { seed: String(seed), size: size === info.current.size ? null : size };
  };
  const changed = () => onChange?.(value());
  const cur = () => (info.current.size || info.current.seed ? `${info.current.size ?? '?'} · seed ${info.current.seed ?? '?'}` : 'as set in server.env');
  const draw = () => {
    if (!info) { box.innerHTML = '<p class="muted small" style="margin:0">Loading the maps…</p>'; return; }
    const others = info.maps.filter((x) => !(x.size === info.current.size && x.seed === info.current.seed));
    if (!info.generates) {
      box.innerHTML = `<select class="mp-pick"><option value="keep">Keep the current map (${esc(cur())})</option>${others.map((x) => `<option value="${x.size}:${x.seed}" ${mode === 'choose' && size === x.size && seed === x.seed ? 'selected' : ''}>Size ${x.size} · seed ${x.seed}</option>`).join('')}</select>
        <div class="muted small" style="margin-top:6px">${others.length ? 'The maps in its world folder. ' : 'There’s no other map in its world folder. '}Rust (Ferrite) can’t make maps on the device: make one on your PC with <span class="mono">build.sh --map SIZE:SEED:IDENTITY</span> and copy it into the world folder (Files).</div>`;
      const sel = $('.mp-pick', box);
      sel.onchange = () => { if (sel.value === 'keep') mode = 'keep'; else { mode = 'choose'; [size, seed] = sel.value.split(':').map(Number); } changed(); };
      return;
    }
    box.innerHTML = `<div class="seg"><button data-mm="keep">Keep it</button><button data-mm="random">New random seed</button><button data-mm="choose">Choose</button></div>
      <div class="muted small" style="margin-top:6px">Now: ${esc(cur())}.</div>
      <div class="mp-choose" ${mode === 'keep' ? 'hidden' : ''} style="margin-top:10px">
        <div class="row" style="gap:10px;flex-wrap:nowrap;align-items:center">
          <span class="small">Size</span><select class="mp-size" style="max-width:130px">${[...new Set([...MAP_SIZES, ...(size ? [size] : []), ...(info.current.size ? [info.current.size] : [])])].sort((p, q) => p - q).map((z) => `<option value="${z}" ${z === (size || info.current.size || 3500) ? 'selected' : ''}>${z}${z === info.current.size ? ' (now)' : ''}</option>`).join('')}</select>
          <span class="small mp-seed-l" ${mode === 'random' ? 'hidden' : ''}>Seed</span><input type="number" class="mp-seed num" min="1" max="2147483647" style="width:150px" placeholder="e.g. 1337" value="${seed ?? ''}" ${mode === 'random' ? 'hidden' : ''}>
        </div>
        ${others.length && mode === 'choose' ? `<div class="muted small" style="margin-top:8px">Already in its folder: ${others.map((x) => `<button class="link mp-use" data-z="${x.size}" data-s="${x.seed}">${x.size} · ${x.seed}</button>`).join(', ')}</div>` : ''}
        <div class="muted small" style="margin-top:6px">${mode === 'random' ? 'A random seed at this size.' : 'A seed and size from a map site (e.g. rustmaps.com) give you that exact map. The server makes it at its next start (a few minutes).'}</div>
      </div>`;
    $$('[data-mm]', box).forEach((b) => { b.classList.toggle('on', b.dataset.mm === mode); b.onclick = () => { mode = b.dataset.mm; if (!size) size = info.current.size || 3500; draw(); changed(); }; });
    const zs = $('.mp-size', box);
    if (zs) { size = Number(zs.value); zs.onchange = () => { size = Number(zs.value); changed(); }; }
    const sd = $('.mp-seed', box);
    if (sd) sd.oninput = () => { seed = parseInt(sd.value, 10) || null; changed(); };
    $$('.mp-use', box).forEach((b) => (b.onclick = () => { size = Number(b.dataset.z); seed = Number(b.dataset.s); draw(); changed(); }));
  };
  draw();
  req(fp, { op: 'list_maps', instance: id }, true)
    .then((r) => { info = r; if (!info.generates && mode === 'random') mode = 'keep'; draw(); changed(); })
    .catch((e) => { info = { current: {}, maps: [], generates: instOf(S.conn[fp], id)?.game === 'rust' }; draw(); box.insertAdjacentHTML('beforeend', `<div class="muted small" style="margin-top:6px">Couldn’t read the maps: ${esc(String(e))}</div>`); changed(); });
  return value;
}

/* ---------------- backups ---------------- */
const BACKUP_KIND = { manual: 'Manual', scheduled: 'Scheduled', 'before-update': 'Before an update', 'before-wipe': 'Before a wipe', 'before-restore': 'Before a restore' };

async function loadBackups(fp) {
  const c = S.conn[fp];
  const id = c.inst;
  renderBackups(fp);
  try { (c.backups = c.backups || {})[id] = await req(fp, { op: 'list_backups', instance: id }); } catch (_) {}
  renderBackups(fp);
}

function renderBackups(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  const el = c?.root && $('.v-backups', c.root);
  if (!el || !x) return;
  const d = c.backups?.[id];
  const b = busyOf(c, id);
  const total = (d?.backups || []).reduce((n, k) => n + k.size, 0);
  el.innerHTML = `<div class="card">
      <div class="row"><div style="flex:1;min-width:0"><h3 style="margin:0">Backups of “${esc(x.name)}”</h3>
        <div class="muted small" style="margin-top:4px">${d ? `${d.backups.length ? `${d.backups.length} · ${fmtBytes(total)} · ` : ''}in <span class="mono">${esc(d.folder)}</span> · ${d.keep ? `the newest ${d.keep} automatic ones are kept` : 'automatic ones are all kept'}` : 'Loading…'}</div></div>
        <button class="ghost small" data-act="keep">Change…</button><button class="btn primary" data-act="new" ${b ? 'disabled' : ''}>Back up now…</button></div>
      ${busyHtml(b, id)}
    </div>
    ${d ? (d.backups.length ? `<div class="card" style="margin-top:16px;padding:8px 8px"><table class="tbl"><thead><tr><th>When</th><th>Kind</th><th>Holds</th><th class="num-c">Size</th><th></th></tr></thead><tbody>
      ${d.backups.map((k) => `<tr data-name="${esc(k.name)}"><td><div>${esc(fmtStamp(k.created_unix))}</div>${k.label ? `<div class="muted small">${esc(k.label)}</div>` : ''}</td><td><span class="pill">${esc(BACKUP_KIND[k.kind] || k.kind)}</span></td><td class="muted small">${k.scope === 'full' ? 'Everything' : 'Saves and settings'}${k.build ? ` · build ${esc(k.build)}` : ''}</td><td class="num-c mono small">${fmtBytes(k.size)}</td>
        <td class="acts"><button class="ghost small" data-b="download">Download</button><button class="ghost small" data-b="restore" ${b ? 'disabled' : ''}>Restore…</button><button class="ghost small danger-text" data-b="delete">Delete</button></td></tr>`).join('')}
    </tbody></table></div>` : `<div class="note" style="margin-top:16px">No backups yet.</div>`) : ''}`;
  const on = (a, f) => { const btn = $(`[data-act=${a}]`, el); if (btn) btn.onclick = f; };
  on('new', () => backupDialog(fp, id));
  on('keep', () => keepDialog(fp, id));
  $$('[data-b]', el).forEach((btn) => {
    const k = d.backups.find((y) => y.name === btn.closest('tr').dataset.name);
    btn.onclick = () => {
      if (btn.dataset.b === 'download') downloadItems(fp, [{ path: k.path_shown, is_dir: false }], `${x.id}-${k.name}`);
      if (btn.dataset.b === 'restore') restoreDialog(fp, id, k);
      if (btn.dataset.b === 'delete') confirmBox('Delete this backup?', `${fmtStamp(k.created_unix)} (${fmtBytes(k.size)}). It can’t be brought back.`, 'Delete', async () => { await req(fp, { op: 'delete_backup', instance: id, name: k.name }); loadBackups(fp); });
    };
  });
}

function backupDialog(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const m = modal(`<h2>Back up “${esc(x.name)}”</h2>
    <label class="field">What</label>
    <div class="options">
      <button class="option on" data-scope="saves"><b>Saves and settings</b><span>${isRust(x) ? 'The world, the players’ data, plugins (Oxide, Carbon), server.env and cfg. Small and quick.' : 'The server’s save and settings files.'}</span></button>
      <button class="option" data-scope="full"><b>Everything</b><span>The whole folder, game files included: several GB for Rust.</span></button>
    </div>
    <label class="field">Note (optional)</label><input type="text" class="b-label" maxlength="80" placeholder="e.g. before the plugin update">
    ${instUp(c, id) && isRust(x) ? '<p class="muted small">It’s running: it saves first and keeps running.</p>' : ''}
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Back up</button></div>`);
  let scope = 'saves';
  $$('[data-scope]', m.el).forEach((b) => (b.onclick = () => { scope = b.dataset.scope; $$('[data-scope]', m.el).forEach((o) => o.classList.toggle('on', o === b)); }));
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const label = $('.b-label', m.el).value.trim();
    m.close();
    try {
      const r = await runJob(fp, { op: 'create_backup', instance: id, scope, label }, `Backing up ${x.name}`, { busy: { id, what: 'Backing up' }, open: () => select(fp, id).then(() => goTab(fp, 'backups')) });
      toast(`Backed up ${x.name} (${fmtBytes(r.size)})`);
      if (S.conn[fp]?.inst === id && S.conn[fp].tab === 'backups') loadBackups(fp);
    } catch (e) { toast(`The backup failed: ${e}`, true); }
  };
}

function keepDialog(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const m = modal(`<h2>Keeping backups</h2><p class="muted" style="margin-top:0">Older automatic backups are deleted. Manual ones stay.</p>
    <label class="field">Keep the newest</label><div class="row" style="flex-wrap:nowrap;gap:8px"><input type="number" class="k-n num" min="0" max="999" value="${x.keep_backups ?? 10}"><span class="muted small">automatic backups (0: all)</span></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Save</button></div>`);
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const n = Math.max(0, Math.min(999, parseInt($('.k-n', m.el).value, 10) || 0));
    try { await saveSpec(fp, id, { keep_backups: n }); m.close(); loadBackups(fp); } catch (_) {}
  };
}

function restoreDialog(fp, id, k) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const up = instUp(c, id);
  const m = modal(`<h2>Restore this backup?</h2>
    <p class="muted" style="margin-top:0">${esc(fmtStamp(k.created_unix))} · ${k.scope === 'full' ? 'the whole folder' : 'saves and settings'}${k.build ? ` · build ${esc(k.build)}` : ''}. ${k.scope === 'full' ? 'Everything in the folder is replaced.' : 'The current world, player data, plugins and settings are replaced.'} What’s there now is backed up first (“before a restore”), so this can be undone.</p>
    ${up ? `<p class="small">“${esc(x.name)}” is running: it saves and stops first.</p><label class="switch"><input type="checkbox" class="r-start" checked> Start it again afterwards</label>` : ''}
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Restore</button></div>`);
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const again = up && $('.r-start', m.el).checked;
    m.close();
    try {
      if (instUp(c, id)) {
        c.ibusy = c.ibusy || {}; c.ibusy[id] = { what: 'Stopping', line: 'It saves and stops before the restore', frac: null };
        manageRefresh(fp);
        await req(fp, { op: 'server_stop', instance: id }, true);
        await waitStopped(fp, id);
        delete c.ibusy[id];
      }
      await runJob(fp, { op: 'restore_backup', instance: id, name: k.name }, `Restoring ${x.name}`, { busy: { id, what: 'Restoring' }, open: () => select(fp, id).then(() => goTab(fp, 'backups')) });
      toast(`${x.name} is back to ${fmtStamp(k.created_unix)}`);
      if (again) await req(fp, { op: 'server_start', instance: id }).catch(() => {});
    } catch (e) {
      if (c.ibusy?.[id]?.what === 'Stopping') { delete c.ibusy[id]; manageRefresh(fp); }
      toast(`The restore failed: ${e}`, true);
    }
    if (S.conn[fp] && c.tab === 'backups') loadBackups(fp);
  };
}

/* ---------------- schedules ---------------- */
const DAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const DAYS_LONG = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const NTH = ['', 'first', 'second', 'third', 'fourth', 'fifth'];
const ACTIONS = {
  restart: 'Restart', start: 'Start', stop: 'Stop', backup: 'Back up', update: 'Update the game', check_update: 'Check for a game update', wipe: 'Wipe', command: 'Run a command',
};
const WARNED = new Set(['restart', 'stop', 'update', 'wipe']);

function whenText(w) {
  if (w.every_hours) return w.every_hours === 1 ? 'Every hour' : `Every ${w.every_hours} hours`;
  const days = [...(w.days || [])].sort();
  const at = `at ${w.time}`;
  if (w.nth && days.length === 1) return `The ${NTH[w.nth]} ${DAYS_LONG[days[0] - 1]} of the month, ${at}`;
  if (!days.length || days.length === 7) return `Every day ${at}`;
  if (days.join() === '1,2,3,4,5') return `Weekdays ${at}`;
  if (days.join() === '6,7') return `Weekends ${at}`;
  if (days.length === 1) return `Every ${DAYS_LONG[days[0] - 1]} ${at}`;
  return `${days.map((d) => DAYS[d - 1]).join(', ')} ${at}`;
}
function actionText(a) {
  const k = a.kind;
  if (k === 'wipe') return `${a.update_first ? 'Update, then wipe' : 'Wipe'} ${a.blueprints ? 'map and blueprints' : 'the map'}${a.size ? `, size ${a.size}` : ''}${a.seed === 'random' ? ', new seed' : /^\d+$/.test(a.seed || '') ? `, seed ${a.seed}` : ''}`;
  if (k === 'update') return a.only_if_new ? 'Update the game when there’s a new build' : 'Update the game';
  if (k === 'backup') return a.scope === 'full' ? 'Back up everything' : 'Back up the saves';
  if (k === 'command') return `Run: ${a.command}`;
  return ACTIONS[k] || k;
}

async function loadSchedules(fp) {
  const c = S.conn[fp];
  if (!c.schedules) renderSchedules(fp);
  try { c.schedules = (await req(fp, { op: 'list_schedules' }, true)).schedules; } catch (e) { c.schedulesErr = String(e); }
  renderSchedules(fp);
}

function renderSchedules(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  const el = c?.root && $('.v-schedules', c.root);
  if (!el || !x) return;
  const list = (c.schedules || []).filter((s) => s.instance === id).sort((a, b) => (a.next_unix || 9e12) - (b.next_unix || 9e12));
  el.innerHTML = `<div class="card"><div class="row"><div style="flex:1;min-width:0"><h3 style="margin:0">Schedules of “${esc(x.name)}”</h3><div class="muted small" style="margin-top:4px">They run on the device’s clock, with Apogee open or closed.</div></div><button class="btn primary" data-act="new">New schedule…</button></div></div>
    ${!c.schedules ? '<p class="muted">Loading…</p>' : list.length ? `<div class="list" style="margin-top:16px">${list.map((s) => `<div class="sched ${s.enabled ? '' : 'off'}" data-id="${esc(s.id)}">
        <label class="switch" title="${s.enabled ? 'On' : 'Off'}"><input type="checkbox" data-s="toggle" ${s.enabled ? 'checked' : ''}></label>
        <div class="meta"><div><b>${esc(actionText(s.action))}</b></div><div class="muted small">${esc(whenText(s.when))}${WARNED.has(s.action.kind) && s.warn_minutes?.length ? ` · warns ${s.warn_minutes.join(', ')} min before` : ''}</div>
          <div class="muted small">${s.enabled && s.next_unix ? `Next: ${esc(fmtWhen(s.next_unix))} (${fmtIn(s.next_unix)})` : s.enabled ? '' : 'Off'}${s.last_unix ? ` · Last: ${ago(s.last_unix)} ago, ${esc(s.last_result || '')}` : ''}</div></div>
        <button class="ghost small" data-s="run">Run now</button><button class="ghost small" data-s="edit">Edit</button><button class="ghost small danger-text" data-s="delete">Delete</button>
      </div>`).join('')}</div>`
    : `<div class="presets" style="margin-top:16px"><div class="side-label" style="padding:0 0 8px">Common ones</div><div class="grid">${SCHEDULE_PRESETS.filter((p) => !p.rust || isRust(x)).filter((p) => !p.native || x.game === 'rust').map((p) => `<button class="option preset" data-preset="${p.key}"><b>${esc(p.title)}</b><span>${esc(p.sub)}</span></button>`).join('')}</div></div>`}`;
  $('[data-act=new]', el).onclick = () => scheduleDialog(fp, id, null);
  $$('[data-preset]', el).forEach((b) => (b.onclick = () => scheduleDialog(fp, id, presetSchedule(id, b.dataset.preset))));
  $$('.sched', el).forEach((row) => {
    const s = list.find((y) => y.id === row.dataset.id);
    const act = (k, f) => { const b = $(`[data-s=${k}]`, row); if (b) b[k === 'toggle' ? 'onchange' : 'onclick'] = f; };
    act('toggle', async (e) => { try { await req(fp, { op: 'save_schedule', schedule: { ...s, enabled: e.target.checked } }); loadSchedules(fp); } catch (_) { e.target.checked = !e.target.checked; } });
    act('edit', () => scheduleDialog(fp, id, s));
    act('delete', () => confirmBox('Delete this schedule?', `${actionText(s.action)}, ${whenText(s.when).toLowerCase()}.`, 'Delete', async () => { await req(fp, { op: 'delete_schedule', id: s.id }); loadSchedules(fp); }));
    act('run', () => confirmBox('Run it now?', `${actionText(s.action)} on “${x.name}”, now and without the warnings.`, 'Run now', async () => {
      try { const r = await runJob(fp, { op: 'run_schedule', id: s.id }, `${actionText(s.action)}: ${x.name}`, { busy: { id, what: actionText(s.action) } }); toast(`Done: ${r.result}`); } catch (e) { toast(`It failed: ${e}`, true); }
      loadSchedules(fp);
    }));
  });
}

const SCHEDULE_PRESETS = [
  { key: 'restart', title: 'Daily restart', sub: 'Every day at 06:00, with warnings.' },
  { key: 'update', title: 'Update when there’s one', sub: 'Every day at 05:30: only if Steam has a new build.', rust: true, native: true },
  { key: 'weekly', title: 'Weekly map wipe', sub: 'Thursdays at 19:00.', rust: true },
  { key: 'forced', title: 'Monthly forced wipe', sub: 'The first Thursday at 19:05, updated first, blueprints too.', rust: true },
  { key: 'backup', title: 'Backups', sub: 'Every 6 hours, saves only.' },
];
function presetSchedule(id, key) {
  const base = { instance: id, enabled: true, warn_minutes: [30, 10, 5, 1], warn_message: '' };
  const at = (time, days = [], nth = null) => ({ time, days, nth });
  switch (key) {
    case 'restart': return { ...base, action: { kind: 'restart' }, when: at('06:00') };
    case 'update': return { ...base, action: { kind: 'update', only_if_new: true, backup_first: true }, when: at('05:30') };
    case 'weekly': return { ...base, action: { kind: 'wipe', blueprints: false, seed: 'keep', backup_first: true, update_first: false }, when: at('19:00', [4]) };
    case 'forced': return { ...base, action: { kind: 'wipe', blueprints: true, seed: 'keep', backup_first: true, update_first: true }, when: at('19:05', [4], 1) };
    case 'backup': return { ...base, action: { kind: 'backup', scope: 'saves' }, when: { every_hours: 6 }, warn_minutes: [] };
    default: return null;
  }
}

function scheduleDialog(fp, id, given) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const s = structuredClone(given || { instance: id, enabled: true, action: { kind: 'restart' }, when: { time: '06:00', days: [] }, warn_minutes: [30, 10, 5, 1], warn_message: '' });
  const editing = !!s.id;
  const kinds = Object.keys(ACTIONS).filter((k) => isRust(x) || !['wipe', 'update', 'check_update'].includes(k)).filter((k) => x.game === 'rust' || !['update', 'check_update'].includes(k));
  const m = modal(`<h2>${editing ? 'Edit the schedule' : 'New schedule'}</h2>
    <p class="muted" style="margin-top:0">For “${esc(x.name)}”, on the device’s clock.</p>
    <label class="field">Do</label><select class="s-kind">${kinds.map((k) => `<option value="${k}" ${k === s.action.kind ? 'selected' : ''}>${ACTIONS[k]}</option>`).join('')}</select>
    <div class="s-opts"></div>
    <label class="field">When</label>
    <div class="seg"><button data-mode="time">At a time</button><button data-mode="every">Every few hours</button></div>
    <div class="s-when" style="margin-top:12px"></div>
    <div class="s-warn"></div>
    <div class="muted small s-preview" style="margin-top:16px"></div>
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>${editing ? 'Save' : 'Add'}</button></div>`);
  m.el.classList.add('wide');
  const a = s.action;
  let pickMap = null;
  const optsBox = $('.s-opts', m.el), whenBox = $('.s-when', m.el), warnBox = $('.s-warn', m.el);
  const chk = (k, label, def = false) => `<label class="switch" style="margin-top:10px"><input type="checkbox" data-a="${k}" ${a[k] ?? def ? 'checked' : ''}> ${label}</label>`;
  const drawOpts = () => {
    const k = a.kind;
    optsBox.innerHTML = k === 'wipe' ? `<div class="toggles" style="flex-direction:column;align-items:flex-start;gap:0">${chk('blueprints', 'Blueprints too')}${x.game === 'rust' ? chk('update_first', 'Update the game first (forced wipes come with an update)') : ''}${chk('backup_first', 'Back up the saves first', true)}</div>
        <label class="field">Map</label><div class="s-map"></div>`
      : k === 'update' ? `<div class="toggles" style="flex-direction:column;align-items:flex-start;gap:0">${chk('only_if_new', 'Only when there’s a new build (otherwise nothing happens)', true)}${chk('backup_first', 'Back up the saves first', true)}</div>`
      : k === 'backup' ? `<label class="field">What</label><select class="s-scope"><option value="saves">Saves and settings</option><option value="full" ${a.scope === 'full' ? 'selected' : ''}>Everything</option></select>`
      : k === 'command' ? `<label class="field">${isRust(x) ? 'RCON command' : 'Typed into the console'}</label><input type="text" class="s-cmd mono" spellcheck="false" placeholder="${isRust(x) ? 'e.g. server.save, or oxide.reload Kits' : 'e.g. save'}" value="${esc(a.command || '')}">`
      : k === 'check_update' ? '<p class="muted small" style="margin:8px 0 0">An alert when Steam has a new build (Alerts on the device decide where it goes).</p>' : '';
    $$('[data-a]', optsBox).forEach((i) => (i.onchange = () => { a[i.dataset.a] = i.checked; preview(); }));
    const mapBox = $('.s-map', optsBox);
    pickMap = mapBox ? mapPicker(mapBox, fp, id, { seed: a.seed || 'keep', size: a.size ?? null }, (v) => { if (!v.error) { a.seed = v.seed; a.size = v.size; } preview(); }) : null;
    const scope = $('.s-scope', optsBox); if (scope) { a.scope = scope.value; scope.onchange = () => { a.scope = scope.value; preview(); }; }
    const cmd = $('.s-cmd', optsBox); if (cmd) cmd.oninput = () => { a.command = cmd.value; preview(); };
    for (const [key, def] of [['backup_first', true], ['only_if_new', true]]) if ($(`[data-a=${key}]`, optsBox) && a[key] == null) a[key] = def;
    drawWarn();
  };
  const w = s.when;
  let mode = w.every_hours ? 'every' : 'time';
  const drawWhen = () => {
    $$('[data-mode]', m.el).forEach((b) => b.classList.toggle('on', b.dataset.mode === mode));
    if (mode === 'every') {
      whenBox.innerHTML = `<div class="row" style="flex-wrap:nowrap;gap:8px"><span class="small">Every</span><input type="number" class="s-hours num" min="1" max="744" value="${w.every_hours || 6}"><span class="small">hours, counted from the last run</span></div>`;
      const h = $('.s-hours', whenBox);
      w.every_hours = parseInt(h.value, 10);
      h.oninput = () => { w.every_hours = parseInt(h.value, 10) || 0; preview(); };
    } else {
      delete w.every_hours;
      w.time = w.time || '06:00';
      w.days = w.days || [];
      whenBox.innerHTML = `<div class="row" style="gap:12px;align-items:center"><input type="time" class="s-time" value="${esc(w.time)}" style="max-width:130px">
          <div class="seg wrap">${DAYS.map((d, i) => `<button data-day="${i + 1}" class="${w.days.includes(i + 1) ? 'on' : ''}">${d}</button>`).join('')}</div></div>
        <div class="muted small" style="margin-top:6px">${w.days.length ? '' : 'No day picked: every day.'}</div>
        <div class="row s-nth-row" style="margin-top:10px;gap:8px" ${w.days.length === 1 ? '' : 'hidden'}><span class="small">On</span><select class="s-nth" style="max-width:360px"><option value="">every ${esc(DAYS_LONG[(w.days[0] || 1) - 1])}</option>${[1, 2, 3, 4].map((n) => `<option value="${n}" ${w.nth === n ? 'selected' : ''}>only the ${NTH[n]} ${esc(DAYS_LONG[(w.days[0] || 1) - 1])} of the month</option>`).join('')}</select></div>`;
      $('.s-time', whenBox).oninput = (e) => { w.time = e.target.value; preview(); };
      $$('[data-day]', whenBox).forEach((b) => (b.onclick = () => {
        const d = Number(b.dataset.day);
        w.days = w.days.includes(d) ? w.days.filter((y) => y !== d) : [...w.days, d].sort();
        if (w.days.length !== 1) w.nth = null;
        drawWhen();
      }));
      const nth = $('.s-nth', whenBox);
      if (nth) nth.onchange = () => { w.nth = nth.value ? Number(nth.value) : null; preview(); };
    }
    preview();
  };
  $$('[data-mode]', m.el).forEach((b) => (b.onclick = () => { mode = b.dataset.mode; drawWhen(); }));
  const drawWarn = () => {
    if (!WARNED.has(a.kind)) { warnBox.innerHTML = ''; return; }
    const list = (s.warn_minutes || []).join(', ');
    warnBox.innerHTML = `<label class="field">Warn players this many minutes before</label><input type="text" class="s-warnmin mono" value="${esc(list)}" placeholder="e.g. 30, 10, 5, 1 (empty: no warnings)">
      <label class="field">Warning (optional)</label><input type="text" class="s-warnmsg" maxlength="200" value="${esc(s.warn_message || '')}" placeholder="The server ${esc(verbOf(a.kind))} in {minutes} minutes.">
      <div class="muted small" style="margin-top:4px">${isRust(x) ? 'Said in game chat.' : 'Typed into the console as “say …”.'} {minutes} and {action} are filled in.</div>`;
    $('.s-warnmin', warnBox).oninput = (e) => { s.warn_minutes = e.target.value.split(/[ ,;]+/).map((v) => parseInt(v, 10)).filter((v) => v > 0 && v <= 240).sort((p, q) => q - p); preview(); };
    $('.s-warnmsg', warnBox).oninput = (e) => { s.warn_message = e.target.value; };
  };
  const preview = () => { $('.s-preview', m.el).textContent = `${actionText(a)}: ${whenText(w).replace(/^./, (ch) => ch.toLowerCase())}.`; };
  $('.s-kind', m.el).onchange = (e) => { for (const k of Object.keys(a)) delete a[k]; a.kind = e.target.value; if (a.kind === 'wipe') a.seed = 'keep'; drawOpts(); preview(); };
  drawOpts();
  drawWhen();
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const err = $('.error', m.el);
    if (a.kind === 'command' && !(a.command || '').trim()) { err.textContent = 'Which command?'; return; }
    if (a.kind === 'wipe' && pickMap) {
      const v = pickMap();
      if (v.error) { err.textContent = v.error; return; }
      a.seed = v.seed; a.size = v.size;
    }
    if (mode === 'every' && !(w.every_hours >= 1 && w.every_hours <= 744)) { err.textContent = 'Every 1 to 744 hours.'; return; }
    if (mode === 'time' && !/^\d{2}:\d{2}$/.test(w.time || '')) { err.textContent = 'Which time?'; return; }
    if (!WARNED.has(a.kind)) s.warn_minutes = [];
    try {
      const r = await req(fp, { op: 'save_schedule', schedule: s }, true);
      m.close();
      toast(r.next_unix ? `Saved. Next: ${fmtWhen(r.next_unix)}` : 'Saved');
      await loadSchedules(fp);
      if (c.tab !== 'schedules') toastAction('Schedule saved', 'Show', () => goTab(fp, 'schedules'));
    } catch (e) { err.textContent = String(e); }
  };
}
const verbOf = (k) => ({ restart: 'restarts', stop: 'stops', update: 'updates', wipe: 'wipes' }[k] || 'restarts');

/* ---------------- players ---------------- */
async function loadPlayers(fp, quiet = false) {
  const c = S.conn[fp];
  const id = c.inst;
  const p = ((c.players = c.players || {})[id] = c.players[id] || {});
  if (!instUp(c, id)) { p.err = null; renderPlayers(fp); return; }
  try {
    const [pl, bans] = await Promise.all([req(fp, { op: 'players', instance: id }, true), quiet && p.bans ? Promise.resolve({ bans: p.bans }) : req(fp, { op: 'bans', instance: id }, true)]);
    p.list = pl.players; p.bans = bans.bans; p.err = null; p.at = Date.now();
  } catch (e) { p.err = String(e); }
  if (c.inst === id && c.tab === 'players') renderPlayersList(fp);
}

function renderPlayers(fp, fresh = false) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  const el = c?.root && $('.v-players', c.root);
  if (!el || !x) return;
  el.innerHTML = `<div class="pl-grid">
    <div style="display:flex;flex-direction:column;gap:16px;min-width:0">
      <div class="card"><div class="row"><h3 style="margin:0;flex:1">Online</h3><span class="muted small pl-at"></span><button class="ghost small" data-act="refresh">Refresh</button></div><div class="pl-list" style="margin-top:8px"></div></div>
      <div class="card"><div class="row"><h3 style="margin:0;flex:1">Bans</h3><button class="ghost small" data-act="ban-id">Ban a Steam ID…</button></div><div class="pl-bans" style="margin-top:8px"></div></div>
    </div>
    <div class="card chat-card"><h3>Chat</h3><div class="chat-log"></div></div>
  </div>`;
  const on = (a, f) => ($(`[data-act=${a}]`, el).onclick = f);
  on('refresh', () => loadPlayers(fp));
  on('ban-id', () => playerDialog(fp, id, { steam_id: '', name: '' }, 'ban'));
  renderPlayersList(fp);
  const log = $('.chat-log', el);
  const have = c.chat?.[id];
  if (have) for (const msg of have) appendChat(fp, msg, log);
  else log.innerHTML = '<p class="muted small chat-empty">Messages show up here as they’re sent.</p>';
  if (fresh) {
    if (!have && instUp(c, id)) req(fp, { op: 'chat_history', instance: id }, true).then((r) => { (c.chat = c.chat || {})[id] = r.messages; if (c.inst === id && c.tab === 'players') { log.innerHTML = ''; r.messages.forEach((msg) => appendChat(fp, msg, log)); if (!r.messages.length) log.innerHTML = '<p class="muted small chat-empty">Messages show up here as they’re sent.</p>'; } }).catch(() => {});
    loadPlayers(fp);
  }
}

function appendChat(fp, msg, log = null) {
  const c = S.conn[fp];
  log = log || (c?.root && $('.v-players .chat-log', c.root));
  if (!log) return;
  $('.chat-empty', log)?.remove();
  const near = log.scrollHeight - log.scrollTop - log.clientHeight < 40;
  const d = document.createElement('div');
  d.className = 'chat-msg';
  d.innerHTML = `<span class="muted small mono">${new Date(msg.time_unix * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}</span> ${msg.channel === 1 ? '<span class="pill">team</span> ' : ''}<b></b> <span class="txt"></span>`;
  $('b', d).textContent = msg.name || msg.steam_id || 'Server';
  $('.txt', d).textContent = msg.message;
  log.append(d);
  if (near) log.scrollTop = log.scrollHeight;
}

/** "Updated 5 s ago", kept current while the tab is open. */
function paintPlayersAge(fp) {
  const c = S.conn[fp];
  const at = c?.root && $('.v-players .pl-at', c.root);
  const p = c?.players?.[c.inst];
  if (!at) return;
  const s = p?.at ? Math.round((Date.now() - p.at) / 1000) : null;
  at.textContent = s == null || !instUp(c, c.inst) ? '' : s < 3 ? 'updated just now' : `updated ${fmtDur(s)} ago`;
}

function renderPlayersList(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const el = c?.root && $('.v-players', c.root);
  if (!el || !id) return;
  const p = c.players?.[id] || {};
  const box = $('.pl-list', el), bans = $('.pl-bans', el);
  if (!box) return;
  paintPlayersAge(fp);
  if (!instUp(c, id)) { box.innerHTML = '<p class="muted small" style="margin:0">Start the server to see who’s on it.</p>'; bans.innerHTML = '<p class="muted small" style="margin:0">Bans show while it runs.</p>'; return; }
  if (p.err) { box.innerHTML = `<p class="danger-text small" style="margin:0">${esc(p.err)}</p>`; return; }
  if (!p.list) { box.innerHTML = '<p class="muted small" style="margin:0">Loading…</p>'; return; }
  box.innerHTML = p.list.length ? `<table class="tbl"><thead><tr><th>Name</th><th class="num-c">Ping</th><th class="num-c">On for</th><th></th></tr></thead><tbody>${p.list.map((pl, n) => `<tr data-n="${n}"><td><b></b><div class="muted small mono">${esc(pl.steam_id)}</div></td><td class="num-c mono small">${pl.ping ?? '–'}</td><td class="num-c small">${pl.connected_secs != null ? fmtDur(pl.connected_secs) : '–'}</td><td class="acts"><button class="ghost small" data-p="kick">Kick</button><button class="ghost small danger-text" data-p="ban">Ban</button><button class="ghost small" data-p="role">Role…</button></td></tr>`).join('')}</tbody></table>`
    : '<p class="muted small" style="margin:0">Nobody’s on right now.</p>';
  $$('tr[data-n]', box).forEach((tr) => {
    const pl = p.list[Number(tr.dataset.n)];
    $('b', tr).textContent = pl.name || '(no name)';
    $$('[data-p]', tr).forEach((b) => (b.onclick = () => playerDialog(fp, id, pl, b.dataset.p)));
  });
  const bl = p.bans || [];
  bans.innerHTML = bl.length ? `<table class="tbl"><tbody>${bl.map((k, n) => `<tr data-n="${n}"><td><b></b><div class="muted small mono">${esc(k.steam_id)}</div></td><td class="muted small rs"></td><td class="small muted">${k.expires > 0 ? `until ${esc(fmtStamp(k.expires))}` : 'permanent'}</td><td class="acts"><button class="ghost small" data-u>Unban</button></td></tr>`).join('')}</tbody></table>`
    : '<p class="muted small" style="margin:0">Nobody’s banned.</p>';
  $$('tr[data-n]', bans).forEach((tr) => {
    const k = bl[Number(tr.dataset.n)];
    $('b', tr).textContent = k.name || '(no name)';
    $('.rs', tr).textContent = k.reason || '';
    $('[data-u]', tr).onclick = () => confirmBox(`Unban ${k.name || k.steam_id}?`, 'They can join again.', 'Unban', async () => { await req(fp, { op: 'player_action', instance: id, action: 'unban', steam_id: k.steam_id }); loadPlayers(fp); });
  });
}

function playerDialog(fp, id, pl, what) {
  const name = pl.name || pl.steam_id;
  if (what === 'role') {
    const m = modal(`<h2>${esc(name)}</h2><p class="muted" style="margin-top:0">Owners can use every admin command; moderators most of them. Takes effect when they next join.</p>
      <div class="options"><button class="option" data-r="owner"><b>Make owner</b><span>Full admin.</span></button><button class="option" data-r="moderator"><b>Make moderator</b><span>Admin without the server’s settings.</span></button><button class="option" data-r="remove_owner"><b>Remove owner</b><span></span></button><button class="option" data-r="remove_moderator"><b>Remove moderator</b><span></span></button></div>
      <div class="actions"><button class="btn" data-x>Close</button></div>`);
    $('[data-x]', m.el).onclick = m.close;
    const ask = {
      owner: [`Make ${name} an owner?`, 'Owners can use every admin command, the server’s settings included.', 'Make owner'],
      moderator: [`Make ${name} a moderator?`, 'Moderators can use most admin commands: kick, ban, teleport, spawn items…', 'Make moderator'],
      remove_owner: [`Remove ${name} as owner?`, 'They lose their admin commands.', 'Remove'],
      remove_moderator: [`Remove ${name} as moderator?`, 'They lose their admin commands.', 'Remove'],
    };
    $$('[data-r]', m.el).forEach((b) => (b.onclick = () => {
      const [title, text, yes] = ask[b.dataset.r];
      m.close();
      confirmBox(title, `${text} Takes effect when they next join.`, yes, async () => {
        await req(fp, { op: 'player_action', instance: id, action: b.dataset.r, steam_id: pl.steam_id, name: pl.name || '' });
        toast('Done');
      });
    }));
    return;
  }
  const ban = what === 'ban';
  const m = modal(`<h2>${ban ? 'Ban' : 'Kick'} ${esc(name || 'a player')}</h2>
    ${!pl.steam_id ? '<label class="field">Steam ID</label><input type="text" class="p-id mono" placeholder="7656119…" maxlength="20">' : `<p class="muted mono small" style="margin-top:0">${esc(pl.steam_id)}</p>`}
    <label class="field">Reason (they see it)</label><input type="text" class="p-reason" maxlength="120" placeholder="${ban ? 'e.g. cheating' : 'e.g. AFK'}">
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn ${ban ? 'danger' : 'primary'}" data-y>${ban ? 'Ban' : 'Kick'}</button></div>`);
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const sid = pl.steam_id || $('.p-id', m.el).value.trim();
    if (!/^\d{17}$/.test(sid)) { $('.error', m.el).textContent = 'A Steam ID is 17 digits.'; return; }
    try { await req(fp, { op: 'player_action', instance: id, action: what, steam_id: sid, name: pl.name || '', reason: $('.p-reason', m.el).value.trim() }); m.close(); toast(ban ? `Banned ${name || sid}` : `Kicked ${name}`); setTimeout(() => loadPlayers(fp), 600); } catch (e) { $('.error', m.el).textContent = String(e); }
  };
}

/* ---------------- a device's settings: agent updates, diagnostics ---------------- */
function agentCardsHtml(c) {
  const i = c.info;
  const lu = i.last_update;
  const last = lu ? (lu.rolled_back ? `<p class="danger-text small" style="margin:8px 0 0">The update to ${esc(lu.to)} didn’t start, so the device went back to ${esc(lu.from)} (${ago(lu.at)} ago).</p>`
    : lu.failed ? `<p class="danger-text small" style="margin:8px 0 0">The last update was refused: ${esc(lu.failed.error)} (${ago(lu.failed.at)} ago).</p>`
    : lu.to ? `<p class="muted small" style="margin:8px 0 0">Updated from ${esc(lu.from)} to ${esc(lu.to)} ${ago(lu.at)} ago.</p>` : '') : '';
  if (!has(c, 'agent_update')) return `<div class="card"><h3>Agent updates</h3><p class="muted small" style="margin:0">This agent (${esc(i.version)}) can’t update itself yet, and doesn’t have backups, schedules, alerts or the Players tab. Reinstall it once with the newest install.sh; after that it updates from here.</p></div>`;
  return `<div class="card agent-card"><h3>Agent updates</h3>
      <div class="row"><span>Version <b>${esc(i.version)}</b></span><span class="spacer"></span><button class="btn" data-act="au-check">Check for updates</button></div>
      ${last}<div class="au-result"></div>
    </div>
    <div class="card"><h3>Diagnostics</h3><div class="row"><button class="btn" data-act="diag">Save a diagnostics file…</button><span class="muted small">For a bug report. Passwords and webhook addresses are left out.</span></div></div>`;
}

function wireAgentCards(fp, el) {
  const c = S.conn[fp];
  const on = (a, f) => { const b = $(`[data-act=${a}]`, el); if (b) b.onclick = f; };
  on('diag', async (e) => {
    e.target.disabled = true;
    try {
      const d = await req(fp, { op: 'diagnostics' });
      const day = new Date().toISOString().slice(0, 10);
      const saved = await invoke('save_text_as', { title: 'Save diagnostics', name: `satellite-${c.info.name.replace(/[^A-Za-z0-9-]+/g, '-')}-${day}.json`, text: JSON.stringify(d, null, 2), extension: 'json' });
      if (saved) toastAction(`Saved ${saved.split(/[\\/]/).pop()}`, 'Show in folder', () => invoke('reveal', { path: saved }).catch(() => {}));
    } catch (_) {}
    e.target.disabled = false;
  });
  on('au-check', async (e) => {
    const box = $('.au-result', el);
    e.target.disabled = true;
    box.innerHTML = '<p class="muted small" style="margin:10px 0 0">Asking GitHub…</p>';
    const repo = (S.settings.updateRepo || '').trim();
    let r = null, deviceErr = null;
    try { r = await req(fp, { op: 'agent_update_check', repo }, true); } catch (err) { deviceErr = String(err); }
    // the device can't reach GitHub: this PC asks instead, and can send the build itself
    let viaPc = false;
    if (!r) {
      const pcRepo = repo || S.managerRepo || '';
      try {
        const rel = await invoke('latest_release', { repo: pcRepo });
        const cur = c.info.version;
        r = { repo: pcRepo, current: cur, latest: rel.latest, tag: rel.tag, newer: verGt(rel.latest, cur), has_build: rel.assets.includes(`satellite-agent-${archOf(c.info.arch)}`), notes: rel.notes || '', url: rel.url, ready: null };
        viaPc = true;
      } catch (err) {
        if (/which GitHub repository/.test(deviceErr) && /which GitHub repository/.test(String(err))) {
          box.innerHTML = '<p class="small" style="margin:10px 0 0">Which GitHub repository do the releases come from? Set it (owner/name) in this app’s Settings → Updates.</p>';
          e.target.disabled = false;
          return;
        }
        box.innerHTML = `<p class="danger-text small" style="margin:10px 0 0">${esc(deviceErr)}</p><p class="muted small" style="margin:4px 0 0">This PC couldn’t check either: ${esc(String(err))}.</p>`;
        e.target.disabled = false;
        return;
      }
    }
    e.target.disabled = false;
    const notes = (r.notes || '').trim();
    box.innerHTML = `<div class="note" style="margin-top:12px">
      ${r.newer ? `<div><b>Version ${esc(r.latest)} is out.</b> <span class="muted">This device has ${esc(r.current)}.</span></div>` : `<div>Up to date: ${esc(r.current)} is the newest release${r.latest ? ` (${esc(r.latest)})` : ''}.</div>`}
      ${r.newer && notes ? `<pre class="au-notes">${esc(notes.slice(0, 1500))}${notes.length > 1500 ? '\n…' : ''}</pre>` : ''}
      ${r.ready ? `<p class="small" style="margin:8px 0 0"><span class="danger-text">This device can’t install updates yet:</span> ${esc(r.ready)}</p>` : ''}
      ${r.newer && !r.has_build ? `<p class="small" style="margin:8px 0 0">The release has no build for ${esc(archOf(c.info.arch))}.</p>` : ''}
      ${r.newer && r.has_build && !r.ready ? `<div class="row" style="margin-top:12px">${viaPc ? '' : '<button class="btn primary" data-act="au-dl">Update</button>'}<button class="btn ${viaPc ? 'primary' : ''}" data-act="au-push">${viaPc ? 'Send the update from this PC' : 'Send it from this PC instead'}</button></div>
        <p class="muted small" style="margin:8px 0 0">${viaPc ? 'The device can’t reach GitHub, so this PC downloads it and sends it. ' : 'The device downloads it from GitHub. '}The agent restarts: running servers save and stop, and the ones that start with the device come back.</p>` : ''}
      ${r.url ? `<div class="muted small" style="margin-top:8px">${esc(r.url)}</div>` : ''}
    </div>`;
    const dl = $('[data-act=au-dl]', box), push = $('[data-act=au-push]', box);
    if (dl) dl.onclick = () => agentUpdate(fp, r, false);
    if (push) push.onclick = () => agentUpdate(fp, r, true);
  });
}
const archOf = (a) => (/^(aarch64|arm64)/i.test(a || '') ? 'aarch64' : 'x86_64');
function verGt(a, b) {
  const p = (v) => String(v || '').replace(/^v/, '').split(/[.+-]/).slice(0, 3).map((n) => parseInt(n, 10) || 0);
  const [x, y] = [p(a), p(b)];
  for (let i = 0; i < 3; i++) if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
  return false;
}

/* ---------------- updates of the app itself (its Settings → Updates) ---------------- */
/**
 * { checking, rel: the newest release, get: the release being downloaded, frac: how much of it is, ready: the version
 * that's downloaded, err }
 */
S.appUpd = {};
/** Whether a release has an Apogee.exe that installs from here. */
const hasSignedApp = (rel) => ['Apogee.exe', 'Apogee.exe.sig'].every((n) => rel.assets.includes(n));

function renderAppUpdate(box = $('.app-upd')) {
  if (!box) return;
  const u = S.appUpd, rel = u.rel;
  $$('[data-app-check], [data-app-older]', box.closest('.card')).forEach((b) => (b.disabled = !!u.checking || u.frac != null));
  const p = (cls, text) => `<p class="${cls} small" style="margin:0 0 12px">${text}</p>`;
  const note = (html) => `<div class="note" style="margin-bottom:12px">${html}</div>`;
  const notes = (rel?.notes || '').trim();
  if (u.checking) box.innerHTML = p('muted', 'Asking GitHub…');
  else if (u.ready) {
    box.innerHTML = note(`<div><b>Version ${esc(u.ready)} is downloaded, and its signature is good.</b></div>
      <div class="row" style="margin-top:12px"><button class="btn primary" data-app-restart>Restart now</button><span class="muted small">Installs it.</span></div>`);
  } else if (u.frac != null) {
    box.innerHTML = note(`<div>Downloading version ${esc(u.get.latest)}…</div><div class="progress" style="margin-top:8px"><i style="width:${u.frac * 100}%"></i></div>`);
  } else {
    box.innerHTML = (u.err ? p('danger-text', esc(u.err)) : '') + (!rel ? '' : !verGt(rel.latest, S.version) ? note(`Up to date: ${esc(S.version)} is the newest release${rel.latest && rel.latest !== S.version ? ` (${esc(rel.latest)} is on GitHub)` : ''}.`)
      : note(`<div><b>Version ${esc(rel.latest)} is out.</b> <span class="muted">This is ${esc(S.version)}.</span></div>
        ${notes ? `<pre class="au-notes">${esc(notes.slice(0, 1500))}${notes.length > 1500 ? '\n…' : ''}</pre>` : ''}
        ${hasSignedApp(rel) ? `<div class="row" style="margin-top:12px"><button class="btn primary" data-app-get>Update and restart</button></div>
          <p class="muted small" style="margin:8px 0 0">Game servers keep running. Devices ask for their password again.</p>`
          : '<p class="small" style="margin:8px 0 0">The release has no signed Apogee.exe, so it can’t be installed from here: download it from the release’s page.</p>'}
        ${rel.url ? `<div class="muted small" style="margin-top:8px">${esc(rel.url)}</div>` : ''}`));
  }
  const get = $('[data-app-get]', box), go = $('[data-app-restart]', box);
  if (get) get.onclick = () => downloadAppVersion(rel);
  if (go) go.onclick = restartForUpdate;
}

const releaseRepo = () => (S.settings.updateRepo || '').trim() || S.managerRepo || '';

async function checkAppUpdate() {
  S.appUpd = { checking: true };
  renderAppUpdate();
  try { S.appUpd = { rel: await invoke('latest_release', { repo: releaseRepo() }) }; } catch (e) { S.appUpd = { err: `Couldn’t check: ${e}` }; }
  renderAppUpdate();
}

/** Downloads a release of the app (`back`: an earlier one) and restarts into it. */
async function downloadAppVersion(get, back = false) {
  const u = S.appUpd;
  const job = `app-${Date.now()}`;
  Object.assign(u, { get, frac: 0, ready: null, err: null });
  renderAppUpdate();
  const un = await T.event.listen('fetch-progress', ({ payload: p }) => {
    if (p.job !== job || !p.total) return;
    u.frac = p.done / p.total;
    const bar = $('.app-upd .progress > i');
    if (bar) bar.style.width = `${u.frac * 100}%`;
  });
  try { u.ready = await invoke('app_update_download', { repo: releaseRepo(), tag: get.tag, back, job }); } catch (e) { u.err = `Version ${get.latest} wasn’t installed: ${e}`; }
  un();
  u.frac = null;
  renderAppUpdate();
  if (!u.ready) { if (S.page !== 'settings') toast(u.err, true); return; }
  // gone on to something else meanwhile: nothing closes under the user's hands
  if (S.page === 'settings') restartForUpdate();
  else toastAction(`Apogee ${u.ready} is ready to install`, 'Restart now', restartForUpdate);
}

/** The earlier releases that can be gone back to, to choose one. */
async function olderVersionsDialog() {
  const m = modal(`<h2>Go back to an earlier version</h2><div class="ov-body"><p class="muted">Asking GitHub…</p></div><div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y disabled>Go back and restart</button></div>`);
  $('[data-x]', m.el).onclick = m.close;
  const body = $('.ov-body', m.el);
  let list;
  try {
    list = (await invoke('list_releases', { repo: releaseRepo() })).filter((r) => verGt(S.version, r.latest) && !verGt(S.oldest, r.latest) && hasSignedApp(r)).sort((a, b) => (verGt(b.latest, a.latest) ? 1 : -1));
  } catch (e) { body.innerHTML = `<p class="danger-text">Couldn’t list the releases: ${esc(String(e))}</p>`; return; }
  if (!list.length) { body.innerHTML = `<p class="muted">There’s no earlier version to go back to. This is ${esc(S.version)}, and ${esc(S.oldest)} is the oldest possible.</p>`; return; }
  body.innerHTML = `<p class="muted" style="margin-top:0">This is ${esc(S.version)}. Your devices, settings and themes stay. The agents on your devices keep their version.</p>
    <label class="field">Version</label>
    <select class="ov-pick">${list.map((r, i) => `<option value="${i}">${esc(r.latest)}${r.published ? ` · ${new Date(r.published).toLocaleDateString()}` : ''}</option>`).join('')}</select>
    <pre class="au-notes"></pre>`;
  const pick = $('.ov-pick', body), notes = $('.au-notes', body);
  pick.onchange = () => { const t = (list[pick.value].notes || '').trim(); notes.textContent = t.length > 1500 ? `${t.slice(0, 1500)}\n…` : t; notes.hidden = !t; };
  pick.onchange();
  const go = $('[data-y]', m.el);
  go.disabled = false;
  go.onclick = () => { m.close(); downloadAppVersion(list[pick.value], true); };
}

/** What a restart of the app would lose or cut off. */
function restartLosses() {
  const g = guardActive();
  return [
    ...Object.keys(S.conn).flatMap((fp) => unsavedEditors(fp).map((ed) => `${ed.name} (not saved)`)),
    ...(g ? [`${g.what} (not saved)`] : []),
    ...(TE ? ['the theme you’re editing'] : []),
    ...Object.values(S.tasks || {}).filter((t) => t.state === 'running').map((t) => `Installing ${t.name}`),
    ...Object.values(S.activity).map((a) => a.label),
  ];
}

async function restartForUpdate() {
  const lost = restartLosses();
  if (lost.length && (await choose('Restart now?', `Restarting Apogee loses or cuts off: ${lost.join('; ')}.`, [['x', 'Not now'], ['go', 'Restart anyway', true]])) !== 'go') return;
  await saveSettingsNow();
  try { await invoke('app_update_restart'); } catch (e) {
    S.appUpd = { rel: S.appUpd.rel, err: `Version ${S.appUpd.ready} wasn’t installed: ${e}` };
    renderAppUpdate();
    if (S.page !== 'settings') toast(S.appUpd.err, true);
  }
}

/** At start: says how the change of version went that this start is part of. (The other version waits for this call.) */
async function appUpdateNews() {
  let n = null;
  try { n = await invoke('window_up'); } catch (_) {}
  if (n?.updated_from) toast(verGt(n.updated_from, S.version) ? `Apogee went back from ${n.updated_from} to ${S.version}` : `Apogee was updated from ${n.updated_from} to ${S.version}`);
  if (n?.failed) {
    S.appUpd = { err: `The other version didn’t start (${n.failed}), so this is ${S.version} again.` };
    toast(S.appUpd.err, true);
  }
}

/** Installs a release on the device: downloaded by the device, or by this PC and sent. Then reconnects. */
async function agentUpdate(fp, r, fromPc) {
  const c = S.conn[fp];
  const old = c.info.version;
  const name = c.info.name;
  const key = `${fp}:job-agent`;
  const a = { label: `Updating the agent on ${name}`, frac: null, line: '' };
  activitySet(key, a);
  try {
    if (fromPc) {
      const job = `fetch-${Date.now()}`;
      a.line = 'Downloading from GitHub to this PC';
      const un = await T.event.listen('fetch-progress', ({ payload: p }) => { if (p.job === job && p.total) { a.frac = p.done / p.total * 0.5; renderActivitySoon(); } });
      let got;
      try { got = await invoke('fetch_agent_build', { repo: r.repo, tag: r.tag, arch: c.info.arch, job }); } finally { un(); }
      a.line = 'Sending it to the device';
      const remote = `${(c.rootDir || '').replace(/\/+$/, '')}/.satellite-agent-update`;
      const up = `u${Date.now()}`;
      c.uploads[up] = ({ sent, total }) => { a.frac = 0.5 + (sent / total) * 0.5; renderActivitySoon(); };
      try { await invoke('upload_file', { fingerprint: fp, local: got.path, remote, upload: up }); } finally { delete c.uploads[up]; }
      a.line = 'Checking the signature';
      await req(fp, { op: 'agent_update_install', path: remote, signature: got.signature }, true);
    } else {
      const { job } = await req(fp, { op: 'agent_update_download', repo: r.repo || '', tag: r.tag }, true);
      await new Promise((resolve, reject) => {
        followJob(c, job, (e) => {
          if (e.progress != null) a.frac = e.progress;
          if (e.line) a.line = e.line;
          renderActivitySoon();
          if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
        });
      });
    }
  } catch (e) {
    activityDone(key);
    toast(`The update didn’t install: ${e}`, true);
    return;
  }
  activityDone(key);
  await reconnectAfterUpdate(fp, old);
}

/** The agent restarts with the new version: wait for it and connect again. */
async function reconnectAfterUpdate(fp, old) {
  const name = S.conn[fp]?.info.name || '';
  S.restarting[fp] = 'update';
  invoke('disconnect', { fingerprint: fp }).catch(() => {});
  dropJobsOf(fp);
  delete S.conn[fp];
  renderMain();
  renderSidebar();
  const pw = S.pw[fp];
  const started = Date.now() / 1000;
  await sleep(3000);
  for (let i = 0; i < 60; i++) {
    try {
      const info = await invoke('connect', { fingerprint: fp, password: pw });
      const lu = info.last_update || {};
      const failed = lu.failed && lu.failed.at >= started - 5;
      // still the old agent: the update may not have been applied yet
      if (info.version === old && !failed && !(lu.rolled_back && lu.at >= started - 5) && i < 20) { await invoke('disconnect', { fingerprint: fp }).catch(() => {}); await sleep(2000); continue; }
      S.conn[fp] = newConn(info);
      delete S.restarting[fp];
      await loadStatus(fp);
      await refreshDevices();
      manageConnected(fp);
      if (info.version !== old) toast(`${info.name} runs agent ${info.version} now`);
      else if (failed) toast(`The update was refused: ${lu.failed.error}`, true);
      else if (lu.rolled_back) toast(`The new agent didn’t start, so ${info.name} went back to ${info.version}`, true);
      else toast(`${info.name} is still on ${info.version}: the update didn’t install. Diagnostics (in Settings) has the details.`, true);
      renderMain();
      renderSidebar();
      return;
    } catch (_) {
      await sleep(2000);
    }
  }
  delete S.restarting[fp];
  toast(`${name} didn’t come back yet: connect again in a moment.`, true);
  renderMain();
  renderSidebar();
}
