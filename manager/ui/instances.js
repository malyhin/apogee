/* Instances: game types, an instance's settings, and making, copying and moving instances.
   An instance is one game server on a device: its own folder, command, ports and console. */

/** Game types the manager knows. The device checks the same rules (crates/agent/src/games.rs). */
const RUST_PORTS = [
  { name: 'game', proto: 'udp', port: 28015 },
  { name: 'rcon', proto: 'tcp', port: 28016 },
  { name: 'query', proto: 'udp', port: 28017 },
  { name: 'app', proto: 'tcp', port: 28082 },
];
const GAMES = {
  'rust-ferrite': { label: 'Rust (Ferrite)', arch: 'aarch64', archLabel: 'ARM64', ports: RUST_PORTS, fixedPorts: true, install: 'package', command: './start.sh', ready: 'Server startup complete', help: 'Rust on ARM, from the Ferrite package made by build.sh on your PC.' },
  rust: { label: 'Rust', arch: 'x86_64', archLabel: 'x86-64', ports: RUST_PORTS, fixedPorts: true, install: 'steam', command: './start.sh', ready: 'Server startup complete', help: 'The official Rust server, downloaded from Steam (about 10 GB).' },
  custom: { label: 'Another program', arch: null, ports: [{ name: 'game', proto: 'udp', port: 27015 }], fixedPorts: false, install: null, command: '', ready: '', help: 'Any server started with a command.' },
};
const gameLabel = (g) => GAMES[g]?.label || g || 'Server';
const archName = (a) => (/^(aarch64|arm)/i.test(a || '') ? 'ARM64' : /x86_64|amd64/i.test(a || '') ? 'x86-64' : a || '?');
/** Games this device can run. */
const gamesFor = (arch) => Object.entries(GAMES).filter(([, g]) => !g.arch || g.arch === arch);
const slugify = (s) => (s || '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40) || 'server';
const parentDir = (p) => p.replace(/\/+$/, '').replace(/\/[^/]*$/, '') || '/';
const splitCommand = (cmd) => (cmd.match(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g) || []).map((x) => x.replace(/^["']|["']$/g, ''));
const joinCommand = (parts) => (parts || []).map((p) => (/\s/.test(p) ? `"${p}"` : p)).join(' ');
const randomToken = () => [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, '0')).join('');

/** Where a new instance's folder goes by default: next to the others (in the device's instance folder). */
function defaultFolder(c, name, home) {
  const root = c.rootDir;
  if (c.info.mode === 'full' && (!root || root === '/')) return `${home || '/opt'}/servers/${slugify(name)}`;
  return `${(root || '').replace(/\/+$/, '')}/${slugify(name)}`;
}

/** Where new instances' folders go: next to the others (the device's instance folder). */
function defaultLocation(c, home) {
  const root = c.rootDir;
  if (c.info.mode === 'full' && (!root || root === '/')) return `${home || '/opt'}/servers`;
  return (root || '/').replace(/\/+$/, '') || '/';
}

/** An identity: what the device accepts (lowercase letters, digits, dashes; it names the folder). */
const IDENTITY_RE = /^[a-z0-9](?:[a-z0-9-]{0,38}[a-z0-9])?$/;
/** The identities in use on the device, installs in progress included. */
const identitiesOf = (c) => new Set([...(c.list || []).map((x) => x.id), ...Object.values(S.tasks || {}).filter((t) => S.conn[t.fp] === c && t.state === 'running').map((t) => t.plan.identity)]);
/** Why an identity can't be used (null: it can). `own`: the instance's current one. */
function identityProblem(c, id, own = null) {
  if (!id) return 'Give it an identity: it names its folder.';
  if (!IDENTITY_RE.test(id)) return 'An identity is lowercase letters, digits and dashes (not at the start or end), up to 40.';
  if (id !== own && identitiesOf(c).has(id)) return `“${id}” is taken on this device.`;
  return null;
}
/**
 * An identity input: typing is kept to what an identity can hold, and `noteOf(value)` is shown under it (an
 * error, or where its folder goes). With `nameInput`, it follows the name until typed in itself.
 * Returns a function that updates the note.
 */
function identityField(input, noteEl, noteOf, nameInput = null) {
  let touched = false;
  const note = () => {
    const v = input.value.trim();
    const t = noteOf(v);
    noteEl.textContent = t || '';
    noteEl.classList.toggle('bad', !!t && !/^Its folder/.test(t));
  };
  input.addEventListener('input', () => {
    const v = input.value.toLowerCase().replace(/[^a-z0-9-]/g, '-').replace(/-{2,}/g, '-').slice(0, 40);
    if (v !== input.value) input.value = v;
    touched = true;
    note();
  });
  if (nameInput) nameInput.addEventListener('input', () => { if (!touched) { input.value = slugify(nameInput.value).slice(0, 40); note(); } });
  note();
  return note;
}

/** An identity not in use: "rust", "rust-2", … */
function freeIdentity(c, base) {
  base = (base || 'server').slice(0, 36).replace(/-+$/, '') || 'server';
  const used = identitiesOf(c);
  if (!used.has(base)) return base;
  let n = 2;
  while (used.has(`${base}-${n}`)) n++;
  return `${base}-${n}`;
}

/** A name not used by another instance on the device: "Rust", "Rust 2", … */
function freeName(c, base) {
  const names = new Set([...(c.list || []).map((x) => x.name), ...Object.values(S.tasks || {}).filter((t) => S.conn[t.fp] === c).map((t) => t.name)]);
  if (!names.has(base)) return base;
  let n = 2;
  while (names.has(`${base} ${n}`)) n++;
  return `${base} ${n}`;
}

/* ---------------- ports ---------------- */
/**
 * An editor for an instance's ports, in `box`. Manual by default; "Pick free ports" asks the device for a set
 * nothing else uses. It warns (the device refuses to start on a real clash) when another instance uses one.
 * opts: { ports, fixed (names can't change), others: [{ name, ports }], suggest: async () => ports }
 */
function portsEditor(box, opts) {
  let ports = opts.ports.map((p) => ({ ...p }));
  const render = () => {
    box.innerHTML = `<div class="ports-edit">${ports.map((p, i) => `<div class="port-row" data-i="${i}">
        ${opts.fixed ? `<span class="port-name">${esc(p.name)}</span>` : `<input type="text" class="p-name" value="${esc(p.name)}" placeholder="name" spellcheck="false">`}
        <select class="p-proto" ${opts.fixed ? 'disabled' : ''}><option value="udp" ${p.proto === 'udp' ? 'selected' : ''}>UDP</option><option value="tcp" ${p.proto === 'tcp' ? 'selected' : ''}>TCP</option></select>
        <input type="text" inputmode="numeric" class="p-port mono" value="${p.port}" maxlength="5">
        ${opts.fixed ? '' : `<button class="ghost small" data-rm="${i}" title="Remove">×</button>`}
      </div>`).join('')}</div>
      <div class="row" style="margin-top:8px">${opts.fixed ? '' : '<button class="ghost small" data-add>Add a port</button>'}${opts.suggest ? '<button class="btn small" data-pick>Pick free ports</button>' : ''}<span class="muted small p-hint"></span></div>
      <div class="p-warn small"></div>`;
    $$('.port-row', box).forEach((row) => {
      const i = Number(row.dataset.i);
      const sync = () => {
        if (!opts.fixed) ports[i].name = $('.p-name', row).value.trim();
        ports[i].proto = $('.p-proto', row).value;
        ports[i].port = Number($('.p-port', row).value.replace(/\D/g, '')) || 0;
        check();
        opts.onChange?.();
      };
      $$('input, select', row).forEach((x) => (x.oninput = sync));
    });
    $$('[data-rm]', box).forEach((b) => (b.onclick = () => { ports.splice(Number(b.dataset.rm), 1); render(); opts.onChange?.(); }));
    const add = $('[data-add]', box);
    if (add) add.onclick = () => { ports.push({ name: `port${ports.length + 1}`, proto: 'udp', port: (ports[ports.length - 1]?.port || 27014) + 1 }); render(); opts.onChange?.(); };
    const pick = $('[data-pick]', box);
    if (pick) pick.onclick = async () => {
      pick.disabled = true;
      try {
        const got = await opts.suggest();
        if (got?.length) {
          // keep names the user gave (another program): only the numbers change, matched by name, else in order
          ports = opts.fixed ? got : ports.map((p, i) => ({ ...p, port: (got.find((g) => g.name === p.name) || got[i] || p).port }));
          render();
          opts.onChange?.();
          $('.p-hint', box).textContent = 'Free on the device right now';
        }
      } catch (_) {}
      pick.disabled = false;
    };
    check();
  };
  const check = () => {
    const out = [];
    const seen = new Set();
    for (const p of ports) {
      if (!p.port || p.port < 1024 || p.port > 65535) out.push(`${p.name || 'A port'}: use a number from 1024 to 65535.`);
      const k = `${p.port}/${p.proto}`;
      if (seen.has(k)) out.push(`${k} is listed twice.`);
      seen.add(k);
      for (const o of opts.apart?.() ? [] : (opts.others || []).filter((o) => !ownAddress(o))) if (o.ports.some((q) => q.port === p.port && q.proto === p.proto)) out.push(`${k} (${p.name}) is also used by “${o.name}”: the two can't run at the same time.`);
    }
    const w = $('.p-warn', box);
    if (w) w.innerHTML = out.map((m) => `<div>${esc(m)}</div>`).join('');
    return out;
  };
  render();
  return {
    get: () => ports.map((p) => ({ name: p.name, proto: p.proto, port: p.port })),
    check,
    /** Problems that make the ports unusable (clashes with stopped instances are only a warning). */
    bad: () => check().filter((m) => !m.includes('the two can')),
  };
}

/* ---------------- sandbox or process, and the address ---------------- */
/** Whether an instance has an address of its own (then all ports are its own, too). */
const ownAddress = (x) => x?.isolation === 'sandbox' && !!x.network?.address;

/** Whether sandboxes work on a device, and addresses of their own ({ ready, why, own_address }). */
async function sandboxSupport(fp) {
  const no = (why) => ({ ready: false, why, own_address: { ready: false, why } });
  if (!has(S.conn[fp], 'sandbox')) return no('This device’s agent is older: update it for sandboxes.');
  try { return await req(fp, { op: 'sandbox_support' }, true); } catch (e) { return no(String(e)); }
}

const ipNumber = (a) => a.split('/')[0].split('.').reduce((n, p) => n * 256 + Number(p), 0);

/**
 * The choice between a sandbox and a process, in `box`, with a sandbox's address.
 * opts: { fp, value ({ isolation, network }; null: a sandbox where that works), user () => who a process runs as,
 * locked (why it can't change now), network (false: no address), onChange }
 * Returns { get () => { isolation, network }, bad () => what's wrong with it, or null, ready (a promise) }.
 */
function isolationEditor(box, opts) {
  const n = opts.value?.network || {};
  const v = { isolation: opts.value?.isolation || null, own: !!n.address, address: n.address || '', gateway: n.gateway || '', vlan: n.vlan || 0 };
  let sup = null;
  const changed = () => { opts.onChange?.(); };
  const allowNote = () => {
    const el = $('.iso-allow', box);
    if (!el) return;
    const list = sup?.own_address?.allowed;
    const ip = v.address.split('/')[0];
    const ok = !list || !IPV4.test(v.address) || list.some((r) => r.vlan === v.vlan && ipNumber(r.from) <= ipNumber(ip) && ipNumber(ip) <= ipNumber(r.to));
    const cmd = ok ? '' : `sudo satellite-agent allow-addresses ${ip}${v.vlan ? ` ${v.vlan}` : ''}`;
    if (el.dataset.cmd === cmd) return;
    el.dataset.cmd = cmd;
    el.innerHTML = cmd ? `<p class="muted small" style="margin:12px 0 0">In server-only mode, the device itself has to allow an address first. Run this there, once:</p>${deviceCommand(cmd)}` : '';
    wireCommands(el);
  };
  const render = () => {
    const off = opts.locked || !sup;
    const noBox = off || (!sup.ready && v.isolation !== 'sandbox');
    const own = sup?.own_address || {};
    const user = opts.user?.() || 'its user';
    const like = (own.address || '192.168.88.20').split('.').slice(0, 3).join('.');
    box.innerHTML = `<div class="options compact" style="margin-top:0">
        <button type="button" class="option ${v.isolation === 'sandbox' ? 'on' : ''}" data-iso="sandbox" ${noBox ? 'disabled' : ''}><b>Sandbox (suggested)</b><span>Reaches its own folder and the internet, nothing else.</span></button>
        <button type="button" class="option ${v.isolation === 'process' ? 'on' : ''}" data-iso="process" ${off ? 'disabled' : ''}><b>Process</b><span>Reaches everything ${esc(user)} can on this device, and your network.</span></button>
      </div>
      ${opts.locked ? `<p class="muted small" style="margin:8px 0 0">${esc(opts.locked)}</p>` : ''}
      ${sup && !sup.ready ? `<p class="small iso-why" style="margin:8px 0 0">${esc(sup.why || 'Sandboxes don’t work on this device.')}</p>` : ''}
      ${v.isolation === 'sandbox' && opts.network !== false ? `<label class="field">Address</label>
        <select class="iso-own" ${opts.locked ? 'disabled' : ''}><option value="">The device’s own${own.address ? ` (${esc(own.address)})` : ''}</option><option value="1" ${v.own ? 'selected' : ''} ${own.ready || v.own ? '' : 'disabled'}>One of its own</option></select>
        ${sup && sup.ready && !own.ready ? `<p class="muted small" style="margin:6px 0 0">An address of its own isn’t possible here: ${esc(own.why || '')}</p>` : ''}
        ${v.own ? `<div class="form2">
            <div><label class="field">IPv4 address</label><input type="text" class="iso-address mono" value="${esc(v.address)}" placeholder="${esc(like)}.21" spellcheck="false" ${opts.locked ? 'disabled' : ''}></div>
            <div></div>
          </div>
          <p class="muted small" style="margin:6px 0 0">A free one, outside your router’s DHCP range. Forward the server’s ports to it.</p>
          <details class="iso-more" style="margin-top:10px" ${v.vlan || v.gateway ? 'open' : ''}><summary class="small">Advanced: a VLAN (DMZ)</summary>
            <div class="form2">
              <div><label class="field">VLAN number (empty: none)</label><input type="text" inputmode="numeric" class="iso-vlan mono" maxlength="4" value="${v.vlan || ''}" ${opts.locked ? 'disabled' : ''}></div>
              <div><label class="field">Router’s address there (optional)</label><input type="text" class="iso-gateway mono" value="${esc(v.gateway)}" spellcheck="false" ${opts.locked ? 'disabled' : ''}></div>
            </div>
            <p class="muted small" style="margin:6px 0 0">Set the VLAN up on your router first.</p>
          </details>
          <div class="iso-allow"></div>` : ''}` : ''}`;
    $$('[data-iso]', box).forEach((b) => (b.onclick = () => { v.isolation = b.dataset.iso; render(); changed(); }));
    const pick = $('.iso-own', box);
    if (pick) pick.onchange = () => { v.own = !!pick.value; render(); changed(); };
    const bind = (s, f) => { const i = $(s, box); if (i) i.oninput = () => { f(i); allowNote(); changed(); }; };
    bind('.iso-address', (i) => (v.address = i.value.trim()));
    bind('.iso-gateway', (i) => (v.gateway = i.value.trim()));
    bind('.iso-vlan', (i) => { i.value = i.value.replace(/\D/g, ''); v.vlan = Number(i.value) || 0; });
    allowNote();
  };
  render();
  const ready = sandboxSupport(opts.fp).then((s) => {
    sup = s;
    if (!v.isolation) v.isolation = s.ready ? 'sandbox' : 'process';
    if (document.body.contains(box)) render();
    changed();
  });
  const own = () => v.isolation === 'sandbox' && opts.network !== false && v.own;
  return {
    ready,
    render,
    get: () => ({ isolation: v.isolation || 'process', network: own() ? { address: v.address, gateway: v.gateway, vlan: v.vlan } : { address: '', gateway: '', vlan: 0 } }),
    bad: () => {
      if (!v.isolation) return 'One moment: asking the device whether it can make a sandbox.';
      if (!own()) return null;
      if (!v.address) return 'Give it an address, or choose the device’s own.';
      if (!IPV4.test(v.address)) return `“${v.address}” isn’t an IPv4 address.`;
      if (v.gateway && (!IPV4.test(v.gateway) || v.gateway.includes('/'))) return `“${v.gateway}” isn’t an IPv4 address.`;
      if (v.vlan > 4094) return 'A VLAN is a number from 1 to 4094.';
      return null;
    },
  };
}
const IPV4 = /^(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\/(?:[89]|[12]\d|30))?$/;

/** Asks before a sandboxed server becomes a process again. */
const leaveSandbox = async (name, user) => (await choose('Run it without a sandbox?', `“${name}” can then reach everything ${user || 'its user'} can on this device, and your network. If someone broke into it while it was in the sandbox, what they left in its folder gets that reach too.`, [['x', 'Cancel'], ['yes', 'Run it as a process', 'danger']])) === 'yes';

/* ---------------- an instance's settings ---------------- */
function renderInstSettings(fp) {
  const c = S.conn[fp];
  const id = c?.inst;
  const x = id && instOf(c, id);
  if (!c?.root || !x) return;
  const el = $('.isettings', c.root);
  const full = c.info.mode === 'full';
  const g = GAMES[x.game];
  el.innerHTML = `<div class="grid" style="grid-template-columns:1fr">
    <div class="card">
      <h3>Instance</h3>
      <div class="form2">
        <div><label class="field" style="margin-top:0">Name</label><input type="text" class="i-name" maxlength="60" value="${esc(x.name)}"></div>
        <div><label class="field" style="margin-top:0">Identity</label><input type="text" class="i-id mono" maxlength="40" value="${esc(x.id)}" spellcheck="false" autocapitalize="off" ${instUp(c, id) ? 'disabled title="Stop it to change its identity"' : ''}></div>
      </div>
      <div class="muted small i-id-note" style="margin-top:6px"></div>
      <label class="field">Description</label><input type="text" class="i-desc" maxlength="200" placeholder="Optional, e.g. weekly wipe, modded" value="${esc(x.description || '')}">
      <div class="form2">
        <div><label class="field">Command, from its folder</label><input type="text" class="i-cmd mono" value="${esc(joinCommand(x.command))}" spellcheck="false"></div>
        <div><label class="field">${full ? 'Runs as' : 'Runs as (server-only mode: the agent’s user)'}</label>${full ? `<select class="i-user"><option>${esc(x.run_as)}</option></select>` : `<input type="text" value="${esc(x.run_as || c.agentUser || '')}" disabled>`}</div>
      </div>
      <label class="field">A line it prints once it's ready (optional)</label><input type="text" class="i-ready" value="${esc(x.ready_line || '')}" placeholder="${esc(g?.ready || 'Server started')}">
      <label class="field">Folder</label><div class="row" style="flex-wrap:nowrap"><input type="text" value="${esc(x.dir_shown)}" disabled class="mono"><button class="btn" data-act="files">Open in Files</button></div>
      <div class="toggles">
        <label class="switch"><input type="checkbox" class="i-auto" ${c.st[id]?.autostart ?? x.autostart ? 'checked' : ''}> Start when the device starts</label>
        <label class="switch"><input type="checkbox" class="i-crash" ${c.st[id]?.restart_on_crash ?? x.restart_on_crash ? 'checked' : ''}> Restart after a crash</label>
        ${x.game === 'rust' && has(c, 'update_on_start') ? `<label class="switch" title="Asks Steam at each start, and installs what's new on its branch first"><input type="checkbox" class="i-upd" ${x.update_on_start ? 'checked' : ''}> Check for updates before starting</label>` : ''}
      </div>
    </div>
    <div class="card">
      <h3>Ports</h3>
      <p class="muted small" style="margin:0 0 8px">${g?.fixedPorts ? 'Used instead of the ones in server.env.' : 'Passed to the command as SATELLITE_PORT_&lt;NAME&gt;.'}</p>
      <div class="i-ports"></div>
    </div>
    ${has(c, 'sandbox') ? `<div class="card"><h3>Security</h3><div class="i-iso"></div></div>` : ''}
    ${limitsCardHtml(c, x)}
    <div class="card side-card">
      <h3>In the sidebar</h3>
      <p class="muted small" style="margin:0">Shown under its name while it runs.</p>
      <div class="toggles">${SIDE_STATS.filter(([, , , rust]) => !rust || isRust(x)).map(([k, label]) => `<label class="switch"><input type="checkbox" data-side="${k}" ${sideStatsOf(fp, id).includes(k) ? 'checked' : ''}> ${label}</label>`).join('')}</div>
    </div>
    <p class="muted small save-note" style="margin:0 0 16px">The command, user and ports apply at the next start.</p>
    <div class="card env-card">
      <h3>server.env</h3>
      <p class="muted small" style="margin:0 0 8px">Applied at the next start.</p>
      <textarea class="env" spellcheck="false" placeholder="Loading…"></textarea>
      <div class="row" style="margin-top:12px"><button class="ghost small" data-act="env-editor">Open in the editor</button></div>
    </div>
    <div class="card">
      <h3>Copy and move</h3>
      <p class="muted small" style="margin:0 0 12px">The whole folder, map and saves included.</p>
      <div class="row"><button class="btn" data-act="copy">Copy on this device…</button><button class="btn" data-act="copy-to">Copy to another device…</button><button class="btn" data-act="move-to">Move to another device…</button></div>
    </div>
    <div class="card"><h3>Remove</h3><div class="row"><button class="btn danger" data-act="delete">Delete this instance…</button><span class="muted small">It has to be stopped first.</span></div></div>
  </div>`;
  const others = (c.list || []).filter((o) => o.id !== id);
  let saved = null;
  // what the form holds, to tell whether anything changed since it was opened or saved
  const formNow = () => JSON.stringify([
    $('.i-name', el).value.trim(), $('.i-id', el).value.trim(), $('.i-desc', el).value.trim(), $('.i-cmd', el).value.trim(), $('.i-ready', el).value.trim(),
    full ? $('.i-user', el).value : '', $('.i-auto', el).checked, $('.i-crash', el).checked, !!$('.i-upd', el)?.checked, ports.get(), limits(), iso?.get(),
  ]);
  const limits = limitsCardWire($('.limits-card', el), c, () => refresh());
  const isoBox = $('.i-iso', el);
  const isoNow = { isolation: x.isolation || 'process', network: { address: '', gateway: '', vlan: 0, ...x.network } };
  const iso = isoBox && isolationEditor(isoBox, { fp, value: isoNow, user: () => (full ? $('.i-user', el)?.value : null) || x.run_as, locked: instUp(c, id) || instState(c, id) === 'stopping' ? 'Stop it to change this. Its files stay as they are either way.' : null, onChange: () => { if (saved != null) { ports.check(); refresh(); } } });
  // the identity names the folder: a new one renames the folder (when it had the old name)
  const idInput = $('.i-id', el);
  const folderFollows = baseName(x.dir_shown) === x.id;
  const idNote = () => {
    const v = idInput.value.trim();
    const problem = identityProblem(c, v, x.id);
    const note = $('.i-id-note', el);
    note.classList.toggle('bad', !!problem);
    note.textContent = problem || (instUp(c, id) ? 'Stop it to change its identity.' : v !== x.id ? (folderFollows ? `Saving renames its folder to ${parentDir(x.dir_shown).replace(/\/+$/, '')}/${v}.` : 'Saving asks whether its folder takes the new name.') : '');
  };
  idInput.addEventListener('input', () => {
    const v = idInput.value.toLowerCase().replace(/[^a-z0-9-]/g, '-').replace(/-{2,}/g, '-').slice(0, 40);
    if (v !== idInput.value) idInput.value = v;
    idNote();
  });
  idNote();
  let envSaved = null; // null until server.env has loaded (or if there's none)
  const ta = $('.env', el);
  const formDirty = () => saved != null && formNow() !== saved;
  const envDirty = () => envSaved != null && ta.value !== envSaved;
  // the sidebar's figures are this app's own: saved here, not on the device
  const sideNow = () => $$('[data-side]', el).filter((i) => i.checked).map((i) => i.dataset.side);
  let sideSaved = sideNow().join();
  const sideDirty = () => sideNow().join() !== sideSaved;
  const saveSide = (quiet) => {
    if (!sideDirty()) return;
    setSideStats(fp, c.inst, sideNow());
    sideSaved = sideNow().join();
    paintSideStats(fp);
    if (!quiet) { toast('Saved'); refresh(); }
  };
  // the save bar: appears while something changed
  const bar = saveBar(el.closest('.view'), {
    dirty: () => formDirty() || envDirty() || sideDirty(),
    extra: [['restart', 'Save and restart']],
    save: async (k) => {
      saveSide(formDirty() || envDirty());
      if (formDirty() && !(await saveForm())) return;
      if (envDirty()) await saveEnv(k === 'restart');
    },
    cancel: () => renderInstSettings(fp),
  });
  const refresh = () => {
    bar.update();
    // restarting is for server.env, which is read at start; only while it runs
    $('[data-sb=restart]', bar.el).hidden = !(envDirty() && instUp(c, id));
  };
  const ports = portsEditor($('.i-ports', el), { ports: x.ports, fixed: !!g?.fixedPorts, others, apart: () => !!iso?.get().network.address, suggest: () => req(fp, { op: 'suggest_ports', game: x.game }), onChange: () => refresh() });
  saved = formNow();
  el.oninput = refresh;
  el.onchange = refresh;
  if (full) {
    req(fp, { op: 'list_users' }, true).then((us) => {
      const sel = $('.i-user', el);
      if (!sel) return;
      const was = formDirty();
      sel.innerHTML = us.map((u) => `<option ${u.name === x.run_as ? 'selected' : ''}>${esc(u.name)}</option>`).join('');
      if (!was) saved = formNow(); // the full list of users is not a change
      refresh();
    }).catch(() => {});
  }
  const on = (a, f) => { const b = $(`[data-act=${a}]`, el); if (b) b.onclick = f; };
  // leaving the page asks first while something isn't saved (app.js: confirmLeave)
  const saveAll = async () => {
    saveSide(true);
    if (formDirty() && !(await saveForm())) return false;
    if (envDirty() && !(await saveEnv(false))) return false;
    return true;
  };
  S.guard = { fp, id, what: `“${x.name}”`, dirty: () => document.body.contains(el) && (formDirty() || envDirty() || sideDirty()), save: saveAll, discard: () => renderInstSettings(fp) };
  const guarded = (f) => async () => { if (await confirmLeave()) f(); };
  on('files', guarded(() => showTab(fp, 'files')));
  const saveForm = async () => {
    const bad = ports.bad();
    if (bad.length) { toast(bad[0], true); return false; }
    const isoBad = iso?.bad();
    if (isoBad) { toast(isoBad, true); return false; }
    if (iso && isoNow.isolation === 'sandbox' && iso.get().isolation === 'process' && !(await leaveSandbox(x.name, full ? $('.i-user', el).value : x.run_as))) return false;
    const command = splitCommand($('.i-cmd', el).value.trim());
    if (!command.length) { toast('The command is needed.', true); return false; }
    // a new identity first (while stopped), renaming the folder with it
    let curId = id, curDir = x.dir_shown;
    const newId = idInput.value.trim();
    if (newId !== x.id) {
      const problem = identityProblem(c, newId, x.id);
      if (problem) { toast(problem, true); return false; }
      let renameFolder = folderFollows;
      if (!folderFollows) {
        const k = await choose('Rename its folder too?', `Its folder (${x.dir_shown}) has its own name. It can take the new identity's name, ${parentDir(x.dir_shown).replace(/\/+$/, '')}/${newId}, or keep its name.`, [['x', 'Cancel'], ['keep', 'Keep the folder name'], ['rename', 'Rename the folder', true]]);
        if (k !== 'keep' && k !== 'rename') return false;
        renameFolder = k === 'rename';
      }
      try {
        const r = await req(fp, { op: 'rename_instance', id, identity: newId, rename_folder: renameFolder });
        curId = r.id;
        curDir = r.dir_shown;
        dropConsole(fp, id);
        if (curId !== id && S.settings.sideStats?.[fp]?.[id]) { setSideStats(fp, curId, sideStatsOf(fp, id)); setSideStats(fp, id, null); }
        if (c.inst === id) c.inst = curId;
        if (S.guard?.id === id) S.guard.id = curId;
      } catch (_) {
        return false;
      }
    }
    const lim = limits();
    if (lim.memory_mb && (lim.memory_mb < 256 || (c.memTotal && lim.memory_mb * 2 ** 20 > c.memTotal))) { toast(`The memory limit must be between 0.25 GB and what the device has.`, true); return false; }
    const spec = {
      ...x,
      name: $('.i-name', el).value.trim() || x.name,
      description: $('.i-desc', el).value.trim() || null,
      command,
      ready_line: $('.i-ready', el).value.trim() || null,
      run_as: full ? $('.i-user', el).value : x.run_as,
      autostart: $('.i-auto', el).checked,
      restart_on_crash: $('.i-crash', el).checked,
      update_on_start: $('.i-upd', el)?.checked ?? !!x.update_on_start,
      ports: ports.get(),
      limits: limits(),
      ...(iso ? iso.get() : {}),
      id: curId,
      dir: curDir,
    };
    delete spec.dir_shown;
    delete spec.status;
    try {
      await req(fp, { op: 'update_instance', id: curId, spec });
      await req(fp, { op: 'set_server_options', instance: curId, autostart: spec.autostart, restart_on_crash: spec.restart_on_crash }, true).catch(() => {});
      saved = formNow();
      if (iso) Object.assign(isoNow, iso.get());
      toast(instUp(c, id) ? 'Saved. Restart it to use the new command or ports.' : 'Saved');
      await loadStatus(fp);
      renderSidebar();
      renderScope(fp);
      // a new identity: the page belongs to it now
      if (curId !== id) renderInstSettings(fp);
      return true;
    } catch (_) {
      return false;
    } finally {
      refresh();
    }
  };
  // server.env, if the instance has one
  const envPath = `${x.dir_shown.replace(/\/+$/, '')}/server.env`;
  req(fp, { op: 'read_text', path: envPath }, true)
    .then((r) => { ta.value = r.text; envSaved = r.text; refresh(); })
    .catch(() => { $('.env-card', el).hidden = true; });
  const saveEnv = async (restart) => {
    try {
      await req(fp, { op: 'write_text', path: envPath, text: ta.value });
      envSaved = ta.value;
      toast('Saved');
      refresh();
      if (restart) await req(fp, { op: 'server_restart', instance: id });
      return true;
    } catch (_) {
      return false;
    }
  };
  on('env-editor', guarded(() => editOnDevice(fp, envPath)));
  // these work from what's saved: ask first about anything that isn't
  on('copy', guarded(() => copyDialog(fp, id)));
  on('copy-to', guarded(() => transferDialog(fp, id, false)));
  on('move-to', guarded(() => transferDialog(fp, id, true)));
  on('delete', guarded(() => deleteInstance(fp, id)));
}

async function deleteInstance(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  if (instUp(c, id)) return toast(`Stop “${x.name}” first.`, true);
  const k = await choose(`Delete “${x.name}”?`, `The device forgets this instance. Its folder (${x.dir_shown}) can stay on the device, or go to the trash, where it can be restored from Files until the trash is emptied.`, [['x', 'Cancel'], ['keep', 'Keep the folder'], ['trash', 'Move the folder to the trash', true]]);
  if (k !== 'keep' && k !== 'trash') return;
  // and once more, since this can't be undone from here
  const sure = await choose('Are you sure?', k === 'trash'
    ? `“${x.name}” is deleted and its folder goes to the trash on ${c.info.name}. The folder can be restored from Files until the trash is emptied; the instance's settings and ports can't.`
    : `“${x.name}” is deleted. Its folder stays on ${c.info.name}, and can be added again later as an instance (Already on the device).`, [['x', 'Cancel'], ['yes', 'Delete', 'danger']]);
  if (sure !== 'yes') return;
  try {
    await req(fp, { op: 'delete_instance', id, trash_files: k === 'trash' });
    dropConsole(fp, id);
    setSideStats(fp, id, null);
    toast(`Deleted ${x.name}`);
    select(fp, null);
  } catch (_) {}
}

/** Options for a branch picker: the normal game first, then staging, then the newest. Ones with a password can't be used. */
function branchOptions(list, cur) {
  const rank = (b) => (b.name === 'public' ? 0 : b.name === 'staging' ? 1 : 2);
  const l = list.filter((b) => !b.password).sort((a, b) => rank(a) - rank(b) || (b.updated_unix || 0) - (a.updated_unix || 0));
  if (!l.some((b) => b.name === cur)) l.push({ name: cur });
  return l.map((b) => `<option value="${esc(b.name)}" ${b.name === cur ? 'selected' : ''}>${esc(b.name)}${b.name === 'public' ? ' · the normal game' : b.description ? ` · ${esc(b.description)}` : ''}${b.updated_unix ? ` · ${new Date(b.updated_unix * 1000).toLocaleDateString()}` : ''}</option>`).join('');
}

/* ---------------- a new instance ---------------- */
async function newInstanceDialog(fp, prefill = null) {
  const c = S.conn[fp];
  const full = c.info.mode === 'full';
  const games = gamesFor(c.arch || c.info.arch);
  let users = [];
  if (full) { try { users = await req(fp, { op: 'list_users' }, true); } catch (_) {} }
  const f = prefill ? { ...prefill } : { game: games[0][0], source: 'install', pkg: null, nameTouched: false, idTouched: false, locTouched: false, dirTouched: false, runAs: users[0]?.name || '' };
  const home = () => users.find((u) => u.name === f.runAs)?.home;
  if (!prefill) {
    f.name = freeName(c, gameLabel(f.game));
    f.identity = freeIdentity(c, slugify(f.name));
    f.loc = defaultLocation(c, home());
    f.dir = '';
  }
  // a new folder is <location>/<identity>; an existing one is named by the user
  const existing = () => !!GAMES[f.game].install && f.source === 'existing';
  const folder = () => (existing() ? f.dir.replace(/\/+$/, '') : `${f.loc.replace(/\/+$/, '')}/${f.identity}`);
  const m = modal(`<h2>New instance</h2><div class="ni-body"></div>
    <div class="error ni-err"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Create</button></div>`);
  m.el.classList.add('wide');
  let ports = null;
  let iso = null;
  const body = $('.ni-body', m.el);
  // an install from Steam can come from any of the game's branches
  const picksBranch = () => GAMES[f.game].install === 'steam' && f.source === 'install' && has(c, 'install_branch');
  f.branches = f.branches || c.rustBranches || null;
  f.branchesBusy = false;
  const idNote = () => {
    const problem = identityProblem(c, f.identity);
    const el = $('.n-id-note', body);
    el.textContent = problem || (existing() ? (f.dir && baseName(f.dir) !== f.identity ? 'Its folder keeps its own name.' : '') : `Its folder: ${folder()}`);
    el.classList.toggle('bad', !!problem);
  };
  const render = () => {
    const g = GAMES[f.game];
    const installs = g.install === 'package' ? 'Send the package from this PC and unpack it' : g.install === 'steam' ? 'Download it from Steam on the device' : null;
    body.innerHTML = `
      <div class="form2">
        <div><label class="field" style="margin-top:0">Name</label><input type="text" class="n-name" maxlength="60" value="${esc(f.name)}"></div>
        <div><label class="field" style="margin-top:0">Game</label><select class="n-game">${games.map(([k, v]) => `<option value="${k}" ${k === f.game ? 'selected' : ''}>${esc(v.label)}</option>`).join('')}</select></div>
      </div>
      <p class="muted small" style="margin:8px 0 0">${esc(g.help)}</p>
      ${installs ? `<div class="options compact" style="margin-top:12px">
          <button class="option ${f.source === 'install' ? 'on' : ''}" data-src="install"><b>Install</b><span>${esc(installs)}</span></button>
          <button class="option ${f.source === 'existing' ? 'on' : ''}" data-src="existing"><b>Already on the device</b><span>A folder with ${g.install === 'package' ? 'start.sh' : 'RustDedicated or start.sh'} in it.</span></button>
        </div>` : ''}
      ${g.install === 'package' && f.source === 'install' ? `<div class="row" style="margin-top:12px"><button class="btn small" data-pkg>Choose the package…</button><span class="mono small">${f.pkg ? `${esc(f.pkg.name)} · ${fmtBytes(f.pkg.size)}` : '<span class="muted">ferrite-arm64.tar.gz</span>'}</span></div>` : ''}
      ${picksBranch() ? `<label class="field">Branch</label>
        <div class="row" style="flex-wrap:nowrap"><select class="n-branch">${branchOptions(f.branches || [{ name: 'public' }], f.branch || 'public')}</select><button class="btn" data-branches ${f.branchesBusy ? 'disabled' : ''}>${f.branchesBusy ? 'Asking Steam…' : f.branches ? 'Refresh' : 'Show all branches'}</button></div>
        <div class="muted small n-branch-note ${f.branchesErr ? 'bad' : ''}" style="margin-top:6px">${esc(f.branchesErr || (f.branches ? 'Players need the same branch of the game to join.' : ''))}</div>` : ''}
      <div class="form2">
        <div><label class="field">Identity</label><input type="text" class="n-id mono" maxlength="40" value="${esc(f.identity)}" spellcheck="false" autocapitalize="off"></div>
        <div><label class="field">Runs as</label>${full ? `<select class="n-user">${users.map((u) => `<option ${u.name === f.runAs ? 'selected' : ''}>${esc(u.name)}</option>`).join('')}</select>` : `<input type="text" value="${esc(c.agentUser || '')}" disabled>`}</div>
      </div>
      ${existing()
        ? `<label class="field">Its folder</label><input type="text" class="n-dir mono" value="${esc(f.dir)}" placeholder="${esc(f.loc)}/rust-server" spellcheck="false">`
        : `<label class="field">Location</label><input type="text" class="n-loc mono" value="${esc(f.loc)}" spellcheck="false">`}
      <div class="muted small n-id-note" style="margin-top:6px"></div>
      ${!g.install ? `<div class="form2"><div><label class="field">Command, from that folder</label><input type="text" class="n-cmd mono" value="${esc(f.cmd || '')}" placeholder="./run.sh" spellcheck="false"></div><div><label class="field">A line it prints once it's ready (optional)</label><input type="text" class="n-ready" value="${esc(f.ready || '')}" placeholder="Server started"></div></div>
        <p class="muted small" style="margin:4px 0 0">A folder that isn't there yet is made empty: put the server into it with Files.</p>` : ''}
      ${has(c, 'sandbox') ? '<label class="field">Security</label><div class="n-iso"></div>' : ''}
      <label class="field">Ports</label><div class="n-ports"></div>
      <div class="toggles"><label class="switch"><input type="checkbox" class="n-auto" ${f.autostart ? 'checked' : ''}> Start when the device starts</label><label class="switch"><input type="checkbox" class="n-crash" ${f.crash !== false ? 'checked' : ''}> Restart after a crash</label>${f.game === 'rust' && has(c, 'update_on_start') ? `<label class="switch"><input type="checkbox" class="n-upd" ${f.updateOnStart ? 'checked' : ''}> Check for updates before starting</label>` : ''}</div>`;
    // (the choice is kept while the rest is drawn again)
    if (iso) f.iso = iso.get();
    const isoBox = $('.n-iso', body);
    iso = isoBox && isolationEditor(isoBox, { fp, value: f.iso, user: () => (full ? f.runAs : c.agentUser), onChange: () => ports?.check() });
    const old = ports?.get();
    ports = portsEditor($('.n-ports', body), { ports: old && f.portsGame === f.game ? old : f.ports && f.portsGame === f.game ? f.ports : g.ports, fixed: g.fixedPorts, others: c.list || [], apart: () => !!iso?.get().network.address, suggest: () => req(fp, { op: 'suggest_ports', game: f.game }) });
    f.portsGame = f.game;
    $('.n-name', body).oninput = (e) => {
      f.name = e.target.value;
      f.nameTouched = true;
      // the identity follows the name until it's typed in itself
      if (!f.idTouched) { f.identity = freeIdentity(c, slugify(f.name)); $('.n-id', body).value = f.identity; }
      idNote();
    };
    $('.n-id', body).oninput = (e) => {
      // as typed, kept to what an identity can hold
      const v = e.target.value.toLowerCase().replace(/[^a-z0-9-]/g, '-').replace(/-{2,}/g, '-').slice(0, 40);
      if (v !== e.target.value) e.target.value = v;
      f.identity = v;
      f.idTouched = true;
      idNote();
    };
    const loc = $('.n-loc', body);
    if (loc) loc.oninput = (e) => { f.loc = e.target.value.trim(); f.locTouched = true; idNote(); };
    const dir = $('.n-dir', body);
    if (dir) dir.oninput = (e) => {
      f.dir = e.target.value.trim();
      f.dirTouched = true;
      // an existing folder's name is the identity's first guess
      if (!f.idTouched && baseName(f.dir)) { f.identity = slugify(baseName(f.dir)).slice(0, 40); $('.n-id', body).value = f.identity; }
      idNote();
    };
    $('.n-game', body).onchange = (e) => {
      f.game = e.target.value;
      if (!f.nameTouched) { f.name = freeName(c, gameLabel(f.game)); if (!f.idTouched) f.identity = freeIdentity(c, slugify(f.name)); }
      f.source = 'install';
      keep();
      render();
    };
    const u = $('.n-user', body);
    const br = $('.n-branch', body);
    if (br) br.onchange = () => (f.branch = br.value);
    const brs = $('[data-branches]', body);
    if (brs) brs.onclick = () => loadBranches();
    if (u) u.onchange = () => { f.runAs = u.value; if (!f.locTouched) { f.loc = defaultLocation(c, home()); const l = $('.n-loc', body); if (l) l.value = f.loc; } idNote(); iso?.render(); };
    $$('[data-src]', body).forEach((b) => (b.onclick = () => { keep(); f.source = b.dataset.src; render(); }));
    const pick = $('[data-pkg]', body);
    if (pick) pick.onclick = async () => {
      const p = await invoke('pick_file', { title: 'The Ferrite ARM64 package', extensions: ['gz', 'tgz'] });
      if (p) { keep(); f.pkg = await invoke('local_file_info', { path: p }); render(); }
    };
    idNote();
  };
  // the branches Steam offers, asked once per device while the app runs
  const loadBranches = async () => {
    if (f.branchesBusy) return;
    if (full && !f.runAs) { f.branchesErr = 'Choose the user it runs as first.'; keep(); return render(); }
    f.branchesBusy = true;
    f.branchesErr = null;
    keep();
    render();
    try {
      const { job } = await req(fp, { op: 'rust_branches', user: full ? f.runAs : c.agentUser || '' }, true);
      const r = await new Promise((resolve, reject) => {
        followJob(c, job, (e) => {
          const note = $('.n-branch-note', body);
          if (e.line && !e.done && note) note.textContent = e.line;
          if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
        });
      });
      f.branches = c.rustBranches = r.branches;
    } catch (e) { f.branchesErr = `Couldn't list the branches: ${e}`; }
    f.branchesBusy = false;
    if (!document.body.contains(body)) return;
    keep();
    render();
  };
  const keep = () => {
    f.updateOnStart = $('.n-upd', body)?.checked ?? f.updateOnStart;
    f.cmd = $('.n-cmd', body)?.value.trim() ?? f.cmd;
    f.ready = $('.n-ready', body)?.value.trim() ?? f.ready;
    f.autostart = $('.n-auto', body)?.checked ?? f.autostart;
    f.crash = $('.n-crash', body)?.checked ?? f.crash;
  };
  render();
  $('[data-x]', m.el).onclick = m.close;
  const err = (t) => ($('.ni-err', m.el).textContent = t);
  $('[data-y]', m.el).onclick = async () => {
    keep();
    const g = GAMES[f.game];
    const name = f.name.trim();
    const dir = folder();
    const runAs = full ? f.runAs : c.agentUser || '';
    if (!name) return err('Give it a name.');
    const idBad = identityProblem(c, f.identity);
    if (idBad) return err(idBad);
    if (existing() ? !f.dir.startsWith('/') : !f.loc.startsWith('/')) return err(existing() ? 'Choose its folder (a full path).' : 'Choose a location (a full path).');
    if (full && !runAs) return err('Choose the user it runs as.');
    const bad = ports.bad();
    if (bad.length) return err(bad[0]);
    if (iso?.bad()) return err(iso.bad());
    if (!g.install && !f.cmd) return err('The command is needed.');
    if (g.install === 'package' && f.source === 'install' && !f.pkg) return err('Choose the package first.');
    const spec = {
      id: f.identity, name, game: f.game, dir, command: g.install ? [g.command] : splitCommand(f.cmd), run_as: runAs,
      autostart: !!f.autostart, restart_on_crash: f.crash !== false, ready_line: (g.install ? g.ready : f.ready) || null, ports: ports.get(), description: null,
      branch: picksBranch() && f.branch !== 'public' ? f.branch || '' : '', update_on_start: f.game === 'rust' && !!f.updateOnStart,
      ...(iso ? iso.get() : {}),
    };
    f.iso = iso?.get();
    if (g.install && f.source === 'install') {
      // downloading or unpacking takes a while: it goes on in the background, with its own progress
      f.ports = spec.ports;
      m.close();
      const t = startInstall(fp, { name, identity: f.identity, dir, runAs, game: f.game, pkg: f.pkg, spec, form: f });
      showTask(t.key);
      return;
    }
    const btn = $('[data-y]', m.el);
    btn.disabled = true;
    err('');
    try {
      const r = await req(fp, { op: 'create_instance', spec }, true);
      m.close();
      toast(`Created ${r.name}`);
      await loadStatus(fp);
      select(fp, r.id);
    } catch (e) {
      err(String(e));
      btn.disabled = false;
    }
  };
}

/* ---------------- installs, in the background ---------------- */
/*
 * A new instance that has to be installed first (a package sent from this PC, or a download from Steam) runs as a
 * task: it goes on while you do other things. Its progress shows in the sidebar and on the device's overview;
 * clicking either opens it, with one line by default and the whole log when expanded.
 */
S.tasks = {};
let taskSeq = 0;
const LOG_MAX = 3000;

function startInstall(fp, plan) {
  const key = `t${++taskSeq}`;
  const t = (S.tasks[key] = { key, fp, name: plan.name, dir: plan.dir, plan, state: 'running', phase: 'Starting', line: '', progress: null, log: [], expanded: false, error: null, id: null, started: Date.now() });
  runInstall(t);
  taskChanged(t, true);
  return t;
}

function taskLog(t, text) {
  if (!text) return;
  t.line = text;
  t.log.push(text);
  if (t.log.length > LOG_MAX) t.log.splice(0, t.log.length - LOG_MAX);
}

async function runInstall(t) {
  const { fp, plan } = t;
  const c = S.conn[fp];
  const g = GAMES[plan.game];
  const step = (phase) => { t.phase = phase; t.progress = null; taskLog(t, phase); taskChanged(t, true); };
  const follow = (job) => new Promise((resolve, reject) => {
    t.job = job;
    followJob(c, job, (e) => {
      if (e.progress != null) t.progress = e.progress;
      if (e.line) taskLog(t, e.line);
      taskChanged(t);
      if (e.done) { delete c.jobs[job]; e.ok ? resolve(e.result) : reject(e.line || 'failed'); }
    });
  });
  try {
    if (g.install === 'package') {
      const parent = parentDir(plan.dir);
      await req(fp, { op: 'make_dir', path: parent }, true);
      const remote = `${parent.replace(/\/+$/, '')}/${plan.pkg.name}`;
      step(`Sending ${plan.pkg.name} (${fmtBytes(plan.pkg.size)})`);
      const up = `u${Date.now()}`;
      let lastPct = -1;
      c.uploads[up] = ({ sent, total }) => {
        t.progress = sent / total;
        t.line = `Sending: ${fmtBytes(sent)} of ${fmtBytes(total)}`;
        // the log gets a line every 5 %
        const pct = Math.floor(t.progress * 20);
        if (pct !== lastPct) { lastPct = pct; taskLog(t, t.line); }
        taskChanged(t);
      };
      await invoke('upload_file', { fingerprint: fp, local: plan.pkg.path, remote, upload: up });
      delete c.uploads[up];
      step('Checked. Unpacking on the device');
      const { job } = await req(fp, { op: 'install_package', archive: remote, dest_parent: parent, user: plan.runAs, delete_archive: true, name: baseName(plan.dir) }, true);
      const r = await follow(job);
      if (!r.has_start_sh) throw `It unpacked into ${plan.dir}, but there's no start.sh in it: is it the ferrite-arm64 package from build.sh?`;
    } else {
      const branch = plan.spec.branch || '';
      step(`Downloading Rust${branch ? ` (${branch})` : ''} from Steam on the device`);
      const { job } = await req(fp, { op: 'install_rust_server', dir: plan.dir, user: plan.runAs, branch }, true);
      await follow(job);
    }
    step('Adding the instance');
    const r = await req(fp, { op: 'create_instance', spec: plan.spec }, true);
    t.state = 'done';
    t.id = r.id;
    t.progress = 1;
    taskLog(t, `Ready: ${r.name}`);
    await loadStatus(fp);
    // the instance is in the list now; the task stays only while its window is open
    if (S.taskOpen !== t.key) delete S.tasks[t.key];
    taskChanged(t, true);
    toastAction(`${r.name} is installed`, 'Open', () => select(fp, r.id));
  } catch (e) {
    if (!S.conn[fp] && t.state !== 'running') return;
    t.state = 'failed';
    t.error = String(e);
    taskLog(t, `Failed: ${t.error}`);
    taskChanged(t, true);
    toastAction(`Installing ${t.name} failed`, 'Show', () => showTask(t.key));
  }
}

/** The device's connection ended: its installs can't be followed any more. */
function dropTasks(fp) {
  for (const t of Object.values(S.tasks)) {
    if (t.fp !== fp || t.state !== 'running') continue;
    t.state = 'failed';
    t.error = 'The connection to the device ended. It may still finish there: the folder can be added as an instance (Already on the device) once it has.';
    taskLog(t, t.error);
    taskChanged(t, true);
  }
}

// a finished install is an instance now (its window may still be open): only running and failed ones are listed
const tasksOf = (fp) => Object.values(S.tasks).filter((t) => t.fp === fp && t.state !== 'done');
const taskPct = (t) => (t.state === 'failed' ? 'failed' : t.progress != null ? `${Math.round(t.progress * 100)}%` : '…');

/** Something about a task changed: update what shows it. `big`: its state or step changed (lists rebuild). */
let taskTimer = null;
function taskChanged(t, big = false) {
  if (big) {
    renderSidebar();
    const c = S.conn[t.fp];
    if (S.selected === t.fp && !S.page && c?.tab === 'overview' && c.root) renderOverview(t.fp);
  }
  // progress and the last line: in place, a few times a second at most
  if (taskTimer) return;
  taskTimer = setTimeout(() => {
    taskTimer = null;
    for (const x of Object.values(S.tasks)) {
      $$(`[data-task="${x.key}"]`).forEach((el) => {
        const bar = $('.progress > i', el);
        if (bar) { bar.style.width = `${(x.progress ?? 0) * 100}%`; bar.parentElement.classList.toggle('busy', x.progress == null && x.state === 'running'); }
        const pct = $('.t-pct', el);
        if (pct) pct.textContent = taskPct(x);
        const line = $('.t-line', el);
        if (line) line.textContent = x.state === 'failed' ? x.error : x.line || x.phase;
      });
    }
    renderTaskWindow();
    renderActivity();
  }, 150);
}

/** The progress window of one task: one line, or the whole log when expanded. */
function showTask(key) {
  const t = S.tasks[key];
  if (!t) return;
  S.taskOpen = key;
  const m = modal(`<div class="task-win" data-task="${t.key}"></div>`);
  m.el.classList.add('wide');
  S.taskModal = m;
  // closing it (button, Escape, a click outside) leaves the install running
  const root = $('#modal-root');
  const watch = new MutationObserver(() => {
    if (document.body.contains(m.el)) return;
    watch.disconnect();
    if (S.taskOpen === key) S.taskOpen = null;
    if (t.state === 'done') delete S.tasks[key];
    taskChanged(t, true);
  });
  watch.observe(root, { childList: true });
  renderTaskWindow(true);
}

function renderTaskWindow(full = false) {
  const m = S.taskModal;
  const t = S.tasks[S.taskOpen];
  if (!m || !t || !document.body.contains(m.el)) return;
  const el = $('.task-win', m.el);
  if (full || el.dataset.state !== t.state || el.dataset.expanded !== String(t.expanded)) {
    el.dataset.state = t.state;
    el.dataset.expanded = String(t.expanded);
    const c = S.conn[t.fp];
    el.innerHTML = `<h2>${t.state === 'done' ? 'Installed' : t.state === 'failed' ? 'Install failed' : 'Installing'} “${esc(t.name)}”</h2>
      <p class="muted" style="margin-top:0">${esc(gameLabel(t.plan.game))} on ${esc(c?.info.name || 'the device')}, into <span class="mono small">${esc(t.dir)}</span></p>
      ${t.state === 'running' ? '<div class="progress"><i></i></div>' : ''}
      <div class="row" style="flex-wrap:nowrap;margin-top:8px"><span class="t-line small ${t.state === 'failed' ? 'bad' : 'muted'}"></span><span class="spacer"></span><span class="t-pct small mono"></span></div>
      <button class="ghost small t-toggle" aria-expanded="${t.expanded}">${t.expanded ? 'Hide details' : 'Show details'}</button>
      ${t.expanded ? '<pre class="task-log"></pre>' : ''}
      ${t.state === 'running' ? '<p class="muted small" style="margin:12px 0 0">The install goes on if you close this.</p>' : ''}
      <div class="actions">${t.state === 'running' ? '<button class="btn primary" data-bg>Continue in the background</button>'
        : t.state === 'done' ? '<button class="btn" data-x>Close</button><button class="btn primary" data-open>Open it</button>'
        : '<button class="btn" data-dismiss>Dismiss</button><button class="btn primary" data-retry>Change and try again</button>'}</div>`;
    $('.t-toggle', el).onclick = () => { t.expanded = !t.expanded; renderTaskWindow(); };
    const on = (sel, f) => { const b = $(sel, el); if (b) b.onclick = f; };
    on('[data-bg]', () => m.close());
    on('[data-x]', () => m.close());
    on('[data-open]', () => { m.close(); select(t.fp, t.id); });
    on('[data-dismiss]', () => { delete S.tasks[t.key]; m.close(); taskChanged(t, true); });
    on('[data-retry]', () => { delete S.tasks[t.key]; m.close(); taskChanged(t, true); newInstanceDialog(t.fp, t.plan.form); });
    el.dataset.logged = '0';
  }
  const bar = $('.progress > i', el);
  if (bar) { bar.style.width = `${(t.progress ?? 0) * 100}%`; bar.parentElement.classList.toggle('busy', t.progress == null); }
  $('.t-line', el).textContent = t.state === 'failed' ? t.error : t.line || t.phase;
  $('.t-pct', el).textContent = t.state === 'running' ? taskPct(t) : '';
  const log = $('.task-log', el);
  if (log) {
    // only the new lines are added; it follows the end unless scrolled up
    const atEnd = log.scrollTop + log.clientHeight >= log.scrollHeight - 4;
    const from = Number(el.dataset.logged);
    const fresh = from > t.log.length ? t.log : t.log.slice(from);
    if (from > t.log.length) log.textContent = '';
    if (fresh.length) log.append(document.createTextNode(`${fresh.join('\n')}\n`));
    el.dataset.logged = String(t.log.length);
    if (atEnd || !from) log.scrollTop = log.scrollHeight;
  }
}

/* ---------------- copy on the same device ---------------- */
function copyDialog(fp, id) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  if (instUp(c, id)) return toast(`Stop “${x.name}” first, so the copy is consistent.`, true);
  const name = freeName(c, `${x.name} copy`);
  const loc = parentDir(x.dir_shown).replace(/\/+$/, '');
  const m = modal(`<h2>Copy “${esc(x.name)}”</h2>
    <p class="muted" style="margin-top:0">A full copy of its folder (${esc(x.dir_shown)}) on this device, as a new instance.</p>
    <div class="form2"><div><label class="field" style="margin-top:0">Name</label><input type="text" class="c-name" value="${esc(name)}"></div>
    <div><label class="field" style="margin-top:0">Identity</label><input type="text" class="c-id mono" maxlength="40" value="${esc(freeIdentity(c, `${x.id}-copy`))}" spellcheck="false"></div></div>
    <div class="muted small c-id-note" style="margin-top:6px"></div>
    <label class="field">Ports</label><div class="c-ports"></div>
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>Copy</button></div>`);
  m.el.classList.add('wide');
  const ports = portsEditor($('.c-ports', m.el), { ports: x.ports, fixed: !!GAMES[x.game]?.fixedPorts, others: c.list || [], suggest: () => req(fp, { op: 'suggest_ports', game: x.game }) });
  identityField($('.c-id', m.el), $('.c-id', m.el).closest('.modal').querySelector('.c-id-note'), (v) => identityProblem(c, v) || `Its folder: ${loc}/${v}`, $('.c-name', m.el));
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const identity = $('.c-id', m.el).value.trim();
    const bad = [identityProblem(c, identity), ...ports.bad()].filter(Boolean);
    if (bad.length) return ($('.error', m.el).textContent = bad[0]);
    const op = { op: 'copy_instance', id, name: $('.c-name', m.el).value.trim() || name, identity, dir: `${loc}/${identity}`, ports: ports.get() };
    m.close();
    try {
      const r = await deviceJob(fp, op, `Copying ${x.name}`);
      toast(`Copied: ${r.name}`);
      await loadStatus(fp);
      select(fp, r.id);
    } catch (e) { toast(String(e), true); }
  };
}

/* ---------------- copy or move to another device ---------------- */
/** The addresses a device can be reached at: the one this manager uses, and any it announces on the network. */
function addrsOf(fp) {
  const out = [];
  const k = knownDevice(fp);
  if (k?.addr) out.push(k.addr);
  for (const n of S.devices.nearby || []) {
    if (n.fingerprint !== fp) continue;
    for (const a of n.addrs || []) out.push(a.includes(':') ? `[${a}]:${n.port}` : `${a}:${n.port}`);
  }
  return [...new Set(out)];
}

async function transferDialog(fp, id, move) {
  const c = S.conn[fp];
  const x = instOf(c, id);
  const need = GAMES[x.game]?.arch;
  const targets = S.devices.known.filter((d) => d.fingerprint !== fp).map((d) => {
    const t = S.conn[d.fingerprint];
    let why = null;
    if (!t) why = 'not connected: connect to it first';
    else if (!t.info.setup_done) why = 'not set up yet';
    else if (need && (t.arch || t.info.arch) !== need) why = `a ${archName(t.arch || t.info.arch)} device; ${gameLabel(x.game)} needs ${archName(need)}`;
    return { d, t, why };
  });
  const verb = move ? 'Move' : 'Copy';
  if (!targets.length) return toast('Add another device first: instances go from one device to another.', true);
  const m = modal(`<h2>${verb} “${esc(x.name)}” to another device</h2>
    <p class="muted" style="margin-top:0">${move ? 'The instance is sent to the other device, then removed here (its folder goes to the trash).' : 'A full copy goes to the other device, as a new instance there.'}</p>
    ${instUp(c, id) ? `<div class="warn">“${esc(x.name)}” is running. It has to be stopped first, so the copy is consistent. <button class="btn small" data-stop style="margin-left:8px">Stop it</button></div>` : ''}
    <label class="field">To</label>
    <select class="t-dev">${targets.map(({ d, why }) => `<option value="${esc(d.fingerprint)}" ${why ? 'disabled' : ''}>${esc(d.name)}${why ? ` (${esc(why)})` : ''}</option>`).join('')}</select>
    <div class="t-form"></div>
    <div class="install-progress" hidden><div class="progress"><i></i></div><div class="muted small install-line"></div></div>
    <div class="error"></div>
    <div class="actions"><button class="btn" data-x>Cancel</button><button class="btn primary" data-y>${verb}</button></div>`);
  m.el.classList.add('wide');
  const sel = $('.t-dev', m.el);
  const first = targets.find((t) => !t.why);
  if (first) sel.value = first.d.fingerprint;
  else { $('[data-y]', m.el).disabled = true; }
  let ports = null;
  let iso = null;
  let users = [];
  const form = async () => {
    const tfp = sel.value;
    const t = S.conn[tfp];
    const box = $('.t-form', m.el);
    if (!t || targets.find((k) => k.d.fingerprint === tfp)?.why) { box.innerHTML = ''; return; }
    if (!t.list) await loadStatus(tfp);
    const tfull = t.info.mode === 'full';
    users = [];
    if (tfull) { try { users = await req(tfp, { op: 'list_users' }, true); } catch (_) {} }
    const runAs = users.find((u) => u.name === x.run_as)?.name || users[0]?.name || '';
    const name = freeName(t, x.name);
    box.innerHTML = `<div class="form2">
        <div><label class="field">Name there</label><input type="text" class="t-name" value="${esc(name)}"></div>
        <div><label class="field">Identity there</label><input type="text" class="t-id mono" maxlength="40" value="${esc(freeIdentity(t, x.id))}" spellcheck="false"></div>
      </div>
      <div class="form2">
        <div><label class="field">Location there</label><input type="text" class="t-loc mono" value="${esc(defaultLocation(t, users.find((u) => u.name === runAs)?.home))}" spellcheck="false"></div>
        <div><label class="field">Runs as</label>${tfull ? `<select class="t-user">${users.map((u) => `<option ${u.name === runAs ? 'selected' : ''}>${esc(u.name)}</option>`).join('')}</select>` : `<input type="text" value="${esc(t.agentUser || '')}" disabled>`}</div>
      </div>
      <div class="muted small t-id-note" style="margin-top:6px"></div>
      ${has(t, 'sandbox') ? '<label class="field">Security there</label><div class="t-iso"></div>' : x.isolation === 'sandbox' ? `<div class="warn" style="margin-top:12px">The agent on ${esc(t.info.name)} is older, and would run it without a sandbox. Update it first to keep the sandbox.</div>` : ''}
      <label class="field">Ports there</label><div class="t-ports"></div>`;
    const isoBox = $('.t-iso', box);
    iso = isoBox && isolationEditor(isoBox, { fp: tfp, value: x.isolation === 'process' ? { isolation: 'process' } : null, user: () => $('.t-user', box)?.value || t.agentUser, network: false });
    const loc = $('.t-loc', box);
    const note = identityField($('.t-id', box), $('.t-id-note', box), (v) => identityProblem(t, v) || `Its folder there: ${loc.value.trim().replace(/\/+$/, '')}/${v}`, $('.t-name', box));
    loc.oninput = note;
    ports = portsEditor($('.t-ports', box), { ports: x.ports, fixed: !!GAMES[x.game]?.fixedPorts, others: t.list || [], suggest: () => req(tfp, { op: 'suggest_ports', game: x.game }) });
  };
  sel.onchange = form;
  form();
  const stop = $('[data-stop]', m.el);
  if (stop) stop.onclick = async () => {
    stop.disabled = true;
    try { await req(fp, { op: 'server_stop', instance: id }); stop.parentElement.textContent = 'Stopping… it can be sent once it has stopped.'; } catch (_) { stop.disabled = false; }
  };
  $('[data-x]', m.el).onclick = m.close;
  $('[data-y]', m.el).onclick = async () => {
    const err = (s) => ($('.error', m.el).textContent = s);
    const tfp = sel.value;
    const t = S.conn[tfp];
    if (!t || !ports) return err('Choose a device.');
    if (instUp(c, id) || instState(c, id) === 'stopping') return err(`Stop “${x.name}” first.`);
    const bad = ports.bad();
    if (bad.length) return err(bad[0]);
    const identity = $('.t-id', m.el).value.trim();
    const idBad = identityProblem(t, identity);
    if (idBad) return err(idBad);
    const loc = $('.t-loc', m.el).value.trim().replace(/\/+$/, '');
    if (!loc.startsWith('/')) return err('Choose a location there (a full path).');
    const dir = `${loc}/${identity}`;
    const spec = {
      id: identity, name: $('.t-name', m.el).value.trim() || x.name, game: x.game, dir, command: x.command,
      run_as: t.info.mode === 'full' ? $('.t-user', m.el).value : t.agentUser || '',
      autostart: false, restart_on_crash: x.restart_on_crash, ready_line: x.ready_line, ports: ports.get(), description: x.description,
    };
    if (iso?.bad()) return err(iso.bad());
    if (iso) spec.isolation = iso.get().isolation;
    if (iso && x.isolation === 'sandbox' && spec.isolation === 'process' && !(await leaveSandbox(x.name, spec.run_as))) return;
    const addrs = addrsOf(tfp);
    if (!addrs.length) return err(`This manager doesn't know an address for ${t.info.name}.`);
    const token = randomToken();
    const btn = $('[data-y]', m.el);
    btn.disabled = true;
    err('');
    try {
      // 1. the receiving device expects this device (by its ID) with this token, for 15 minutes
      await req(tfp, { op: 'peer_receive', token, from_fp: fp, spec }, true);
      // 2. this device connects to it and sends the folder
      m.close();
      const r = await deviceJob(fp, { op: 'peer_send', id, to_addrs: addrs, to_fp: tfp, token, remove_after: move }, `${move ? 'Moving' : 'Copying'} ${x.name} to ${t.info.name}`);
      toast(`${move ? 'Moved' : 'Copied'} to ${t.info.name}`);
      await Promise.all([loadStatus(fp), loadStatus(tfp)]);
      renderSidebar();
      select(tfp, r?.id || null);
    } catch (e) {
      btn.disabled = false;
      if (document.body.contains(m.el)) err(String(e));
      else toast(String(e), true);
    }
  };
}
