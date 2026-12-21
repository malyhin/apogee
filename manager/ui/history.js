/* History kept on the device: chart ranges beyond the live view, each instance's console logs, and how long the
   device keeps both (its Settings tab). The device records a minute's averages at a time (agent: history.rs). */

const RANGES = [
  ['live', 'Live', 0],
  ['1h', '1 h', 3600],
  ['6h', '6 h', 6 * 3600],
  ['1d', '24 h', 86400],
  ['7d', '7 days', 7 * 86400],
  ['30d', '30 days', 30 * 86400],
  ['90d', '90 days', 90 * 86400],
];
const KEEP_CHOICES = [[0, 'Off'], [1, '1 day'], [3, '3 days'], [7, '1 week'], [14, '2 weeks'], [30, '1 month'], [90, '3 months']];
const keepLabel = (d) => (KEEP_CHOICES.find(([k]) => k === d) || [0, `${d} days`])[1];

/** The device's history settings ({stats_days, console_days, …}), asked once per connection. */
async function historySettings(fp, fresh = false) {
  const c = S.conn[fp];
  if (!c) return null;
  if (!c.histSettings || fresh) {
    try { c.histSettings = await req(fp, { op: 'get_history_settings' }, true); } catch (_) { c.histSettings = { stats_days: 0, console_days: 0, choices: [] }; }
  }
  return c.histSettings;
}

/** The ranges a chart offers: live always, the rest as far back as the device keeps stats. */
function rangesFor(c) {
  const days = c.histSettings?.stats_days ?? 0;
  return RANGES.filter(([, , secs]) => !secs || (days > 0 && secs <= Math.max(days, 1) * 86400));
}

/** A row of range buttons for a chart card. */
function rangeButtons(c, current) {
  const rs = rangesFor(c);
  if (rs.length < 2) return '';
  return `<span class="seg range-seg" role="tablist" aria-label="Time span">${rs.map(([k, l]) => `<button role="tab" data-range="${k}" class="${k === current ? 'on' : ''}" aria-selected="${k === current}">${l}</button>`).join('')}</span>`;
}

/** The text under a chart: how far back it goes. */
function rangeFoot(range) {
  if (range === 'live') {
    const mins = S.settings.historyMinutes;
    return `${mins >= 60 ? `${mins / 60} h` : `${mins} min`} ago`;
  }
  return `${(RANGES.find(([k]) => k === range) || [])[1]} ago`;
}

/**
 * Stats history for a chart: { cpu, mem, temp, rx, tx, instance: {cpu, mem, fps, players} }, one value per
 * bucket (null: nothing recorded). Fetched again after a minute (the device writes a line a minute).
 * Calls `then` once fresh data arrives, so the chart can redraw.
 */
function historyData(fp, inst, range, then) {
  const c = S.conn[fp];
  if (!c || range === 'live') return null;
  c.histCache = c.histCache || {};
  const key = `${inst || ''}|${range}`;
  const hit = c.histCache[key];
  const stale = !hit || Date.now() - hit.at > 60000;
  if (stale && !hit?.loading) {
    const secs = (RANGES.find(([k]) => k === range) || [])[2] || 3600;
    const to = Math.floor(Date.now() / 1000);
    c.histCache[key] = { ...(hit || {}), loading: true };
    req(fp, { op: 'stats_history', from: to - secs, to, instance: inst || '', points: 300 }, true)
      .then((d) => { c.histCache[key] = { at: Date.now(), data: d }; then?.(); })
      .catch(() => { c.histCache[key] = { at: Date.now(), data: null, failed: true }; then?.(); });
  }
  return c.histCache[key]?.data || null;
}

/* ---------------- console logs ---------------- */
const dayLabel = (d) => {
  const today = new Date();
  const iso = (t) => `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, '0')}-${String(t.getDate()).padStart(2, '0')}`;
  if (d === iso(today)) return 'Today';
  if (d === iso(new Date(today.getTime() - 86400000))) return 'Yesterday';
  const [y, m, dd] = d.split('-').map(Number);
  return new Date(y, m - 1, dd).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short', year: y === today.getFullYear() ? undefined : 'numeric' });
};

/** Switches an instance's console tab between its live console and its saved logs. */
function setConsoleMode(fp, mode) {
  const c = S.conn[fp];
  const id = c?.inst;
  if (!id) return;
  c.consoleMode = c.consoleMode || {};
  c.consoleMode[id] = mode;
  applyConsoleMode(fp);
  if (mode === 'logs') openLogs(fp, id);
  else c.consoles[id]?.term?.focus();
}

function applyConsoleMode(fp) {
  const c = S.conn[fp];
  if (!c?.root) return;
  const mode = c.consoleMode?.[c.inst] || 'live';
  const view = $('[data-view=console]', c.root);
  $('.console-stack', view).hidden = mode !== 'live';
  $('.logs-view', view).hidden = mode !== 'logs';
  $('.t-note', view).hidden = mode !== 'live';
  $$('[data-cmode]', view).forEach((b) => { b.classList.toggle('on', b.dataset.cmode === mode); b.setAttribute('aria-selected', String(b.dataset.cmode === mode)); });
  if (mode === 'live') window.dispatchEvent(new Event('resize'));
}

/** The logs view for an instance: its days, the newest open. */
async function openLogs(fp, id) {
  const c = S.conn[fp];
  const view = $('[data-view=console] .logs-view', c.root);
  const lg = (c.logs = c.logs || {});
  const st = (lg[id] = lg[id] || { day: null });
  view.dataset.inst = id;
  view.innerHTML = `<div class="logs-side">
      <input type="search" class="logs-q" placeholder="Search every day" aria-label="Search the logs">
      <div class="logs-days"><div class="muted small" style="padding:8px">Loading…</div></div>
      <div class="muted small logs-keep"></div>
    </div>
    <div class="logs-main"><div class="logs-head"><b class="logs-title"></b><span class="spacer"></span>
      <button class="ghost small" data-lact="refresh" title="Read again">Refresh</button>
      <button class="ghost small" data-lact="download">Save as…</button></div>
      <div class="logs-body"></div></div>`;
  const q = $('.logs-q', view);
  q.onkeydown = (e) => { if (e.key === 'Enter') searchLogs(fp, id, q.value); if (e.key === 'Escape') { q.value = ''; showLogDay(fp, id, st.day); } };
  $('[data-lact=refresh]', view).onclick = () => (st.searching ? searchLogs(fp, id, q.value) : showLogDay(fp, id, st.day));
  $('[data-lact=download]', view).onclick = () => downloadLogDay(fp, id, st.day);
  let r;
  try { r = await req(fp, { op: 'list_logs', instance: id }, true); } catch (e) { $('.logs-days', view).innerHTML = `<div class="error small" style="padding:8px">${esc(String(e))}</div>`; return; }
  if (view.dataset.inst !== id) return;
  st.days = r.days;
  $('.logs-keep', view).innerHTML = r.keep_days ? `Kept for ${esc(keepLabel(r.keep_days).toLowerCase())}. Change it in the device’s Settings.` : 'Console logs are off on this device. Turn them on in its Settings.';
  const list = $('.logs-days', view);
  list.innerHTML = r.days.length
    ? r.days.map((d) => `<button class="logs-day" data-day="${esc(d.day)}"><span>${esc(dayLabel(d.day))}</span><span class="muted mono small">${fmtBytes(d.bytes)}</span></button>`).join('')
    : '<div class="muted small" style="padding:8px">Nothing kept yet: the log starts with the server’s next output.</div>';
  $$('.logs-day', list).forEach((b) => (b.onclick = () => showLogDay(fp, id, b.dataset.day)));
  const day = st.day && r.days.some((d) => d.day === st.day) ? st.day : r.days[0]?.day;
  if (day) showLogDay(fp, id, day);
  else { $('.logs-title', view).textContent = ''; $('.logs-body', view).innerHTML = ''; }
}

/** Shows a day: its last part first, with a button to read further back. */
async function showLogDay(fp, id, day) {
  const c = S.conn[fp];
  const view = $('[data-view=console] .logs-view', c.root);
  const st = c.logs[id];
  st.day = day;
  st.searching = false;
  if (!day) return;
  $$('.logs-day', view).forEach((b) => b.classList.toggle('on', b.dataset.day === day));
  $('.logs-title', view).textContent = dayLabel(day) === day ? day : `${dayLabel(day)} · ${day}`;
  const body = $('.logs-body', view);
  body.innerHTML = '<div class="logs-earlier" hidden><button class="btn small">Load earlier</button><span class="muted small"></span></div><pre class="logs-text"></pre>';
  const pre = $('.logs-text', body);
  const earlier = $('.logs-earlier', body);
  let start = null;
  const load = async (first) => {
    let r;
    try { r = await req(fp, { op: 'read_log', instance: id, day, before: first ? null : start, max: 512 * 1024 }, true); } catch (e) { pre.textContent = String(e); return; }
    if (st.day !== day || !document.body.contains(pre)) return;
    start = r.start;
    if (first) {
      pre.textContent = r.text || '(empty)';
      pre.scrollTop = pre.scrollHeight;
    } else {
      // keep the reader's place while text arrives above
      const h = pre.scrollHeight;
      pre.prepend(document.createTextNode(r.text));
      pre.scrollTop += pre.scrollHeight - h;
    }
    earlier.hidden = start <= 0;
    $('span', earlier).textContent = start > 0 ? `${fmtBytes(start)} earlier in this day` : '';
  };
  $('button', earlier).onclick = () => load(false);
  await load(true);
}

async function searchLogs(fp, id, query) {
  const c = S.conn[fp];
  const view = $('[data-view=console] .logs-view', c.root);
  const st = c.logs[id];
  if (!query.trim()) return showLogDay(fp, id, st.day);
  st.searching = true;
  $$('.logs-day', view).forEach((b) => b.classList.remove('on'));
  $('.logs-title', view).textContent = `“${query}”`;
  const body = $('.logs-body', view);
  body.innerHTML = '<div class="muted small" style="padding:12px">Searching…</div>';
  let r;
  try { r = await req(fp, { op: 'search_logs', instance: id, query, max: 300 }, true); } catch (e) { body.innerHTML = `<div class="error small" style="padding:12px">${esc(String(e))}</div>`; return; }
  const q = query.trim().toLowerCase();
  const mark = (line) => {
    const i = line.toLowerCase().indexOf(q);
    return i < 0 ? esc(line) : `${esc(line.slice(0, i))}<mark>${esc(line.slice(i, i + q.length))}</mark>${esc(line.slice(i + q.length))}`;
  };
  body.innerHTML = r.matches.length
    ? `<div class="logs-hits">${r.matches.map((m) => `<button class="logs-hit" data-day="${esc(m.day)}"><span class="muted small">${esc(dayLabel(m.day))}</span><span class="mono">${mark(m.line)}</span></button>`).join('')}</div>${r.truncated ? '<div class="muted small" style="padding:8px 12px">Showing the newest 300. Search for something more exact to see others.</div>' : ''}`
    : '<div class="muted small" style="padding:12px">Nothing found.</div>';
  $$('.logs-hit', body).forEach((b) => (b.onclick = () => showLogDay(fp, id, b.dataset.day)));
}

/** Saves a whole day to a file on this PC, read in parts from the end. */
async function downloadLogDay(fp, id, day) {
  if (!day) return;
  const parts = [];
  let before = null;
  try {
    toast('Reading the log…');
    for (;;) {
      const r = await req(fp, { op: 'read_log', instance: id, day, before, max: 4 * 1024 * 1024 }, true);
      parts.unshift(r.text);
      if (r.start <= 0) break;
      before = r.start;
    }
    const name = `${id}-${day}.log`;
    const saved = await invoke('save_text_as', { title: 'Save the log', name, text: parts.join(''), extension: 'log' });
    if (saved) toastAction(`Saved ${name}`, 'Show', () => invoke('reveal', { path: saved }));
  } catch (e) {
    toast(String(e), true);
  }
}

/* ---------------- how long the device keeps things (device Settings) ---------------- */
/**
 * The History card of a device's Settings. Changes wait for the page's save bar: `onChange` is called after each,
 * and card.hist = { dirty(), save() } (save asks first before deleting kept history).
 */
async function renderHistoryCard(fp, card, onChange = null) {
  const s = await historySettings(fp, true);
  if (!s || !document.body.contains(card)) return;
  const sel = (cls, v) => `<select class="${cls}">${KEEP_CHOICES.map(([k, l]) => `<option value="${k}" ${k === v ? 'selected' : ''}>${l}</option>`).join('')}</select>`;
  card.innerHTML = `<h3>History on this device</h3>
    <div class="set-row"><div><div>Stats</div><div class="muted small">CPU, memory, temperature and network, and each instance’s FPS, players, CPU and memory: a minute’s averages at a time. Charts can go back this far.</div></div><div class="set-ctl">${sel('h-stats', s.stats_days)}</div></div>
    <div class="set-row"><div><div>Console logs</div><div class="muted small">Everything each instance’s console shows, one file a day, to read and search in its Console tab.</div></div><div class="set-ctl">${sel('h-console', s.console_days)}</div></div>
    <div class="muted small">Using ${fmtBytes(s.stats_bytes)} for stats and ${fmtBytes(s.console_bytes)} for console logs. Older days are deleted every hour.</div>`;
  const want = { stats_days: s.stats_days, console_days: s.console_days };
  const what = { stats_days: 'stats', console_days: 'console logs' };
  card.hist = {
    dirty: () => document.body.contains(card) && (want.stats_days !== s.stats_days || want.console_days !== s.console_days),
    save: async () => {
      const less = Object.keys(want).filter((k) => want[k] < s[k]);
      if (less.length) {
        const off = less.every((k) => want[k] === 0);
        const names = less.map((k) => what[k]).join(' and ');
        const ok = await choose(off ? `Turn ${names} off?` : `Keep less ${names}?`, off ? 'What’s kept on the device is deleted now.' : `Older ${names} on the device ${less.length > 1 ? 'are' : 'is'} deleted now.`, [['x', 'Cancel'], ['go', off ? 'Turn off' : 'Keep less', 'danger']]);
        if (ok !== 'go') return false;
      }
      const r = await req(fp, { op: 'set_history_settings', ...want });
      S.conn[fp].histSettings = r;
      S.conn[fp].histCache = {};
      return true;
    },
  };
  $('.h-stats', card).onchange = (e) => { want.stats_days = Number(e.target.value); onChange?.(); };
  $('.h-console', card).onchange = (e) => { want.console_days = Number(e.target.value); onChange?.(); };
}

/* ---------------- an instance's limits (instance Settings) ---------------- */
/** The Limits card's HTML for an instance. */
function limitsCardHtml(c, x) {
  const sup = c.limitsSupport || { memory: false, cpu: false, why: 'This device’s agent is older: update it for limits.' };
  const memGb = Math.max(0.25, Math.round(((c.memTotal || 0) / 2 ** 30) * 4) / 4);
  const threads = c.threads || c.stats?.system?.cpu_cores?.length || 1;
  const l = x.limits || { memory_mb: 0, cpu_percent: 0 };
  const memVal = l.memory_mb ? Math.round((l.memory_mb / 1024) * 100) / 100 : Math.min(memGb, Math.max(1, Math.round(memGb / 2)));
  const cpuVal = l.cpu_percent ? l.cpu_percent / 100 : Math.max(0.5, Math.min(threads, Math.round(threads / 2)));
  return `<div class="card limits-card">
    <h3>Limits</h3>
    <p class="muted small" style="margin:0 0 8px">How much of the device this instance may use, so one server can’t starve the others. They apply at the next start.</p>
    <div class="lim-row ${sup.memory ? '' : 'off'}">
      <label class="switch"><input type="checkbox" class="l-mem-on" ${l.memory_mb ? 'checked' : ''} ${sup.memory ? '' : 'disabled'}> Memory</label>
      <input type="number" class="l-mem mono" min="0.25" max="${memGb}" step="0.25" value="${memVal}" ${sup.memory && l.memory_mb ? '' : 'disabled'} aria-label="Memory limit in GB">
      <span class="muted small">GB of ${memGb} GB</span>
    </div>
    <div class="lim-row ${sup.cpu ? '' : 'off'}">
      <label class="switch"><input type="checkbox" class="l-cpu-on" ${l.cpu_percent ? 'checked' : ''} ${sup.cpu ? '' : 'disabled'}> CPU</label>
      <input type="range" class="l-cpu" min="0.5" max="${threads}" step="0.5" value="${cpuVal}" ${sup.cpu && l.cpu_percent ? '' : 'disabled'} aria-label="CPU limit in threads">
      <span class="muted small l-cpu-val"></span>
    </div>
    <p class="muted small" style="margin:8px 0 0">Past the memory limit, the device swaps the server’s memory out, and stops the server if that isn’t enough (restart after a crash brings it back). The CPU limit slows it down instead.</p>
    ${sup.why ? `<p class="small lim-why">${esc(sup.why)}</p>` : ''}
  </div>`;
}

/** Wires the Limits card; returns a function giving the limits as set. */
function limitsCardWire(el, c, onChange) {
  const threads = c.threads || 1;
  const memOn = $('.l-mem-on', el), mem = $('.l-mem', el), cpuOn = $('.l-cpu-on', el), cpu = $('.l-cpu', el);
  const label = () => {
    const t = Number(cpu.value);
    $('.l-cpu-val', el).textContent = `${t} of ${threads} thread${threads === 1 ? '' : 's'}`;
  };
  label();
  memOn.onchange = () => { mem.disabled = !memOn.checked; onChange(); };
  cpuOn.onchange = () => { cpu.disabled = !cpuOn.checked; label(); onChange(); };
  cpu.oninput = () => { label(); onChange(); };
  mem.oninput = onChange;
  return () => ({
    memory_mb: memOn.checked ? Math.round(Number(mem.value) * 1024) : 0,
    cpu_percent: cpuOn.checked ? Math.round(Number(cpu.value) * 100) : 0,
  });
}

/** "4 GB · 2 threads", or null with no limits. */
function limitsText(l) {
  if (!l || (!l.memory_mb && !l.cpu_percent)) return null;
  const parts = [];
  if (l.memory_mb) parts.push(`${Math.round((l.memory_mb / 1024) * 100) / 100} GB`);
  if (l.cpu_percent) parts.push(`${l.cpu_percent / 100} thread${l.cpu_percent === 100 ? '' : 's'}`);
  return parts.join(' · ');
}
